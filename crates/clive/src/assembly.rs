use crate::{Edit, GainPoint, Result, project::DAY_SAMPLES};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// A range of the cut program, a named original or a card. Units are output frames
/// for picture edits and 48 kHz samples for audio edits.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub range: [u64; 2],
    /// Enable the named original's own audio. Program clips retain their microphone mix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f64>,
    /// Overlap with the previous clip. Switch picture at the start of the overlap.
    #[serde(default)]
    pub crossfade: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub b_roll: Vec<Cutaway>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sounds: Vec<Sound>,
}

/// Replace picture with a named original or card at a clip-local frame.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Cutaway {
    pub source: String,
    pub at_frame: u64,
    pub frames: [u64; 2],
}

/// Sound anchored to the clip start. Source range and local envelope use 48 kHz samples.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Sound {
    pub source: String,
    pub at_sample: u64,
    pub samples: [u64; 2],
    pub gain_db: f64,
    #[serde(default)]
    pub fade_in_samples: u64,
    #[serde(default)]
    pub fade_out_samples: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gain_points: Vec<GainPoint>,
}

pub(crate) struct Picture<'a> {
    pub source: Option<&'a str>,
    pub at: u64,
    pub from: u64,
    pub length: u64,
}

pub(crate) struct Layer<'a> {
    pub source: Option<&'a str>,
    pub at: u64,
    pub from: u64,
    pub length: u64,
    pub read_samples: u64,
    pub fade_in: u64,
    pub fade_out: u64,
    pub gain_db: f64,
    pub points: &'a [GainPoint],
}

#[derive(Default)]
pub(crate) struct Assembly<'a> {
    pub frames: u64,
    pub samples: u64,
    pub picture: Vec<Picture<'a>>,
    pub audio: Vec<Layer<'a>>,
    ranges: Vec<[u64; 2]>,
    pub coverage: BTreeMap<(&'a str, &'static str), [u64; 2]>,
}

impl<'a> Assembly<'a> {
    fn require(&mut self, id: &'a str, kind: &'static str, [from, end]: [u64; 2]) {
        let range = self.coverage.entry((id, kind)).or_insert([from, end]);
        range[0] = range[0].min(from);
        range[1] = range[1].max(end);
    }

    fn place(&mut self, source: Option<&'a str>, at: u64, from: u64, length: u64) {
        if length > 0 {
            self.picture.push(Picture {
                source,
                at,
                from,
                length,
            });
        }
    }
}

fn length([from, end]: [u64; 2], limit: u64) -> Result<u64> {
    if from >= end || end > limit {
        return Err(format!("use a positive range within 0..{limit}, got {from}..{end}").into());
    }
    Ok(end - from)
}

impl Edit {
    /// Resolve each clip's `id`, half-open output `range` in timeline units and
    /// corresponding 48 kHz `samples` range. Ranges include crossfade overlaps.
    /// Return an empty list without a storyline.
    pub fn layout(&self) -> Result<Vec<Value>> {
        let Some(plan) = self.assembly()? else {
            return Ok(Vec::new());
        };
        Ok(self
            .storyline
            .iter()
            .flatten()
            .zip(plan.ranges)
            .map(|(clip, range)| {
                let samples = if self.audio.is_some() {
                    range
                } else {
                    range.map(|frame| self.samples(frame))
                };
                json!({"id":clip.id,"range":range,"samples":samples})
            })
            .collect())
    }

    pub(crate) fn assembly(&self) -> Result<Option<Assembly<'_>>> {
        let Some(clips) = &self.storyline else {
            return Ok(None);
        };
        let (frames, samples) = self.base_duration()?;
        let video = self.audio.is_none();
        let clock = |at| if video { self.samples(at) } else { at };
        let program = if video { frames } else { samples };
        let limit = if video {
            DAY_SAMPLES * self.rate[0] / (48000 * self.rate[1])
        } else {
            DAY_SAMPLES
        };
        let source = |id: &str| {
            self.sources
                .get(id)
                .ok_or_else(|| format!("unknown source {id}"))
        };
        let mut plan = Assembly::default();
        let mut ids = BTreeSet::new();
        let mut cursor = 0;
        for (i, clip) in clips.iter().enumerate() {
            let id = &clip.id;
            if id.trim().is_empty() || !ids.insert(id) {
                return Err("use unique nonempty clip IDs".into());
            }
            let raw = clip.source.as_deref();
            let len = length(clip.range, if raw.is_none() { program } else { limit })?;
            let overlap = clips.get(i + 1).map_or(0, |c| c.crossfade);
            if (i == 0 && clip.crossfade != 0) || overlap >= len || clip.crossfade > len - overlap {
                return Err(format!("invalid crossfade at clip {id}").into());
            }
            let end = cursor + len;
            if end > limit {
                return Err("storyline exceeds 24 hours".into());
            }
            let next = end - overlap;
            let start = clock(cursor);
            let stop = clock(end);
            let from = clip.range[0];
            plan.ranges.push([cursor, end]);
            if let Some(key) = raw.filter(|key| self.cards.contains_key(*key)) {
                if from != 0 || clip.gain_db.is_some() {
                    return Err(format!("card {key} starts at frame zero and has no sound").into());
                }
            } else if let Some(key) = raw {
                let s = source(key)?;
                if video {
                    plan.require(key, "video", clip.range);
                }
                if clip.gain_db.is_some() {
                    if s.still {
                        return Err(format!("still {key} has no sound").into());
                    }
                    plan.require(key, "audio", clip.range.map(clock));
                } else if !video {
                    return Err(format!("enable audio for clip {id} with gain_db").into());
                }
            } else if clip.gain_db.is_some() {
                return Err(format!("use microphone gains for program clip {id}").into());
            }
            if raw.is_none() || clip.gain_db.is_some() {
                let gain_db = clip.gain_db.unwrap_or(0.);
                if !(-60.0..=36.0).contains(&gain_db) {
                    return Err(format!("invalid gain for clip {id}").into());
                }
                let duration = stop - start;
                let incoming = clock(cursor + clip.crossfade) - start;
                let outgoing = stop - clock(next);
                let ramp = 240.min(duration / 2).min(duration - incoming - outgoing);
                plan.audio.push(Layer {
                    source: raw,
                    at: start,
                    from: clock(from),
                    read_samples: duration.min(clock(clip.range[1]) - clock(from)),
                    length: duration,
                    fade_in: if incoming == 0 && i > 0 {
                        ramp
                    } else {
                        incoming
                    },
                    fade_out: if outgoing == 0 && i + 1 < clips.len() {
                        ramp
                    } else {
                        outgoing
                    },
                    gain_db,
                    points: &[],
                });
            }
            let mut pos = 0;
            for b in &clip.b_roll {
                let n = length(b.frames, limit)?;
                if !video
                    || b.at_frame < pos
                    || b.at_frame > next - cursor
                    || n > next - cursor - b.at_frame
                {
                    return Err(format!(
                        "order B-roll within the visible frames of clip {id} without overlap"
                    )
                    .into());
                }
                if self.cards.contains_key(&b.source) {
                    if b.frames[0] != 0 {
                        return Err("card ranges start at frame zero".into());
                    }
                } else {
                    source(&b.source)?;
                    plan.require(&b.source, "video", b.frames);
                }
                plan.place(raw, cursor + pos, from + pos, b.at_frame - pos);
                plan.place(Some(&b.source), cursor + b.at_frame, b.frames[0], n);
                pos = b.at_frame + n;
            }
            if video {
                plan.place(raw, cursor + pos, from + pos, next - cursor - pos);
            }
            for s in &clip.sounds {
                let n = length(s.samples, DAY_SAMPLES)?;
                if source(&s.source)?.still
                    || s.at_sample >= clock(next) - start
                    || s.fade_in_samples > n
                    || s.fade_out_samples > n - s.fade_in_samples
                    || !(-60.0..=36.0).contains(&s.gain_db)
                {
                    return Err(
                        format!("check sound source, anchor, gain and fades on clip {id}").into(),
                    );
                }
                if s.gain_points.len() > 512 {
                    return Err(format!(
                        "use at most 512 gain points per connected sound on clip {id}"
                    )
                    .into());
                }
                crate::project::check_points(&s.gain_points, Some(s.gain_db), 0, n, id)?;
                plan.require(&s.source, "audio", s.samples);
                plan.audio.push(Layer {
                    source: Some(&s.source),
                    at: start + s.at_sample,
                    from: s.samples[0],
                    length: n,
                    read_samples: n,
                    fade_in: s.fade_in_samples,
                    fade_out: s.fade_out_samples,
                    gain_db: s.gain_db,
                    points: &s.gain_points,
                });
            }
            cursor = next;
        }
        plan.frames = if video { cursor } else { 0 };
        plan.samples = clock(cursor);
        let cards_only = !clips.is_empty()
            && clips.iter().all(|clip| {
                clip.source
                    .as_ref()
                    .is_some_and(|key| self.cards.contains_key(key))
                    && clip
                        .b_roll
                        .iter()
                        .all(|b| self.cards.contains_key(&b.source))
            });
        if plan.audio.is_empty() && !cards_only {
            return Err("add audio unless all clips and B-roll are cards".into());
        }
        if self.fade_ms > plan.samples / 96 {
            return Err("master fades overlap on the storyline".into());
        }
        plan.audio.sort_by_key(|l| l.at);
        if plan.audio.iter().any(|l| l.at + l.length > plan.samples) {
            return Err("connected sound runs past the end of the storyline".into());
        }
        Ok(Some(plan))
    }
}
