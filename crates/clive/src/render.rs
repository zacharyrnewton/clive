use crate::{Directory, Edit, GainPoint, Media, Project, Result};
use command_fds::{CommandFdExt, FdMapping};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, Write},
    os::unix::fs::MetadataExt,
    process::{Child, Command, Stdio},
    time::Instant,
};

/// WebM with VP9 and Opus (preview width up to 640), or a mono 24-bit WAV master.
#[derive(Clone, Copy, Debug)]
pub enum Preset {
    Preview,
    CpuFallback,
    Wav,
}

struct Camera {
    decoder: Option<Child>,
    errors: Option<std::thread::JoinHandle<String>>,
    pixels: Vec<u8>,
    center: u32,
}

impl Camera {
    fn read(&mut self) -> Result<()> {
        if let Some(process) = &mut self.decoder
            && let Err(error) = process
                .stdout
                .as_mut()
                .unwrap()
                .read_exact(&mut self.pixels)
        {
            let _ = process.kill();
            let message = self
                .errors
                .take()
                .and_then(|t| t.join().ok())
                .unwrap_or_default();
            return Err(format!("camera ended early ({error}): {}", message.trim()).into());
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

pub(crate) fn camera_seek(first: u64, [n, d]: [u64; 2]) -> (u64, u64) {
    let (mut a, mut b) = (n, 1000 * d);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let stride = n / a;
    let skip = first.saturating_sub(n.div_ceil(d)) / stride * stride;
    (skip * 1000 * d / n, first - skip)
}

fn envelope(points: &[GainPoint], start: u64) -> String {
    match points {
        [point] => format!("{:.8}", point.db),
        [a, b] => format!(
            "lerp({:.8},{:.8},clip((n-{})/{},0,1))",
            a.db,
            b.db,
            a.at_sample - start,
            b.at_sample - a.at_sample
        ),
        _ => {
            let mid = points.len() / 2;
            format!(
                "if(lt(n,{}),{},{})",
                points[mid].at_sample - start,
                envelope(&points[..=mid], start),
                envelope(&points[mid..], start)
            )
        }
    }
}

fn splice(edit: &Edit, filters: &mut String) {
    let spans = edit.audio_spans();
    if spans.len() == 1 {
        return;
    }
    filters.push_str(&format!(",asplit={}", spans.len()));
    for i in 0..spans.len() {
        filters.push_str(&format!("[branch{i}]"));
    }
    for (i, &[start, end]) in spans.iter().enumerate() {
        let length = end - start;
        let ramp = 240.min(length / 2);
        filters.push_str(&format!(
            ";[branch{i}]atrim=start_sample={start}:end_sample={end},asetpts=PTS-STARTPTS"
        ));
        if i > 0 && ramp > 0 {
            filters.push_str(&format!(",afade=in:ss=0:ns={ramp}"));
        }
        if i + 1 < spans.len() && ramp > 0 {
            filters.push_str(&format!(",afade=out:ss={}:ns={ramp}", length - ramp));
        }
        filters.push_str(&format!("[part{i}]"));
    }
    filters.push(';');
    for i in 0..spans.len() {
        filters.push_str(&format!("[part{i}]"));
    }
    filters.push_str(&format!("concat=n={}:v=0:a=1", spans.len()));
}

impl Media {
    fn camera(&self, mut file: File, id: &str, edit: &Edit, range: &Range) -> Result<Camera> {
        let source = &edit.sources[id];
        let matrix = self.input_matrix(&mut file, Some(id))?;
        let [w, h] = edit.size;
        let [n, d] = edit.rate;
        let center = source.center_pct.unwrap_or(50);
        let scale = format!(
            "scale={w}:{h}{matrix}:force_original_aspect_ratio=decrease:force_divisible_by=2:out_color_matrix=bt709:out_range=tv,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,format=yuv420p"
        );
        let mut camera = Camera {
            decoder: None,
            errors: None,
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
            let (seek_ms, trim) = camera_seek(range.first, edit.rate);
            let start = edit.start_ms.checked_add_signed(source.offset_ms).unwrap() + seek_ms;
            let filters = format!(
                "fps={n}/{d}:start_time=0,trim=start_frame={trim},setpts=PTS-STARTPTS,{scale}"
            );
            let mut child = self
                .decode(file, start)
                .args([
                    "-map",
                    "0:v:0",
                    "-vf",
                    &filters,
                    "-frames:v",
                    &(range.end - range.first).to_string(),
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let mut stderr = child.stderr.take().unwrap();
            camera.errors = Some(std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = stderr.by_ref().take(8192).read_to_end(&mut bytes);
                let _ = std::io::copy(&mut stderr, &mut std::io::sink());
                String::from_utf8_lossy(&bytes).into_owned()
            }));
            camera.decoder = Some(child);
        }
        Ok(camera)
    }

    fn encoder(
        &self,
        edit: &Edit,
        microphones: BTreeMap<&String, File>,
        range: &Range,
        preset: Preset,
    ) -> Result<Command> {
        let [w, h] = edit.size;
        let [n, d] = edit.rate;
        let wav = matches!(preset, Preset::Wav);
        let mut cmd = self.tool("ffmpeg");
        cmd.args([
            "-hide_banner",
            "-v",
            "error",
            "-xerror",
            "-nostdin",
            "-filter_complex_threads",
            "4",
        ]);
        if !wav {
            cmd.args([
                "-f",
                "rawvideo",
                "-pixel_format",
                "yuv420p",
                "-video_size",
                &format!("{w}x{h}"),
                "-framerate",
                &format!("{n}/{d}"),
                "-colorspace",
                "bt709",
                "-color_trc",
                "bt709",
                "-color_primaries",
                "bt709",
                "-i",
                "pipe:0",
            ]);
        }
        let mut mappings = vec![];
        let mut filters = String::new();
        let mut labels = String::new();
        let first = if wav {
            range.first
        } else {
            edit.samples(range.first)
        };
        let end = if wav {
            range.end
        } else {
            edit.samples(range.end)
        };
        let total = edit.sample_count()?;
        let count = microphones.len();
        for (id, file) in microphones {
            let s = &edit.sources[id];
            let gain = s.gain_db.unwrap();
            let index = mappings.len() + usize::from(!wav);
            let fd = mappings.len() as i32 + 3;
            mappings.push(FdMapping {
                parent_fd: file.into(),
                child_fd: fd,
            });
            cmd.args(["-threads", "2", "-protocol_whitelist", "fd"]);
            let start = s.first_sample(edit);
            if edit.audio.is_none() {
                cmd.args(["-ss", &format!("{}ms", start / 48)]);
            }
            cmd.args(["-fd", &fd.to_string(), "-i", "fd:"]);
            filters.push_str(&format!(
                "[{index}:a:0]aresample=48000:async=1:first_pts=0,aformat=channel_layouts=mono"
            ));
            if edit.audio.is_some() {
                if start < 0 {
                    filters.push_str(&format!(",adelay={}S", -start));
                } else {
                    filters.push_str(&format!(",atrim=start_sample={start},asetpts=PTS-STARTPTS"));
                }
                if s.pad_silence {
                    filters.push_str(&format!(",apad=whole_len={}", edit.uncut_samples()));
                }
            }
            filters.push_str(&format!(",highpass=f=70,volume={gain:.8}dB"));
            if !s.gain_points.is_empty() {
                let db = envelope(&s.gain_points, edit.start_sample());
                filters.push_str(&format!(",aeval='val(0)*pow(10,({db})/20)':c=mono"));
            }
            filters.push_str(&format!(
                ",acompressor=threshold=0.12:ratio=2.5:attack=8:release=180:makeup=1.4[a{index}];"
            ));
            labels.push_str(&format!("[a{index}]"));
        }
        cmd.fd_mappings(mappings)?;
        filters.push_str(&format!("{labels}amix=inputs={count}:normalize=0:duration=shortest,volume={:.8}dB,alimiter=limit=0.72:level=0:latency=1",edit.master_db));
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
            ",atrim=start_sample={first}:end_sample={end},asetpts=PTS-STARTPTS[mix]"
        ));
        if wav {
            cmd.args([
                "-filter_complex",
                &filters,
                "-map",
                "[mix]",
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-c:a",
                "pcm_s24le",
                "-ar",
                "48000",
                "-rf64",
                "auto",
                "-f",
                "wav",
                "fd:",
            ]);
            return Ok(cmd);
        }
        filters.push(';');
        filters.push_str(&video);
        let (speed, quality) = match preset {
            Preset::Preview => {
                if w > 640 {
                    filters.push_str(",scale=640:-2");
                }
                ("7", "34")
            }
            Preset::CpuFallback => ("4", "25"),
            Preset::Wav => unreachable!(),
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
            "-map_chapters",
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

    /// Render a complete project or a half-open range after omissions.
    /// WAV ranges use 48 kHz samples. Both WebM presets use picture frames.
    /// Supply a fresh, seekable read/write file from [Directory::create].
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
        if matches!(preset, Preset::Wav) {
            let total = edit.sample_count()?;
            let [first, end] = span.unwrap_or([0, total]);
            if first >= end || end > total {
                return Err("invalid WAV sample range".into());
            }
            let mut microphones = BTreeMap::new();
            for (id, s) in &edit.sources {
                if s.gain_db.is_some() {
                    microphones.insert(id, project.original(src, id, false)?);
                }
            }
            let mut cmd = self.encoder(edit, microphones, &Range { first, end }, preset)?;
            crate::run(cmd.stdout(output.try_clone()?))?;
            output.rewind()?;
            let samples = self.verify_samples(output, end - first)?;
            return Ok(
                json!({"revision":project.revision, "samples":samples, "elapsed_ms":timer.elapsed().as_millis()}),
            );
        }
        if edit.audio.is_some() {
            return Err("choose wav for an audio-only edit".into());
        }
        let total = edit.frames()?;
        let [first, end] = span.unwrap_or([0, total]);
        if first >= end || end > total {
            return Err("invalid preview frame range".into());
        }
        let range = Range { first, end };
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
        let mut cameras = BTreeMap::new();
        let mut microphones = BTreeMap::new();
        for (id, s) in &edit.sources {
            if s.gain_db.is_none() && !edit.video(id) {
                continue;
            }
            let original = project.original(src, id, matches!(preset, Preset::Preview))?;
            if edit.video(id) {
                let camera = if s.gain_db.is_some() {
                    let picture = src.read(&s.file)?;
                    let (a, b) = (original.metadata()?, picture.metadata()?);
                    if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
                        return Err(format!("source changed while opening {id}").into());
                    }
                    microphones.insert(id, original);
                    picture
                } else {
                    original
                };
                cameras.insert(id, self.camera(camera, id, edit, &decode)?);
            } else if s.gain_db.is_some() {
                microphones.insert(id, original);
            }
        }
        let mut child = self
            .encoder(edit, microphones, &range, preset)?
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
                    for (id, camera) in &mut cameras {
                        if let Err(e) = camera.read() {
                            let _ = child.kill();
                            return Err(format!("{id}: {e}").into());
                        }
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
        if let Err(error) = send {
            return Err(format!("{error} {errors}").into());
        }
        if !status.success() {
            return Err(format!("VP9/Opus encode failed: {errors}").into());
        }
        output.rewind()?;
        let samples = self.verify_samples(output, edit.samples(end) - edit.samples(first))?;
        Ok(json!({
            "revision":project.revision,"frames":end-first,"samples":samples,
            "elapsed_ms":timer.elapsed().as_millis()
        }))
    }

    fn verify_samples(&self, output: File, expected: u64) -> Result<u64> {
        let samples = self.audio_length(output)?;
        if samples != expected {
            return Err(format!(
                "decoded {samples} audio samples, expected {expected}. Check microphone coverage"
            )
            .into());
        }
        Ok(samples)
    }
}
