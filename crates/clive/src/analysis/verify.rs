use super::{HZ, correlation, db, loudest, rms};
use crate::{
    Directory, Media, Preset, Project, Result,
    render::{Decoder, timestamp},
};
use command_fds::{CommandFdExt, FdMapping};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Seek},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::Command,
};

/// The export is in the work directory. An optional same-range reference is in media.
/// Range units are assembled frames for picture projects or 48 kHz samples for audio.
/// The example cursor is in milliseconds relative to the beginning of the export.
#[derive(Default)]
pub struct Verification<'a> {
    pub reference: Option<&'a str>,
    pub range: Option<[u64; 2]>,
    pub from_ms: u64,
}

#[derive(Default, serde::Serialize)]
struct Finding {
    count: u64,
    examples: Vec<Value>,
}

#[derive(Default)]
struct Findings {
    from_ms: u64,
    kinds: BTreeMap<&'static str, Finding>,
}

impl Findings {
    fn add(&mut self, kind: &'static str, ms: u64, evidence: impl FnOnce() -> Value) {
        let finding = self.kinds.entry(kind).or_default();
        finding.count += 1;
        if ms >= self.from_ms && finding.examples.len() < 5 {
            let mut row = evidence();
            row["at_ms"] = json!(ms);
            finding.examples.push(row);
        }
    }

    fn span(
        &mut self,
        kind: &'static str,
        ms: u64,
        end: Option<u64>,
        evidence: impl FnOnce() -> Value,
    ) {
        let end = end.filter(|&t| t >= ms);
        if ms >= self.from_ms
            && let Some(finding) = self.kinds.get_mut(kind)
            && let Some(row) = finding.examples.last_mut()
            && row["at_ms"].as_u64().is_some_and(|start| start <= ms)
            && let Some(prev) = row["end_ms"].as_u64().filter(|&t| t >= ms)
        {
            finding.count += 1;
            row["end_ms"] = json!(end.map(|t| t.max(prev)));
        } else {
            self.add(kind, ms, || {
                let mut row = evidence();
                row["end_ms"] = json!(end);
                row
            });
        }
    }
}

const MAX_FRAMES: u64 = 7200 * 120;
type Picture = [u8; 32 * 18 * 3 / 2];

fn distance(a: &Picture, b: &Picture) -> f64 {
    let sum: u32 = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| u32::from(x.abs_diff(y)).pow(2))
        .sum();
    (sum as f64 / a.len() as f64).sqrt()
}

fn stats(command: &mut Command, output: impl Into<OwnedFd>, format: &str) -> Result<()> {
    command.fd_mappings(vec![FdMapping {
        parent_fd: output.into(),
        child_fd: 3,
    }])?;
    command.args(["-stats_enc_pre", "pipe:3", "-stats_enc_pre_fmt", format]);
    Ok(())
}

#[derive(Default)]
struct Recording {
    timestamps: Option<std::io::Lines<BufReader<UnixStream>>>,
    times: Vec<f64>,
    padding: usize,
    audio_clock: Vec<(f64, f64)>,
    skipped_video: bool,
    video: Option<Decoder>,
    wave: Option<Vec<f32>>,

    previous: Option<Picture>,
    current: Option<Picture>,
    next: Option<Picture>,
}

impl Recording {
    fn open(media: &Media, mut file: File, video: bool, work: Option<&Directory>) -> Result<Self> {
        let meta = media.probe_and_rewind(&mut file)?;
        let stream = |kind: &str| {
            meta["streams"]
                .as_array()?
                .iter()
                .find(|s| s["codec_type"] == kind)
        };
        let mut audio_clock = Vec::new();
        let mut padding = 0;
        let wave = if let Some(audio) = stream("audio") {
            let mut cmd = media.decode(file.try_clone()?, 0);
            let log = if let Some(dir) = work {
                cmd.args(["-map", "0:a:0", "-t", "7201", "-c:a", "pcm_f32le"]);
                let log = dir.scratch()?;
                stats(&mut cmd, log.try_clone()?, "{sn} {ptsi} {tbi}")?;
                cmd.args(["-f", "null", "-"]);
                Some(log)
            } else {
                None
            };
            let wave = Media::decode_wave(cmd.args([
                "-map",
                "0:a:0",
                "-af",
                "aresample=8000:async=1:first_pts=0",
                "-ac",
                "1",
                "-f",
                "f32le",
            ]))?;
            if !wave.iter().all(|x| x.is_finite()) {
                return Err("non-finite waveform".into());
            }
            if let Some(mut log) = log {
                let rate = audio["sample_rate"]
                    .as_str()
                    .ok_or("missing audio rate")?
                    .parse::<u32>()?;
                if rate == 0 {
                    return Err("invalid audio rate".into());
                }
                if audio["codec_name"] == "aac"
                    && let Some(seconds) = audio["duration"]
                        .as_str()
                        .and_then(|v| v.parse::<f64>().ok())
                        .filter(|v| v.is_finite() && *v > 0.)
                {
                    let excess = wave
                        .len()
                        .saturating_sub((seconds * HZ as f64).round() as usize);
                    if excess <= (1024 * HZ).div_ceil(rate as usize) {
                        padding = excess;
                    }
                }
                log.rewind()?;
                for row in BufReader::new(log).lines() {
                    let row = row?;
                    let (count, pts) = row.split_once(' ').ok_or("missing audio timestamp")?;
                    let at = count.parse::<u64>()? as f64 * 1000. / rate as f64;
                    let error = timestamp(pts)? - at;
                    audio_clock.push((at, error));
                }
            }
            Some(wave)
        } else {
            None
        };
        let mut timestamps = None;
        let has_video = stream("video").is_some();
        let decoder = if video && has_video {
            file.rewind()?;
            let matrix = Media::picture_matrix(&meta, None)?;
            let filter = format!(
                "scale=32:18:flags=area{matrix}:out_color_matrix=bt709:out_range=tv,format=yuv420p"
            );
            let mut cmd = media.decode(file, 0);
            let (reader, writer) = UnixStream::pair()?;
            stats(&mut cmd, writer, "{ptsi} {tbi}")?;
            timestamps = Some(BufReader::new(reader).lines());
            Some(Decoder::start(cmd.args([
                "-map",
                "0:v:0",
                "-vf",
                &filter,
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "pipe:1",
            ]))?)
        } else {
            None
        };
        let mut recording = Self {
            video: decoder,
            skipped_video: has_video && !video,
            timestamps,
            audio_clock,
            padding,
            wave,
            ..Default::default()
        };
        recording.advance()?;
        Ok(recording)
    }

    fn advance(&mut self) -> Result<()> {
        self.previous = self.current.take();
        self.current = self.next.take();
        if let Some(video) = &mut self.video {
            let mut frame = [0; 32 * 18 * 3 / 2];
            if !video.next_frame(&mut frame)? {
                self.video = None;
            } else {
                if self.times.len() >= MAX_FRAMES as usize {
                    return Err("too many frames to verify".into());
                }
                let line = self
                    .timestamps
                    .as_mut()
                    .unwrap()
                    .next()
                    .ok_or("missing frame timestamp")??;
                self.times.push(timestamp(&line)?);
                self.next = Some(frame);
            }
        }
        Ok(())
    }

    fn summary(&self, [n, d]: [u64; 2], from_ms: u64) -> (Value, bool) {
        let mut timing = Findings {
            from_ms,
            ..Default::default()
        };
        let mut last = None;
        let mut max_error = 0_f64;
        let mut prior = 0.;
        for &(ms, offset) in &self.audio_clock {
            if (offset - prior).abs() <= 1.1 {
                continue;
            }
            timing.add(
                "audio_discontinuity",
                (ms+prior).round() as u64,
                || json!({"jump_ms":offset-prior,"offset_ms":offset,"pts_ms":ms+offset,"sample_clock_ms":ms}),
            );
            prior = offset;
        }
        for (frame, &pts) in self.times.iter().enumerate() {
            let interval = 1000. * d as f64 / n as f64;
            let target = frame as f64 * interval;
            max_error = max_error.max((pts - target).abs());
            if let Some(prev) = last {
                let delta: f64 = pts - prev;
                if (delta - interval).abs() > 1.1 {
                    timing.add(
                        "discontinuity",
                        pts.round() as u64,
                        || json!({"frame":frame,"pts_ms":pts,"step_ms":delta}),
                    );
                }
            }
            last = Some(pts);
        }
        let off_grid = max_error > 1.1 || !timing.kinds.is_empty();
        (
            json!({"frames":(!self.skipped_video).then_some(self.times.len()),"skipped_video":self.skipped_video,
            "samples_8k":self.wave.as_ref().map(Vec::len),"aac_padding_8k":self.padding,
            "max_grid_error_ms":last.map(|_|max_error),"timing":timing.kinds}),
            off_grid,
        )
    }
}

#[derive(Default)]
struct Comparison {
    findings: Findings,
    compared: u64,
    indistinct: u64,
    max_error: f64,
    aligned: bool,
}

impl Comparison {
    fn picture(
        &mut self,
        frame: usize,
        expected: &mut Recording,
        actual: &Recording,
    ) -> Result<()> {
        let pts = actual.times[frame];
        let ms = pts.round() as u64;
        if expected.next.is_some()
            && let Some(&other) = expected.times.last()
            && (other - pts).abs() > 1.1
        {
            self.findings.add(
                "timestamp",
                ms,
                || json!({"frame":frame,"pts_ms":pts,"baseline_ms":other}),
            );
        }
        while expected.next.is_some() && *expected.times.last().unwrap() < pts - 1.1 {
            expected.advance()?;
            self.aligned = false;
        }
        if expected.next.is_none() || (*expected.times.last().unwrap() - pts).abs() > 1.1 {
            self.aligned = false;
            return Ok(());
        }
        let baseline_frame = expected.times.len() - 1;
        expected.advance()?;
        let a = expected.current.as_ref().unwrap();
        let b = actual.current.as_ref().unwrap();
        let end = actual.times.get(frame + 1).map(|t| t.round() as u64);
        self.compared += 1;
        let error = distance(a, b);
        self.max_error = self.max_error.max(error);
        let report = || json!({"frame":frame,"baseline_frame":baseline_frame,"rms_error":error});
        if error > 8. {
            self.findings
                .span("picture_or_camera_mismatch", ms, end, report);
        }
        if self.aligned
            && let (Some(before), Some(prev)) = (&expected.previous, &actual.previous)
        {
            let change = distance(before, a);
            let observed = distance(prev, b);
            if change < 2. {
                self.indistinct += 1;
            }
            let cut = || json!({"frame":frame,"baseline_frame":baseline_frame,"expected_change":change,"observed_change":observed});
            if change > 16. && observed < change / 3. {
                self.findings.add("missing_cut", ms, cut);
            }
            if observed > 16. && change < observed / 3. {
                self.findings.add("unexpected_cut", ms, cut);
            }
            if change > 3. && observed < 1. && error > 3. && distance(before, prev) < 2. {
                self.findings.add("possible_duplicate", ms, report);
            }
        }
        if error > 3.
            && (self.aligned || frame == 0)
            && expected
                .next
                .as_ref()
                .is_some_and(|next| distance(next, b) < 2.)
            && expected
                .previous
                .as_ref()
                .zip(actual.previous.as_ref())
                .is_none_or(|(a, b)| distance(a, b) < 2.)
        {
            self.findings.add("possible_missing_frame", ms, report);
        }
        self.aligned = true;
        Ok(())
    }

    fn compare_clocks(&mut self, expected: &Recording, actual: &Recording) {
        let (mut a, mut b) = (
            expected.audio_clock.as_slice(),
            actual.audio_clock.as_slice(),
        );
        if a.is_empty() || b.is_empty() {
            return;
        }
        let next = |rows: &[(f64, f64)]| rows.first().map_or(f64::INFINITY, |v| v.0);
        let (mut left, mut right) = (0_f64, 0_f64);
        let mut reported = 0_f64;
        let (mut updated_left, mut updated_right) = (false, false);
        while !a.is_empty() || !b.is_empty() {
            let (x, y) = (next(a), next(b));
            let at = x.min(y);
            if x == at {
                left = a[0].1;
                a = &a[1..];
            }
            if y == at {
                right = b[0].1;
                b = &b[1..];
            }
            let delta = if (right - left).abs() <= 1.1 {
                0.
            } else {
                right - left
            };
            if (delta - reported).abs() <= 1.1 {
                (updated_left, updated_right) = (false, false);
                continue;
            }
            updated_left |= x == at;
            updated_right |= y == at;
            if (updated_left && updated_right) || (a.is_empty() && b.is_empty()) {
                (updated_left, updated_right) = (false, false);
                reported = delta;
                if delta == 0. {
                    continue;
                }
                self.findings
                    .add("audio_timestamp", (at + right).round() as u64, || {
                        json!({
                            "sample_clock_ms":at,"offset_ms":right,"reference_offset_ms":left
                        })
                    });
            }
        }
    }

    fn audio(&mut self, expected: &Recording, actual: &Recording) -> Value {
        let (Some(a), Some(b)) = (&expected.wave, &actual.wave) else {
            return json!({"confidence":"unavailable"});
        };
        let mut first = None;
        let mut last = None;
        let mut uncertain = 0;
        let mut matches = 0;
        const BLOCK: usize = HZ / 4;
        const RADIUS: usize = HZ / 10;
        let common = a.len().min(b.len());
        for (i, (x, y)) in a
            .windows(RADIUS)
            .zip(b.windows(RADIUS))
            .enumerate()
            .step_by(HZ / 50)
        {
            let level = db(rms(x));
            let observed = db(rms(y));
            let ms = (i * 1000 / HZ) as u64;
            if level > -45. && observed < -65. {
                self.findings.span(
                    "unexpected_silence",
                    ms,
                    Some(ms + 100),
                    || json!({"expected_db":level,"observed_db":observed}),
                );
            }
            if level < -65. && observed > -45. {
                self.findings.span(
                    "unexpected_sound",
                    ms,
                    Some(ms + 100),
                    || json!({"expected_db":level,"observed_db":observed}),
                );
            }
        }
        let margin = if common >= BLOCK + 2 * RADIUS {
            RADIUS
        } else {
            0
        };
        for start in (margin..common - margin).step_by(HZ * 5 / 2) {
            let end = (start + HZ * 5 / 2).min(common - margin);
            let Some((i, level)) = loudest::<BLOCK>(&a[start..end]) else {
                continue;
            };
            if level < 0.001 {
                continue;
            }
            let at = start + i * BLOCK;
            let x = &a[at..at + BLOCK];
            let ms = (at * 1000 / HZ) as u64;
            let lo = at.saturating_sub(RADIUS);
            let hi = (at + RADIUS).min(b.len() - BLOCK);
            let scores: Vec<_> = (lo..=hi)
                .map(|n| (n, correlation(x, &b[n..n + BLOCK], false)))
                .collect();
            let &(pos, score) = scores.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            if score < 0.6 && db(level) > -45. && db(rms(&b[at..at + BLOCK])) > -45. {
                self.findings
                    .add("audio_mismatch", ms, || json!({"correlation":score}));
            }
            if score < 0.6
                || scores
                    .iter()
                    .any(|&(n, s)| n.abs_diff(pos) >= 16 && score - s < 0.08)
            {
                uncertain += 1;
                continue;
            }
            let lag = (pos as f64 - at as f64) / 8.;
            let drift = lag - *first.get_or_insert(lag);
            let sample = || json!({"lag_ms":lag,"drift_ms":drift,"correlation":score});
            if lag.abs() > 2. {
                self.findings.add("sync", ms, sample);
            }
            if drift.abs() > 2. {
                self.findings.add("drift", ms, sample);
            }
            if last.is_some_and(|prev: f64| (lag - prev).abs() > 10.) {
                self.findings.add("lag_jump", ms, sample);
            }
            last = Some(lag);
            matches += 1;
        }
        json!({"confidence":if matches==0 {"uncertain"} else if matches==1 || uncertain*4>matches {"partial"} else {"matched"},
            "matched_windows":matches,"uncertain_windows":uncertain,"first_lag_ms":first,"last_lag_ms":last,
            "drift_ms":first.zip(last).filter(|_|matches>=2).map(|(a,b)|b-a)})
    }

    fn report(mut self, expected: &Recording, actual: &Recording, off_grid: bool) -> Value {
        let audio = self.audio(expected, actual);
        let samples = actual
            .wave
            .as_ref()
            .zip(expected.wave.as_ref())
            .map(|(a, b)| a.len() as i64 - b.len() as i64);
        let differs = off_grid
            || actual.times.len() != expected.times.len()
            || !self.findings.kinds.is_empty()
            || samples.is_some_and(|delta| {
                (delta - actual.padding as i64 + expected.padding as i64).abs() > 1
            })
            || actual.skipped_video != expected.skipped_video
            || actual.wave.is_some() != expected.wave.is_some();
        let status = if differs {
            "differences"
        } else if audio["confidence"] != "matched" {
            "inconclusive"
        } else {
            "consistent"
        };
        let confidence = if self.compared == 0 {
            "unavailable"
        } else if (self.compared as usize) < actual.times.len().max(expected.times.len()) {
            "partial"
        } else if (self.indistinct + 1) * 5 >= 4 * self.compared {
            "low_motion"
        } else {
            "thumbnail_only"
        };
        json!({"status":status,"compared_frames":self.compared,"low_motion_frames":self.indistinct,
            "picture_confidence":confidence,"max_rms_error":(self.compared>0).then_some(self.max_error),
            "timing_mismatch":off_grid,
            "frame_delta":(!actual.skipped_video && !expected.skipped_video).then_some(actual.times.len() as i64-expected.times.len() as i64),
            "samples_8k_delta":samples,"audio":audio,"findings":self.findings.kinds})
    }
}

impl Media {
    /// Compare decoded evidence against a fresh render and optionally a same-range reference.
    pub fn verify(
        &self,
        project: &Project,
        media: &Directory,
        work: &Directory,
        export: &str,
        options: Verification<'_>,
    ) -> Result<Value> {
        let edit = project.edit();
        let video = edit.audio.is_none();
        let total = if video {
            edit.frames()?
        } else {
            edit.sample_count()?
        };
        let [first, end] = options.range.unwrap_or([0, total]);
        if first >= end || end > total {
            return Err("invalid verification range".into());
        }
        let samples = if video {
            edit.samples(end) - edit.samples(first)
        } else {
            end - first
        };
        if samples > 7200 * 48000 {
            return Err("verify supports up to two hours".into());
        }
        let output = work.read(export)?;
        let reference = options
            .reference
            .map(|name| media.read_media(name))
            .transpose()?;
        let mut preview = work.scratch()?;
        self.render(
            project,
            media,
            preview.try_clone()?,
            if video { Preset::Preview } else { Preset::Wav },
            options.range,
        )?;
        preview.rewind()?;
        let mut expected = Recording::open(self, preview, video, None)?;
        let mut actual = Recording::open(self, output, video, Some(work))?;
        let mut reference = reference
            .map(|file| Recording::open(self, file, video, Some(work)))
            .transpose()?;
        let mut project_check = Comparison::default();
        let mut reference_check = Comparison::default();
        project_check.findings.from_ms = options.from_ms;
        reference_check.findings.from_ms = options.from_ms;
        let mut frame = 0;
        while actual.next.is_some() {
            actual.advance()?;
            project_check.picture(frame, &mut expected, &actual)?;
            if let Some(r) = &mut reference {
                reference_check.picture(frame, r, &actual)?;
            }
            frame += 1;
        }
        for r in std::iter::once(&mut expected).chain(&mut reference) {
            while r.next.is_some() {
                r.advance()?;
            }
        }
        let (observed, off_grid) = actual.summary(edit.rate, options.from_ms);
        let timing = off_grid || project_check.findings.kinds.contains_key("timestamp");
        let against_project = project_check.report(&expected, &actual, timing);
        let mut against_reference = None;
        let mut baseline = None;
        if let Some(r) = reference {
            baseline = Some(r.summary(edit.rate, options.from_ms).0);
            reference_check.compare_clocks(&r, &actual);
            let different = reference_check.compared as usize != actual.times.len()
                || r.times.len() != actual.times.len()
                || reference_check
                    .findings
                    .kinds
                    .contains_key("audio_timestamp");
            against_reference = Some(reference_check.report(&r, &actual, different));
        }
        let frames = if video { end - first } else { 0 };
        if expected.times.len() as u64 != frames {
            return Err("prediction did not render the planned frame count".into());
        }
        Ok(
            json!({"revision":project.revision,"range":[first,end],"rate":edit.rate,
            "expected":{"frames":frames,"samples_48k":samples},
            "observed":observed,"against_project":against_project,
            "reference":baseline,"against_reference":against_reference}),
        )
    }
}
