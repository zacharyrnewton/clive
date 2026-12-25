mod analysis;
mod assembly;
mod project;
mod render;
mod speech;
mod workspace;

pub use analysis::scan::{Scan, Track};
pub use analysis::verify::Verification;
pub use assembly::{Clip, Cutaway, Sound};
pub use project::{
    AudioTimeline, Batch, Change, Edit, GainPoint, Gate, MasterLimiter, Project, RevisionConflict,
    Shot, Source,
};
pub use render::{Export, Preset};
pub use workspace::Directory;

use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env,
    fs::File,
    io::{Seek, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy)]
struct VideoInput {
    matrix: &'static str,
    time_base: [u32; 2],
    origin_us: i64,
    origin_fraction_us: [i128; 2],
    decoder_start_us: i64,
    linear: bool,
}

fn origin_us(meta: &Value) -> Result<i64> {
    let start = meta["format"]["start_time"].as_str().unwrap_or("0.000000");
    let (seconds, micros) = start
        .split_once('.')
        .filter(|(_, fraction)| fraction.len() == 6 && fraction.bytes().all(|b| b.is_ascii_digit()))
        .ok_or("expected container start in seconds with six decimal places")?;
    Ok(format!("{seconds}{micros}").parse()?)
}

fn video_stream(meta: &Value) -> Result<&Value> {
    meta["streams"]
        .as_array()
        .and_then(|streams| streams.iter().find(|s| s["codec_type"] == "video"))
        .ok_or_else(|| "missing video stream".into())
}

fn stream_start_us(stream: &Value, origin: i64) -> Result<i64> {
    let (Some(pts), Some(base)) = (stream["start_pts"].as_i64(), time_base(stream)) else {
        return Ok(origin);
    };
    let [num, den] = base.map(i128::from);
    Ok(nearest_tick(i128::from(pts) * num * 1_000_000, den).try_into()?)
}

fn decoder_start_us(meta: &Value, stream: &Value, origin: i64) -> Result<i64> {
    match meta["format"]["format_name"].as_str() {
        Some("mpegts" | "mpeg" | "ogg") if !meta["format"]["start_time"].is_null() => {
            stream_start_us(stream, origin)
        }
        _ => Ok(origin),
    }
}

#[derive(Clone, Copy)]
struct AudioClock {
    delay_us: i64,
    seek: AudioSeek,
}

#[derive(Clone, Copy)]
enum AudioSeek {
    Direct,
    FromStart,
    VideoIndex { start_us: i64, preroll_s: i64 },
}

impl AudioClock {
    fn configure(self, cmd: &mut Command, start_ms: i64) -> i64 {
        let seek = match self.seek {
            AudioSeek::Direct => start_ms,
            AudioSeek::FromStart => 0,
            AudioSeek::VideoIndex {
                start_us,
                preroll_s,
            } => {
                let earlier = (start_ms / 1000 - preroll_s).max(0) * 1000;
                if earlier * 1000 < start_us {
                    0
                } else {
                    earlier
                }
            }
        };
        if seek > 0 {
            cmd.args(["-ss", &format!("{seek}ms")]);
        }
        if self.delay_us > seek * 1000 {
            cmd.args(["-itsoffset", &format!("{}us", self.delay_us - seek * 1000)]);
        }
        seek
    }

    fn mono_filter(hz: usize, trim: i64, input: usize) -> String {
        let steady_interval = "gt(N,0)*lte(abs(PTS-N-ld(0)),SR/1000)";
        let confirmations = "if(lte(S,SR/20),2,1)";
        let confidence =
            format!("st(1,if({steady_interval},min(5,ld(1)+1),eq(ld(1),5)*(5-{confirmations})))");
        let accept_offset = "eq(N,0)+eq(ld(1),5)+gte(abs(ld(0)-ld(2)),SR/10)";
        let smoothed_offset = "ld(2)+(ld(0)-ld(2))*min(1,S/SR)*lt(ld(1),3)";
        let align = format!("aresample={hz}:async=1:first_pts=0:min_comp=0");
        let mut filter = format!(
            "asplit[signal{input}][clock{input}];\
             [signal{input}]asetpts='{confidence};st(0,PTS-N);\
             st(2,if({accept_offset},ld(0),{smoothed_offset}));N+round(ld(2))',\
             {align}:min_hard_comp=0.01:max_soft_comp=0.001,aformat=channel_layouts=mono[smooth{input}];\
             [clock{input}]{align}:min_hard_comp=0.001,aformat=channel_layouts=mono[coverage{input}];\
             [coverage{input}][smooth{input}]amix=inputs=2:weights='0 1':normalize=0:duration=first"
        );
        if trim < 0 {
            filter.push_str(&format!(",adelay={}S", -trim));
        } else if trim > 0 {
            filter.push_str(&format!(",atrim=start_sample={trim},asetpts=PTS-STARTPTS"));
        }
        filter
    }
}

fn time_base(stream: &Value) -> Option<[u32; 2]> {
    let (num, den) = stream["time_base"].as_str()?.split_once('/')?;
    let base = [num.parse().ok()?, den.parse().ok()?];
    (!base.contains(&0)).then_some(base)
}

fn audio_preroll_s(meta: &Value) -> u32 {
    meta["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|stream| stream["codec_type"] == "video")
        .filter_map(time_base)
        .map(|[num, den]| num.div_ceil(den))
        .max()
        .unwrap_or(1)
}

fn nearest_tick(value: i128, unit: i128) -> i128 {
    (value.abs() + unit / 2) / unit * value.signum()
}

fn origin_fraction_us(streams: &[Value], origin_us: i64) -> [i128; 2] {
    let origin = i128::from(origin_us);
    streams
        .iter()
        .filter_map(|stream| {
            let [num, den] = time_base(stream)?.map(i128::from);
            let start = i128::from(stream["start_pts"].as_i64()?) * num * 1_000_000;
            (nearest_tick(start, den) == origin).then_some([start - origin * den, den])
        })
        .min_by(|[a, b], [c, d]| (a * d).cmp(&(c * b)))
        .unwrap_or([0, 1])
}

/// Local inspection and editing operations backed by a verified media bundle.
pub struct Media {
    root: PathBuf,
}

#[derive(Default)]
struct Capabilities {
    mic_gate: bool,
    input_codecs: BTreeSet<String>,
    input_formats: BTreeSet<String>,
    encoders: BTreeSet<String>,
    muxers: BTreeSet<String>,
    bitstream_filters: BTreeSet<String>,
}

impl Capabilities {
    fn require(&self, preset: Preset, copy_video: bool) -> Result<()> {
        let require = |available: &BTreeSet<String>, name: &str, kind: &str| -> Result<()> {
            if !available.contains(name) {
                return Err(format!(
                    "missing {name} {kind} in media bundle, run scripts/build-media"
                )
                .into());
            }
            Ok(())
        };
        let audio = preset.audio_encoder();
        let codec = if audio == "libopus" { "opus" } else { audio };
        require(&self.encoders, audio, "encoder")?;
        require(&self.input_codecs, codec, "decoder")?;
        require(&self.muxers, preset.muxer(), "muxer")?;
        if preset.default_crf().is_some() {
            require(&self.input_codecs, "vp9", "decoder")?;
            if copy_video {
                require(&self.muxers, "ivf", "muxer")?;
                require(&self.encoders, "wrapped_avframe", "encoder")?;
            } else {
                require(&self.encoders, "libvpx-vp9", "encoder")?;
                require(&self.encoders, "rawvideo", "encoder")?;
                require(&self.muxers, "rawvideo", "muxer")?;
                require(&self.input_formats, "rawvideo", "demuxer")?;
                require(&self.input_codecs, "rawvideo", "decoder")?;
            }
            require(
                &self.bitstream_filters,
                "vp9_superframe",
                "bitstream filter",
            )?;
        }
        Ok(())
    }
}

fn input_codec(line: &str) -> Option<&str> {
    let mut fields = line.split_whitespace();
    if !matches!(fields.next()?.as_bytes(), [b'A' | b'V', _, _, b'.', _, _]) {
        return None;
    }
    let decoder = fields.next()?;
    let codec = line
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once(" (codec "))
        .map_or(decoder, |(_, name)| name);
    match codec {
        "=" | "anull" | "vnull" | "wrapped_avframe" | "wavesynth" => None,
        "av1" if decoder != "libdav1d" => None,
        _ => Some(codec),
    }
}

impl Media {
    /// Load the operator-selected local bundle and verify its build and protocol restrictions.
    pub fn bundled() -> Result<Self> {
        let root = if let Some(dir) = env::var_os("CLIVE_BUNDLE") {
            PathBuf::from(dir).canonicalize()?
        } else {
            env::current_exe()?
                .parent()
                .ok_or("missing executable directory")?
                .join("../media")
        };
        let media = Self { root };
        for name in ["ffmpeg", "ffprobe"] {
            let version =
                String::from_utf8(run(media.tool(name).arg("-version")).map_err(|e| {
                    format!("check the {name} bundle or run scripts/build-media: {e}")
                })?)?;
            if !version.starts_with(&format!("{name} version 8.1.4 "))
                || !version.contains("--disable-gpl")
                || !version.contains("--disable-nonfree")
                || !version.contains("--disable-version3")
                || !version.contains("--enable-shared")
                || !version.contains("--disable-network")
                || ["--enable-gpl", "--enable-nonfree", "--enable-version3"]
                    .iter()
                    .any(|flag| version.contains(flag))
            {
                return Err("unsupported media build, run scripts/build-media".into());
            }
            let listing =
                String::from_utf8(run(media.tool(name).args(["-hide_banner", "-protocols"]))?)?;
            let protocols: BTreeSet<_> = listing
                .lines()
                .filter(|l| l.starts_with(' '))
                .map(str::trim)
                .collect();
            if protocols != ["fd", "pipe"].into() {
                return Err("media bundle must support only fd and pipe protocols".into());
            }
        }
        Ok(media)
    }

    fn tool(&self, name: &str) -> Command {
        let mut cmd = Command::new(self.root.join("bin").join(name));
        cmd.env("LD_LIBRARY_PATH", self.root.join("lib"))
            .env("DYLD_LIBRARY_PATH", self.root.join("lib"))
            .env_remove("FFREPORT")
            .env("AV_LOG_FORCE_NOCOLOR", "1")
            .env("LC_ALL", "C")
            .stdin(Stdio::null());
        cmd
    }

    fn decode(&self, source: File, start_ms: u64) -> Command {
        Self::decode_input(self.decoder(source), start_ms, false)
    }

    fn decoder(&self, source: File) -> Command {
        let mut cmd = self.tool("ffmpeg");
        cmd.stdin(source).args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-xerror",
            "-threads",
            "4",
            "-filter_threads",
            "3",
            "-protocol_whitelist",
            "fd",
        ]);
        cmd
    }

    fn grid_decoder(&self, source: File, start_ms: u64) -> Command {
        let mut cmd = self.decoder(source);
        cmd.args(["-reinit_filter:v:0", "0"]);
        Self::decode_input(cmd, start_ms, true)
    }

    fn decode_input(mut cmd: Command, start_ms: u64, keep_preroll: bool) -> Command {
        if start_ms > 0 {
            cmd.args(["-ss", &format!("{start_ms}ms")]);
            if keep_preroll {
                cmd.arg("-noaccurate_seek");
            }
        }
        cmd.args(["-i", "fd:"]);
        cmd
    }

    fn decodable(&self) -> Result<BTreeSet<String>> {
        let decoders = String::from_utf8(run(self
            .tool("ffmpeg")
            .args(["-hide_banner", "-decoders"]))?)?;
        Ok(decoders
            .lines()
            .filter_map(input_codec)
            .map(str::to_owned)
            .collect())
    }

    /// Return stream and container metadata from an open source.
    pub fn probe(&self, source: File) -> Result<Value> {
        let entries = concat!(
            "format=duration,start_time,size,format_name:format_tags=CLIVE_RANGE:",
            "stream=index,codec_type,codec_name,bit_rate,width,height,pix_fmt,start_time,start_pts,duration,",
            "time_base,r_frame_rate,avg_frame_rate,sample_rate,channels,nb_frames,duration_ts,bits_per_sample,bits_per_raw_sample,",
            "color_space,color_range,color_transfer,color_primaries,sample_aspect_ratio,field_order:stream_side_data=rotation"
        );
        let data = run(self.tool("ffprobe").stdin(source).args([
            "-v",
            "error",
            "-protocol_whitelist",
            "fd",
            "-show_entries",
            entries,
            "-of",
            "json",
            "fd:",
        ]))?;
        Ok(serde_json::from_slice(&data)?)
    }

    /// Write one PNG at or after the requested source time.
    pub fn frame(
        &self,
        mut source: File,
        start_ms: u64,
        width: u32,
        mut output: File,
    ) -> Result<()> {
        if !(16..=4096).contains(&width) {
            return Err("frame width must be 16..4096".into());
        }
        let meta = self.probe_and_rewind(&mut source)?;
        let matrix = Self::picture_matrix(&meta, None)?;
        let start = i64::try_from(start_ms)?
            .checked_mul(1000)
            .ok_or("invalid frame time")?;
        let fine = time_base(video_stream(&meta)?)
            .is_some_and(|[n, d]| u64::from(d) > u64::from(n) * 1_000_000);
        let trim = start - i64::from(fine);
        let bytes = run(self.scan_input(source, &meta, start_ms, false).args([
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-vf",
            &format!("settb=1/1000000,trim=start_pts={trim},scale={width}:-2{matrix}"),
            "-c:v",
            "png",
            "-f",
            "image2pipe",
            "pipe:1",
        ]))?;
        if bytes.is_empty() {
            return Err("no frame at this time".into());
        }
        output.write_all(&bytes)?;
        Ok(())
    }

    fn probe_and_rewind(&self, source: &mut File) -> Result<Value> {
        let meta = self.probe(source.try_clone()?)?;
        source.rewind()?;
        Ok(meta)
    }

    fn picture_matrix(meta: &Value, camera: Option<&str>) -> Result<&'static str> {
        let video = video_stream(meta)?;
        if let Some(id) = camera {
            project::check_picture(video, id)?;
        }
        let hd = video["width"].as_u64().unwrap_or(0) >= 1280
            || video["height"].as_u64().unwrap_or(0) >= 720;
        Ok(
            if hd
                && video["color_space"].is_null()
                && video["codec_name"] != "mjpeg"
                && video["pix_fmt"]
                    .as_str()
                    .is_some_and(|p| p.starts_with("yuv"))
            {
                ":in_color_matrix=bt709"
            } else {
                ""
            },
        )
    }

    fn audio_clock(meta: &Value) -> Result<AudioClock> {
        let format = &meta["format"];
        let origin = origin_us(meta)?;
        let streams = meta["streams"].as_array().ok_or("missing streams")?;
        let audio = streams
            .iter()
            .find(|s| s["codec_type"] == "audio")
            .ok_or("missing audio stream")?;
        let delay_us = decoder_start_us(meta, audio, origin)?
            .checked_sub(origin)
            .ok_or("invalid audio start")?;
        let mut seek = AudioSeek::Direct;
        let name = format["format_name"].as_str().unwrap_or_default();
        if matches!(name, "matroska,webm" | "mpeg") {
            seek = AudioSeek::FromStart;
        } else {
            let mut latest = None;
            for video in streams.iter().filter(|s| s["codec_type"] == "video") {
                let start = stream_start_us(video, origin)?
                    .checked_sub(origin)
                    .ok_or("invalid video start")?;
                latest = latest.max(Some(start));
            }
            if let Some(start_us) = latest {
                seek = AudioSeek::VideoIndex {
                    start_us,
                    preroll_s: i64::from(audio_preroll_s(meta)),
                };
            }
        }
        Ok(AudioClock { delay_us, seek })
    }

    fn mono_decoder(&self, mut source: File, start_ms: u64, hz: usize) -> Result<Command> {
        if start_ms > i64::MAX as u64 / 1000 {
            return Err("audio start exceeds the decoder clock".into());
        }
        let clock = Self::audio_clock(&self.probe_and_rewind(&mut source)?)?;
        let mut cmd = self.decoder(source);
        let seek = clock.configure(&mut cmd, start_ms as i64);
        let trim = (start_ms as i64 - seek) * (hz as i64 / 1000);
        cmd.args([
            "-i",
            "fd:",
            "-map",
            "0:a:0",
            "-af",
            &AudioClock::mono_filter(hz, trim, 0),
            "-f",
            "f32le",
        ]);
        Ok(cmd)
    }

    fn video_input(&self, source: &mut File, camera: &str) -> Result<VideoInput> {
        Self::video_metadata(&self.probe_and_rewind(source)?, camera)
    }

    fn video_metadata(meta: &Value, id: &str) -> Result<VideoInput> {
        let streams = meta["streams"].as_array().ok_or("missing streams")?;
        let video = video_stream(meta)?;
        let origin_us = origin_us(meta)?;
        Ok(VideoInput {
            time_base: time_base(video).ok_or("invalid video time base")?,
            decoder_start_us: decoder_start_us(meta, video, origin_us)?,
            linear: matches!(
                meta["format"]["format_name"].as_str(),
                Some("mpegts" | "mpeg" | "ogg")
            ),
            origin_us,
            origin_fraction_us: origin_fraction_us(streams, origin_us),
            matrix: Self::picture_matrix(meta, Some(id))?,
        })
    }

    /// Verify the bundle and report input formats, audio and video codecs,
    /// export presets, encoders, the simultaneous audio input budget and
    /// availability of microphone gating and local speech files.
    pub fn doctor(&self) -> Result<Value> {
        let caps = self.capabilities()?;
        let mut presets = Vec::new();
        let mut unavailable = std::collections::BTreeMap::new();
        for preset in [
            Preset::Preview,
            Preset::CpuFallback,
            Preset::Wav,
            Preset::Mp4,
            Preset::M4a,
        ] {
            match caps.require(preset, false) {
                Ok(()) => presets.push(preset),
                Err(error) => {
                    unavailable.insert(preset, error.to_string());
                }
            }
        }
        let encoders = ["libvpx-vp9", "libopus", "pcm_s24le", "aac"]
            .into_iter()
            .filter(|name| caps.encoders.contains(*name))
            .collect::<Vec<_>>();
        Ok(json!({
            "ffmpeg":"8.1.4", "input_codecs":caps.input_codecs, "input_formats":caps.input_formats,
            "audio_input_limit":render::audio_input_limit(0)?.0,
            "mic_gate":caps.mic_gate,
            "presets":presets, "unavailable_presets":unavailable,
            "encoders":encoders, "speech_files":speech::directory().is_ok()
        }))
    }

    fn capabilities(&self) -> Result<Capabilities> {
        let mut caps = Capabilities {
            input_codecs: self.decodable()?,
            ..Default::default()
        };
        for codec in "flac pcm_s24be alac vorbis prores dnxhd av1 pcm_f32le".split_whitespace() {
            if !caps.input_codecs.contains(codec) {
                return Err(format!(
                    "missing {codec} decoder in media bundle, run scripts/build-media"
                )
                .into());
            }
        }
        for (option, required) in [
            ("-encoders", "pcm_f32le pcm_s16le"),
            (
                "-demuxers",
                "mov matroska mp3 flac wav aiff caf ogg avi mxf mpegts ivf f32le",
            ),
            ("-muxers", "f32le null"),
            ("-bsfs", ""),
            (
                "-filters",
                "select settb scale pad format fps trim setpts atrim asetpts aresample aformat highpass volume acompressor alimiter amix asplit afade aeval adelay apad concat fade astats ebur128 blackdetect freezedetect",
            ),
        ] {
            let listing =
                String::from_utf8(run(self.tool("ffmpeg").args(["-hide_banner", option]))?)?;
            let names = listing.lines().filter_map(|line| match option {
                "-bsfs" => Some(line),
                "-demuxers" => line.strip_prefix(" D  ")?.split_whitespace().next(),
                _ => line.split_whitespace().nth(1),
            });
            if option == "-demuxers" {
                caps.input_formats.extend(names.clone().map(str::to_owned));
            }
            let available: BTreeSet<_> = names.flat_map(|name| name.split(',')).collect();
            if option == "-filters" {
                caps.mic_gate = available.contains("amultiply");
            }
            for item in required.split_whitespace() {
                if !available.contains(item) {
                    return Err(
                        format!("missing {item} in media bundle, run scripts/build-media").into(),
                    );
                }
            }
            let components = match option {
                "-bsfs" => &mut caps.bitstream_filters,
                "-encoders" => &mut caps.encoders,
                "-muxers" => &mut caps.muxers,
                _ => continue,
            };
            components.extend(available.into_iter().map(str::to_owned));
        }
        Ok(caps)
    }
}

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(format!(
            "media tool {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )
        .into());
    }
    Ok(out.stdout)
}

#[cfg(test)]
mod tests;
