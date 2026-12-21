use crate::{Directory, Edit, Media, Project, Result, Source};
use command_fds::{CommandFdExt, FdMapping};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    process::{Child, Command, Stdio},
    time::Instant,
};

#[derive(Clone, Copy, Debug)]
pub enum Preset {
    Preview,
    CpuFallback,
}

struct Camera {
    decoder: Option<Child>,
    pixels: Vec<u8>,
    center: u32,
}

impl Camera {
    fn read(&mut self) -> Result<()> {
        if let Some(process) = &mut self.decoder {
            process
                .stdout
                .as_mut()
                .unwrap()
                .read_exact(&mut self.pixels)
                .map_err(|_| "camera ended before requested frame")?;
        }
        Ok(())
    }

    fn half(&self, dst: &mut [u8], [w, h]: [u32; 2], right: bool) {
        let (w, h) = (w as usize, h as usize);
        let crop = (w * (self.center as usize - 25) / 100) & !1;
        let mut offset = 0;
        for factor in [1, 2, 2] {
            let stride = w / factor;
            let size = stride * h / factor;
            let src = self.pixels[offset..offset + size].chunks_exact(stride);
            let dest = dst[offset..offset + size].chunks_exact_mut(stride);
            let x = crop / factor;
            let to = if right { stride / 2 } else { 0 };
            for (row, out) in src.zip(dest) {
                out[to..to + stride / 2].copy_from_slice(&row[x..x + stride / 2]);
            }
            offset += size;
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        if let Some(child) = &mut self.decoder {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct Range {
    first: u64,
    end: u64,
}

fn splice(edit: &Edit, filters: &mut String) {
    if edit.omit_ms.is_empty() {
        return;
    }
    let spans = edit.spans();
    filters.push_str(&format!(",asplit={}", spans.len()));
    for i in 0..spans.len() {
        filters.push_str(&format!("[branch{i}]"));
    }
    let mut timeline = 0;
    for (i, &[from, to]) in spans.iter().enumerate() {
        let start = edit.samples(from);
        let length = edit.samples(timeline + to - from) - edit.samples(timeline);
        let end = start + length;
        let ramp = 240.min(length / 2);
        filters.push_str(&format!(
            ";[branch{i}]atrim=start_sample={start}:end_sample={end},asetpts=PTS-STARTPTS"
        ));
        if i > 0 {
            filters.push_str(&format!(",afade=in:ss=0:ns={ramp}"));
        }
        if i + 1 < spans.len() {
            filters.push_str(&format!(",afade=out:ss={}:ns={ramp}", length - ramp));
        }
        filters.push_str(&format!("[part{i}]"));
        timeline += to - from;
    }
    filters.push(';');
    for i in 0..spans.len() {
        filters.push_str(&format!("[part{i}]"));
    }
    filters.push_str(&format!("concat=n={}:v=0:a=1", spans.len()));
}

impl Media {
    fn camera(&self, file: File, source: &Source, edit: &Edit, range: &Range) -> Result<Camera> {
        let [w, h] = edit.size;
        let [n, d] = edit.rate;
        let center = source.center_pct.unwrap_or(50);
        let scale = format!(
            "scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:out_color_matrix=bt709:out_range=tv,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,format=yuv420p"
        );
        let mut camera = Camera {
            decoder: None,
            center,
            pixels: vec![0; (w * h * 3 / 2) as usize],
        };
        if source.still {
            let bytes = crate::run(self.decode(file, 0).args([
                "-an",
                "-frames:v",
                "1",
                "-vf",
                &scale,
                "-f",
                "rawvideo",
                "pipe:1",
            ]))?;
            if bytes.len() != camera.pixels.len() {
                return Err("could not decode still".into());
            }
            camera.pixels = bytes;
        } else {
            let skip = range.first / n * n;
            let start =
                edit.start_ms.checked_add_signed(source.offset_ms).unwrap() + skip / n * d * 1000;
            let filters = format!(
                "fps={n}/{d}:start_time=0,trim=start_frame={},setpts=PTS-STARTPTS,{}",
                range.first - skip,
                scale
            );
            let child = self
                .decode(file, start)
                .args([
                    "-an",
                    "-vf",
                    &filters,
                    "-threads",
                    "2",
                    "-frames:v",
                    &(range.end - range.first).to_string(),
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            camera.decoder = Some(child);
        }
        Ok(camera)
    }

    fn encoder(
        &self,
        project: &Project,
        src: &Directory,
        range: &Range,
        preset: Preset,
    ) -> Result<Command> {
        let edit = project.edit();
        let [w, h] = edit.size;
        let [n, d] = edit.rate;
        let mut cmd = self.tool("ffmpeg");
        cmd.args([
            "-hide_banner",
            "-v",
            "error",
            "-xerror",
            "-nostdin",
            "-filter_complex_threads",
            "4",
            "-f",
            "rawvideo",
            "-pixel_format",
            "yuv420p",
            "-video_size",
            &format!("{w}x{h}"),
            "-framerate",
            &format!("{n}/{d}"),
            "-i",
            "pipe:0",
        ]);
        let mut mappings = vec![];
        let mut filters = String::new();
        let mut labels = String::new();
        let first = edit.samples(range.first);
        let end = edit.samples(range.end);
        let total = edit.samples(edit.frames()?);
        for (id, s) in &edit.sources {
            let Some(gain) = s.gain_db else {
                continue;
            };
            let index = mappings.len() + 1;
            let fd = index as i32 + 2;
            mappings.push(FdMapping {
                parent_fd: project.original(src, id)?.into(),
                child_fd: fd,
            });
            let start = edit.start_ms.checked_add_signed(s.offset_ms).unwrap();
            cmd.args([
                "-threads",
                "2",
                "-protocol_whitelist",
                "fd",
                "-ss",
                &format!("{start}ms"),
                "-fd",
                &fd.to_string(),
                "-i",
                "fd:",
            ]);
            filters.push_str(&format!("[{index}:a:0]aresample=48000:async=1:first_pts=0,aformat=channel_layouts=mono,highpass=f=70,volume={gain}dB,acompressor=threshold=0.12:ratio=2.5:attack=8:release=180:makeup=1.4[a{index}];"));
            labels.push_str(&format!("[a{index}]"));
        }
        cmd.fd_mappings(mappings)?;
        filters.push_str(&format!("{labels}amix=inputs={}:normalize=0:duration=shortest,volume={}dB,alimiter=limit=0.72:level=0:latency=1",edit.sources.values().filter(|s|s.gain_db.is_some()).count(),edit.master_db));
        splice(edit, &mut filters);
        let mut video = String::from("[0:v]format=yuv420p");
        if edit.fade_ms > 0 {
            let fade = edit.fade_ms * 48;
            filters.push_str(&format!(
                ",afade=t=in:ss=0:ns={fade},afade=t=out:ss={}:ns={fade}",
                total.saturating_sub(fade)
            ));
            let start = (total - fade) as f64 / 48000.;
            video.push_str(&format!(",setpts=PTS+{},fade=in:st=0:d={}ms,fade=out:st={start:.6}:d={}ms,setpts=PTS-STARTPTS",range.first,edit.fade_ms,edit.fade_ms));
        }
        filters.push_str(&format!(
            ",atrim=start_sample={first}:end_sample={end},asetpts=PTS-STARTPTS[mix];{video}"
        ));
        let (speed, quality) = match preset {
            Preset::Preview => {
                if w > 640 {
                    filters.push_str(",scale=640:-2");
                }
                ("7", "34")
            }
            Preset::CpuFallback => ("4", "25"),
        };
        filters.push_str("[picture]");
        cmd.args([
            "-filter_complex",
            &filters,
            "-map",
            "[picture]",
            "-map",
            "[mix]",
            "-map_metadata",
            "-1",
            "-c:v",
            "libvpx-vp9",
            "-deadline",
            "realtime",
            "-cpu-used",
            speed,
            "-row-mt",
            "1",
            "-tile-columns",
            "2",
            "-threads",
            "12",
            "-g",
            "150",
            "-crf",
            quality,
            "-b:v",
            "0",
            "-colorspace",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_primaries",
            "bt709",
            "-c:a",
            "libopus",
            "-b:a",
            "96k",
            "-ar",
            "48000",
            "-f",
            "webm",
            "fd:",
        ]);
        Ok(cmd)
    }

    pub fn render(
        &self,
        project: &Project,
        src: &Directory,
        mut output: File,
        preset: Preset,
        span: Option<[u64; 2]>,
    ) -> Result<Value> {
        let timer = Instant::now();
        self.doctor()?;
        let edit = project.edit();
        let total = edit.frames()?;
        let [first, end] = span.unwrap_or([0, total]);
        if first >= end || end > total {
            return Err("invalid preview frame range".into());
        }
        let range = Range { first, end };
        let mut cmd = self.encoder(project, src, &range, preset)?;
        let mut frames = edit
            .spans()
            .into_iter()
            .flat_map(|[a, b]| a..b)
            .skip(first as usize)
            .take((end - first) as usize)
            .peekable();
        let decode = Range {
            first: *frames.peek().unwrap(),
            end: frames.clone().last().unwrap() + 1,
        };
        let mut cameras = std::collections::BTreeMap::new();
        for (id, s) in &edit.sources {
            if edit.video(id) {
                cameras.insert(
                    id,
                    self.camera(project.original(src, id)?, s, edit, &decode)?,
                );
            }
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(output.try_clone()?)
            .stderr(Stdio::piped())
            .spawn()?;
        let mut pipe = child.stdin.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let log = std::thread::spawn(move || std::io::read_to_string(stderr));
        let send = (|| -> Result<()> {
            let [w, h] = edit.size;
            let mut pair = vec![0; (w * h * 3 / 2) as usize];
            let mut shot = 0;
            let mut next = decode.first;
            for frame in frames {
                while next <= frame {
                    for camera in cameras.values_mut() {
                        camera.read()?;
                    }
                    next += 1;
                }
                while edit
                    .shots
                    .get(shot + 1)
                    .is_some_and(|s| edit.frame(s.at_ms) <= frame)
                {
                    shot += 1;
                }
                let choice = &edit.shots[shot];
                let left = &cameras[&choice.angle];
                if let Some(right) = &choice.right {
                    left.half(&mut pair, edit.size, false);
                    cameras[right].half(&mut pair, edit.size, true);
                    pipe.write_all(&pair)?;
                } else {
                    pipe.write_all(&left.pixels)?;
                }
            }
            Ok(())
        })();
        drop(pipe);
        let status = child.wait()?;
        let errors = log
            .join()
            .map_err(|_| "encoder diagnostic thread failed")??;
        if !status.success() {
            return Err(format!("VP9/Opus encode failed: {errors}").into());
        }
        send?;
        output.rewind()?;
        let samples = self.audio_length(output)?;
        let expected = edit.samples(end) - edit.samples(first);
        if samples != expected {
            return Err(format!(
                "decoded {samples} audio samples, expected {expected}. Check microphone coverage"
            )
            .into());
        }
        Ok(json!({
            "revision":project.revision,"frames":end-first,"samples":samples,
            "elapsed_ms":timer.elapsed().as_millis()
        }))
    }
}
