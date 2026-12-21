mod analysis;
mod project;
mod render;
mod workspace;

pub use project::{Change, Edit, Project, Shot, Source};
pub use render::Preset;
pub use workspace::Directory;

use serde_json::{Value, json};
use std::{
    env,
    fs::File,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct Media {
    root: PathBuf,
}

impl Media {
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
        }
        Ok(media)
    }

    fn tool(&self, name: &str) -> Command {
        let mut cmd = Command::new(self.root.join("bin").join(name));
        cmd.env("LD_LIBRARY_PATH", self.root.join("lib"))
            .env("DYLD_LIBRARY_PATH", self.root.join("lib"))
            .env_remove("FFREPORT")
            .env("LC_ALL", "C")
            .stdin(Stdio::null());
        cmd
    }

    fn decode(&self, source: File, start_ms: u64) -> Command {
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
        }
        cmd.args(["-i", "fd:"]);
        cmd
    }

    pub fn probe(&self, source: File) -> Result<Value> {
        let entries = concat!(
            "format=duration,start_time,size,format_name:",
            "stream=index,codec_type,codec_name,width,height,pix_fmt,start_time,duration,",
            "time_base,r_frame_rate,avg_frame_rate,sample_rate,channels,nb_frames,color_space,color_range"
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

    pub fn frame(&self, source: File, start_ms: u64, width: u32, mut output: File) -> Result<()> {
        if !(16..=4096).contains(&width) {
            return Err("frame width must be 16..4096".into());
        }
        let bytes = run(self.decode(source, start_ms).args([
            "-an",
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={width}:-2"),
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
        let wav = run(self.decode(source, start_ms).args([
            "-t",
            &format!("{duration_ms}ms"),
            "-vn",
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
        let mut child = Command::new(dir.join("whisper-cli"))
            .arg("-m")
            .arg(dir.join("small.en.bin"))
            .args([
                "-ng", "-np", "-osrt", "-t", "6", "-bs", "1", "-bo", "1", "-f", "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let sent = child.stdin.take().unwrap().write_all(&wav);
        let result = child.wait_with_output()?;
        if !result.status.success() || result.stdout.is_empty() {
            return Err(format!(
                "speech analysis failed: {}",
                String::from_utf8_lossy(&result.stderr)
            )
            .into());
        }
        sent?;
        output.write_all(&result.stdout)?;
        Ok(())
    }

    pub fn doctor(&self) -> Result<Value> {
        for (option, required) in [
            ("-encoders", "libvpx-vp9 libopus"),
            ("-bsfs", "vp9_superframe"),
            (
                "-filters",
                "scale pad format fps trim setpts atrim asetpts aresample aformat highpass volume acompressor alimiter amix asplit afade concat fade astats",
            ),
        ] {
            let listing =
                String::from_utf8(run(self.tool("ffmpeg").args(["-hide_banner", option]))?)?;
            for item in required.split_whitespace() {
                if !listing.split_whitespace().any(|name| name == item) {
                    return Err(format!(
                        "missing {item} for both presets, run scripts/build-media"
                    )
                    .into());
                }
            }
        }
        let speech = env::var_os("CLIVE_SPEECH")
            .map(PathBuf::from)
            .is_some_and(|dir| {
                dir.join("whisper-cli").is_file() && dir.join("small.en.bin").is_file()
            });
        Ok(
            json!({"ffmpeg":"8.1.4","presets":["preview","cpu-fallback"],"encoders":["libvpx-vp9","libopus"],"speech_files":speech}),
        )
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
