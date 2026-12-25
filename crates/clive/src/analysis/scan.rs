use super::db;
use crate::{Directory, Media, Result, project::stamp, render::Decoder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    process::{Command, Stdio},
};

pub(super) const ROWS: usize = 8192;
const PAGE: usize = 64;
const CACHE_BYTES: u64 = 2 * 1024 * 1024;
const WIDTH: usize = 160;
const HEIGHT: usize = 90;
const PIXELS: usize = WIDTH * HEIGHT * 3;

/// Half-open interval on the source clock. A zero step selects every video frame.
#[derive(Clone, Copy, Serialize)]
pub struct Scan {
    pub start_ms: u64,
    pub end_ms: u64,
    pub step_ms: u64,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    Video,
    Audio { silence_db: i32 },
}

fn seconds(value: &Value) -> Option<f64> {
    value.as_str()?.parse().ok()
}

impl Scan {
    pub(super) fn validate(self, limit: usize) -> Result<()> {
        if self.start_ms >= self.end_ms
            || self.end_ms > 86_400_000
            || self.end_ms - self.start_ms > 7_200_000
            || self.step_ms > 7_200_000
        {
            return Err(
                "use a nonempty range within 24 hours and at most two hours per scan and step"
                    .into(),
            );
        }
        if self.step_ms != 0 && (self.end_ms - self.start_ms).div_ceil(self.step_ms) > limit as u64
        {
            return Err(
                format!("use a larger step or shorter range (maximum {limit} intervals)").into(),
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Frame {
    pts_us: u64,
    change: Option<f64>,
}

#[derive(Serialize, Deserialize)]
struct Level {
    start_sample: u64,
    samples: u64,
    rms_db: f64,
    peak_db: f64,
    silent: bool,
}

#[derive(Serialize, Deserialize)]
enum Measurements {
    Video(Vec<Frame>),
    Audio(Vec<Level>),
}

impl Measurements {
    fn report(&self, page: Option<[usize; 2]>) -> Result<Value> {
        let (count, summary) = match self {
            Self::Video(frames) => {
                let largest = frames.iter().enumerate().skip(1).max_by(|(_, a), (_, b)| {
                    a.change
                        .unwrap_or_default()
                        .total_cmp(&b.change.unwrap_or_default())
                });
                (
                    frames.len(),
                    json!({
                        "first_us":frames.first().map(|f| f.pts_us),
                        "last_us":frames.last().map(|f| f.pts_us),
                        "max_change":largest.map(|(index, f)| json!({"index":index,"pts_us":f.pts_us,"change":f.change}))
                    }),
                )
            }
            Self::Audio(levels) => {
                let samples = levels
                    .iter()
                    .try_fold(0_u64, |n, l| n.checked_add(l.samples))
                    .ok_or("invalid sample count")?;
                let silent: u64 = levels.iter().filter(|l| l.silent).map(|l| l.samples).sum();
                let peak = levels.iter().max_by(|a, b| a.peak_db.total_cmp(&b.peak_db));
                (
                    levels.len(),
                    json!({
                        "rate":48000,"samples":samples,"silent_samples":silent,
                        "peak_db":peak.map(|l| l.peak_db),
                        "peak_window_start_sample":peak.map(|l| l.start_sample)
                    }),
                )
            }
        };
        if !(1..=ROWS).contains(&count) {
            return Err("no measurements in range or invalid scan size".into());
        }
        let mut report = json!({"count":count,"summary":summary});
        if let Some([offset, size]) = page {
            if offset >= count {
                return Err(format!("page offset outside {count} measurements").into());
            }
            let end = (offset + size).min(count);
            report["offset"] = json!(offset);
            report["next"] = json!((end < count).then_some(end));
            report["rows"] = match self {
                Self::Video(rows) => json!(rows[offset..end]),
                Self::Audio(rows) => json!(rows[offset..end]),
            };
        }
        Ok(report)
    }
}

fn cached(work: &Directory, name: &str) -> Result<Option<Measurements>> {
    let file = match work.read(name) {
        Ok(file) => file,
        Err(e) if e.downcast_ref::<nix::errno::Errno>() == Some(&nix::errno::Errno::ENOENT) => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(CACHE_BYTES + 1).read_to_end(&mut bytes)?;
    let (checksum, data) = bytes.split_at_checked(32).ok_or("short scan cache")?;
    if bytes.len() > CACHE_BYTES as usize
        || checksum
            != Sha256::new()
                .chain_update(name)
                .chain_update(data)
                .finalize()
                .as_slice()
    {
        return Err("invalid scan cache, retry without --cache".into());
    }
    Ok(Some(serde_json::from_slice(data)?))
}

impl Media {
    /// Summarize a recording and optionally return a page by zero-based offset and count.
    /// Pass a private work directory to persist and reuse measurements across calls.
    pub fn scan(
        &self,
        source: File,
        track: Track,
        range: Scan,
        page: Option<[usize; 2]>,
        cache: Option<&Directory>,
    ) -> Result<Value> {
        range.validate(ROWS)?;
        if let Track::Audio { silence_db } = track
            && (range.step_ms == 0 || !(-100..=0).contains(&silence_db))
        {
            return Err("use a positive window and a silence threshold of -100..0 dBFS".into());
        }
        if let Some([offset, count]) = page
            && (offset >= ROWS || !(1..=PAGE).contains(&count))
        {
            return Err("use a zero-based offset below 8192 and 1..64 rows".into());
        }
        let before = stamp(&source)?;
        let version = match track {
            Track::Video => "scan-v8",
            Track::Audio { .. } => "scan-v6",
        };
        let key = serde_json::to_vec(&(version, &before, track, range))?;
        let name = format!("scan-{:x}.cache", Sha256::digest(key));
        let prior = cache.map(|work| cached(work, &name)).transpose()?.flatten();
        let hit = prior.is_some();
        let data = if let Some(data) = prior {
            data
        } else {
            match track {
                Track::Video => {
                    Measurements::Video(self.frames(source.try_clone()?, range, ROWS, |_| {})?)
                }
                Track::Audio { silence_db } => {
                    Measurements::Audio(self.windows(source.try_clone()?, range, silence_db)?)
                }
            }
        };
        if stamp(&source)? != before {
            return Err("source changed during analysis".into());
        }
        let mut report = data.report(page)?;
        report["range"] = json!(range);
        report["track"] = json!(track);
        if let Some(work) = cache {
            let _lock = if hit { None } else { Some(work.lock()?) };
            if !hit && !work.exists(&name)? {
                let bytes = serde_json::to_vec(&data)?;
                let checksum = Sha256::new()
                    .chain_update(&name)
                    .chain_update(&bytes)
                    .finalize();
                work.create(&name, |mut file| {
                    file.write_all(&checksum)?;
                    file.write_all(&bytes)?;
                    Ok(())
                })?;
            }
            report["cache"] = json!({"file":name,"hit":hit});
        }
        Ok(report)
    }

    pub(crate) fn video_inspection(
        &self,
        source: File,
        meta: &Value,
        start_ms: u64,
    ) -> Result<(Command, String)> {
        let origin = crate::origin_us(meta)?;
        let start = i64::try_from(start_ms)?
            .checked_mul(1000)
            .ok_or("invalid frame time")?;
        let format = meta["format"]["format_name"].as_str();
        let seek = if start_ms < 2000 || matches!(format, Some("mpegts" | "mpeg" | "ogg")) {
            0
        } else {
            start_ms - 1000
        };
        let mut cmd = Self::decode_input(self.decoder(source), seek, true);
        cmd.arg("-copyts");
        let trim = format!("settb=1/1000000,setpts=PTS-({origin}),trim=start_pts={start}");
        Ok((cmd, trim))
    }

    fn audio_scan_input(&self, source: File, meta: &Value, start_ms: u64) -> Command {
        let format = meta["format"]["format_name"].as_str();
        let origin = seconds(&meta["format"]["start_time"]).unwrap_or_default();
        if matches!(format, Some("mpegts" | "mpeg" | "ogg")) {
            let mut cmd = self.decoder(source);
            cmd.args([
                "-copyts",
                "-itsoffset",
                &format!("{:.6}", -origin),
                "-i",
                "fd:",
            ]);
            return cmd;
        }
        let lead = crate::audio_preroll_s(meta);
        let mut seek = start_ms.saturating_sub(u64::from(lead) * 1000);
        let before_picture = meta["streams"].as_array().is_some_and(|streams| {
            streams.iter().any(|s| {
                s["codec_type"] == "video"
                    && seconds(&s["start_time"]).is_some_and(|t| t - origin > seek as f64 / 1000.)
            })
        });
        if format == Some("matroska,webm") || before_picture {
            seek = 0;
        }
        let mut cmd = self.decode(source, seek);
        cmd.args(["-copyts", "-start_at_zero"]);
        cmd
    }

    fn frames(
        &self,
        mut source: File,
        range: Scan,
        limit: usize,
        mut visit: impl FnMut(&[u8]),
    ) -> Result<Vec<Frame>> {
        let meta = self.probe_and_rewind(&mut source)?;
        let matrix = Self::picture_matrix(&meta, Some("scan"))?;
        let start = range.start_ms * 1000;
        let end = range.end_ms * 1000;
        let step = range.step_ms * 1000;
        let (mut cmd, trim) = self.video_inspection(source, &meta, range.start_ms)?;
        let mut filters = format!("{trim}:end_pts={end}");
        if step > 0 {
            let invalid_timestamp = end + step;
            filters += &format!(",setpts='if(lt(PTS,PREV_INPTS),{invalid_timestamp},PTS)'");
            filters += &format!(
                ",select='if(isnan(prev_selected_pts),1,gt(floor((pts-{start})/{step}),floor((prev_selected_pts-{start})/{step})))'"
            );
        }
        filters += &format!(
            ",scale={WIDTH}:{HEIGHT}:force_original_aspect_ratio=decrease:flags=area{matrix},format=rgb24,pad={WIDTH}:{HEIGHT}:(ow-iw)/2:(oh-ih)/2"
        );
        cmd.args([
            "-map",
            "0:v:0",
            "-vf",
            &filters,
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
        ]);
        let mut previous = Vec::new();
        let mut frames: Vec<Frame> = Vec::new();
        Decoder::packets(cmd, |pts, current| {
            if current.len() != PIXELS {
                return Err("unexpected scan frame size".into());
            }
            if !(start..end).contains(&pts) {
                return Err("invalid or out-of-order frame timestamps".into());
            }
            if let Some(last) = frames.last() {
                if last.pts_us > pts {
                    return Err("out-of-order frame timestamps".into());
                }
                if step > 0 && (last.pts_us - start) / step == (pts - start) / step {
                    return Ok(true);
                }
            }
            if frames.len() == limit {
                return Err(format!(
                    "more than {limit} frames, shorten the range or increase the step"
                )
                .into());
            }
            visit(current);
            let change = (!previous.is_empty()).then(|| {
                let sum: u32 = current
                    .iter()
                    .zip(&previous)
                    .map(|(a, b)| u32::from(a.abs_diff(*b)))
                    .sum();
                (sum as f64 * 100. / PIXELS as f64).round() / 100.
            });
            frames.push(Frame {
                pts_us: pts,
                change,
            });
            previous.clear();
            previous.extend_from_slice(current);
            Ok(true)
        })?;
        if frames.is_empty() {
            return Err("no frames in range".into());
        }
        Ok(frames)
    }

    fn windows(&self, mut source: File, range: Scan, threshold: i32) -> Result<Vec<Level>> {
        let start = range.start_ms * 48;
        let meta = self.probe_and_rewind(&mut source)?;
        let audio = meta["streams"]
            .as_array()
            .and_then(|s| s.iter().find(|v| v["codec_type"] == "audio"))
            .ok_or("missing audio stream")?;
        let mut end = range.end_ms * 48;
        if meta["format"]["format_name"]
            .as_str()
            .is_some_and(|name| name.starts_with("mov,"))
            && let Some(duration) = seconds(&audio["duration"])
        {
            let origin = seconds(&meta["format"]["start_time"]).unwrap_or_default();
            let offset = seconds(&audio["start_time"]).unwrap_or(origin) - origin;
            end = end.min(((duration + offset) * 48000.).round() as u64);
            if end <= start {
                return Err("range begins past the audio stream".into());
            }
        }
        let window = range.step_ms * 48;
        let mut cmd = self.audio_scan_input(source, &meta, range.start_ms);
        cmd.args([
            "-map",
            "0:a:0",
            "-af",
            &format!("aresample=48000,atrim=start_pts={start}"),
            "-ac",
            "1",
            "-f",
            "f32le",
        ]);
        let mut bins = vec![(0., 0_f64); (end - start).div_ceil(window) as usize];
        let mut at = start;
        Decoder::packets(cmd, |pts, packet| {
            let (values, tail) = packet.as_chunks::<4>();
            if !tail.is_empty() || pts < start {
                return Err("invalid audio packet".into());
            }
            let mut skip = 0;
            if at == start || pts.abs_diff(at) > 48 {
                let overlap = at.saturating_sub(pts);
                if overlap >= values.len() as u64 {
                    return Err("audio timestamps reset within the scan".into());
                }
                skip = overlap as usize;
                at = at.max(pts.min(end));
            }
            for v in &values[skip..] {
                if at == end {
                    break;
                }
                let x = f64::from(f32::from_le_bytes(*v));
                if !x.is_finite() {
                    return Err("non-finite audio sample".into());
                }
                let (energy, peak) = &mut bins[((at - start) / window) as usize];
                *energy += x * x;
                *peak = peak.max(x.abs());
                at += 1;
            }
            Ok(at < end)
        })?;
        let mut levels = Vec::new();
        for (i, (energy, peak)) in bins.into_iter().enumerate() {
            let start_sample = start + i as u64 * window;
            if start_sample >= at {
                break;
            }
            let samples = (at - start_sample).min(window);
            let rms_db = db((energy / samples as f64).sqrt());
            levels.push(Level {
                start_sample,
                samples,
                rms_db,
                peak_db: db(peak),
                silent: rms_db < f64::from(threshold),
            });
        }
        Ok(levels)
    }

    /// Write the sampled video as a row-major PNG and return each tile's source timestamp.
    pub fn sheet(&self, source: File, range: Scan, output: File) -> Result<Value> {
        range.validate(PAGE)?;
        let mut tiles = Vec::new();
        let frames = self.frames(source, range, PAGE, |rgb| tiles.extend_from_slice(rgb))?;
        let columns = frames.len().min(4);
        let width = columns * WIDTH;
        let height = frames.len().div_ceil(columns) * HEIGHT;
        let mut encoder = self
            .tool("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-s",
                &format!("{width}x{height}"),
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-c:v",
                "png",
                "-f",
                "image2pipe",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(output)
            .stderr(Stdio::piped())
            .spawn()?;
        let mut pipe = encoder.stdin.take().unwrap();
        let errors = Decoder::errors(&mut encoder);
        tiles.resize(width * height * 3, 0);
        let write = (|| {
            for row in tiles.chunks_exact(PIXELS * columns) {
                for line in 0..HEIGHT {
                    for tile in row.as_chunks::<PIXELS>().0 {
                        pipe.write_all(&tile[line * WIDTH * 3..(line + 1) * WIDTH * 3])?;
                    }
                }
            }
            std::io::Result::Ok(())
        })();
        drop(pipe);
        let status = encoder.wait()?;
        let log = errors.join().unwrap_or_default();
        if !status.success() {
            return Err(format!("sheet encoding failed ({status}): {}", log.trim()).into());
        }
        write?;
        Ok(json!({"columns":columns,"tile":[WIDTH,HEIGHT],"frames":frames}))
    }
}
