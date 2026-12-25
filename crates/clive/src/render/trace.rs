use super::{Picture, Range, views};
use crate::{Directory, Media, Project, Result};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) fn timestamp(stats: &str) -> Result<f64> {
    let (pts, base) = stats.split_once(' ').ok_or("missing input PTS")?;
    let (n, d) = base.split_once('/').ok_or("missing input time base")?;
    let pts: i64 = pts.parse()?;
    let (n, d) = (n.parse::<u32>()?, d.parse::<u32>()?);
    if matches!(pts, i64::MIN | i64::MAX) || n == 0 || d == 0 {
        return Err("unknown input timestamp".into());
    }
    Ok(pts as f64 * n as f64 * 1000. / d as f64)
}

impl Media {
    /// Replay each active camera run from seek preroll to predict a complete render's frame.
    /// Decoder indices start at preroll. Long continuous shots can require a long decode.
    pub fn trace(&self, project: &Project, media: &Directory, frame: u64) -> Result<Value> {
        let edit = project.edit();
        let frames = edit.frames()?;
        if frame >= frames {
            return Err("choose a frame inside the assembled picture".into());
        }
        let plan = edit.assembly()?;
        let program = [Picture {
            source: None,
            at: 0,
            from: 0,
            length: frames,
        }];
        let pieces = plan.as_ref().map_or(program.as_slice(), |p| &p.picture);
        let inputs = project.originals(media, false);
        let mut runs = BTreeMap::new();
        let mut at = 0;
        for view in views(
            edit,
            pieces,
            Range {
                first: 0,
                end: frame + 1,
            },
        ) {
            runs.retain(|&id, &mut (_, program, end)| view.continues(id, program, end));
            let mut layers = vec![];
            let end = at + (view.range.end - view.range.first);
            for id in std::iter::once(view.left).chain(view.right) {
                let run = runs
                    .entry(id)
                    .or_insert((view.range.first, view.program, 0));
                run.2 = view.range.end;
                if frame >= end {
                    continue;
                }
                let source = &edit.sources[id];
                let mut file = inputs.open(id)?;
                let input = self.video_input(&mut file, id)?;
                let mut layer = json!({"source":id, "file":source.file,
                    "position":if view.right.is_none() {"full"} else if id==view.left {"left"} else {"right"}});
                if source.still {
                    layer["rule"] = json!("still");
                    layer["source_frame"] = json!(0);
                } else {
                    let index = view.range.first + (frame - at);
                    let origin = view.origin(edit, id)?;
                    let (start, filters) =
                        input.selection(edit.rate, origin as i64, run.0, index - run.0);
                    let data = crate::run(self.grid_decoder(file, start).args([
                        "-map",
                        "0:v:0",
                        "-vf",
                        &filters,
                        "-frames:v",
                        "1",
                        "-stats_enc_pre",
                        "pipe:1",
                        "-stats_enc_pre_fmt",
                        "{ni} {ptsi} {tbi}",
                        "-f",
                        "null",
                        "-",
                    ]))?;
                    let stats = std::str::from_utf8(&data)?.trim();
                    let (number, pts) = stats.split_once(' ').ok_or("no selected frame")?;
                    let den = i128::from(input.time_base[1]);
                    let [fraction, scale] = input.origin_fraction_us;
                    let shift = input.decoder_shift(start) - i128::from(input.origin_us) * den;
                    let actual = timestamp(pts)?
                        + (shift as f64 / den as f64 - fraction as f64 / scale as f64) / 1000.;
                    let [n, d] = edit.rate;
                    let target = origin as f64 + index as f64 * 1000. * d as f64 / n as f64;
                    layer["rule"] = json!("fps_nearest_grid_last_at_or_before");
                    layer["target_ms"] = json!(target);
                    layer["source_ms"] = json!(actual);
                    layer["error_ms"] = json!(actual - target);
                    layer["seek_ms"] = json!(start);
                    layer["frame_from_decoder_start"] = json!(number.parse::<u64>()?);
                }
                layers.push(layer);
            }
            if frame < end {
                return Ok(
                    json!({"basis":"project_prediction","revision":project.revision,
                    "frame":frame,"rate":edit.rate,"program":view.program,"layers":layers}),
                );
            }
            at = end;
        }
        Err("frame outside picture plan".into())
    }
}
