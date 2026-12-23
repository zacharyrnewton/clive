mod analysis;
mod assembly;
mod project;
mod render;
mod workspace;

pub use assembly::{Clip, Cutaway, Sound};
pub use project::{
    AudioTimeline, Batch, Change, Edit, GainPoint, Project, RevisionConflict, Shot, Source,
};
pub use render::Preset;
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

/// Local inspection and editing operations backed by a verified media bundle.
pub struct Media {
    root: PathBuf,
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
        self.decode_input(source, start_ms, false)
    }

    fn decode_input(&self, source: File, start_ms: u64, keep_preroll: bool) -> Command {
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
            "format=duration,start_time,size,format_name:",
            "stream=index,codec_type,codec_name,width,height,pix_fmt,start_time,duration,",
            "time_base,r_frame_rate,avg_frame_rate,sample_rate,channels,nb_frames,duration_ts,bits_per_sample,bits_per_raw_sample,",
            "color_space,color_range,color_transfer,color_primaries,sample_aspect_ratio,field_order"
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
        let matrix = self.input_matrix(&mut source, None)?;
        let bytes = run(self.decode(source, start_ms).args([
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={width}:-2{matrix}"),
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

    fn input_matrix(&self, source: &mut File, camera: Option<&str>) -> Result<&'static str> {
        let meta = self.probe(source.try_clone()?)?;
        source.rewind()?;
        let video = meta["streams"]
            .as_array()
            .and_then(|streams| streams.iter().find(|s| s["codec_type"] == "video"))
            .ok_or("missing video stream")?;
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

    /// Write an offline SRT transcript with times relative to the requested excerpt.
    pub fn transcribe(
        &self,
        source: File,
        start_ms: u64,
        duration_ms: u64,
        mut output: File,
    ) -> Result<()> {
        if !(1..=7_200_000).contains(&duration_ms) {
            return Err("transcribe 1 ms to two hours per request".into());
        }
        let dir = PathBuf::from(
            env::var_os("CLIVE_SPEECH")
                .ok_or("set CLIVE_SPEECH to your local whisper-cli and small.en.bin directory")?,
        )
        .canonicalize()?;
        let speech = dir.join("whisper-cli");
        let version = run(Command::new(&speech).arg("--version"))?;
        if !matches!(
            std::str::from_utf8(&version)?.trim(),
            "whisper.cpp version: 1.9.6" | "whisper.cpp version: 1.9.6-dev"
        ) {
            return Err("use whisper.cpp 1.9.6 for SRT output on stdout".into());
        }
        let wav = run(self.decode(source, start_ms).args([
            "-t",
            &format!("{duration_ms}ms"),
            "-map",
            "0:a:0",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "pipe:1",
        ]))?;
        let mut child = Command::new(speech)
            .arg("-m")
            .arg(dir.join("small.en.bin"))
            .args([
                "-ng", "-np", "-osrt", "-t", "6", "-bs", "1", "-bo", "1", "-f", "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let writer = std::thread::spawn(move || input.write_all(&wav));
        let result = child.wait_with_output()?;
        let sent = writer.join().map_err(|_| "speech input thread failed")?;
        if !result.status.success() {
            return Err(format!(
                "speech analysis failed: {}",
                String::from_utf8_lossy(&result.stderr)
            )
            .into());
        }
        sent?;
        if result.stdout.is_empty() {
            return Err("no speech cues returned for this excerpt".into());
        }
        let mut lines = std::str::from_utf8(&result.stdout)?.lines();
        if lines.next() != Some("1") || !lines.next().is_some_and(|l| l.contains(" --> ")) {
            return Err("expected a numbered SRT cue from whisper-cli".into());
        }
        output.write_all(&result.stdout)?;
        Ok(())
    }

    /// Verify the bundle and report input formats, audio and video codecs,
    /// export presets, encoders, the simultaneous audio input budget and
    /// local speech file availability.
    pub fn doctor(&self) -> Result<Value> {
        let input_codecs = self.decodable()?;
        for codec in "flac pcm_s24be alac vorbis prores dnxhd av1".split_whitespace() {
            if !input_codecs.contains(codec) {
                return Err(format!(
                    "missing {codec} decoder in media bundle, run scripts/build-media"
                )
                .into());
            }
        }
        let mut input_formats = BTreeSet::new();
        for (option, required) in [
            ("-encoders", "libvpx-vp9 libopus pcm_s24le pcm_f32le"),
            (
                "-demuxers",
                "mov matroska mp3 flac wav aiff caf ogg avi mxf mpegts ivf f32le",
            ),
            ("-muxers", "wav f32le"),
            ("-bsfs", "vp9_superframe"),
            (
                "-filters",
                "scale pad format fps trim setpts atrim asetpts aresample aformat highpass volume acompressor alimiter amix asplit afade aeval adelay apad concat fade astats ebur128 blackdetect freezedetect",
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
                input_formats.extend(names.clone().map(str::to_owned));
            }
            let available: BTreeSet<_> = names.flat_map(|name| name.split(',')).collect();
            for item in required.split_whitespace() {
                if !available.contains(item) {
                    return Err(
                        format!("missing {item} in media bundle, run scripts/build-media").into(),
                    );
                }
            }
        }
        let speech = env::var_os("CLIVE_SPEECH")
            .map(PathBuf::from)
            .is_some_and(|dir| {
                dir.join("whisper-cli").is_file() && dir.join("small.en.bin").is_file()
            });
        Ok(json!({
            "ffmpeg":"8.1.4", "input_codecs":input_codecs, "input_formats":input_formats,
            "audio_input_limit":render::audio_input_limit()?.0,
            "presets":["preview","cpu-fallback","wav"],
            "encoders":["libvpx-vp9","libopus","pcm_s24le"], "speech_files":speech
        }))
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
