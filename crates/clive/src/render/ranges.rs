use super::{Decoder, Directory, Edit, Media, Project, Range, Result};
use crate::project::round;
use std::{
    fs::File,
    io::{self, BufReader, Read, Write},
};

impl Media {
    fn range_end(
        &self,
        file: &mut File,
        edit: &Edit,
        id: &str,
        next: u64,
        frames: u64,
    ) -> Result<u64> {
        let meta = self.probe_and_rewind(file)?;
        let tag = meta["format"]["tags"]["CLIVE_RANGE"]
            .as_str()
            .ok_or("expected a bounded Clive cpu-fallback render")?;
        let (project, bounds) = tag.split_once(':').ok_or("invalid range tag")?;
        if project != id {
            return Err("range uses a different edit, revision or frame timing. Render all parts again with this version of Clive".into());
        }
        let (first, end) = bounds.split_once(':').ok_or("invalid frame bounds")?;
        let (first, end) = (first.parse::<u64>()?, end.parse::<u64>()?);
        if first != next {
            let reason = if first > next {
                "gap"
            } else {
                "overlap or out of order"
            };
            return Err(format!("{reason}: expected frame {next}, got {first}").into());
        }
        if end <= first || end > frames {
            return Err("invalid range end".into());
        }
        let video = &meta["streams"][0];
        if meta["format"]["format_name"] != "matroska,webm"
            || video["codec_name"] != "vp9"
            || video["width"] != edit.size[0]
            || video["height"] != edit.size[1]
            || video["pix_fmt"] != "yuv420p"
            || video["sample_aspect_ratio"] != "1:1"
            || video["color_range"] != "tv"
            || video["color_space"] != "bt709"
            || video["color_transfer"] != "bt709"
            || video["color_primaries"] != "bt709"
        {
            return Err("incompatible WebM picture".into());
        }
        Ok(end)
    }

    pub(super) fn open_ranges<'a>(
        &self,
        project: &Project,
        work: &Directory,
        parts: &'a [String],
        frames: u64,
    ) -> Result<Vec<(&'a str, File, Range)>> {
        let id = project.render_id()?;
        let mut first = 0;
        let mut ranges = Vec::with_capacity(parts.len());
        for name in parts {
            let mut file = work.read(name).map_err(|e| format!("{name}: {e}"))?;
            let end = self
                .range_end(&mut file, project.edit(), &id, first, frames)
                .map_err(|e| format!("{name}: {e}"))?;
            ranges.push((name.as_str(), file, Range { first, end }));
            first = end;
        }
        if first != frames {
            return Err(format!("missing frames {first}..{frames}").into());
        }
        Ok(ranges)
    }

    pub(super) fn copy_ranges(
        &self,
        ranges: Vec<(&str, File, Range)>,
        rate: [u64; 2],
        frames: u64,
        mut pipe: impl Write,
    ) -> Result<()> {
        for (name, file, range) in ranges {
            let mut source = Decoder::start(self.decode(file, 0).args([
                "-copyts",
                "-copytb",
                "1",
                "-copyinkf",
                "-map",
                "0:v:0",
                "-c:v",
                "copy",
                "-f",
                "ivf",
                "pipe:1",
            ]))?;
            let mut reader = BufReader::new(source.child.stdout.take().unwrap());
            let copied = copy_packets(&mut reader, &mut pipe, rate, frames, range);
            drop(reader);
            if copied.is_err() {
                let _ = source.child.kill();
            }
            let status = source.child.wait()?;
            if let Err(error) = copied {
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
                {
                    return Err(error);
                }
                return Err(format!(
                    "{name} from frame {}: {error} {}",
                    range.first,
                    source.diagnostics().trim()
                )
                .into());
            }
            if !status.success() {
                return Err(format!(
                    "{name}: VP9 extraction failed ({status}): {}",
                    source.diagnostics().trim()
                )
                .into());
            }
        }
        Ok(())
    }
}

fn copy_packets(
    input: &mut impl Read,
    output: &mut impl Write,
    [n, d]: [u64; 2],
    frames: u64,
    Range { first, end }: Range,
) -> Result<()> {
    let mut header = [0; 32];
    input.read_exact(&mut header)?;
    if &header[..12] != b"DKIF\0\0\x20\0VP90"
        || header[16..20] != 1000u32.to_le_bytes()
        || header[20..24] != 1u32.to_le_bytes()
    {
        return Err("expected VP9 packets on the WebM millisecond clock".into());
    }
    if first == 0 {
        header[16..20].copy_from_slice(&(n as u32).to_le_bytes());
        header[20..24].copy_from_slice(&(d as u32).to_le_bytes());
        header[24..28].copy_from_slice(&(frames as u32).to_le_bytes());
        output.write_all(&header)?;
    }
    for frame in first..end {
        let mut size = [0; 4];
        let mut pts = [0; 8];
        input
            .read_exact(&mut size)
            .map_err(|e| format!("missing packet at frame {frame}: {e}"))?;
        input.read_exact(&mut pts)?;
        if u64::from_le_bytes(pts) != round(frame - first, 1000 * d, n) {
            return Err(format!("unexpected timestamp at frame {frame}").into());
        }
        output.write_all(&size)?;
        output.write_all(&frame.to_le_bytes())?;
        let mut packet = input.take(u64::from(u32::from_le_bytes(size)));
        if frame == first {
            let mut key = [0; 4];
            packet.read_exact(&mut key)?;
            if !matches!(key, [0x82 | 0x83, 0x49, 0x83, 0x42]) {
                return Err(format!("expected VP9 keyframe at frame {frame}").into());
            }
            output.write_all(&key)?;
        }
        io::copy(&mut packet, output)?;
        if packet.limit() != 0 {
            return Err(format!("truncated packet at frame {frame}").into());
        }
    }
    if input.read(&mut [0])? != 0 {
        return Err("extra packets after range end".into());
    }
    Ok(())
}
