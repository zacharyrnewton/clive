use crate::{Directory, Media, Result, project, render::Decoder};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs::File};

const PLANE: usize = 32 * 18;
type Thumbnail = [u8; PLANE * 3];
const WEIGHT: u32 = 4 * PLANE as u32;
const CUT_ERROR: u32 = 6 * WEIGHT;
const CUT_PIXEL_LIMIT: u8 = 64;
const MAX_SECONDS: u64 = 7200;
const MAX_SOURCES: usize = 8;
const TOO_LONG: &str = "keep video analysis within the first two hours";

fn distance(a: &Thumbnail, b: &Thumbnail, limit: u8) -> u32 {
    fn weighted(pixels: &Thumbnail) -> impl Iterator<Item = u8> {
        pixels.iter().chain(&pixels[..PLANE]).copied()
    }
    weighted(a)
        .zip(weighted(b))
        .map(|(a, b)| u32::from(a.abs_diff(b).min(limit)))
        .sum()
}

fn color_jump(a: &Thumbnail, b: &Thumbnail) -> bool {
    let sum = |plane: &[u8]| plane.iter().copied().map(u32::from).sum::<u32>();
    a.as_chunks::<PLANE>()
        .0
        .iter()
        .zip(b.as_chunks::<PLANE>().0)
        .any(|(a, b)| sum(a).abs_diff(sum(b)) >= 32 * PLANE as u32)
}

fn frame_limit(rate: [u64; 2]) -> Result<u64> {
    if !project::valid_rate(rate) {
        return Err("use 1..120 fps with numerator 1..1000000 and denominator 1..100000".into());
    }
    Ok((MAX_SECONDS * rate[0]).div_ceil(rate[1]))
}

fn aspect(video: &Value) -> Result<f64> {
    let size = |key: &str| {
        video[key]
            .as_u64()
            .filter(|&n| n > 0)
            .ok_or("invalid video size")
    };
    let ratio = size("width")? as f64 / size("height")? as f64;
    let turned = video["side_data_list"].as_array().is_some_and(|side| {
        side.iter().any(|v| {
            v["rotation"]
                .as_i64()
                .is_some_and(|r| r.rem_euclid(180) == 90)
        })
    });
    Ok(if turned { ratio.recip() } else { ratio })
}

struct Stream {
    file: File,
    before: project::FileStamp,
    decoder: Option<Decoder>,
    first: u64,
    start_us: [i128; 2],
    aspect: f64,
}

impl Stream {
    fn open(
        media: &Media,
        mut file: File,
        id: &str,
        rate: [u64; 2],
        offset: i64,
        from: Option<u64>,
        reference: Option<(f64, u64)>,
    ) -> Result<Self> {
        let before = project::stamp(&file)?;
        let meta = media.probe_and_rewind(&mut file)?;
        let input = Media::video_metadata(&meta, id)?;
        let video = crate::video_stream(&meta)?;
        let [n, d] = rate.map(i128::from);
        let [num, den] = input.time_base.map(i128::from);
        let [fraction, scale] = input.origin_fraction_us;
        let start = video["start_pts"].as_i64().map_or(0, |pts| {
            i128::from(pts) * num * 1_000_000 - i128::from(input.origin_us) * den
        });
        let max_us = i128::from(MAX_SECONDS + 1) * 1_000_000;
        let start = (start - i128::from(offset) * 1000 * den).clamp(-den, max_us * den);
        let base = den * scale;
        let delay = (start * scale - fraction * den).max(0);
        let first =
            (crate::nearest_tick(delay * n, base * 1_000_000 * d) as u64).max(from.unwrap_or(0));
        if reference.is_none() {
            let limit = frame_limit(rate)?;
            if first >= limit {
                return Err(TOO_LONG.into());
            }
            if from.is_some_and(|frame| frame < first) {
                return Err(format!("reference video starts at frame {first}").into());
            }
            if from.is_none()
                && input.origin_us == 0
                && !input.linear
                && !(meta["format"]["format_name"] == "ivf" && video["duration_ts"] == u32::MAX)
                && let Some(ticks) = video["duration_ts"].as_u64()
                && crate::nearest_tick(i128::from(ticks) * num * n, den * d) > i128::from(limit)
            {
                return Err(TOO_LONG.into());
            }
        }
        let (aspect, end) = reference.unwrap_or((aspect(video)?, u64::MAX));
        let matrix = input.matrix;
        let (seek, clock) = input.selection(rate, offset, first, 0);
        let filters = format!(
            "{clock},\
             scale='clip(round(256*dar/{aspect}),1,256)':'clip(round(144*{aspect}/dar),1,144)'\
             :eval=frame:flags=area+full_chroma_int{matrix}:out_color_matrix=bt709:out_range=tv,\
             format=yuv444p,pad=256:144:(ow-iw)/2:(oh-ih)/2:eval=frame,scale=32:18:flags=area"
        );
        let mut cmd = media.grid_decoder(file.try_clone()?, seek);
        cmd.args([
            "-map",
            "0:v:0",
            "-vf",
            &filters,
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "pipe:1",
        ]);
        let decoder = (first < end)
            .then(|| Decoder::start(&mut cmd))
            .transpose()?;
        Ok(Self {
            file,
            before,
            decoder,
            first,
            start_us: [delay, base],
            aspect,
        })
    }

    fn check_unchanged(&self, id: &str) -> Result<()> {
        if project::stamp(&self.file)? != self.before {
            return Err(format!("{id} changed during analysis").into());
        }
        Ok(())
    }

    fn read(&mut self, pixels: &mut Thumbnail) -> Result<bool> {
        if let Some(decoder) = &mut self.decoder
            && !decoder.next_frame(pixels)?
        {
            self.decoder = None;
        }
        Ok(self.decoder.is_some())
    }

    fn next_change(&mut self, current: &Thumbnail, hold: u64) -> Result<(u64, Thumbnail, u32)> {
        let mut next = [0; PLANE * 3];
        let mut length = 1;
        while self.read(&mut next)? {
            let delta = distance(current, &next, CUT_PIXEL_LIMIT);
            if delta > WEIGHT / 2 || length >= hold {
                return Ok((length, next, delta));
            }
            length += 1;
        }
        Ok((length, next, 0))
    }

    fn inspect_ms(&self, frame: u64, [n, d]: [u64; 2]) -> u64 {
        let [start, base] = self.start_us;
        let elapsed = i128::from(frame - self.first) * i128::from(d) * 1_000_000;
        ((start * i128::from(n) + elapsed * base) / (base * i128::from(n) * 1000)) as u64
    }
}

#[derive(Default)]
struct Difference {
    frames: u64,
    sum: u64,
    peak: u32,
    peak_frame: Option<u64>,
}

impl Difference {
    fn add(&mut self, frame: u64, error: u32) {
        self.frames += 1;
        self.sum += u64::from(error);
        if self.peak_frame.is_none() || error > self.peak {
            self.peak = error;
            self.peak_frame = Some(frame);
        }
    }

    fn report(&self, start: u64) -> Value {
        let covered = (self.frames > 0).then_some(start);
        let mean = covered.map(|_| self.sum as f64 / self.frames as f64 / f64::from(WEIGHT));
        let peak = covered.map(|_| f64::from(self.peak) / f64::from(WEIGHT));
        json!({"frames":self.frames, "start_frame":covered, "end_frame":covered.map(|s|s+self.frames),
            "mean_error":mean, "max_error":peak, "max_error_frame":self.peak_frame})
    }
}

impl Media {
    /// Measure abrupt visual changes on the requested frame grid. Higher scores
    /// indicate larger thumbnail differences, not probabilities.
    pub fn cuts(&self, dir: &Directory, file: &str, rate: [u64; 2]) -> Result<Value> {
        let limit = frame_limit(rate)?;
        let mut video = Stream::open(self, dir.read_media(file)?, file, rate, 0, None, None)?;
        let mut current = [0; PLANE * 3];
        if !video.read(&mut current)? {
            return Err("no video frames at this rate".into());
        }
        let [n, d] = rate;
        let hold = n.div_ceil(8 * d);
        let mut cuts = Vec::new();
        let mut at = video.first;
        let (mut before, mut change) = (0_u32, 0_u32);
        let mut returning = false;
        let mut previous = current;
        let (mut length, mut next, mut after) = video.next_change(&current, hold)?;
        loop {
            if at + length > limit {
                return Err(TOO_LONG.into());
            }
            let last = video.decoder.is_none();
            let (next_length, future, following) = video.next_change(&next, hold)?;
            let cut = change >= CUT_ERROR
                && (2 * change > 5 * before.max(after) || color_jump(&previous, &current));
            let jump = change.min(after);
            let insert = jump >= CUT_ERROR
                && jump > 2 * before.max(following)
                && (video.decoder.is_some() || distance(&previous, &next, CUT_PIXEL_LIMIT) < jump);
            if cut || insert || returning {
                if cuts.len() == 10_000 {
                    return Err(format!("cut limit of 10000 exceeded at frame {at}").into());
                }
                cuts.push(json!({"frame":at, "at_ms":project::round(at,1000*d,n),
                    "inspect_ms":video.inspect_ms(at,rate), "score":f64::from(change)/f64::from(WEIGHT)}));
            }
            at += length;
            if last {
                break;
            }
            returning = insert;
            (previous, current, next) = (current, next, future);
            (before, change, after) = (change, after, following);
            length = next_length;
        }
        video.check_unchanged(file)?;
        Ok(json!({"file":file,"rate":rate,"start_frame":video.first,"end_frame":at,"cuts":cuts}))
    }

    /// Compare synchronized pictures in half-open reference frame ranges.
    /// An empty range list uses the whole video. Positive offsets read later in a source.
    /// Coverage counts output grid frames, including pictures repeated by the renderer.
    pub fn compare_video(
        &self,
        dir: &Directory,
        reference: &str,
        rate: [u64; 2],
        sources: &BTreeMap<&str, (&str, i64)>,
        ranges: &[[u64; 2]],
    ) -> Result<Value> {
        let limit = frame_limit(rate)?;
        if !(1..=MAX_SOURCES).contains(&sources.len())
            || sources.iter().any(|(id, (_, offset))| {
                id.is_empty() || id.len() > 128 || offset.unsigned_abs() > MAX_SECONDS * 1000
            })
        {
            return Err(
                "use 1..8 named sources (1..128 bytes) with offsets within two hours".into(),
            );
        }
        if ranges.len() > 10_000
            || ranges
                .iter()
                .any(|&[start, end]| start >= end || end > limit)
            || ranges.windows(2).any(|pair| pair[0][1] > pair[1][0])
        {
            return Err(
                "use up to 10000 sorted, non-overlapping frame ranges within two hours".into(),
            );
        }
        let from = ranges.first().map(|r| r[0]);
        let mut video = Stream::open(
            self,
            dir.read_media(reference)?,
            reference,
            rate,
            0,
            from,
            None,
        )?;
        let end = ranges.last().map_or(limit, |r| r[1]);
        let mut inputs = BTreeMap::new();
        let mut streams = Vec::new();
        for (&id, &(file, offset)) in sources {
            let stream = Stream::open(
                self,
                dir.read_media(file)?,
                id,
                rate,
                offset,
                Some(video.first),
                Some((video.aspect, end)),
            )
            .map_err(|e| format!("{id}: {e}"))?;
            streams.push((id, stream));
            inputs.insert(id, json!({"file":file,"offset_ms":offset}));
        }

        let mut pixels = [0; PLANE * 3];
        let mut candidate = [0; PLANE * 3];
        let mut at = video.first;
        let mut rows = Vec::new();
        let whole = [[at, limit + 1]];
        let requested = if ranges.is_empty() {
            &whole[..]
        } else {
            ranges
        };
        for &[start, end] in requested {
            let mut scores = BTreeMap::new();
            let mut errors: [Difference; MAX_SOURCES] = Default::default();
            while at < end && video.read(&mut pixels)? {
                if at >= limit {
                    return Err(TOO_LONG.into());
                }
                for ((id, stream), error) in streams.iter_mut().zip(&mut errors) {
                    if at >= stream.first
                        && stream
                            .read(&mut candidate)
                            .map_err(|e| format!("{id}: {e}"))?
                        && at >= start
                    {
                        error.add(at, distance(&pixels, &candidate, 255));
                    }
                }
                at += 1;
            }
            if at <= start || (!ranges.is_empty() && at < end) {
                return Err(format!("reference has no picture at frame {at}").into());
            }
            for ((id, stream), error) in streams.iter().zip(errors) {
                scores.insert(id, error.report(start.max(stream.first)));
            }
            rows.push(json!({"start_frame":start,"end_frame":at,"scores":scores}));
        }
        video.check_unchanged(reference)?;
        for (id, stream) in streams {
            stream.check_unchanged(id)?;
        }
        Ok(json!({"reference":reference,"rate":rate,"sources":inputs,"ranges":rows}))
    }
}
