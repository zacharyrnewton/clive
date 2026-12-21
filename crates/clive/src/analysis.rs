use crate::{Directory, Media, Project, Result, run};
use serde_json::{Value, json};
use std::fs::File;

const HZ: usize = 8000;
const COUNT: &str = "astats=measure_perchannel=none:measure_overall=Number_of_samples";

fn samples(log: &str) -> Option<u64> {
    log.lines()
        .rev()
        .find_map(|l| l.split_once("] Number of samples: ")?.1.trim().parse().ok())
}

fn db(amplitude: f64) -> f64 {
    (200. * amplitude.max(1e-6).log10()).round() / 10.
}

fn rms(block: &[f32]) -> f64 {
    (block.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / block.len() as f64).sqrt()
}

impl Media {
    pub(crate) fn waveform(&self, source: File) -> Result<Vec<f32>> {
        let raw = run(self.decode(source, 0).args([
            "-t",
            "7201",
            "-map",
            "0:a:0",
            "-af",
            "aresample=8000:async=1:first_pts=0",
            "-ac",
            "1",
            "-f",
            "f32le",
            "pipe:1",
        ]))?;
        if raw.is_empty() {
            return Err("no audio samples".into());
        }
        if raw.len() > 7200 * HZ * 4 {
            return Err("waveform analysis supports up to two hours per file".into());
        }
        Ok(raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|x| f32::from_le_bytes(*x))
            .collect())
    }

    /// Group 20 ms RMS windows at or above the dBFS threshold across gaps up to `gap_ms`.
    pub fn levels(&self, source: File, threshold: f64, gap_ms: usize) -> Result<Value> {
        if !(-100.0..=0.0).contains(&threshold) {
            return Err("use a threshold from -100 to 0 dBFS".into());
        }
        let wave = self.waveform(source)?;
        let mut spans: Vec<[usize; 2]> = Vec::new();
        let mut levels = Vec::new();
        for (i, samples) in wave.chunks(HZ / 50).enumerate() {
            let level = db(rms(samples));
            levels.push(level);
            if level >= threshold {
                if let Some(last) = spans.last_mut()
                    && i * 20 - last[1] <= gap_ms
                {
                    last[1] = (i + 1) * 20;
                } else {
                    spans.push([i * 20, (i + 1) * 20]);
                }
            }
        }
        levels.sort_unstable_by(f64::total_cmp);
        let percentiles = [1, 10, 50, 75, 90, 99].map(|p| levels[p * levels.len() / 100]);
        let ms = wave.len() * 1000 / HZ;
        if let Some(last) = spans.last_mut() {
            last[1] = last[1].min(ms);
        }
        Ok(
            json!({"ms":ms,"rms_db":db(rms(&wave)),"p1_10_50_75_90_99_db":percentiles,"active_ms":spans}),
        )
    }

    /// Search around an estimated offset. Positive lag means the other recording is later.
    pub fn compare(
        &self,
        reference: File,
        other: File,
        radius_ms: usize,
        center_ms: i64,
    ) -> Result<Value> {
        if !(1..=2000).contains(&radius_ms) || center_ms.unsigned_abs() > 7_200_000 {
            return Err("use a 1..2000 ms radius and a center within two hours of zero".into());
        }
        let a = self.waveform(reference)?;
        let b = self.waveform(other)?;
        Ok(json!(alignment(&a, &b, radius_ms, center_ms)))
    }

    /// Compare each edited microphone to a complete export at sampled positions.
    pub fn sync(&self, project: &Project, media: &Directory, export: File) -> Result<Value> {
        let edit = project.edit();
        let expected = edit.samples(edit.frames()?);
        let mix = self.waveform(export)?;
        let mut tracks = serde_json::Map::new();
        for (id, source) in &edit.sources {
            if source.gain_db.is_none() {
                continue;
            }
            let audio = self.waveform(project.original(media, id, false)?)?;
            let start =
                edit.start_ms.checked_add_signed(source.offset_ms).unwrap() as usize * HZ / 1000;
            let mut reference = Vec::new();
            for [from, to] in edit.audio_spans(HZ as u64) {
                let first = start + from as usize;
                let mut last = start + to as usize;
                if last == audio.len() + 1 {
                    last -= 1;
                }
                reference.extend_from_slice(audio.get(first..last).ok_or("microphone ends early")?);
            }
            tracks.insert(id.clone(), json!(alignment(&reference, &mix, 100, 0)));
        }
        Ok(
            json!({"microphones":tracks,"expected_samples_48k":expected,"decoded_samples_8k":mix.len()}),
        )
    }

    pub(crate) fn audio_length(&self, file: File) -> Result<u64> {
        let out = self
            .decode(file, 0)
            .args([
                "-loglevel",
                "info",
                "-nostats",
                "-vn",
                "-af",
                COUNT,
                "-f",
                "null",
                "-",
            ])
            .output()?;
        if !out.status.success() {
            return Err("could not decode rendered audio".into());
        }
        samples(&String::from_utf8_lossy(&out.stderr))
            .ok_or_else(|| "missing rendered audio".into())
    }

    /// Decode the first picture and sound streams for duration, loudness and freeze checks.
    pub fn check(&self, source: File) -> Result<Value> {
        let out = self
            .decode(source, 0)
            .args([
                "-loglevel",
                "info",
                "-nostats",
                "-progress",
                "pipe:1",
                "-map",
                "0:v:0?",
                "-map",
                "0:a:0?",
                "-vf",
                "blackdetect=d=0.3,freezedetect=n=-55dB:d=1",
                "-af",
                &format!("ebur128=peak=true:framelog=verbose,{COUNT}"),
                "-f",
                "null",
                "-",
            ])
            .output()?;
        let log = String::from_utf8_lossy(&out.stderr);
        if !out.status.success() {
            return Err(log
                .lines()
                .rev()
                .take(6)
                .collect::<Vec<_>>()
                .join("\n")
                .into());
        }
        let events: Vec<_> = log
            .lines()
            .filter(|s| s.contains("black_start:") || s.contains("freeze_"))
            .filter_map(|s| s.split_once("] ").map(|(_, msg)| msg))
            .collect();
        let measure = |key: &str| {
            log.lines().rev().find_map(|l| {
                l.trim()
                    .strip_prefix(key)?
                    .split_whitespace()
                    .next()?
                    .parse::<f64>()
                    .ok()
            })
        };
        let frames = String::from_utf8_lossy(&out.stdout)
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("frame=")?.trim().parse::<u64>().ok());
        Ok(json!({
            "frames":frames, "samples":samples(&log),
            "integrated_lufs":measure("I:"),"range_lu":measure("LRA:"),
            "true_peak_db":measure("Peak:"),"events":events
        }))
    }
}

fn correlation(a: &[f32], b: &[f32]) -> f64 {
    let (mut xy, mut xx, mut yy) = (0., 0., 0.);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        xy += x * y;
        xx += x * x;
        yy += y * y;
    }
    xy / (xx * yy).sqrt().max(1e-10)
}

fn alignment(a: &[f32], b: &[f32], radius_ms: usize, center_ms: i64) -> Vec<Value> {
    let radius = radius_ms * HZ / 1000;
    let shift = (center_ms * HZ as i64 / 1000) as isize;
    let first = (-shift).max(0) as usize;
    let end = a.len().min(b.len().saturating_add_signed(-shift));
    let mut result = vec![];
    for start in (first..end).step_by(HZ * 60) {
        let stop = (start + HZ * 60).min(end);
        let Some((i, block)) = a[start..stop]
            .as_chunks::<{ HZ / 2 }>()
            .0
            .iter()
            .enumerate()
            .max_by(|(_, x), (_, y)| rms(*x).total_cmp(&rms(*y)))
        else {
            continue;
        };
        let at = start + i * HZ / 2;
        if rms(block) < 1e-5 {
            continue;
        }
        let center = at.checked_add_signed(shift).unwrap();
        let last = (center + radius).min(b.len() - block.len());
        let (offset, score) = (center.saturating_sub(radius)..=last)
            .map(|n| (n, correlation(block, &b[n..n + block.len()])))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        result.push(json!({"at_ms":at*1000/HZ,"lag_ms":(offset as f64-at as f64)*1000./HZ as f64,"correlation":(score*1000.).round()/1000.}));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_offset_at_both_ends_and_skips_silence() {
        let mut a = vec![0.; HZ * 62];
        let mut b = vec![0.; HZ * 67];
        assert!(alignment(&a, &b, 100, 0).is_empty());
        for i in [HZ, 61 * HZ] {
            a[i] = 1.;
            b[i + 5 * HZ + 352] = 0.7;
        }
        for (reference, other, sign) in [(&a, &b, 1), (&b, &a, -1)] {
            let results = alignment(reference, other, 100, sign * 5000);
            assert_eq!(results.len(), 2);
            for sample in results {
                assert_eq!(sample["lag_ms"], (sign * 5044) as f64);
                assert_eq!(sample["correlation"], 1.);
            }
        }
    }
}
