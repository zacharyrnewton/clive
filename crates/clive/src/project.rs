use crate::{Directory, Media, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read, Seek},
    os::unix::fs::MetadataExt,
    sync::Mutex,
};

const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
const PROJECT_VERSION: u32 = 2;
pub(crate) const DAY_SAMPLES: u64 = 86_400 * 48_000;

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    value == &T::default()
}

/// Relative gain in dB on the uncut microphone clock or a connected sound's local clock.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GainPoint {
    pub at_sample: u64,
    pub db: f64,
}

/// Peak gate after microphone gain and before compression, on the uncut program clock.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    /// Absolute sample peak in dBFS that triggers the gate.
    pub threshold_db: f64,
    /// Lookahead ramp ending at full gain on the threshold crossing.
    pub attack_ms: u64,
    /// Time at full gain after the last qualifying peak.
    pub hold_ms: u64,
    /// Time to ramp from full gain to silence.
    pub release_ms: u64,
}

/// Half-open 48 kHz source ranges for a program without picture.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioTimeline {
    #[serde(default)]
    pub start_sample: u64,
    /// Omit only when assembling named clips without a shared microphone program.
    #[serde(default)]
    pub end_sample: u64,
    #[serde(default)]
    pub omit_samples: Vec<[u64; 2]>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// Slash-separated path relative to the media directory.
    pub file: String,
    /// Shared program offset. Positive values read later in this file.
    #[serde(default, skip_serializing_if = "is_default")]
    pub offset_ms: i64,
    /// Override offset_ms for the microphone in a picture edit, including with zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_offset_ms: Option<i64>,
    /// Audio-only alternative to offset_ms, in signed 48 kHz samples.
    #[serde(default, skip_serializing_if = "is_default")]
    pub offset_samples: i64,
    /// Allow silence outside this recording in an audio-only edit.
    #[serde(default, skip_serializing_if = "is_default")]
    pub pad_silence: bool,
    /// Set to include the first audio stream in the shared microphone mix.
    #[serde(default)]
    pub gain_db: Option<f64>,
    /// Interpolate additional gain in dB between points and hold each outer value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gain_points: Vec<GainPoint>,
    /// Optional idle muting for a program microphone with `gain_db`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<Gate>,
    #[serde(default)]
    pub center_pct: Option<u32>,
    #[serde(default)]
    pub still: bool,
}

/// A picture switch on the shared source clock. With a right angle, the primary angle is on the left.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    /// Keep the assigned ID when editing a shot. Omit it to create a new shot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// A display name that can change or repeat without affecting identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub at_ms: u64,
    pub angle: String,
    #[serde(default)]
    pub right: Option<String>,
}

fn shot_number(id: &str) -> Option<u64> {
    let digits = id.strip_prefix("shot-")?;
    if !matches!(digits.as_bytes().first(), Some(b'1'..=b'9')) {
        return None;
    }
    digits.parse().ok()
}

/// Sample peak limiting after master gain. Legacy uses a linear ceiling of 0.72.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MasterLimiter {
    #[default]
    Legacy,
    Off,
    CeilingDb(f64),
}

/// A complete edit. Use an audio timeline or picture settings with shots or a storyline.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioTimeline>,
    /// Play ranges of the cut program or independent originals in this order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storyline: Option<Vec<crate::Clip>>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub size: [u32; 2],
    #[serde(default, skip_serializing_if = "is_default")]
    pub rate: [u64; 2],
    #[serde(default)]
    pub start_ms: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub end_ms: u64,
    pub sources: BTreeMap<String, Source>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shots: Vec<Shot>,
    #[serde(default)]
    pub fade_ms: u64,
    #[serde(default)]
    pub master_db: f64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub master_limiter: MasterLimiter,
    /// Reject a render if the decoded audio exceeds this dBTP threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_true_peak_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omit_ms: Vec<[u64; 2]>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    edit: Edit,
    sha256: BTreeMap<String, String>,
    #[serde(default)]
    stamps: BTreeMap<String, FileStamp>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileStamp {
    device: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

pub(crate) fn stamp(file: &File) -> io::Result<FileStamp> {
    let m = file.metadata()?;
    Ok(FileStamp {
        device: m.dev(),
        inode: m.ino(),
        bytes: m.len(),
        modified: (m.mtime(), m.mtime_nsec()),
        changed: (m.ctime(), m.ctime_nsec()),
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    version: u32,
    pub revision: u64,
    #[serde(default)]
    last_shot_id: u64,
    current: Snapshot,
    #[serde(default)]
    undo: Vec<Snapshot>,
    #[serde(default)]
    redo: Vec<Snapshot>,
    #[serde(default)]
    log: Vec<Batch>,
}

/// One revision transition with the resulting shot count and change in program length.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub before: u64,
    pub after: u64,
    pub command: String,
    pub duration_delta_ms: i64,
    pub shots: usize,
}

/// Replace the complete edit or restore a saved edit as a new revision.
#[expect(
    clippy::large_enum_variant,
    reason = "Each request carries a single change, so keep Apply(Edit) inline"
)]
pub enum Change {
    Apply(Edit),
    Undo,
    Redo,
}

/// The saved revision when an edit's precondition failed.
#[derive(Debug)]
pub struct RevisionConflict(pub u64);

impl std::fmt::Display for RevisionConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "revision conflict, review revision {}", self.0)
    }
}
impl std::error::Error for RevisionConflict {}

pub(crate) fn round(value: u64, n: u64, d: u64) -> u64 {
    (value * n + d / 2) / d
}

pub(crate) fn valid_rate([n, d]: [u64; 2]) -> bool {
    (1..=1_000_000).contains(&n) && (1..=100_000).contains(&d) && n >= d && n <= 120 * d
}

impl AudioTimeline {
    fn length(&self) -> Result<u64> {
        if self.end_sample > DAY_SAMPLES
            || self.end_sample <= self.start_sample
            || self.omit_samples.len() > 32
        {
            return Err(
                "use a positive audio range within 24 hours and at most 32 omissions".into(),
            );
        }
        let mut last = self.start_sample;
        let mut kept = 0;
        for &[from, to] in &self.omit_samples {
            if from <= last || to <= from || to >= self.end_sample {
                return Err(
                    "sample omissions must be interior and leave samples between ranges".into(),
                );
            }
            kept += from - last;
            last = to;
        }
        Ok(kept + self.end_sample - last)
    }
}

impl Source {
    fn open(&self, dir: &Directory, id: &str) -> Result<File> {
        dir.read_media(&self.file)
            .map_err(|e| format!("cannot open source {id} ({}): {e}", self.file).into())
    }

    pub(crate) fn first_sample(&self, edit: &Edit) -> i64 {
        edit.start_sample() as i64
            + self.audio_offset_ms.unwrap_or(self.offset_ms) * 48
            + self.offset_samples
    }
}

pub(crate) fn check_points(
    points: &[GainPoint],
    gain: Option<f64>,
    start: u64,
    end: u64,
    id: &str,
) -> Result<()> {
    let mut earliest = start;
    for p in points {
        let base = gain.ok_or_else(|| format!("set gain_db for {id} before adding gain points"))?;
        if !(earliest..=end).contains(&p.at_sample) {
            return Err(format!(
                "gain points for {id} must increase within {start}..={end} samples"
            )
            .into());
        }
        if !(-120.0..=36.).contains(&p.db) || p.db + base > 36. {
            return Err(format!(
                "use -120 to +36 dB per point and at most +36 dB combined for {id}"
            )
            .into());
        }
        earliest = p.at_sample + 1;
    }
    Ok(())
}

impl Edit {
    /// Parse one complete JSON edit of at most 16 MiB. Use [Self::frames] to validate timing and routing.
    pub fn from_reader(input: impl Read) -> Result<Self> {
        let mut bytes = Vec::new();
        input
            .take(MAX_JSON_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_JSON_BYTES {
            return Err("edit exceeds 16 MiB".into());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Read a proposed edit directly from the work directory.
    pub fn load(work: &Directory, name: &str) -> Result<Self> {
        Self::from_reader(work.read(name)?)
    }

    pub(crate) fn frame(&self, at: u64) -> u64 {
        round(at - self.start_ms, self.rate[0], 1000 * self.rate[1])
    }
    pub(crate) fn samples(&self, frames: u64) -> u64 {
        round(frames, 48000 * self.rate[1], self.rate[0])
    }
    pub(crate) fn start_sample(&self) -> u64 {
        self.audio
            .as_ref()
            .map_or_else(|| self.start_ms * 48, |a| a.start_sample)
    }

    pub(crate) fn uncut_samples(&self) -> u64 {
        match &self.audio {
            Some(a) => a.end_sample - a.start_sample,
            None => self.samples(self.frame(self.end_ms)),
        }
    }

    /// Count 48 kHz output samples after validation and omissions.
    pub fn sample_count(&self) -> Result<u64> {
        Ok(self.validate()?.1)
    }

    /// Validate timing and routing and count output frames. Audio-only edits have zero frames.
    pub fn frames(&self) -> Result<u64> {
        Ok(self.validate()?.0)
    }

    fn validate(&self) -> Result<(u64, u64)> {
        match self.assembly()? {
            Some(plan) => Ok((plan.frames, plan.samples)),
            None => self.base_duration(),
        }
    }

    pub(crate) fn base_duration(&self) -> Result<(u64, u64)> {
        if !(-30.0..=18.0).contains(&self.master_db) {
            return Err("master gain must be -30 to 18 dB".into());
        }
        if let MasterLimiter::CeilingDb(db) = self.master_limiter
            && !(-24.0..=0.0).contains(&db)
        {
            return Err("master limiter ceiling must be -24 to 0 dBFS".into());
        }
        if self
            .max_true_peak_db
            .is_some_and(|db| !(-120.0..=0.0).contains(&db))
        {
            return Err("max_true_peak_db must be -120 to 0 dBTP".into());
        }
        let (frames, samples) = if let Some(audio) = &self.audio {
            if self.size != [0, 0]
                || self.rate != [0, 0]
                || self.start_ms != 0
                || self.end_ms != 0
                || !self.shots.is_empty()
                || !self.omit_ms.is_empty()
            {
                return Err("do not mix audio and picture timelines".into());
            }
            if self.storyline.is_some()
                && audio.start_sample == 0
                && audio.end_sample == 0
                && audio.omit_samples.is_empty()
            {
                (0, 0)
            } else {
                (0, audio.length()?)
            }
        } else {
            let frames = self.picture_frames()?;
            (frames, self.samples(frames))
        };
        if self.storyline.is_none() && self.fade_ms > samples / 96 {
            return Err("fades overlap after cuts".into());
        }
        if self.sources.is_empty() {
            return Err("include at least one source".into());
        }
        if samples > 0 && !self.sources.values().any(|s| s.gain_db.is_some()) {
            return Err("enable at least one microphone with gain_db for the program".into());
        }
        let mut points = 0;
        let end = self.start_sample() + self.uncut_samples();
        for (id, s) in &self.sources {
            Directory::check_media_path(&s.file).map_err(|e| format!("source {id}: {e}"))?;
            if id.is_empty()
                || s.center_pct.is_some_and(|x| !(25..=75).contains(&x))
                || s.gain_db.is_some_and(|v| !(-60.0..=36.0).contains(&v))
                || s.offset_ms.unsigned_abs() > DAY_SAMPLES / 48
                || s.offset_samples.unsigned_abs() > DAY_SAMPLES
                || (s.still && (s.gain_db.is_some() || s.offset_ms != 0))
            {
                return Err(format!("invalid source settings for {id}").into());
            }
            if let Some(offset) = s.audio_offset_ms
                && (self.audio.is_some()
                    || s.gain_db.is_none()
                    || offset.unsigned_abs() > DAY_SAMPLES / 48)
            {
                return Err(format!("audio_offset_ms requires a picture timeline, gain_db and an offset within 24 hours for {id}").into());
            }
            if s.offset_samples != 0 && s.offset_ms != 0 {
                return Err(format!("choose one of offset_ms or offset_samples for {id}").into());
            }
            if self.audio.is_none() && (s.offset_samples != 0 || s.pad_silence) {
                return Err(format!(
                    "offset_samples and pad_silence require an audio timeline for {id}"
                )
                .into());
            }
            if self.audio.is_some() && (s.still || s.center_pct.is_some()) {
                return Err(format!("remove picture settings from audio source {id}").into());
            }
            if samples == 0 && s.gain_db.is_some() {
                return Err(format!(
                    "set gain_db on clips instead of source {id} without a program"
                )
                .into());
            }
            if !s.pad_silence && s.first_sample(self) < 0 {
                return Err(format!("{id} starts before its recording, adjust the offset or enable pad_silence in an audio edit").into());
            }
            if let Some(gate) = &s.gate {
                if s.gain_db.is_none() {
                    return Err(format!("set gain_db for {id} before adding a gate").into());
                }
                if !(-100.0..=0.0).contains(&gate.threshold_db)
                    || !(1..=1000).contains(&gate.attack_ms)
                    || gate.hold_ms > 10000
                    || !(1..=10000).contains(&gate.release_ms)
                {
                    return Err(format!("gate for {id} requires threshold_db -100..0, attack_ms 1..1000, hold_ms 0..10000 and release_ms 1..10000").into());
                }
            }
            points += s.gain_points.len();
            if points > 512 {
                return Err("use at most 512 gain points across all microphones".into());
            }
            check_points(&s.gain_points, s.gain_db, self.start_sample(), end, id)?;
        }
        Ok((frames, samples))
    }

    fn picture_frames(&self) -> Result<u64> {
        let [w, h] = self.size;
        if !valid_rate(self.rate)
            || !(64..=4096).contains(&w)
            || w % 4 != 0
            || !(64..=2160).contains(&h)
            || h % 2 != 0
        {
            return Err("use 1..120 fps, width divisible by four and even height".into());
        }
        if self.storyline.is_some()
            && self.shots.is_empty()
            && self.start_ms == 0
            && self.end_ms == 0
            && self.omit_ms.is_empty()
        {
            return Ok(0);
        }
        if self.end_ms <= self.start_ms
            || self.end_ms > 86_400_000
            || (self.storyline.is_none() && self.fade_ms > (self.end_ms - self.start_ms) / 2)
        {
            return Err("invalid source range or fade".into());
        }
        let frames = self.frame(self.end_ms);
        if self.shots.first().map(|s| s.at_ms) != Some(self.start_ms) {
            return Err("first shot must start at start_ms".into());
        }
        let mut ids = BTreeSet::new();
        let mut next = 0;
        for shot in &self.shots {
            if let Some(id) = &shot.id {
                if shot_number(id).is_none() {
                    return Err("use label for names, keep IDs from show PROJECT --edit and omit id for new shots".into());
                }
                if !ids.insert(id) {
                    return Err(format!("duplicate shot ID {id}, omit id on the copy").into());
                }
            }
            if !self.sources.contains_key(&shot.angle)
                || shot
                    .right
                    .as_ref()
                    .is_some_and(|id| id == &shot.angle || !self.sources.contains_key(id))
            {
                return Err(format!("invalid shot angle at {}", shot.at_ms).into());
            }
            for id in std::iter::once(&shot.angle).chain(&shot.right) {
                if self.sources[id].offset_ms < -(self.start_ms as i64) {
                    return Err(format!("picture for {id} starts before its recording").into());
                }
            }
            if !(self.start_ms..self.end_ms).contains(&shot.at_ms)
                || !(next..frames).contains(&self.frame(shot.at_ms))
            {
                return Err(format!(
                    "shot at {} ms outside range or collapsed onto another frame",
                    shot.at_ms
                )
                .into());
            }
            next = self.frame(shot.at_ms) + 1;
        }
        let mut last = 0;
        let mut kept = frames;
        for &[from, to] in &self.omit_ms {
            if self.omit_ms.len() > 32 || from <= self.start_ms || to >= self.end_ms || from >= to {
                return Err("use up to 32 interior omissions".into());
            }
            let (a, b) = (self.frame(from), self.frame(to));
            if a <= last || a >= b || b >= frames {
                return Err("omissions must leave at least one frame between ranges".into());
            }
            if self
                .shots
                .iter()
                .any(|s| (a..b).contains(&self.frame(s.at_ms)))
            {
                return Err("move shots out of omitted ranges".into());
            }
            kept -= b - a;
            last = b;
        }
        Ok(kept)
    }

    pub(crate) fn spans(&self) -> Vec<[u64; 2]> {
        let mut start = 0;
        let mut spans = vec![];
        for &[from, to] in &self.omit_ms {
            spans.push([start, self.frame(from)]);
            start = self.frame(to);
        }
        spans.push([start, self.frame(self.end_ms)]);
        spans
    }

    pub(crate) fn audio_spans(&self) -> Vec<[u64; 2]> {
        if let Some(audio) = &self.audio {
            let mut start = 0;
            let mut spans = Vec::new();
            let at = |sample| sample - audio.start_sample;
            for &[from, to] in &audio.omit_samples {
                spans.push([start, at(from)]);
                start = at(to);
            }
            spans.push([start, at(audio.end_sample)]);
            return spans;
        }
        let mut timeline = 0;
        self.spans()
            .into_iter()
            .map(|[from, to]| {
                let before = self.samples(timeline);
                timeline += to - from;
                let length = self.samples(timeline) - before;
                let end = (self.samples(from) + length).min(self.samples(to));
                [end - length, end]
            })
            .collect()
    }
}

fn fingerprint(file: &mut File) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(file, &mut hash)?;
    file.rewind()?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn check_picture(stream: &Value, id: &str) -> Result<()> {
    if matches!(
        stream["color_transfer"].as_str(),
        Some("arib-std-b67" | "smpte2084")
    ) || stream["color_primaries"] == "bt2020"
    {
        return Err(format!("use SDR video for {id}, HDR and wide gamut need conversion").into());
    }
    if let Some(sar) = stream["sample_aspect_ratio"].as_str()
        && !matches!(sar, "1:1" | "0:1" | "N/A")
    {
        return Err(format!("use square pixels for {id}, found {sar}").into());
    }
    Ok(())
}

impl Snapshot {
    fn new(edit: Edit) -> Self {
        Self {
            edit,
            sha256: BTreeMap::new(),
            stamps: BTreeMap::new(),
        }
    }

    fn cached(&self, id: &str, stamp: &FileStamp) -> Option<&String> {
        self.stamps.get(id).filter(|s| *s == stamp)?;
        self.sha256.get(id)
    }

    fn check_fingerprints(&self) -> Result<()> {
        if self.edit.sources.keys().ne(self.sha256.keys()) {
            return Err("missing or unexpected source fingerprints".into());
        }
        Ok(())
    }

    fn inspect(&mut self, media: &Media, dir: &Directory, previous: &Snapshot) -> Result<()> {
        self.edit.frames()?;
        let plan = self.edit.assembly()?;
        let codecs = media.decodable()?;
        let length = self.edit.uncut_samples() as f64 / 48000.;
        let previous_files: BTreeMap<_, _> = previous
            .edit
            .sources
            .iter()
            .map(|(key, source)| (&source.file, key))
            .collect();
        let angles: BTreeSet<_> = self
            .edit
            .shots
            .iter()
            .flat_map(|shot| std::iter::once(&shot.angle).chain(&shot.right))
            .collect();
        for (id, s) in &self.edit.sources {
            let mut file = s.open(dir, id)?;
            let identity = stamp(&file)?;
            let prior = previous_files.get(&s.file).copied();
            let hash = match prior.and_then(|k| previous.cached(k, &identity)) {
                Some(saved) => saved.clone(),
                None => fingerprint(&mut file)?,
            };
            let expected = self
                .sha256
                .get(id)
                .or_else(|| prior.and_then(|k| previous.sha256.get(k)));
            if expected.is_some_and(|v| v != &hash) || stamp(&file)? != identity {
                return Err(format!("media changed for {id}, restore the original").into());
            }
            self.stamps.insert(id.clone(), identity);
            self.sha256.insert(id.clone(), hash);
            let coverage = |kind| {
                plan.as_ref()
                    .and_then(|p| p.coverage.get(&(id.as_str(), kind)))
            };
            let streams_needed = [
                ("audio", s.gain_db.is_some(), coverage("audio")),
                ("video", angles.contains(id), coverage("video")),
            ];
            if !streams_needed
                .iter()
                .any(|(_, used, range)| *used || range.is_some())
            {
                continue;
            }
            let meta = media.probe(file)?;
            let streams = meta["streams"].as_array().ok_or("no streams")?;
            let seconds = |v: &Value| v.as_str()?.parse::<f64>().ok();
            let origin = seconds(&meta["format"]["start_time"]).unwrap_or_default();
            for (kind, used, range) in streams_needed {
                if !used && range.is_none() {
                    continue;
                }
                let stream = streams
                    .iter()
                    .find(|v| v["codec_type"] == kind)
                    .ok_or_else(|| format!("missing {kind} for {id}"))?;
                let codec = stream["codec_name"].as_str().unwrap_or("unknown");
                if !codecs.contains(codec) {
                    return Err(format!("no {kind} decoder for {codec} in source {id}").into());
                }
                if kind == "video" {
                    check_picture(stream, id)?;
                }
                if s.still {
                    if !matches!(
                        meta["format"]["format_name"].as_str(),
                        Some("png_pipe" | "jpeg_pipe")
                    ) {
                        return Err("still must be a PNG or JPEG".into());
                    }
                } else {
                    let stream_start = seconds(&stream["start_time"]).unwrap_or(origin) - origin;
                    let duration = seconds(&stream["duration"])
                        .map(|d| d + stream_start)
                        .or_else(|| seconds(&meta["format"]["duration"]))
                        .ok_or("unknown duration")?;
                    let program = used.then(|| {
                        let start = if kind == "video" {
                            (self.edit.start_ms as i64 + s.offset_ms) as f64 / 1000.
                        } else {
                            s.first_sample(&self.edit) as f64 / 48000.
                        };
                        let end = if self.edit.audio.is_some() {
                            start + length
                        } else {
                            start
                                + length.max((self.edit.end_ms - self.edit.start_ms) as f64 / 1000.)
                        };
                        (start, end, s.pad_silence)
                    });
                    let direct = range.map(|&[a, b]| {
                        let unit = if kind == "video" {
                            self.edit.rate[1] as f64 / self.edit.rate[0] as f64
                        } else {
                            1. / 48000.
                        };
                        (a as f64 * unit, b as f64 * unit, false)
                    });
                    for (start, end, pad) in program.into_iter().chain(direct) {
                        if !pad && stream_start > start + 0.000001 {
                            return Err(format!(
                                "{kind} for {id} begins at {stream_start}s after {start}s"
                            )
                            .into());
                        }
                        if stream_start.max(0.) >= end || duration <= start {
                            return Err(format!("{kind} for {id} does not overlap the edit").into());
                        }
                        if !pad && duration + 0.000001 < end {
                            return Err(format!(
                                "{kind} for {id} ends at {duration}s before {end}s"
                            )
                            .into());
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl Project {
    fn check_name(name: &str) -> Result<()> {
        if !name.ends_with(".clive") {
            return Err("use a .clive project filename".into());
        }
        Ok(())
    }

    fn prepare_shots(&mut self) -> Result<()> {
        let mut legacy_ids = BTreeMap::new();
        for snapshot in std::iter::once(&mut self.current)
            .chain(&mut self.undo)
            .chain(&mut self.redo)
        {
            let mut ids = BTreeSet::new();
            for shot in &mut snapshot.edit.shots {
                let id = shot.id.as_mut().ok_or("missing saved shot ID")?;
                if self.version == 1 {
                    if id.is_empty() || shot.label.is_some() {
                        return Err("invalid legacy shot".into());
                    }
                    let next = legacy_ids.len() as u64 + 1;
                    let number = legacy_ids.entry(id.clone()).or_insert(next);
                    shot.label = Some(std::mem::replace(id, format!("shot-{number}")));
                }
                let number = shot_number(id).ok_or("invalid saved shot ID")?;
                if !ids.insert(number) || (self.version != 1 && number > self.last_shot_id) {
                    return Err("inconsistent saved shot IDs".into());
                }
            }
        }
        if self.version == 1 {
            self.last_shot_id = legacy_ids.len() as u64;
            self.version = PROJECT_VERSION;
        }
        Ok(())
    }

    fn assign_shot_ids(&mut self, edit: &mut Edit) -> Result<()> {
        let current: BTreeSet<_> = self
            .current
            .edit
            .shots
            .iter()
            .filter_map(|s| s.id.as_ref())
            .collect();
        for shot in &mut edit.shots {
            if self.revision == 0 || shot.id.is_none() {
                self.last_shot_id = self.last_shot_id.checked_add(1).ok_or("shot ID limit")?;
                shot.id = Some(format!("shot-{}", self.last_shot_id));
            } else if let Some(id) = &shot.id
                && !current.contains(id)
            {
                return Err(format!("unknown shot ID {id}, omit id for a new shot").into());
            }
        }
        Ok(())
    }

    fn read(work: &Directory, name: &str) -> Result<(Self, bool)> {
        Self::check_name(name)?;
        let file = work.read(name)?;
        if file.metadata()?.len() > MAX_JSON_BYTES as u64 {
            return Err("project exceeds 16 MiB".into());
        }
        let mut project: Self = serde_json::from_reader(io::BufReader::new(file))?;
        let legacy = project.version == 1;
        if !matches!(project.version, 1 | PROJECT_VERSION) || project.revision == 0 {
            return Err("unsupported project version or revision".into());
        }
        project.prepare_shots()?;
        project.edit().frames()?;
        project.current.check_fingerprints()?;
        Ok((project, legacy))
    }

    /// Validate the current edit and fingerprint keys without opening media.
    /// Convert legacy shot names in memory without writing to disk.
    pub fn load(work: &Directory, name: &str) -> Result<Self> {
        Ok(Self::read(work, name)?.0)
    }

    /// Return true if the format was upgraded, or false if already current.
    /// Preserve revision and history. A stale expected revision returns [RevisionConflict].
    pub fn upgrade(work: &Directory, name: &str, expected: u64) -> Result<bool> {
        let _lock = work.lock()?;
        let (project, legacy) = Self::read(work, name)?;
        if project.revision != expected {
            return Err(RevisionConflict(project.revision).into());
        }
        if legacy {
            project.save(work, name, true, false)?;
        }
        Ok(legacy)
    }

    fn save(&self, work: &Directory, name: &str, replace: bool, dry: bool) -> Result<()> {
        let data = serde_json::to_vec_pretty(self)?;
        if data.len() > MAX_JSON_BYTES {
            return Err("history exceeds 16 MiB, start a new project from the current edit".into());
        }
        if !dry {
            work.publish(name, replace, |mut file| {
                use io::Write;
                file.write_all(&data)?;
                Ok(())
            })?;
        }
        Ok(())
    }

    pub fn edit(&self) -> &Edit {
        &self.current.edit
    }

    /// Saved changes in commit order, including undo and redo. Portable copies may omit history.
    pub fn log(&self) -> &[Batch] {
        &self.log
    }

    pub(crate) fn render_id(&self) -> Result<String> {
        let mut hash = Sha256::new();
        hash.update(b"picture-timing-v3");
        serde_json::to_writer(
            &mut hash,
            &(self.revision, self.edit(), &self.current.sha256),
        )?;
        Ok(format!("{:x}", hash.finalize()))
    }

    pub(crate) fn originals<'a>(&'a self, dir: &'a Directory, preview: bool) -> Originals<'a> {
        Originals {
            project: self,
            dir,
            microphones: self
                .edit()
                .sources
                .iter()
                .filter_map(|(id, source)| source.gain_db.map(|_| id.as_str()))
                .collect(),
            audio_clocks: BTreeMap::new(),
            verified: Mutex::new(if preview {
                self.current.stamps.clone()
            } else {
                BTreeMap::new()
            }),
        }
    }
}

pub(crate) struct Originals<'a> {
    project: &'a Project,
    dir: &'a Directory,
    pub(crate) microphones: Vec<&'a str>,
    pub(crate) audio_clocks: BTreeMap<&'a str, crate::AudioClock>,
    verified: Mutex<BTreeMap<String, FileStamp>>,
}

impl Originals<'_> {
    pub(crate) fn edit(&self) -> &Edit {
        self.project.edit()
    }

    pub(crate) fn open(&self, id: &str) -> Result<File> {
        let mut verified = self.verified.lock().map_err(|_| "source check failed")?;
        let mut file = self.edit().sources[id].open(self.dir, id)?;
        let identity = stamp(&file)?;
        if verified.get(id) != Some(&identity) {
            if self.project.current.sha256.get(id) != Some(&fingerprint(&mut file)?)
                || stamp(&file)? != identity
            {
                return Err(format!("restore original media for {id}").into());
            }
            verified.insert(id.to_owned(), identity);
        }
        Ok(file)
    }
}

impl Media {
    /// Validate a complete batch against the locked revision. Zero creates a project.
    /// A dry run returns the proposed changes without publishing a new revision.
    pub fn change(
        &self,
        src: &Directory,
        work: &Directory,
        name: &str,
        expected: u64,
        mut change: Change,
        dry: bool,
    ) -> Result<Value> {
        let lock = work.lock()?;
        let mut project = if expected == 0 && !work.exists(name)? {
            Project::check_name(name)?;
            let Change::Apply(edit) = &change else {
                return Err("start with apply".into());
            };
            Project {
                version: PROJECT_VERSION,
                revision: 0,
                last_shot_id: 0,
                current: Snapshot::new(edit.clone()),
                undo: vec![],
                redo: vec![],
                log: vec![],
            }
        } else {
            Project::load(work, name)?
        };
        if project.revision != expected {
            return Err(RevisionConflict(project.revision).into());
        }
        if let Change::Apply(edit) = &mut change {
            edit.frames()?;
            project.assign_shot_ids(edit)?;
        }
        let before = project.current;
        let restoring = matches!(change, Change::Undo | Change::Redo);
        let (command, mut after) = match change {
            Change::Apply(edit) => {
                project.redo.clear();
                if expected != 0 {
                    project.undo.push(before.clone());
                }
                ("apply", Snapshot::new(edit))
            }
            Change::Undo => {
                project.redo.push(before.clone());
                ("undo", project.undo.pop().ok_or("nothing to undo")?)
            }
            Change::Redo => {
                project.undo.push(before.clone());
                ("redo", project.redo.pop().ok_or("nothing to redo")?)
            }
        };
        if restoring {
            after.check_fingerprints()?;
        }
        after.inspect(self, src, &before)?;
        let old = &before.edit;
        let new = &after.edit;
        let diff = |a: &[Shot], b: &[Shot]| {
            let previous: BTreeMap<_, _> = b.iter().map(|s| (&s.id, s)).collect();
            a.iter()
                .filter(|s| previous.get(&s.id) != Some(s))
                .cloned()
                .collect::<Vec<_>>()
        };
        let duration = |e: &Edit| -> Result<i64> {
            Ok(if e.audio.is_some() {
                round(e.sample_count()?, 1, 48)
            } else {
                round(e.frames()?, 1000 * e.rate[1], e.rate[0])
            } as i64)
        };
        let old_duration = if expected == 0 { 0 } else { duration(old)? };
        let old_shots: &[Shot] = if expected == 0 { &[] } else { &old.shots };
        project.revision = expected.checked_add(1).ok_or("revision limit")?;
        let delta = duration(new)? - old_duration;
        let mut report = json!({
            "revision":project.revision,"dry_run":dry,"frames":new.frames()?,"samples":new.sample_count()?,
            "duration_delta_ms":delta,"removed":diff(old_shots,&new.shots),
            "added":diff(&new.shots,old_shots),
            "sources":new.sources,"fade_ms":new.fade_ms,"master_db":new.master_db,
            "master_limiter":new.master_limiter,"max_true_peak_db":new.max_true_peak_db
        });
        if let Some(audio) = &new.audio {
            report["audio"] = json!(audio);
        } else {
            report["omit_ms"] = json!(new.omit_ms);
            report["range_ms"] = json!([new.start_ms, new.end_ms]);
            report["size"] = json!(new.size);
            report["rate"] = json!(new.rate);
        }
        if new.storyline.is_some() || (expected != 0 && old.storyline.is_some()) {
            report["storyline"] = json!(new.storyline);
            report["layout"] = json!(new.layout()?);
            if expected != 0 {
                report["previous_layout"] = json!(old.layout()?);
            }
        }
        project.log.push(Batch {
            before: expected,
            after: project.revision,
            command: command.into(),
            duration_delta_ms: delta,
            shots: new.shots.len(),
        });
        project.current = after;
        project.save(work, name, expected != 0, dry)?;
        drop(lock);
        Ok(report)
    }
}
