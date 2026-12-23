use crate::{
    Directory, Edit, GainPoint, Media, Project, Result,
    assembly::{Assembly, Layer, Picture},
    project::Originals,
};
use command_fds::{CommandFdExt, FdMapping};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, Write},
    os::unix::net::UnixStream,
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Instant,
};

/// WebM with VP9 and Opus (preview width up to 640), or a mono 24-bit WAV master.
#[derive(Clone, Copy, Debug)]
pub enum Preset {
    Preview,
    CpuFallback,
    Wav,
}

struct Decoder {
    child: Child,
    errors: Option<std::thread::JoinHandle<String>>,
}

impl Decoder {
    fn start(command: &mut Command) -> Result<Self> {
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stderr = child.stderr.take().unwrap();
        let errors = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.by_ref().take(8192).read_to_end(&mut bytes);
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            String::from_utf8_lossy(&bytes).into_owned()
        });
        Ok(Self {
            child,
            errors: Some(errors),
        })
    }

    fn read(&mut self, data: &mut [u8]) -> Result<()> {
        if let Err(error) = self.child.stdout.as_mut().unwrap().read_exact(data) {
            let _ = self.child.kill();
            let message = self
                .errors
                .take()
                .and_then(|t| t.join().ok())
                .unwrap_or_default();
            let detail = if message.is_empty() {
                error.to_string()
            } else {
                message
            };
            return Err(format!("source ended early: {}", detail.trim()).into());
        }
        Ok(())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Camera {
    decoder: Option<Decoder>,
    pixels: Vec<u8>,
    center: u32,
}

impl Camera {
    fn read(&mut self) -> Result<()> {
        if let Some(d) = &mut self.decoder {
            d.read(&mut self.pixels)?;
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

enum AudioInput {
    Dialogue(BTreeMap<String, File>),
    Story(UnixStream),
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
    fn camera(
        &self,
        mut file: File,
        id: &str,
        edit: &Edit,
        origin_ms: u64,
        range: &Range,
    ) -> Result<Camera> {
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
            let start = origin_ms + seek_ms;
            let filters = format!(
                "fps={n}/{d}:start_time=0,trim=start_frame={trim},setpts=PTS-STARTPTS,{scale}"
            );
            camera.decoder = Some(Decoder::start(self.decode(file, start).args([
                "-map",
                "0:v:0",
                "-vf",
                &filters,
                "-frames:v",
                &(range.end - range.first).to_string(),
                "-f",
                "rawvideo",
                "pipe:1",
            ]))?);
        }
        Ok(camera)
    }

    fn encode_command(&self) -> Command {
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
        cmd
    }

    fn dialogue(
        cmd: &mut Command,
        edit: &Edit,
        microphones: BTreeMap<String, File>,
        first_input: usize,
    ) -> Result<String> {
        let mut mappings = vec![];
        let mut filters = String::new();
        let mut labels = String::new();
        let count = microphones.len();
        for (id, file) in microphones {
            let s = &edit.sources[&id];
            let gain = s.gain_db.unwrap();
            let index = mappings.len() + first_input;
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
                filters.push_str(&format!(",aeval='val(0)*pow(10,({db})/20)':c=same"));
            }
            filters.push_str(&format!(
                ",acompressor=threshold=0.12:ratio=2.5:attack=8:release=180:makeup=1.4[a{index}];"
            ));
            labels.push_str(&format!("[a{index}]"));
        }
        cmd.fd_mappings(mappings)?;
        filters.push_str(&format!(
            "{labels}amix=inputs={count}:normalize=0:duration=shortest"
        ));
        Ok(filters)
    }

    fn encoder(
        &self,
        edit: &Edit,
        audio: AudioInput,
        range: &Range,
        preset: Preset,
    ) -> Result<Command> {
        let [w, h] = edit.size;
        let [n, d] = edit.rate;
        let wav = matches!(preset, Preset::Wav);
        let mut cmd = self.encode_command();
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
        let (first, end) = if wav {
            (range.first, range.end)
        } else {
            (edit.samples(range.first), edit.samples(range.end))
        };
        let total = edit.sample_count()?;
        let mut filters = match audio {
            AudioInput::Dialogue(files) => {
                Self::dialogue(&mut cmd, edit, files, usize::from(!wav))?
            }
            AudioInput::Story(stream) => {
                cmd.fd_mappings(vec![FdMapping {
                    parent_fd: stream.into(),
                    child_fd: 3,
                }])?;
                cmd.args(["-f", "f32le", "-ar", "48000", "-ac", "1", "-i", "pipe:3"]);
                format!("[{}:a:0]aformat=channel_layouts=mono", usize::from(!wav))
            }
        };
        filters.push_str(&format!(
            ",volume={:.8}dB,alimiter=limit=0.72:level=0:latency=1",
            edit.master_db
        ));
        if edit.storyline.is_none() {
            splice(edit, &mut filters);
        }
        let fade = edit.fade_ms * 48;
        if fade > 0 {
            filters.push_str(&format!(
                ",afade=t=in:ss=0:ns={fade},afade=t=out:ss={}:ns={fade}",
                total.saturating_sub(fade)
            ));
        }
        filters.push_str(&format!(
            ",atrim=start_sample={first}:end_sample={end},asetpts=PTS-STARTPTS[mix]"
        ));
        let (speed, quality) = match preset {
            Preset::Wav => {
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
            Preset::Preview => ("7", "34"),
            Preset::CpuFallback => ("4", "25"),
        };
        filters.push_str(";[0:v]format=yuv420p");
        if fade > 0 {
            let start = (total - fade) as f64 / 48000.;
            filters.push_str(&format!(",setpts=PTS+{},fade=in:st=0:d={}ms,fade=out:st={start:.6}:d={}ms,setpts=PTS-STARTPTS",range.first,edit.fade_ms,edit.fade_ms));
        }
        if matches!(preset, Preset::Preview) && w > 640 {
            filters.push_str(",scale=640:-2");
        }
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

    fn layer(&self, inputs: &Originals, layer: &Layer) -> Result<Decoder> {
        let mut cmd = self.encode_command();
        let mut filters = if let Some(id) = layer.source {
            cmd.stdin(inputs.open(id)?).args([
                "-threads",
                "2",
                "-protocol_whitelist",
                "fd",
                "-i",
                "fd:",
            ]);
            "[0:a:0]aresample=48000:async=1:first_pts=0,aformat=channel_layouts=mono".to_string()
        } else {
            let mut chain = Self::dialogue(&mut cmd, inputs.edit(), inputs.microphones()?, 0)?;
            splice(inputs.edit(), &mut chain);
            chain
        };
        let n = layer.length;
        filters.push_str(&format!(
            ",atrim=start_sample={}:end_sample={},asetpts=PTS-STARTPTS,volume={:.8}dB",
            layer.from,
            layer.from + layer.read_samples,
            layer.gain_db
        ));
        if layer.read_samples < n {
            filters.push_str(",apad=pad_len=1");
        }
        if !layer.points.is_empty() {
            let db = envelope(layer.points, 0);
            filters.push_str(&format!(",aeval='val(0)*pow(10,({db})/20)':c=same"));
        }
        if layer.fade_in > 0 {
            filters.push_str(&format!(",afade=in:ss=0:ns={}", layer.fade_in));
        }
        if layer.fade_out > 0 {
            filters.push_str(&format!(
                ",afade=out:ss={}:ns={}",
                n - layer.fade_out,
                layer.fade_out
            ));
        }
        filters.push_str("[clip]");
        Decoder::start(cmd.args([
            "-filter_complex",
            &filters,
            "-map",
            "[clip]",
            "-f",
            "f32le",
            "pipe:1",
        ]))
    }

    fn soundtrack(
        &self,
        inputs: &Originals,
        plan: &Assembly,
        mut pipe: UnixStream,
        end: u64,
    ) -> Result<()> {
        let mut upcoming = plan.audio.iter().peekable();
        let mut active = Vec::new();
        let mut pos = 0;
        let mut bytes = [0; 4096 * 4];
        while pos < end {
            while let Some(layer) = upcoming.next_if(|l| l.at == pos) {
                active.push((layer, self.layer(inputs, layer)?));
            }
            let mut stop = end.min(pos + 4096);
            if let Some(next) = upcoming.peek() {
                stop = stop.min(next.at);
            }
            for (layer, _) in &active {
                stop = stop.min(layer.at + layer.length);
            }
            let count = (stop - pos) as usize;
            let data = &mut bytes[..count * 4];
            let mut mix = [0f32; 4096];
            for (layer, decoder) in &mut active {
                decoder.read(data).map_err(|e| {
                    format!("{} at sample {pos}: {e}", layer.source.unwrap_or("program"))
                })?;
                for (dest, sample) in mix.iter_mut().zip(data.as_chunks::<4>().0) {
                    *dest += f32::from_le_bytes(*sample);
                }
            }
            for (dst, sample) in data.as_chunks_mut::<4>().0.iter_mut().zip(mix) {
                *dst = sample.to_le_bytes();
            }
            pipe.write_all(data)?;
            pos = stop;
            active.retain(|(l, _)| l.at + l.length > pos);
        }
        Ok(())
    }

    fn pictures(&self, inputs: &Originals, piece: &Picture, pipe: &mut impl Write) -> Result<()> {
        let edit = inputs.edit();
        let range = Range {
            first: piece.from,
            end: piece.from + piece.length,
        };
        if let Some(id) = piece.source {
            let mut camera = self.camera(inputs.open(id)?, id, edit, 0, &range)?;
            for _ in 0..piece.length {
                camera.read()?;
                pipe.write_all(&camera.pixels)?;
            }
            return Ok(());
        }
        let mut frames = edit
            .spans()
            .into_iter()
            .flat_map(|[a, b]| a..b)
            .skip(range.first as usize)
            .take(piece.length as usize)
            .peekable();
        let decode = Range {
            first: *frames.peek().ok_or("empty program range")?,
            end: frames.clone().last().unwrap() + 1,
        };
        let mut cameras = BTreeMap::new();
        for (id, s) in &edit.sources {
            if edit.video(id) {
                let origin = edit
                    .start_ms
                    .checked_add_signed(s.offset_ms)
                    .ok_or("invalid camera offset")?;
                let camera = self.camera(inputs.open(id)?, id, edit, origin, &decode)?;
                cameras.insert(id, camera);
            }
        }
        let [w, h] = edit.size;
        let mut pair = vec![0; (w * h * 3 / 2) as usize];
        let mut shot = 0;
        let mut next = decode.first;
        for frame in frames {
            while next <= frame {
                for (id, camera) in &mut cameras {
                    camera.read().map_err(|e| format!("{id}: {e}"))?;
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
    }

    /// Render a complete project or a half-open range on the assembled output.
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
        let wav = matches!(preset, Preset::Wav);
        let preview = matches!(preset, Preset::Preview);
        if edit.audio.is_some() && !wav {
            return Err("choose wav for an audio-only edit".into());
        }
        let total = if wav {
            edit.sample_count()?
        } else {
            edit.frames()?
        };
        let [first, end] = span.unwrap_or([0, total]);
        if first >= end || end > total {
            return Err("invalid output range".into());
        }
        let clock = |n| if wav { n } else { edit.samples(n) };
        let plan = edit.assembly()?;
        let inputs = project.originals(src, preview);
        let audio_end = clock(end) + 240;
        let (audio, writer) = if let Some(ref plan) = plan {
            for (id, source) in &edit.sources {
                let sound = plan.audio.iter().any(|layer| {
                    layer.at < audio_end
                        && layer
                            .source
                            .map_or(source.gain_db.is_some(), |key| key == id)
                });
                let picture = !wav
                    && plan.picture.iter().any(|piece| {
                        piece.at < end
                            && piece.at + piece.length > first
                            && piece.source.map_or_else(|| edit.video(id), |key| key == id)
                    });
                if sound || picture {
                    inputs.open(id)?;
                }
            }
            let (reader, writer) = UnixStream::pair()?;
            (AudioInput::Story(reader), Some((plan, writer)))
        } else {
            (AudioInput::Dialogue(inputs.microphones()?), None)
        };
        let mut child = self
            .encoder(edit, audio, &Range { first, end }, preset)?
            .stdin(if wav { Stdio::null() } else { Stdio::piped() })
            .stdout(output.try_clone()?)
            .stderr(Stdio::piped())
            .spawn()?;
        let stderr = child.stderr.take().unwrap();
        let log = std::thread::spawn(move || std::io::read_to_string(stderr));
        let video = child.stdin.take();
        let encoder = Mutex::new(child);
        let stop = || {
            let _ = encoder.lock().unwrap().kill();
        };
        let (sent, sound) = std::thread::scope(|scope| {
            let inputs = &inputs;
            let audio = writer.map(|(plan, pipe)| {
                scope.spawn(move || {
                    self.soundtrack(inputs, plan, pipe, audio_end.min(plan.samples))
                        .inspect_err(|_| stop())
                })
            });
            let sent = video.map_or(Ok(()), |mut pipe| -> Result<()> {
                let program = [Picture {
                    source: None,
                    at: 0,
                    from: 0,
                    length: total,
                }];
                let pieces = plan.as_ref().map_or(program.as_slice(), |p| &p.picture);
                for p in pieces {
                    let a = first.max(p.at);
                    let b = end.min(p.at + p.length);
                    if a < b {
                        let piece = Picture {
                            source: p.source,
                            at: a,
                            from: p.from + (a - p.at),
                            length: b - a,
                        };
                        self.pictures(inputs, &piece, &mut pipe)?;
                    }
                }
                Ok(())
            });
            if sent.is_err() {
                stop();
            }
            let sound = audio.map_or(Ok(()), |thread| {
                thread
                    .join()
                    .unwrap_or_else(|_| Err("audio worker failed".into()))
            });
            (sent, sound)
        });
        let status = encoder.into_inner().unwrap().wait();
        let errors = log
            .join()
            .map_err(|_| "encoder diagnostic thread failed")??;
        let status = status?;
        if !status.success() || sent.is_err() || sound.is_err() {
            let failure = [sent, sound]
                .into_iter()
                .filter_map(Result::err)
                .min_by_key(|e| {
                    e.downcast_ref::<std::io::Error>()
                        .is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
                });
            let cause = failure.map_or_else(|| status.to_string(), |e| e.to_string());
            return Err(format!("encode failed: {cause} {errors}").trim_end().into());
        }
        output.rewind()?;
        let samples = self.verify_samples(output, clock(end) - clock(first))?;
        let mut report = json!({"revision":project.revision, "samples":samples,"elapsed_ms":timer.elapsed().as_millis()});
        if !wav {
            report["frames"] = json!(end - first);
        }
        Ok(report)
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

impl Originals<'_> {
    fn microphones(&self) -> Result<BTreeMap<String, File>> {
        self.edit()
            .sources
            .iter()
            .filter(|(_, s)| s.gain_db.is_some())
            .map(|(key, _)| Ok((key.clone(), self.open(key)?)))
            .collect()
    }
}
