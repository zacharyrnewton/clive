pub(crate) mod scan;
pub(crate) mod verify;

use crate::{Directory, Media, Project, Result, run};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs::File};

const HZ: usize = 8000;
const METER: &str = concat!(
    "aformat=sample_fmts=dbl,astats@sample=measure_perchannel=none:measure_overall=Number_of_samples+Peak_level,",
    "adelay=64S:all=1,apad=pad_len=64,aresample=192000:osf=dbl,",
    "astats@oversampled=measure_perchannel=none:measure_overall=Peak_level"
);

pub(crate) struct AudioStats {
    pub samples: u64,
    pub sample_peak_db: f64,
    pub true_peak_db: f64,
}

fn audio_stats(log: &str) -> Result<Option<AudioStats>> {
    let Some(samples) = log.lines().rev().find_map(|l| {
        l.strip_prefix("[astats@sample ")?
            .split_once("] Number of samples: ")
            .map(|(_, n)| n.trim())
    }) else {
        return Ok(None);
    };
    let peak = |prefix: &str| {
        log.lines()
            .rev()
            .find_map(|l| {
                l.strip_prefix(prefix)?
                    .split_once("] Peak level dB: ")?
                    .1
                    .trim()
                    .parse::<f64>()
                    .ok()
            })
            .filter(|db| *db < f64::INFINITY)
            .ok_or("missing or invalid decoded peak")
    };
    let sample_peak_db = peak("[astats@sample ")?;
    Ok(Some(AudioStats {
        samples: samples.parse()?,
        sample_peak_db,
        true_peak_db: sample_peak_db.max(peak("[astats@oversampled ")?),
    }))
}

fn decoded_frames(progress: &[u8]) -> Option<u64> {
    String::from_utf8_lossy(progress)
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("frame=")?.trim().parse::<u64>().ok())
}

fn db(amplitude: f64) -> f64 {
    (200. * amplitude.max(1e-6).log10()).round() / 10.
}

fn rms(block: &[f32]) -> f64 {
    (block.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / block.len() as f64).sqrt()
}

impl Media {
    pub(crate) fn waveform(&self, source: File) -> Result<Vec<f32>> {
        Self::decode_wave(&mut self.decode(source, 0))
    }

    fn decode_wave(command: &mut std::process::Command) -> Result<Vec<f32>> {
        let raw = run(command.args([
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

    /// Search the other file for a shared half-second at the given time, or one per minute.
    /// Positive lag means later in the other file. Check uncertainty before using a match.
    pub fn align(&self, reference: File, other: File, at_ms: Option<usize>) -> Result<Value> {
        let a = self.waveform(reference)?;
        let b = self.waveform(other)?;
        Ok(json!(discover(&a, &b, at_ms)?))
    }

    /// Compare each used audio source to a complete export on the assembled output clock.
    pub fn sync(&self, project: &Project, media: &Directory, export: File) -> Result<Value> {
        let edit = project.edit();
        let expected = edit.sample_count()?;
        if expected > 7200 * 48000 {
            return Err("sync supports up to two hours of output".into());
        }
        let plan = edit.assembly()?;
        let inputs = project.originals(media, false);
        let mix = self.waveform(export)?;
        let mut tracks = serde_json::Map::new();
        let tick = |n| crate::project::round(n, 1, 6) as usize;
        let mut layers = BTreeMap::<_, Vec<_>>::new();
        if let Some(plan) = &plan {
            for layer in &plan.audio {
                layers.entry(layer.source).or_default().push(layer);
            }
        }
        for (id, source) in &edit.sources {
            let mut spans = vec![];
            if source.gain_db.is_some() {
                let mut kept = 0;
                for [from, to] in edit.audio_spans() {
                    let start = source.first_sample(edit) + from as i64;
                    let end = kept + to - from;
                    if plan.is_some() {
                        for layer in layers.get(&None).into_iter().flatten() {
                            let a = kept.max(layer.from);
                            let b = end.min(layer.from + layer.read_samples);
                            if a < b {
                                spans.push((
                                    layer.at + a - layer.from,
                                    start + (a - kept) as i64,
                                    b - a,
                                    source.pad_silence,
                                ));
                            }
                        }
                    } else {
                        spans.push((kept, start, to - from, source.pad_silence));
                    }
                    kept = end;
                }
            }
            for layer in layers.get(&Some(id.as_str())).into_iter().flatten() {
                spans.push((layer.at, layer.from as i64, layer.read_samples, false));
            }
            if spans.is_empty() {
                continue;
            }
            let audio = self.waveform(inputs.open(id)?)?;
            let mut reference = vec![0.; tick(expected)];
            for (at, start, length, pad) in spans {
                let first = start.div_euclid(6) + i64::from(start.rem_euclid(6) >= 3);
                let window = &mut reference[tick(at)..tick(at + length)];
                let last = first + window.len() as i64;
                if !pad && (first < 0 || last > audio.len() as i64 + 1) {
                    return Err(format!("audio ends early for {id}").into());
                }
                let offset = (-first).clamp(0, window.len() as i64) as usize;
                let block = &audio[first.clamp(0, audio.len() as i64) as usize
                    ..last.clamp(0, audio.len() as i64) as usize];
                for (dst, sample) in window[offset..].iter_mut().zip(block) {
                    *dst += sample;
                }
            }
            tracks.insert(id.clone(), json!(alignment(&reference, &mix, 100, 0)));
        }
        Ok(
            json!({"microphones":tracks,"expected_samples_48k":expected,"decoded_samples_8k":mix.len()}),
        )
    }

    pub(crate) fn measure_render(
        &self,
        file: File,
        expected_frames: Option<u64>,
    ) -> Result<AudioStats> {
        let mut cmd = self.decode(file, 0);
        cmd.args(["-loglevel", "info", "-nostats"]);
        if expected_frames.is_some() {
            cmd.args([
                "-progress",
                "pipe:1",
                "-map",
                "0:v:0",
                "-map",
                "0:a:0",
                "-fps_mode",
                "passthrough",
            ]);
        } else {
            cmd.arg("-vn");
        }
        let out = cmd.args(["-af", METER, "-f", "null", "-"]).output()?;
        if !out.status.success() {
            return Err("could not decode rendered output".into());
        }
        if let Some(expected) = expected_frames {
            let frames = decoded_frames(&out.stdout).ok_or("missing assembled picture")?;
            if frames != expected {
                return Err(format!("decoded {frames} video frames, expected {expected}").into());
            }
        }
        audio_stats(&String::from_utf8_lossy(&out.stderr))?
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
                &format!("ebur128=framelog=verbose,{METER}"),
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
        let frames = decoded_frames(&out.stdout);
        let audio = audio_stats(&log)?;
        Ok(json!({
            "frames":frames, "samples":audio.as_ref().map(|a| a.samples),
            "integrated_lufs":measure("I:"),"range_lu":measure("LRA:"),
            "sample_peak_db":audio.as_ref().map(|a| a.sample_peak_db),
            "true_peak_db":audio.map(|a| a.true_peak_db),"events":events
        }))
    }
}

fn correlation(a: &[f32], b: &[f32], center: bool) -> f64 {
    let (mut xy, mut xx, mut yy) = (0., 0., 0.);
    let (mut sx, mut sy) = (0., 0.);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        sx += x;
        sy += y;
        xy += x * y;
        xx += x * x;
        yy += y * y;
    }
    if center {
        let n = a.len() as f64;
        xy -= sx * sy / n;
        xx = (xx - sx * sx / n).max(0.);
        yy = (yy - sy * sy / n).max(0.);
    }
    xy / (xx * yy).sqrt().max(1e-10)
}

const WINDOW: usize = HZ / 2;
const STEP: usize = HZ / 100;

fn loud_windows(a: &[f32], first: usize, end: usize) -> impl Iterator<Item = usize> + '_ {
    (first..end).step_by(HZ * 60).filter_map(move |start| {
        let stop = (start + HZ * 60).min(end);
        let (i, level) = loudest::<WINDOW>(&a[start..stop])?;
        (level >= 1e-5).then_some(start + i * WINDOW)
    })
}

fn loudest<const N: usize>(samples: &[f32]) -> Option<(usize, f64)> {
    samples
        .as_chunks::<N>()
        .0
        .iter()
        .map(|x| rms(x))
        .enumerate()
        .max_by(|x, y| x.1.total_cmp(&y.1))
}

fn best_match(block: &[f32], b: &[f32], center: usize, radius: usize) -> (usize, f64) {
    let last = (center + radius).min(b.len() - block.len());
    (center.saturating_sub(radius)..=last)
        .map(|n| (n, correlation(block, &b[n..n + block.len()], false)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
}

fn evidence(at: usize, (offset, score): (usize, f64)) -> Value {
    let lag = offset as i64 - at as i64;
    json!({"at_ms":at*1000/HZ,"lag_ms":lag as f64*1000./HZ as f64,
           "lag_samples":lag * 6,"correlation":(score*1000.).round()/1000.})
}

fn alignment(a: &[f32], b: &[f32], radius_ms: usize, center_ms: i64) -> Vec<Value> {
    let radius = radius_ms * HZ / 1000;
    let shift = (center_ms * HZ as i64 / 1000) as isize;
    let first = (-shift).max(0) as usize;
    let end = a.len().min(b.len().saturating_add_signed(-shift));
    loud_windows(a, first, end)
        .map(|at| {
            let center = at.checked_add_signed(shift).unwrap();
            evidence(at, best_match(&a[at..at + WINDOW], b, center, radius))
        })
        .collect()
}

fn discover(a: &[f32], b: &[f32], at_ms: Option<usize>) -> Result<Vec<Value>> {
    if a.len().min(b.len()) < WINDOW {
        return Err("alignment requires half a second of audio in each file".into());
    }
    let windows = if let Some(ms) = at_ms {
        let at = ms
            .checked_mul(HZ / 1000)
            .filter(|&at| at <= a.len() - WINDOW)
            .ok_or("choose a half second within the reference")?;
        vec![at]
    } else {
        loud_windows(a, 0, a.len()).collect()
    };
    let envelope = |wave: &[f32]| {
        wave.as_chunks::<STEP>()
            .0
            .iter()
            .map(|x| rms(x).sqrt() as f32)
            .collect::<Vec<_>>()
    };
    let levels = envelope(b);
    let mut result = vec![];
    for at in windows {
        let block = &a[at..at + WINDOW];
        let mut matches: Vec<(usize, f64)> = vec![];
        for margin in [HZ, 0] {
            let first = at.saturating_sub(margin);
            let stop = (at + WINDOW + margin).min(a.len());
            if stop - first > b.len() {
                continue;
            }
            let pattern = envelope(&a[first..stop]);
            let mut peaks: Vec<_> = levels
                .windows(pattern.len())
                .enumerate()
                .map(|(i, window)| {
                    (
                        (i * STEP + at - first).min(b.len() - WINDOW),
                        correlation(&pattern, window, true),
                    )
                })
                .collect();
            for _ in 0..6 {
                let Some(&(center, _)) = peaks.iter().max_by(|a, b| a.1.total_cmp(&b.1)) else {
                    break;
                };
                peaks.retain(|(n, _)| n.abs_diff(center) > HZ / 10);
                matches.push(best_match(block, b, center, STEP * 2));
            }
        }
        matches.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
        let best = matches[0];
        let mut row = evidence(at, best);
        row["uncertain"] = json!(
            best.1 < 0.55
                || matches
                    .iter()
                    .any(|&(at, score)| best.0.abs_diff(at) >= STEP && best.1 - score < 0.08)
        );
        result.push(row);
    }
    Ok(result)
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
