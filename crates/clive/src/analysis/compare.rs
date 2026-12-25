use super::{Directory, HZ, Media, Result, correlation, db, rms, scan};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::MetadataExt,
};

const PER_MS: usize = HZ / 1000;
const MIN_WINDOW: usize = 100 * PER_MS;

impl Media {
    /// Measure sources in consecutive windows on the reference clock.
    /// Each center is a fixed offset in ms, positive for a later source.
    /// Peaks and projections are independent estimates for each source.
    pub fn compare_windows(
        &self,
        media: &Directory,
        reference: &str,
        sources: &[(&str, i64)],
        range: scan::Scan,
        radius_ms: usize,
    ) -> Result<Value> {
        range.validate(scan::ROWS)?;
        if range.step_ms < 100 || range.end_ms > 7_200_000 || radius_ms > 10 {
            return Err(
                "use windows of at least 100 ms within two hours and a 0..10 ms radius".into(),
            );
        }
        if !(1..=16).contains(&sources.len()) {
            return Err("provide 1..16 file and center_ms pairs".into());
        }
        let mut files = BTreeSet::new();
        let mut open = |name| -> Result<_> {
            let file = media.read_media(name)?;
            let meta = file.metadata()?;
            if !files.insert((meta.dev(), meta.ino())) {
                return Err("use distinct reference and source files".into());
            }
            Ok(file)
        };
        let input = open(reference)?;
        let mut inputs = BTreeMap::new();
        for &(name, center) in sources {
            if center.unsigned_abs() > 7_200_000 {
                return Err("use a center within two hours of zero".into());
            }
            if name == reference || inputs.insert(name, (open(name)?, center)).is_some() {
                return Err("use distinct reference and source paths".into());
            }
        }
        let decode = |file| -> Result<_> {
            let wave = self.waveform(file)?;
            if wave.iter().any(|s| !s.is_finite()) {
                return Err("non-finite audio sample in comparison".into());
            }
            Ok(wave)
        };
        let wave = decode(input)?;
        let start = range.start_ms as usize * PER_MS;
        let step = range.step_ms as usize * PER_MS;
        let mix = wave
            .get(start..range.end_ms as usize * PER_MS)
            .ok_or("choose a range within the reference")?;
        let mut residual: Vec<_> = mix.iter().copied().map(f64::from).collect();
        let mut windows: Vec<_> = mix
            .chunks(step)
            .enumerate()
            .map(|(i, block)| {
                let at = start + i * step;
                json!({"start_ms":at/PER_MS,"end_ms":(at+block.len())/PER_MS,
                "rms_db":db(rms(block)),"peak_db":peak_db(block),"sources":{}})
            })
            .collect();
        for (name, (file, center)) in inputs {
            let source = decode(file)?;
            for (i, (block, rest)) in mix.chunks(step).zip(residual.chunks_mut(step)).enumerate() {
                let at = start + i * step;
                windows[i]["sources"][name] =
                    measure(block, &source, at, center, radius_ms * PER_MS, rest);
            }
        }
        for (window, rest) in windows.iter_mut().zip(residual.chunks(step)) {
            let power = rest.iter().map(|x| x * x).sum::<f64>() / rest.len() as f64;
            window["residual_db"] = json!((rest.len() >= MIN_WINDOW).then(|| db(power.sqrt())));
        }
        let mut report = json!({"reference":reference, "radius_ms":radius_ms,
            "centers_ms":sources.iter().copied().collect::<BTreeMap<_,_>>()});
        report["windows"] = Value::Array(windows);
        Ok(report)
    }
}

fn peak_db(block: &[f32]) -> f64 {
    db(f64::from(block.iter().fold(0_f32, |a, x| a.max(x.abs()))))
}

fn measure(
    block: &[f32],
    source: &[f32],
    origin: usize,
    center: i64,
    radius: usize,
    residual: &mut [f64],
) -> Value {
    let slice = |n: usize| source.get(n..n + block.len());
    let Some(at) = origin.checked_add_signed(center as isize * PER_MS as isize) else {
        return Value::Null;
    };
    let Some(expected) = slice(at) else {
        return Value::Null;
    };
    let level = rms(expected);
    let mut row = json!({
        "rms_db":db(level), "peak_db":peak_db(expected), "correlation":null,
        "alternative_abs":null, "lag_ms":null, "lag_samples":null, "drift_ms":null, "gain_db":null
    });
    let reference = rms(block);
    if block.len() < MIN_WINDOW || level <= 1e-6 || reference <= 1e-6 {
        return row;
    }
    let peaks: Vec<_> = (at.saturating_sub(radius)..=at + radius)
        .filter_map(|n| {
            let samples = slice(n)?;
            let amplitude = rms(samples);
            (amplitude > 1e-6).then(|| (n, correlation(block, samples, false), amplitude))
        })
        .collect();
    let &(n, score, amplitude) = peaks
        .iter()
        .max_by(|a, b| {
            a.1.abs()
                .total_cmp(&b.1.abs())
                .then_with(|| b.0.abs_diff(at).cmp(&a.0.abs_diff(at)))
        })
        .unwrap();
    let alternative = peaks
        .iter()
        .filter(|p| p.0.abs_diff(n) >= PER_MS)
        .map(|p| p.1.abs())
        .max_by(f64::total_cmp);
    let rounded = |x: f64| (x * 1000.).round() / 1000.;
    row["correlation"] = json!(rounded(score));
    row["alternative_abs"] = json!(alternative.map(rounded));
    if score == 0. {
        return row;
    }
    let gain = score * reference / amplitude;
    for (y, &x) in residual.iter_mut().zip(&source[n..]) {
        *y -= gain * f64::from(x);
    }
    let lag = n as i64 - origin as i64;
    let lag_ms = lag as f64 / PER_MS as f64;
    row["lag_ms"] = json!(lag_ms);
    row["lag_samples"] = json!(lag * 6);
    row["drift_ms"] = json!(lag_ms - center as f64);
    row["gain_db"] = json!((200. * gain.abs().log10()).round() / 10.);
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_each_source_and_leaves_unexplained_samples_in_the_residual() {
        let mut mix = [0.; MIN_WINDOW];
        mix[100] = -0.5;
        mix[400] = 0.25;
        mix[700] = 0.125;
        let mut rest = mix.map(f64::from);
        let mut a = [0.; MIN_WINDOW + PER_MS];
        a[101] = 1.;
        let first = measure(&mix, &a, PER_MS, -1, PER_MS, &mut rest);
        assert_eq!(first["lag_samples"], -42);
        assert_eq!(first["drift_ms"], 0.125);
        assert_eq!(first["gain_db"], -6.);
        assert!(first["correlation"].as_f64().unwrap() < -0.8);

        let mut b = [0.; MIN_WINDOW];
        b[400] = 1.;
        let second = measure(&mix, &b, 0, 0, 0, &mut rest);
        assert_eq!(second["gain_db"], -12.);
        assert!(rest[..700].iter().all(|x| x.abs() < 1e-12));
        assert_eq!(rest[700], 0.125);

        let missing = measure(&mix, &b, 1, 0, 0, &mut rest);
        assert!(missing.is_null());
        b.swap(400, 200);
        let unrelated = measure(&mix, &b, 0, 0, 0, &mut rest);
        assert_eq!(unrelated["peak_db"], 0.);
        assert_eq!(unrelated["correlation"], 0.);
        assert!(unrelated["gain_db"].is_null());
        b[200] = 0.;
        let quiet = measure(&mix, &b, 0, 0, 0, &mut rest);
        assert_eq!(quiet["peak_db"], -120.);
        assert!(quiet["correlation"].is_null());
    }
}
