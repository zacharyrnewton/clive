# Choose an export

The examples use `show.clive` from the [multicamera cut](multicamera.md)
and `dialogue.clive` from the [audio master](audio.md).

Run `clive-studio doctor` first. Choose a preset from `presets`. If one is
missing, `unavailable_presets` identifies the missing bundle component.
Input codec support does not imply an encoder. The bundle cannot encode
H.264 or MP3. Check that the destination accepts **VP9 in MP4** before
choosing `mp4`. Use `m4a` for a podcast player that accepts AAC.
Both formats store the playback index at the end. For playback before
a download finishes, use a host that supports HTTP range requests.

| Preset | Output | Default VP9 CRF | Audio at 48 kHz |
| --- | --- | --- | --- |
| `preview` | WebM up to 640 px wide | 34 | Opus 96 kbps |
| `cpu-fallback` | Full-size WebM | 25 | Opus 96 kbps |
| `mp4` | Full-size MP4 | 25 | AAC 96 kbps |
| `m4a` | Audio-only MP4 | — | AAC 96 kbps |
| `wav` | WAV/RF64 | — | 24-bit PCM |

The preset selects the format. Use a matching filename. For a short test,
give start and exclusive end **output** positions before any flags. Use
frames for video and samples for audio, even when exporting a video
project's mix. Omit both positions for the whole project.

```sh
clive-studio media work render show.clive mp4 excerpt.mp4 30 160 --crf 30
clive-studio media work render show.clive mp4 show.mp4 --crf 22 --audio-kbps 128
clive-studio media work render dialogue.clive m4a episode.m4a --audio-kbps 96
clive-studio work work probe show.mp4
clive-studio work work check episode.m4a
```

Use `--crf` from 0 to 63 for VP9. Lower values favor detail over file size.
Use `--audio-kbps` from 32 to 192 for the mono Opus or AAC target. Actual
rates vary with content. Settings apply to one render and appear in its
`export` report. Use `probe` for codecs, stream durations and available
bit rates, and `check` for decoded counts and loudness.

Clive verifies the AAC track duration in 48 kHz ticks against the requested
`samples`. Decoders may include up to 1,023 samples of final AAC frame
padding. Compare the `samples` count from `check` with `decoded_samples`
in the render report when present, otherwise with `samples`. Use WAV for
exact decoded sample cuts.
