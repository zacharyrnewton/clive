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
        self.span(kind, ms, ms, evidence);
    }

    fn span(&mut self, kind: &'static str, ms: u64, end: u64, evidence: impl FnOnce() -> Value) {
        let finding = self.kinds.entry(kind).or_default();
        finding.count += 1;
        if ms < self.from_ms {
            return;
        }
        if end > ms
            && let Some(row) = finding.examples.last_mut()
            && row["end_ms"] == ms
        {
            row["end_ms"] = json!(end);
        } else if finding.examples.len() < 5 {
            let mut row = evidence();
            row["at_ms"] = json!(ms);
            if end > ms {
                row["end_ms"] = json!(end);
            }
            finding.examples.push(row);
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

fn stats(command: &mut Command, work: &Directory, format: &str) -> Result<File> {
    let log = work.scratch()?;
    command.fd_mappings(vec![FdMapping {
        parent_fd: log.try_clone()?.into(),
        child_fd: 3,
    }])?;
    command.args(["-stats_enc_pre", "pipe:3", "-stats_enc_pre_fmt", format]);
    Ok(log)
}

fn lines(mut log: File) -> Result<impl Iterator<Item = std::io::Result<String>>> {
    log.rewind()?;
    Ok(BufReader::new(log).lines())
}

#[derive(Default)]
struct Recording {
    timestamps: Option<File>,
    audio_gaps: Vec<(u64, f64)>,
    skipped_video: bool,
    video: Option<Decoder>,
    wave: Option<Vec<f32>>,
    frames: u64,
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
        let mut audio_gaps = Vec::new();
        let wave = if let Some(audio) = stream("audio") {
            let mut cmd = media.decode(file.try_clone()?, 0);
            let log = if let Some(dir) = work {
                cmd.args(["-map", "0:a:0", "-t", "7201", "-c:a", "pcm_f32le"]);
                let log = stats(&mut cmd, dir, "{sn} {ptsi} {tbi}")?;
                cmd.args(["-f", "null", "-"]);
                Some(log)
            } else {
                None
            };
            let wave = Media::decode_wave(&mut cmd)?;
            if !wave.iter().all(|x| x.is_finite()) {
                return Err("non-finite waveform".into());
            }
            if let Some(log) = log {
                let rate = audio["sample_rate"]
                    .as_str()
                    .ok_or("missing audio rate")?
                    .parse::<u32>()?;
                if rate == 0 {
                    return Err("invalid audio rate".into());
                }
                let mut offset = 0.;
                for row in lines(log)? {
                    let row = row?;
                    let (count, pts) = row.split_once(' ').ok_or("missing audio timestamp")?;
                    let at = count.parse::<u64>()? as f64 * 1000. / rate as f64;
                    let error = timestamp(pts)? - at;
                    if (error - offset).abs() > 1.1 {
                        audio_gaps.push((at.round() as u64, error - offset));
                        offset = error;
                    }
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
            if let Some(dir) = work {
                timestamps = Some(stats(&mut cmd, dir, "{ptsi} {tbi}")?);
            }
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
            audio_gaps,
            wave,
            ..Default::default()
        };
        recording.advance()?;
        Ok(recording)
    }

    fn advance(&mut self) -> Result<()> {
        self.previous = self.current.take();
        self.current = self.next.take();
        if self.frames == 0 || self.current.is_some() {
            let mut frame = [0; 32 * 18 * 3 / 2];
            if let Some(video) = &mut self.video
                && video.next_frame(&mut frame)?
            {
                self.frames += 1;
                if self.frames > MAX_FRAMES {
                    return Err("too many frames to verify".into());
                }
                self.next = Some(frame);
            }
        }
        Ok(())
    }

    fn summary(&mut self, [n, d]: [u64; 2], from_ms: u64) -> Result<(Value, Vec<f64>, bool)> {
        let mut timing = Findings {
            from_ms,
            ..Default::default()
        };
        let mut last = None;
        let mut max_error = 0_f64;
        for &(ms, jump) in &self.audio_gaps {
            timing.add("audio_discontinuity", ms, || json!({"jump_ms":jump}));
        }
        let mut times = Vec::new();
        if let Some(log) = self.timestamps.take() {
            let interval = 1000. * d as f64 / n as f64;
            for (frame, line) in lines(log)?.enumerate() {
                let pts = timestamp(&line?)?;
                times.push(pts);
                let target = frame as f64 * interval;
                max_error = max_error.max((pts - target).abs());
                if let Some(prev) = last {
                    let delta: f64 = pts - prev;
                    if (delta - interval).abs() > 1.1 {
                        timing.add(
                            "discontinuity",
                            target.round() as u64,
                            || json!({"frame":frame,"pts_ms":pts,"step_ms":delta}),
                        );
                    }
                }
                last = Some(pts);
            }
        }
        if times.len() as u64 != self.frames {
            return Err("incomplete decoded timestamps".into());
        }
        let off_grid = max_error > 1.1 || !timing.kinds.is_empty();
        Ok((
            json!({"frames":(!self.skipped_video).then_some(self.frames),"skipped_video":self.skipped_video,"samples_8k":self.wave.as_ref().map(Vec::len),
            "max_grid_error_ms":last.map(|_|max_error),"timing":timing.kinds}),
            times,
            off_grid,
        ))
    }
}

#[derive(Default)]
struct Comparison {
    findings: Findings,
    compared: u64,
    indistinct: u64,
}

impl Comparison {
    fn picture(
        &mut self,
        frame: u64,
        [ms, end]: [u64; 2],
        expected: &Recording,
        actual: &Recording,
    ) {
        let (Some(a), Some(b)) = (&expected.current, &actual.current) else {
            return;
        };
        self.compared += 1;
        let error = distance(a, b);
        let report = || json!({"frame":frame,"rms_error":error});
        if error > 8. {
            self.findings
                .span("picture_or_camera_mismatch", ms, end, report);
        }
        if let (Some(before), Some(prev)) = (&expected.previous, &actual.previous) {
            let change = distance(before, a);
            let observed = distance(prev, b);
            if change < 2. {
                self.indistinct += 1;
            }
            let cut = || json!({"frame":frame,"expected_change":change,"observed_change":observed});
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
    }

    fn audio(&mut self, expected: &Recording, actual: &Recording) -> Value {
        let (Some(a), Some(b)) = (&expected.wave, &actual.wave) else {
            return json!({"confidence":"unavailable"});
        };
        let mut first = None;
        let mut last = None;
        let mut uncertain = 0;
        let mut matches = 0;
        const BLOCK: usize = HZ / 10;
        let common = a.len().min(b.len());
        for (i, (x, y)) in a
            .as_chunks::<BLOCK>()
            .0
            .iter()
            .zip(b.as_chunks::<BLOCK>().0.iter())
            .enumerate()
        {
            let level = db(rms(x));
            let observed = db(rms(y));
            let ms = i as u64 * 100;
            if level > -45. && observed < -65. {
                self.findings.span(
                    "unexpected_silence",
                    ms,
                    ms + 100,
                    || json!({"expected_db":level,"observed_db":observed}),
                );
            }
            if level < -65. && observed > -45. {
                self.findings.span(
                    "unexpected_sound",
                    ms,
                    ms + 100,
                    || json!({"expected_db":level,"observed_db":observed}),
                );
            }
        }
        let margin = if common >= 4 * BLOCK { BLOCK } else { 0 };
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
            let lo = at.saturating_sub(BLOCK);
            let hi = (at + BLOCK).min(b.len() - BLOCK);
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
            || actual.frames != expected.frames
            || !self.findings.kinds.is_empty()
            || samples.is_some_and(|delta| delta.abs() > 1)
            || actual.skipped_video != expected.skipped_video
            || actual.wave.is_some() != expected.wave.is_some();
        let status = if differs {
            "differences"
        } else if audio["confidence"] != "matched" {
            "inconclusive"
        } else {
            "consistent"
        };
        json!({"status":status,"compared_frames":self.compared,"low_motion_frames":self.indistinct,
            "picture_confidence":if self.compared==0 {"unavailable"} else if (self.indistinct+1)*5>=4*self.compared {"low_motion"} else {"thumbnail_only"},
            "timing_mismatch":off_grid,
            "frame_delta":(!actual.skipped_video && !expected.skipped_video).then_some(actual.frames as i64-expected.frames as i64),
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
        let reference = options.reference.map(|name| media.read(name)).transpose()?;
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
        while actual.next.is_some()
            || expected.next.is_some()
            || reference.as_ref().is_some_and(|r| r.next.is_some())
        {
            actual.advance()?;
            expected.advance()?;
            let ms = [frame, frame + 1]
                .map(|i| crate::project::round(i, 1000 * edit.rate[1], edit.rate[0]));
            project_check.picture(frame, ms, &expected, &actual);
            if let Some(r) = &mut reference {
                r.advance()?;
                reference_check.picture(frame, ms, r, &actual);
            }
            frame += 1;
        }
        let (observed, times, off_grid) = actual.summary(edit.rate, options.from_ms)?;
        let against_project = project_check.report(&expected, &actual, off_grid);
        let mut against_reference = None;
        let mut baseline = None;
        if let Some(r) = &mut reference {
            let (summary, reference_times, _) = r.summary(edit.rate, options.from_ms)?;
            let different = times
                .iter()
                .zip(reference_times)
                .any(|(a, b)| (a - b).abs() > 1.1)
                || r.audio_gaps.len() != actual.audio_gaps.len()
                || r.audio_gaps
                    .iter()
                    .zip(&actual.audio_gaps)
                    .any(|((a, x), (b, y))| a.abs_diff(*b) > 1 || (x - y).abs() > 1.1);
            against_reference = Some(reference_check.report(r, &actual, different));
            baseline = Some(summary);
        }
        let frames = if video { end - first } else { 0 };
        if expected.frames != frames {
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
