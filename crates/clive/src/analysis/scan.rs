use super::db;
use crate::{Directory, Media, Result, project::stamp, render::Decoder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    process::Stdio,
};

const ROWS: usize = 8192;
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

impl Scan {
    fn validate(self, limit: usize) -> Result<()> {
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
                let largest = frames
                    .iter()
                    .enumerate()
                    .skip(1)
                    .max_by(|(_, a), (_, b)| a.change.partial_cmp(&b.change).unwrap());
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

fn cached(work: &Directory, name: &str) -> Result<Measurements> {
    let mut bytes = Vec::new();
    work.read(name)?
        .take(CACHE_BYTES + 1)
        .read_to_end(&mut bytes)?;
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
    Ok(serde_json::from_slice(data)?)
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
        let key = serde_json::to_vec(&("scan-v1", &before, track, range))?;
        let name = format!("scan-{:x}.cache", Sha256::digest(key));
        let hit = match cache {
            Some(work) => work.exists(&name)?,
            None => false,
        };
        let data = if let Some(work) = cache.filter(|_| hit) {
            cached(work, &name)?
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

    fn frames(
        &self,
        mut source: File,
        range: Scan,
        limit: usize,
        mut visit: impl FnMut(&[u8]),
    ) -> Result<Vec<Frame>> {
        let matrix = self.input_matrix(&mut source, Some("scan"))?;
        let start = range.start_ms * 1000;
        let end = range.end_ms * 1000;
        let step = range.step_ms * 1000;
        let mut filters = format!("settb=1/1000000,trim=start_pts={start}:end_pts={end}");
        if step > 0 {
            filters += &format!(
                ",select='if(isnan(prev_selected_pts),1,gt(floor((pts-{start})/{step}),floor((prev_selected_pts-{start})/{step})))'"
            );
        }
        filters += &format!(
            ",scale={WIDTH}:{HEIGHT}:force_original_aspect_ratio=decrease:flags=area{matrix},format=rgb24,pad={WIDTH}:{HEIGHT}:(ow-iw)/2:(oh-ih)/2"
        );
        let mut decoder = Decoder::with_log(
            self.decode_input(source, range.start_ms, true).args([
                "-copyts",
                "-start_at_zero",
                "-map",
                "0:v:0",
                "-vf",
                &filters,
                "-fps_mode",
                "passthrough",
                "-enc_time_base:v",
                "filter",
                "-stats_enc_pre",
                "pipe:2",
                "-stats_enc_pre_fmt",
                "{pts}",
                "-frames:v",
                &(limit + 1).to_string(),
                "-f",
                "rawvideo",
                "pipe:1",
            ]),
            16 * (limit as u64 + 1) + 8192,
        )?;
        let mut previous = vec![0; PIXELS];
        let mut current = vec![0; PIXELS];
        let mut frames = Vec::new();
        while decoder.output().read(&mut current[..1])? != 0 {
            decoder.output().read_exact(&mut current[1..])?;
            if frames.len() == limit {
                return Err(format!(
                    "more than {limit} frames, shorten the range or increase the step"
                )
                .into());
            }
            visit(&current);
            let change = (!frames.is_empty()).then(|| {
                let sum: u32 = current
                    .iter()
                    .zip(&previous)
                    .map(|(a, b)| u32::from(a.abs_diff(*b)))
                    .sum();
                (sum as f64 * 100. / PIXELS as f64).round() / 100.
            });
            frames.push(Frame { pts_us: 0, change });
            std::mem::swap(&mut current, &mut previous);
        }
        let log = decoder.finish()?;
        let mut times = log.lines();
        let mut last = None;
        for frame in &mut frames {
            let pts = times.next().ok_or("missing frame timestamp")?.parse()?;
            if !(start..end).contains(&pts) || last.is_some_and(|t| t > pts) {
                return Err("invalid frame timestamp".into());
            }
            frame.pts_us = pts;
            last = Some(pts);
        }
        if times.next().is_some() || frames.is_empty() {
            return Err("no frames in range or mismatched timestamps".into());
        }
        Ok(frames)
    }

    fn windows(&self, source: File, range: Scan, threshold: i32) -> Result<Vec<Level>> {
        let length = (range.end_ms - range.start_ms) * 48;
        let seek = range.start_ms.saturating_sub(1000);
        let skip = (range.start_ms - seek) * 48;
        let stop = skip + length;
        let mut decoder = Decoder::with_log(
            self.decode(source, seek).args([
                "-map",
                "0:a:0",
                "-af",
                &format!("aresample=48000:async=1:first_pts=0,atrim=start_sample={skip}:end_sample={stop}"),
                "-ac",
                "1",
                "-f",
                "f32le",
                "pipe:1",
            ]),
            8192,
        )?;
        let mut levels = Vec::new();
        let mut at = 0;
        let mut buffer = Vec::with_capacity(16384);
        while at < length {
            let goal = (range.step_ms * 48).min(length - at);
            let mut samples = 0;
            let mut energy = 0.;
            let mut peak = 0_f64;
            while samples < goal {
                buffer.clear();
                let bytes = ((goal - samples) * 4).min(16384);
                decoder.output().take(bytes).read_to_end(&mut buffer)?;
                let (values, tail) = buffer.as_chunks::<4>();
                if !tail.is_empty() {
                    return Err("truncated audio sample".into());
                }
                for v in values {
                    let x = f64::from(f32::from_le_bytes(*v));
                    if !x.is_finite() {
                        return Err("non-finite audio sample".into());
                    }
                    energy += x * x;
                    peak = peak.max(x.abs());
                }
                samples += values.len() as u64;
                if buffer.len() < bytes as usize {
                    break;
                }
            }
            if samples == 0 {
                break;
            }
            let rms_db = db((energy / samples as f64).sqrt());
            levels.push(Level {
                start_sample: range.start_ms * 48 + at,
                samples,
                rms_db,
                peak_db: db(peak),
                silent: rms_db < f64::from(threshold),
            });
            at += samples;
            if samples < goal {
                break;
            }
        }
        if decoder.output().read(&mut [0])? != 0 {
            return Err("audio exceeded scan range".into());
        }
        decoder.finish()?;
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
            .stderr(Stdio::null())
            .spawn()?;
        let mut pipe = encoder.stdin.take().unwrap();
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
        write?;
        if !status.success() {
            return Err("sheet encoding failed".into());
        }
        Ok(json!({"columns":columns,"tile":[WIDTH,HEIGHT],"frames":frames}))
    }
}
