use crate::{Media, Result, run};
use std::{
    env,
    fs::File,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

pub(super) fn directory() -> Result<PathBuf> {
    let dir = PathBuf::from(
        env::var_os("CLIVE_SPEECH")
            .ok_or("set CLIVE_SPEECH to the Parakeet v3 virtual environment")?,
    )
    .canonicalize()?;
    for file in [
        "bin/python",
        "model/encoder.int8.onnx",
        "model/decoder.int8.onnx",
        "model/joiner.int8.onnx",
        "model/tokens.txt",
    ] {
        if !dir.join(file).is_file() {
            return Err(format!("missing Parakeet v3 file in CLIVE_SPEECH: {file}").into());
        }
    }
    Ok(dir)
}

impl Media {
    /// Write an offline SRT transcript with times relative to the requested excerpt.
    pub fn transcribe(
        &self,
        source: File,
        start_ms: u64,
        duration_ms: u64,
        output: File,
    ) -> Result<()> {
        if !(1..=7_200_000).contains(&duration_ms) {
            return Err("transcribe 1 ms to two hours per request".into());
        }
        let dir = directory()?;
        let mut decoder = self
            .decode(source, start_ms)
            .args([
                "-t",
                &format!("{duration_ms}ms"),
                "-map",
                "0:a:0",
                "-ac",
                "1",
                "-ar",
                "16000",
                "-f",
                "f32le",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let audio = decoder.stdout.take().unwrap();
        let decoding = std::thread::spawn(move || decoder.wait_with_output());
        let transcript = run(Command::new(dir.join("bin/python"))
            .current_dir(dir.join("model"))
            .args(["-I", "-B", "-c", include_str!("parakeet.py")])
            .stdin(audio));
        let decoded = decoding
            .join()
            .map_err(|_| "speech decoder thread failed")??;
        let tokens = transcript?;
        if !decoded.status.success() {
            return Err(format!(
                "audio decoding failed: {}",
                String::from_utf8_lossy(&decoded.stderr)
            )
            .into());
        }
        subtitles(&tokens, duration_ms, output)
    }
}

fn timestamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn subtitles(tokens: &[u8], duration: u64, mut output: impl Write) -> Result<()> {
    let mut cues = Vec::<(u64, u64, String)>::new();
    for line in std::str::from_utf8(tokens)?.lines() {
        let (start, end, token): (u64, u64, String) = serde_json::from_str(line)?;
        if start >= end || end > duration || token.contains(['\r', '\n']) {
            return Err("invalid Parakeet token".into());
        }
        if let Some((first, last, text)) = cues.last_mut() {
            if start < *first {
                return Err("out-of-order Parakeet tokens".into());
            }
            if matches!(token.as_str(), "." | "," | "!" | "?" | ":" | ";" | "…") {
                text.push_str(&token);
                continue;
            }
            if !token.starts_with(' ')
                || start <= *last + 600 && start - *first < 5000 && text.chars().count() < 72
            {
                text.push_str(&token);
                *last = end.max(*last);
                continue;
            }
            *last = start.min(*last);
        }
        cues.push((start, end, token));
    }
    let mut count = 0;
    for (start, end, text) in cues {
        if text.trim().is_empty() || start == end {
            continue;
        }
        count += 1;
        writeln!(
            output,
            "{count}\n{} --> {}\n{}\n",
            timestamp(start),
            timestamp(end),
            text.trim()
        )?;
    }
    if count == 0 {
        return Err("no speech cues returned for this excerpt".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_subwords_and_splits_at_pauses_and_word_boundaries() -> Result<()> {
        let tokens = r#"[100,350," H"]
[350,600,"éllo"]
[3000,3100,"!"]
[3600123,3600400," More"]
[3600400,3605200," word"]
[3605200,3605300,"s"]
[3605300,3605500," here"]"#;
        let mut srt = Vec::new();
        subtitles(tokens.as_bytes(), 3605500, &mut srt)?;
        assert_eq!(
            String::from_utf8(srt)?,
            "1\n00:00:00,100 --> 00:00:00,600\nHéllo!\n\n2\n01:00:00,123 --> 01:00:05,300\nMore words\n\n3\n01:00:05,300 --> 01:00:05,500\nhere\n\n"
        );
        Ok(())
    }

    #[test]
    fn rejects_empty_and_invalid_transcripts() {
        for tokens in [
            "",
            r#"[0,0," empty"]"#,
            r#"[0,101," late"]"#,
            r#"[0,100," cue\n2"]"#,
        ] {
            assert!(subtitles(tokens.as_bytes(), 100, Vec::new()).is_err());
        }
    }
}
