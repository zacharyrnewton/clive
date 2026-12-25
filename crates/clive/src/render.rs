mod ranges;
mod trace;
pub(crate) use trace::timestamp;

use crate::{
    AudioClock, Directory, Edit, GainPoint, Gate, MasterLimiter, Media, Project, Result,
    assembly::{Assembly, Layer, Picture},
    project::Originals,
};
use command_fds::{CommandFdExt, FdMapping};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    fs::File,
    io::{BufRead, BufReader, Read, Seek, Write},
    os::unix::net::UnixStream,
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Instant,
};

/// Video with VP9, or a mono audio export. All presets mix at 48 kHz.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preset {
    Preview,
    CpuFallback,
    Wav,
    Mp4,
    M4a,
}

/// Validated encoder settings for one render, independent of the saved edit.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Export {
    preset: Preset,
    crf: Option<u8>,
    audio_kbps: Option<u16>,
}

impl From<Preset> for Export {
    fn from(preset: Preset) -> Self {
        Self {
            preset,
            crf: preset.default_crf(),
            audio_kbps: (!matches!(preset, Preset::Wav)).then_some(96),
        }
    }
}

impl Preset {
    /// Override VP9 constant quality and the mono Opus or AAC target bitrate.
    pub fn configure(self, crf: Option<u8>, audio_kbps: Option<u16>) -> Result<Export> {
        let mut export = Export::from(self);
        if let Some(value) = crf {
            if export.crf.is_none() || value > 63 {
                return Err("VP9 CRF requires a video preset and a value from 0 to 63".into());
            }
            export.crf = Some(value);
        }
        if let Some(value) = audio_kbps {
            if export.audio_kbps.is_none() || !(32..=192).contains(&value) {
                return Err(
                    "audio bitrate requires Opus or AAC and a value from 32 to 192 kbps".into(),
                );
            }
            export.audio_kbps = Some(value);
        }
        Ok(export)
    }

    pub(crate) fn audio_encoder(self) -> &'static str {
        match self {
            Self::Preview | Self::CpuFallback => "libopus",
            Self::Wav => "pcm_s24le",
            Self::Mp4 | Self::M4a => "aac",
        }
    }

    pub(crate) fn muxer(self) -> &'static str {
        match self {
            Self::Preview | Self::CpuFallback => "webm",
            Self::Wav => "wav",
            Self::Mp4 | Self::M4a => "mp4",
        }
    }

    pub(crate) fn default_crf(self) -> Option<u8> {
        match self {
            Self::Preview => Some(34),
            Self::CpuFallback | Self::Mp4 => Some(25),
            Self::Wav | Self::M4a => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Output<'a> {
    Render(Export, Option<[u64; 2]>),
    Assemble(&'a Directory, &'a [String]),
}

impl Output<'_> {
    fn preset(self) -> Preset {
        match self {
            Self::Render(settings, _) => settings.preset,
            Self::Assemble(..) => Preset::CpuFallback,
        }
    }
}

pub(crate) struct Decoder {
    child: Child,
    errors: Option<std::thread::JoinHandle<String>>,
}

impl Decoder {
    pub(crate) fn start(command: &mut Command) -> Result<Self> {
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let errors = Self::errors(&mut child);
        Ok(Self {
            child,
            errors: Some(errors),
        })
    }

    pub(crate) fn errors(child: &mut Child) -> std::thread::JoinHandle<String> {
        let mut stderr = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.by_ref().take(8192).read_to_end(&mut bytes);
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            String::from_utf8_lossy(&bytes).into_owned()
        })
    }

    pub(crate) fn packets(
        mut cmd: Command,
        mut visit: impl FnMut(u64, &[u8]) -> Result<bool>,
    ) -> Result<()> {
        let (reader, writer) = UnixStream::pair()?;
        cmd.fd_mappings(vec![FdMapping {
            parent_fd: writer.into(),
            child_fd: 3,
        }])?;
        let mut decoder = Self::start(cmd.args([
            "-enc_time_base",
            "filter",
            "-stats_mux_pre",
            "pipe:3",
            "-stats_mux_pre_fmt",
            "{pts} {size}",
            "-flush_packets",
            "1",
            "pipe:1",
        ]))?;
        drop(cmd);
        let mut packet = Vec::new();
        for record in BufReader::new(reader).lines() {
            let record = record?;
            let (pts, size) = record.split_once(' ').ok_or("missing packet size")?;
            let size = size.parse()?;
            if !(1..=4 * 1024 * 1024).contains(&size) {
                return Err("invalid raw packet size".into());
            }
            packet.resize(size, 0);
            decoder.read(&mut packet)?;
            let pts = pts
                .parse()
                .map_err(|_| "invalid or missing packet timestamp")?;
            if !visit(pts, &packet)? {
                return Ok(());
            }
        }
        let status = decoder.child.wait()?;
        if !status.success() {
            let log = decoder.diagnostics();
            return Err(format!("decode failed ({status}): {}", log.trim()).into());
        }
        Ok(())
    }

    pub(crate) fn next_frame(&mut self, data: &mut [u8]) -> Result<bool> {
        let n = loop {
            match self.child.stdout.as_mut().unwrap().read(data) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                result => break result?,
            }
        };
        if n > 0 {
            self.read(&mut data[n..])?;
            return Ok(true);
        }
        let status = self.child.wait()?;
        if !status.success() {
            let errors = self.diagnostics();
            return Err(format!("video decode failed ({status}): {}", errors.trim()).into());
        }
        Ok(false)
    }

    fn diagnostics(&mut self) -> String {
        self.errors
            .take()
            .and_then(|t| t.join().ok())
            .unwrap_or_default()
    }

    fn read(&mut self, data: &mut [u8]) -> Result<()> {
        if let Err(error) = self.child.stdout.as_mut().unwrap().read_exact(data) {
            let _ = self.child.kill();
            let message = self.diagnostics();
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
        if let Some(errors) = self.errors.take() {
            let _ = errors.join();
        }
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

enum AudioInput<'a> {
    Dialogue(&'a Originals<'a>),
    Story { stream: UnixStream, start: u64 },
}

#[derive(Clone, Copy)]
struct Range {
    first: u64,
    end: u64,
}

struct View<'a> {
    left: &'a str,
    right: Option<&'a str>,
    program: bool,
    range: Range,
}

impl View<'_> {
    fn origin(&self, edit: &Edit, id: &str) -> Result<u64> {
        if self.program {
            edit.start_ms
                .checked_add_signed(edit.sources[id].offset_ms)
                .ok_or_else(|| "invalid camera offset".into())
        } else {
            Ok(0)
        }
    }

    fn continues(&self, id: &str, program: bool, end: u64) -> bool {
        self.program == program
            && self.range.first == end
            && (self.left == id || self.right == Some(id))
    }
}

fn views<'a>(
    edit: &'a Edit,
    pieces: &'a [Picture<'a>],
    output: Range,
) -> impl Iterator<Item = View<'a>> + Clone {
    let start = pieces.partition_point(|p| p.at + p.length <= output.first);
    pieces[start..]
        .iter()
        .take_while(move |piece| piece.at < output.end)
        .filter_map(move |piece| {
            let start = output.first.max(piece.at);
            let end = output.end.min(piece.at + piece.length);
            (start < end).then(|| (piece.source, piece.from + (start - piece.at), end - start))
        })
        .flat_map(move |(source, mut first, mut remaining)| {
            let mut spans = source.is_none().then(|| edit.spans()).into_iter().flatten();
            let mut span = [0, 0];
            std::iter::from_fn(move || {
                if remaining == 0 {
                    return None;
                }
                if let Some(left) = source {
                    let end = first + remaining;
                    remaining = 0;
                    return Some(View {
                        left,
                        right: None,
                        program: false,
                        range: Range { first, end },
                    });
                }
                while first >= span[1] {
                    first -= span[1];
                    span = spans.next()?;
                    first += span[0];
                }
                let next = edit
                    .shots
                    .partition_point(|shot| edit.frame(shot.at_ms) <= first);
                let shot = &edit.shots[next - 1];
                let mut end = (first + remaining).min(span[1]);
                if let Some(change) = edit.shots.get(next) {
                    end = end.min(edit.frame(change.at_ms));
                }
                let range = Range { first, end };
                remaining -= end - first;
                first = end;
                Some(View {
                    left: &shot.angle,
                    right: shot.right.as_deref(),
                    program: true,
                    range,
                })
            })
        })
}

pub(crate) fn audio_input_limit(open_ranges: usize) -> Result<(usize, &'static str)> {
    use nix::sys::resource::{Resource, getrlimit};
    const RESERVED_FDS: usize = 24;
    const FDS_PER_INPUT: usize = 3;
    const MIN_CPU_BUDGET: usize = 24;
    let (files, _) = getrlimit(Resource::RLIMIT_NOFILE)?;
    let files = usize::try_from(files).unwrap_or(usize::MAX);
    let descriptors = files
        .saturating_sub(RESERVED_FDS)
        .saturating_sub(open_ranges)
        / FDS_PER_INPUT;
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let cpu_budget = (2 * cpus).max(MIN_CPU_BUDGET);
    Ok(if descriptors < cpu_budget {
        (descriptors, "open-file limit")
    } else {
        (cpu_budget, "CPU budget")
    })
}

fn layers<'a>(plan: &'a Assembly, range: Range) -> impl Iterator<Item = &'a Layer<'a>> {
    plan.audio
        .iter()
        .take_while(move |l| l.at < range.end)
        .filter(move |l| l.at + l.length > range.first)
}

fn audio_inputs<'a>(
    plan: Option<&'a Assembly<'a>>,
    microphones: &[&'a str],
    range: Range,
    open_ranges: usize,
) -> Result<(usize, BTreeSet<&'a str>, bool)> {
    let mut required = BTreeSet::new();
    let mut program = plan.is_none();
    let mut peak = if program { microphones.len() } else { 0 };
    let mut at = 0;
    if let Some(plan) = plan {
        let mut active = BinaryHeap::new();
        let mut count = 0;
        for layer in layers(plan, range) {
            while let Some(&Reverse((stop, weight))) = active.peek() {
                if stop > layer.at {
                    break;
                }
                active.pop();
                count -= weight;
            }
            let weight = if let Some(id) = layer.source {
                required.insert(id);
                1
            } else {
                program = true;
                microphones.len()
            };
            active.push(Reverse((layer.at + layer.length, weight)));
            count += weight;
            if count > peak {
                peak = count;
                at = layer.at.max(range.first);
            }
        }
    }
    let (limit, constraint) = audio_input_limit(open_ranges)?;
    if peak > limit {
        let advice = if constraint == "open-file limit" && open_ranges > 0 {
            "Raise the open-file limit or render fewer, larger ranges"
        } else {
            "Reduce overlapping sounds or microphones"
        };
        return Err(format!(
            "mix needs {peak} simultaneous audio inputs at sample {at} on the 48 kHz output clock. \
             The {constraint} allows {limit}. {advice}"
        )
        .into());
    }
    if program {
        required.extend(microphones);
    }
    Ok((peak, required, program))
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

impl crate::VideoInput {
    pub(crate) fn selection(
        self,
        rate: [u64; 2],
        origin_ms: i64,
        first: u64,
        skip: u64,
    ) -> (u64, String) {
        let [n, d] = rate;
        let (seek_ms, trim) = camera_seek(first, rate);
        let lead = 1000_u64.saturating_sub(trim * 1000 * d / n);
        let anchor = origin_ms + seek_ms as i64;
        let seek = anchor.saturating_sub(lead as i64);
        let start = if self.linear || seek < 1000 {
            0
        } else {
            seek as u64
        };
        let (shift, duration) = self.shift(anchor, start, d);
        let trim = trim + skip;
        (
            start,
            format!(
                "{shift}fps={n}/{duration}:start_time=0,trim=start_frame={trim},setpts=PTS-STARTPTS"
            ),
        )
    }

    fn decoder_shift(self, seek_ms: u64) -> i128 {
        let [num, den] = self.time_base.map(i128::from);
        let tick = num * 1_000_000;
        let at = i128::from(self.origin_us) + i128::from(seek_ms) * 1000;
        let decoded = at.max(i128::from(self.decoder_start_us));
        crate::nearest_tick(decoded * den, tick) * tick
    }

    fn shift(self, start_ms: i64, seek_ms: u64, duration: u64) -> (String, u64) {
        let den = i128::from(self.time_base[1]);
        let shift = (i128::from(self.origin_us) + i128::from(start_ms) * 1000) * den;
        let rounded = self.decoder_shift(seek_ms);
        let [fraction, scale] = self.origin_fraction_us;
        let error = (rounded - shift) * scale - fraction * den;
        let units = 1_000_000 * scale;
        let divisor = gcd(error.abs(), units);
        let factor = units / divisor;
        let hz = den * factor;
        const MAX_SOURCE_SECONDS: i128 = 2 * 24 * 60 * 60 + 1;
        let correction = error / divisor;
        if error == 0 {
            (String::new(), duration)
        } else if hz <= i128::from(i32::MAX) {
            (format!("settb=1/{hz},setpts=PTS{correction:+},"), duration)
        } else if i128::from(duration) * factor <= i128::from(i32::MAX)
            && hz * MAX_SOURCE_SECONDS <= i128::from(i64::MAX)
        {
            (
                format!("settb=1/{den},setpts=PTS*{factor}{correction:+},"),
                duration * factor as u64,
            )
        } else {
            let ticks = crate::nearest_tick(error, units);
            (format!("settb=1/{den},setpts=PTS{ticks:+},"), duration)
        }
    }
}

pub(crate) fn camera_seek(first: u64, [n, d]: [u64; 2]) -> (u64, u64) {
    let stride = n / gcd(n.into(), (1000 * d).into()) as u64;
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

fn gate_filter(gate: &Gate, index: usize, samples: u64) -> String {
    let threshold = 10f64.powf(gate.threshold_db / 20.);
    let attack = gate.attack_ms * 48;
    let release = gate.release_ms * 48;
    let open = attack + gate.hold_ms * 48;
    let lookahead = attack - 1;
    let unity = attack * release;
    let update_deadline = format!("if(gte(abs(val(0)),{threshold}),st(0,n+{open}))");
    let step = format!("if(lt(n,ld(0)),{release},-{attack})");
    let gain = format!("st(1,clip(ld(1)+{step},0,{unity}))/{unity}");
    format!(
        ",atrim=end_sample={samples},asplit[dry{index}][key{index}];\
         [key{index}]apad=pad_len={lookahead},aeval='{update_deadline};{gain}':c=same,\
         atrim=start_sample={lookahead},asetpts=PTS-STARTPTS[env{index}];\
         [dry{index}][env{index}]amultiply"
    )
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
        file: File,
        input: crate::VideoInput,
        id: &str,
        edit: &Edit,
        origin_ms: u64,
        range: &Range,
    ) -> Result<Camera> {
        let source = &edit.sources[id];
        let [w, h] = edit.size;
        let center = source.center_pct.unwrap_or(50);
        let matrix = input.matrix;
        let scale = format!(
            "scale={w}:{h}{matrix}:eval=frame:force_original_aspect_ratio=decrease:force_divisible_by=2:out_color_matrix=bt709:out_range=tv,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:eval=frame,format=yuv420p"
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
            let (start, select) = input.selection(edit.rate, origin_ms as i64, range.first, 0);
            let filters = format!("{select},{scale}");
            camera.decoder = Some(Decoder::start(self.grid_decoder(file, start).args([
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

    fn filter_graph(cmd: &mut Command, mappings: Vec<FdMapping>, filters: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        if filters.len() >= 128 * 1024 {
            use nix::sys::memfd::{MFdFlags, memfd_create};
            let mut graph = File::from(memfd_create("clive-filters", MFdFlags::MFD_CLOEXEC)?);
            graph.write_all(filters.as_bytes())?;
            graph.rewind()?;
            let fd = mappings.len() as i32 + 3;
            let mut mappings = mappings;
            mappings.push(FdMapping {
                parent_fd: graph.into(),
                child_fd: fd,
            });
            cmd.fd_mappings(mappings)?
                .args(["-/filter_complex", &format!("pipe:{fd}")]);
            return Ok(());
        }
        cmd.fd_mappings(mappings)?
            .args(["-filter_complex", filters]);
        Ok(())
    }

    fn dialogue(
        cmd: &mut Command,
        inputs: &Originals,
        first_input: usize,
        mappings: &mut Vec<FdMapping>,
    ) -> Result<String> {
        let mut filters = String::new();
        let mut labels = String::new();
        let edit = inputs.edit();
        let count = inputs.microphones.len();
        for &id in &inputs.microphones {
            let file = inputs.open(id)?;
            let s = &edit.sources[id];
            let gain = s.gain_db.unwrap();
            let index = mappings.len() + first_input;
            let fd = mappings.len() as i32 + 3;
            mappings.push(FdMapping {
                parent_fd: file.into(),
                child_fd: fd,
            });
            cmd.args(["-threads", "2", "-protocol_whitelist", "fd"]);
            let start = s.first_sample(edit);
            let clock = inputs.audio_clocks[id];
            let seek = clock.configure(cmd, if edit.audio.is_none() { start / 48 } else { 0 });
            cmd.args(["-fd", &fd.to_string(), "-i", "fd:"]);
            let mono = AudioClock::mono_filter(48_000, start - seek * 48, index);
            filters.push_str(&format!("[{index}:a:0]{mono}"));
            if s.pad_silence {
                filters.push_str(&format!(",apad=whole_len={}", edit.uncut_samples()));
            }
            filters.push_str(&format!(",highpass=f=70,volume={gain:.8}dB"));
            if !s.gain_points.is_empty() {
                let db = envelope(&s.gain_points, edit.start_sample());
                filters.push_str(&format!(",aeval='val(0)*pow(10,({db})/20)':c=same"));
            }
            if let Some(gate) = &s.gate {
                filters.push_str(&gate_filter(gate, index, edit.uncut_samples()));
            }
            filters.push_str(&format!(
                ",acompressor=threshold=0.12:ratio=2.5:attack=8:release=180:makeup=1.4[a{index}];"
            ));
            labels.push_str(&format!("[a{index}]"));
        }
        filters.push_str(&format!(
            "{labels}amix=inputs={count}:normalize=0:duration=shortest"
        ));
        Ok(filters)
    }

    fn encoder(
        &self,
        project: &Project,
        audio: AudioInput<'_>,
        range: &Range,
        export: Output,
        total: u64,
    ) -> Result<Command> {
        let edit = project.edit();
        let [w, h] = edit.size;
        let [n, d] = edit.rate;
        let preset = export.preset();
        let video = preset.default_crf().is_some();
        let mut cmd = self.encode_command();
        if matches!(export, Output::Assemble(..)) {
            cmd.args(["-f", "ivf", "-i", "pipe:0"]);
        } else if video {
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
        let (first, end) = if video {
            (edit.samples(range.first), edit.samples(range.end))
        } else {
            (range.first, range.end)
        };

        let mut origin = 0;
        let mut mappings = vec![];
        let mut filters = match audio {
            AudioInput::Dialogue(inputs) => {
                Self::dialogue(&mut cmd, inputs, usize::from(video), &mut mappings)?
            }
            AudioInput::Story { stream, start } => {
                origin = start;
                mappings.push(FdMapping {
                    parent_fd: stream.into(),
                    child_fd: 3,
                });
                cmd.args(["-f", "f32le", "-ar", "48000", "-ac", "1", "-i", "pipe:3"]);
                format!("[{}:a:0]aformat=channel_layouts=mono", usize::from(video))
            }
        };
        filters.push_str(&format!(",volume={:.8}dB", edit.master_db));
        let ceiling = match edit.master_limiter {
            MasterLimiter::Legacy => Some(0.72),
            MasterLimiter::Off => None,
            MasterLimiter::CeilingDb(db) => Some(10f64.powf(db / 20.)),
        };
        if let Some(limit) = ceiling {
            filters.push_str(&format!(",alimiter=limit={limit}:level=0:latency=1"));
        }
        if edit.storyline.is_none() {
            splice(edit, &mut filters);
        }
        let fade = edit.fade_ms * 48;
        if fade > 0 {
            if origin > 0 {
                filters.push_str(&format!(",asetpts=PTS+{origin}"));
            }
            filters.push_str(&format!(
                ",afade=t=in:ss=0:ns={fade},afade=t=out:ss={}:ns={fade}",
                total.saturating_sub(fade)
            ));
        }
        filters.push_str(&format!(
            ",atrim=start_sample={}:end_sample={},asetpts=PTS-STARTPTS[mix]",
            first - origin,
            end - origin
        ));
        if video {
            cmd.args(["-r", &format!("{n}/{d}")]);
        }
        let settings = match export {
            Output::Assemble(..) => {
                Self::filter_graph(&mut cmd, mappings, &filters)?;
                cmd.args([
                    "-map",
                    "0:v:0",
                    "-map",
                    "[mix]",
                    "-map_metadata",
                    "-1",
                    "-map_chapters",
                    "-1",
                    "-c:v",
                    "copy",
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
                ]);
                return Ok(cmd);
            }
            Output::Render(settings, _) => settings,
        };
        if let Output::Render(_, Some([first, end])) = export
            && matches!(preset, Preset::CpuFallback)
        {
            cmd.args([
                "-metadata",
                &format!("CLIVE_RANGE={}:{first}:{end}", project.render_id()?),
            ]);
        }
        if let Some(crf) = settings.crf {
            filters.push_str(";[0:v]format=yuv420p");
            if fade > 0 {
                let start = (total - fade) as f64 / 48000.;
                let duration = edit.fade_ms.max((1000 * d).div_ceil(n));
                filters.push_str(&format!(",setpts=PTS+{},fade=in:st=0:d={duration}ms,fade=out:st={start:.6}:d={duration}ms,setpts=PTS-STARTPTS",range.first));
            }
            let preview = matches!(preset, Preset::Preview);
            if preview && w > 640 {
                filters.push_str(",scale=640:-2");
            }
            filters.push_str("[picture]");
            cmd.args([
                "-map",
                "[picture]",
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                if preview { "7" } else { "4" },
                "-row-mt",
                "1",
                "-tile-columns",
                "2",
                "-threads:v",
                "12",
                "-g",
                "150",
                "-crf",
                &crf.to_string(),
                "-b:v",
                "0",
            ]);
        }
        Self::filter_graph(&mut cmd, mappings, &filters)?;
        cmd.args([
            "-map",
            "[mix]",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-c:a",
            preset.audio_encoder(),
            "-ar",
            "48000",
        ]);
        if let Some(kbps) = settings.audio_kbps {
            cmd.args(["-b:a", &format!("{kbps}k")]);
        }
        if matches!(preset, Preset::Wav) {
            cmd.args(["-rf64", "auto"]);
        }
        if matches!(preset, Preset::Mp4 | Preset::M4a) {
            cmd.args(["-movie_timescale", "48000"]);
        }
        if matches!(preset, Preset::M4a) {
            cmd.args(["-brand", "M4A "]);
        }
        cmd.args(["-f", preset.muxer()]);
        Ok(cmd)
    }

    fn layer(&self, inputs: &Originals, layer: &Layer, skip: u64) -> Result<Decoder> {
        let mut cmd = self.encode_command();
        let mut mappings = vec![];
        let mut filters = if let Some(id) = layer.source {
            inputs.audio_clocks[id].configure(&mut cmd, 0);
            cmd.stdin(inputs.open(id)?).args([
                "-threads",
                "2",
                "-protocol_whitelist",
                "fd",
                "-i",
                "fd:",
            ]);
            format!("[0:a:0]{}", AudioClock::mono_filter(48_000, 0, 0))
        } else {
            let mut chain = Self::dialogue(&mut cmd, inputs, 0, &mut mappings)?;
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
        if skip > 0 {
            filters.push_str(&format!(",atrim=start_sample={skip}"));
        }
        filters.push_str("[clip]");
        Self::filter_graph(&mut cmd, mappings, &filters)?;
        Decoder::start(cmd.args(["-map", "[clip]", "-f", "f32le", "pipe:1"]))
    }

    fn soundtrack(
        &self,
        inputs: &Originals,
        plan: &Assembly,
        mut pipe: UnixStream,
        range: Range,
    ) -> Result<()> {
        let mut upcoming = layers(plan, range).peekable();
        let mut active = Vec::new();
        let mut pos = range.first;
        let end = range.end;
        let mut bytes = [0; 4096 * 4];
        while pos < end {
            while let Some(layer) = upcoming.next_if(|l| l.at <= pos) {
                active.push((layer, self.layer(inputs, layer, pos - layer.at)?));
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

    fn pictures<'a>(
        &self,
        inputs: &Originals,
        mut views: impl Iterator<Item = View<'a>> + Clone,
        mut pipe: impl Write,
    ) -> Result<()> {
        let edit = inputs.edit();
        let [w, h] = edit.size;
        let mut pair = Vec::new();
        let mut video_inputs = BTreeMap::new();
        let mut cameras = BTreeMap::new();
        while let Some(view) = views.next() {
            for id in std::iter::once(view.left).chain(view.right) {
                if cameras.contains_key(id) {
                    continue;
                }
                let mut file = inputs.open(id)?;
                let input = match video_inputs.entry(id) {
                    std::collections::btree_map::Entry::Occupied(e) => *e.get(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        *e.insert(self.video_input(&mut file, id)?)
                    }
                };
                let origin = view.origin(edit, id)?;
                let mut run = view.range;
                for next in views.clone() {
                    if !next.continues(id, view.program, run.end) {
                        break;
                    }
                    run.end = next.range.end;
                }
                let camera = self.camera(file, input, id, edit, origin, &run)?;
                cameras.insert(id, (run.end, camera));
            }
            for _ in view.range.first..view.range.end {
                for (id, (_, camera)) in &mut cameras {
                    camera.read().map_err(|e| format!("{id}: {e}"))?;
                }
                let left = &cameras[view.left].1;
                if let Some(right) = view.right {
                    pair.resize((w * h * 3 / 2) as usize, 0);
                    left.half(&mut pair, edit.size, false);
                    cameras[right].1.half(&mut pair, edit.size, true);
                    pipe.write_all(&pair)?;
                } else {
                    pipe.write_all(&left.pixels)?;
                }
            }
            cameras.retain(|_, (end, _)| *end > view.range.end);
        }
        Ok(())
    }

    /// Render a complete project or a half-open range on the assembled output.
    /// Audio-only exports use 48 kHz sample bounds. Video exports use picture frames.
    /// Check original files and peak concurrent audio inputs for the requested range,
    /// including preroll and lookahead when limiting is enabled. Report distinct
    /// source keys, peak picture and audio inputs, and decoded sound peaks.
    /// Exceeding `max_true_peak_db` fails the render before publication.
    /// Supply a fresh, seekable file from [Directory::create].
    pub fn render(
        &self,
        project: &Project,
        src: &Directory,
        output: File,
        settings: impl Into<Export>,
        span: Option<[u64; 2]>,
    ) -> Result<Value> {
        self.export(
            project,
            src,
            output,
            Output::Render(settings.into(), span),
            project.edit().max_true_peak_db,
        )
    }

    pub(crate) fn prediction(
        &self,
        project: &Project,
        src: &Directory,
        work: &Directory,
        span: Option<[u64; 2]>,
    ) -> Result<File> {
        let mut file = work.scratch()?;
        let preset = if project.edit().audio.is_some() {
            Preset::Wav
        } else {
            Preset::Preview
        };
        self.export(
            project,
            src,
            file.try_clone()?,
            Output::Render(preset.into(), span),
            None,
        )?;
        file.rewind()?;
        Ok(file)
    }

    /// Copy ordered, contiguous cpu-fallback WebM ranges from the work directory
    /// and mix the full project audio from originals. Supply a fresh file from [Directory::create].
    pub fn assemble(
        &self,
        project: &Project,
        src: &Directory,
        work: &Directory,
        output: File,
        parts: &[String],
    ) -> Result<Value> {
        if parts.len() < 2 {
            return Err("supply at least two rendered ranges".into());
        }
        self.export(
            project,
            src,
            output,
            Output::Assemble(work, parts),
            project.edit().max_true_peak_db,
        )
    }

    fn export(
        &self,
        project: &Project,
        src: &Directory,
        mut output: File,
        export: Output,
        max_true_peak_db: Option<f64>,
    ) -> Result<Value> {
        let timer = Instant::now();
        let edit = project.edit();
        let preset = export.preset();
        let video = preset.default_crf().is_some();
        let preview = matches!(preset, Preset::Preview);
        let (span, part_count) = match export {
            Output::Render(_, span) => (span, 0),
            Output::Assemble(_, parts) => (None, parts.len()),
        };
        if edit.audio.is_some() && video {
            return Err("choose wav or m4a for an audio-only edit".into());
        }
        let plan = edit.assembly()?;
        let (frames, samples) = match &plan {
            Some(p) => (p.frames, p.samples),
            None => edit.base_duration()?,
        };
        let total = if video { frames } else { samples };
        let [first, end] = span.unwrap_or([0, total]);
        if first >= end || end > total {
            return Err("invalid output range".into());
        }
        let clock = |n| if video { edit.samples(n) } else { n };
        let mut inputs = project.originals(src, preview);
        let range = Range { first, end };
        const LIMITER_PREROLL: u64 = 48_000;
        const LIMITER_LOOKAHEAD: u64 = 240;
        let mix = if edit.master_limiter == MasterLimiter::Off {
            Range {
                first: clock(first),
                end: clock(end),
            }
        } else {
            Range {
                first: clock(first).saturating_sub(LIMITER_PREROLL),
                end: (clock(end) + LIMITER_LOOKAHEAD).min(samples),
            }
        };
        let (peak_audio, mut required, uses_program) =
            audio_inputs(plan.as_ref(), &inputs.microphones, mix, part_count)?;
        let caps = self.capabilities()?;
        let copy_video = matches!(export, Output::Assemble(..));
        caps.require(preset, copy_video)?;
        if uses_program && edit.sources.values().any(|s| s.gate.is_some()) && !caps.mic_gate {
            return Err("microphone gates need amultiply, run scripts/build-media".into());
        }
        for &id in &required {
            inputs
                .audio_clocks
                .insert(id, Self::audio_clock(&self.probe(inputs.open(id)?)?)?);
        }
        let ranges = match export {
            Output::Render(..) => Vec::new(),
            Output::Assemble(work, parts) => self.open_ranges(project, work, parts, frames)?,
        };
        let program = [Picture {
            source: None,
            at: 0,
            from: 0,
            length: frames,
        }];
        let pieces = if !video || copy_video {
            &[][..]
        } else {
            plan.as_ref().map_or(program.as_slice(), |p| &p.picture)
        };
        let views = views(edit, pieces, range);
        let mut peak_picture = 0;
        for view in views.clone() {
            required.insert(view.left);
            required.extend(view.right);
            peak_picture = peak_picture.max(1 + usize::from(view.right.is_some()));
        }
        for &id in &required {
            if !inputs.audio_clocks.contains_key(id) {
                inputs.open(id)?;
            }
        }
        let (audio, writer) = if let Some(ref plan) = plan {
            let (reader, writer) = UnixStream::pair()?;
            (
                AudioInput::Story {
                    stream: reader,
                    start: mix.first,
                },
                Some((plan, writer)),
            )
        } else {
            (AudioInput::Dialogue(&inputs), None)
        };
        let mut child = self
            .encoder(project, audio, &range, export, samples)?
            .arg("fd:")
            .stdin(if video { Stdio::piped() } else { Stdio::null() })
            .stdout(output.try_clone()?)
            .stderr(Stdio::piped())
            .spawn()?;
        let stderr = child.stderr.take().unwrap();
        let log = std::thread::spawn(move || std::io::read_to_string(stderr));
        let picture_pipe = child.stdin.take();
        let encoder = Mutex::new(child);
        let stop = || {
            let _ = encoder.lock().unwrap().kill();
        };
        let (sent, sound) = std::thread::scope(|scope| {
            let inputs = &inputs;
            let audio = writer.map(|(plan, pipe)| {
                scope.spawn(move || {
                    self.soundtrack(inputs, plan, pipe, mix)
                        .inspect_err(|_| stop())
                })
            });
            let sent = picture_pipe.map_or(Ok(()), |pipe| match export {
                Output::Render(..) => self.pictures(inputs, views, pipe),
                Output::Assemble(..) => self.copy_ranges(ranges, edit.rate, frames, pipe),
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
        let expected_frames = copy_video.then_some(frames);
        let expected = clock(end) - clock(first);
        let aac = matches!(preset, Preset::Mp4 | Preset::M4a);
        if aac {
            self.verify_mp4(&mut output, expected, video.then_some(end - first))?;
        }
        let audio = self.measure_render(output, expected_frames)?;
        if audio.samples != expected && !(aac && audio.samples == expected.next_multiple_of(1024)) {
            return Err(format!(
                "decoded {} audio samples, expected {expected}. Check microphone coverage",
                audio.samples
            )
            .into());
        }
        if let Some(max) = max_true_peak_db
            && audio.true_peak_db > max
        {
            return Err(format!(
                "decoded true peak {} dBTP exceeds {max} dBTP. Lower master_db or set master_limiter to a lower ceiling_db",
                audio.true_peak_db
            ).into());
        }
        let mut report = json!({
            "revision":project.revision, "samples":expected,"elapsed_ms":timer.elapsed().as_millis(),
            "sample_peak_db":audio.sample_peak_db, "true_peak_db":audio.true_peak_db,
            "master_limiter":edit.master_limiter,"max_true_peak_db":max_true_peak_db,
            "sources_used":required.len(), "peak_audio_inputs":peak_audio, "peak_picture_inputs":peak_picture
        });
        if let Output::Render(settings, _) = export {
            report["export"] = json!(settings);
        }
        if audio.samples != expected {
            report["decoded_samples"] = json!(audio.samples);
        }
        if video {
            report["frames"] = json!(end - first);
        }
        if let Output::Assemble(_, parts) = export {
            report["ranges"] = json!(parts.len());
            report["video"] = json!("copy");
        }
        Ok(report)
    }

    fn verify_mp4(&self, output: &mut File, expected: u64, frames: Option<u64>) -> Result<()> {
        let meta = self.probe_and_rewind(output)?;
        let streams = meta["streams"].as_array().ok_or("missing export streams")?;
        let audio = match (frames, streams.as_slice()) {
            (Some(count), [video, audio]) if video["codec_name"] == "vp9" => {
                let actual = video["nb_frames"].as_str().and_then(|n| n.parse().ok());
                if actual != Some(count) {
                    return Err(
                        format!("expected {count} VP9 frames, got {}", video["nb_frames"]).into(),
                    );
                }
                audio
            }
            (None, [audio]) => audio,
            _ => return Err("unexpected MP4 streams".into()),
        };
        if audio["codec_name"] != "aac"
            || audio["channels"] != 1
            || audio["sample_rate"] != "48000"
            || audio["time_base"] != "1/48000"
        {
            return Err("expected mono AAC at 48 kHz".into());
        }
        if audio["duration_ts"] != expected {
            return Err(format!(
                "AAC track contains {} samples, expected {expected}. Check microphone coverage",
                audio["duration_ts"]
            )
            .into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::VideoInput;
    use serde_json::json;

    #[test]
    fn half_rate_ties_survive_rounding_of_video_and_audio_origins() {
        for (time_base, pts, origin_us) in [("1/60000", 2002, 33_367), ("1/48000", 3200, 66_667)] {
            let streams = [json!({"time_base":time_base, "start_pts":pts})];
            let input = VideoInput {
                matrix: "",
                time_base: [1, 60_000],
                origin_us,
                decoder_start_us: origin_us,
                linear: false,
                origin_fraction_us: crate::origin_fraction_us(&streams, origin_us),
            };
            assert_eq!(input.shift(1000, 1000, 1), (String::new(), 1));
        }
    }
}
