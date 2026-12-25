# Make an audio master

Rebuild the bundle and CLI together for FLAC and WAV support. Check the
first audio stream in each recording with `probe`. Use `align` on a shared
sound to find an unknown offset. Confirm it at several positions before
applying a cut. Here the event is 2.5 seconds later in the FLAC and both
files cover ten seconds from their respective starting points.

```sh
clive-studio media work probe guest.flac
clive-studio media work align host.mp4 guest.flac
clive-studio media work apply dialogue.clive 0 <<'JSON'
{
  "audio": {"end_sample": 480000, "omit_samples": [[144007, 168011]]},
  "sources": {
    "host": {
      "file": "host.mp4", "gain_db": 0,
      "gate": {"threshold_db": -38, "attack_ms": 10, "hold_ms": 180, "release_ms": 120}
    },
    "guest": {
      "file": "guest.flac", "gain_db": 2, "offset_samples": 120000,
      "gain_points": [
        {"at_sample": 0, "db": -12},
        {"at_sample": 48000, "db": -12},
        {"at_sample": 60000, "db": 0}
      ]
    }
  }
}
JSON
clive-studio media work render dialogue.clive wav join.wav 96000 192000
clive-studio media work render dialogue.clive wav master.wav
clive-studio work work check master.wav
clive-studio media work sync dialogue.clive master.wav
```

An `audio` edit uses integer samples at 48 kHz on the shared recording
clock. Omit all picture fields, shots and millisecond cuts. `start_sample`
defaults to zero. `end_sample` can be up to 24 hours. Ranges include their
start and exclude their end. Each of up to 32 ordered interior omissions
must leave at least one sample on each side. The example removes 24,004
samples and leaves 455,996. Clive applies short ramps at the join.
The saved edit retains a zero `start_ms` for compatibility. Use
`audio.start_sample` to set the audio start.

- Each microphone needs `gain_db`. Its first input sample is `start_sample`
  plus its signed `offset_samples`. Alternatively, set `offset_ms` for whole
  milliseconds. Recordings must cover the edit. In audio-only projects,
  set `"pad_silence": true` on a mic to allow a late start or early finish.
  The recording must still overlap the source range.
- Each microphone is downmixed to mono, high-pass
  filtered at 70 Hz and compressed after gain, with 1.4× makeup gain.
  `master_db` adjusts the sum before the master limiter. `fade_ms` fades
  both ends. Even at zero gain, the master includes this processing.
- Both audio and video edits accept `gain_points`. Set up to 512 points
  across all microphones in increasing order per mic. Use the uncut shared
  48 kHz clock, before source offsets, within the edit including its endpoint.
  Clive interpolates additional gain linearly in dB and holds the first and
  last values outside the points. The guest starts at −10 dB and rises to
  +2 dB between 1 and 1.25 seconds. Base gain is −60 to +36 dB, adjustment
  is −120 to +36 dB, and combined gain cannot exceed +36 dB.
- `render PROJECT wav OUT.wav [FIRST_SAMPLE END_SAMPLE]` exports mono 24-bit
  PCM at 48 kHz, using RF64 for large files. Optional preview bounds refer
  to **output** samples after omissions. A video project can also export
  its mix as WAV with the existing frame-aligned cuts. Check `samples`
  in `show`, the render report and `check` against one another.

Reopen with `show` to revise the mix. Use the same revision, dry-run and
undo workflow as for a picture edit. Every export reads the original tracks.

## Mute idle microphones

Check `mic_gate` in `clive-studio doctor`. If false, rebuild the bundle
with `scripts/build-media` for the `amultiply` filter.
Add `gate` to any source with `gain_db`, as on the host above. Clive tracks
each mic independently in audio and video programs, including program clips
in a storyline. The gate uses no gain points, regardless of how often it
opens. Omit `gate` to keep the original processing.

Set all four fields. Clive measures absolute sample peaks after the high
pass, base gain and gain points, before compression. Choose `threshold_db`
(−100 to 0 dBFS) above idle room noise and below quiet speech. Clive ramps
up over `attack_ms` (1–1000), looking ahead so the first peak at or above
threshold passes at full gain without shifting the audio. It holds full
gain for `hold_ms` (0–10000) after the last such peak and ramps back to
silence over `release_ms` (1–10000). Times are whole milliseconds.
The gate follows the uncut program clock, so peaks inside an omission can
still open the mic before the join or keep it open afterward.

Preview a quiet phrase and a pause with `render`. If the mic cuts out
between words, increase the hold or lower the threshold. Read the complete
edit and revision with `show`, change just that mic's `gate` and send the
edit back to `apply`. No reference recording or separate analysis is needed.

## Set and verify master peaks

Use these top-level edit fields for both audio and picture projects,
including storylines. For example, to raise quiet dialogue while leaving
headroom for louder passages, try a short range and then the full export.

```sh
clive-studio media work apply peaks.clive 0 <<'JSON'
{
  "audio": {"end_sample": 480000},
  "sources": {"host": {"file": "host.mp4", "gain_db": 0}},
  "master_db": 6,
  "master_limiter": {"ceiling_db": -6},
  "max_true_peak_db": -1
}
JSON
clive-studio media work render peaks.clive wav quiet.wav 0 96000
clive-studio work work levels quiet.wav -40 200
clive-studio media work render peaks.clive wav final.wav
clive-studio work work check final.wav
```

- `master_db` applies −30 to +18 dB before limiting. Omit `master_limiter`
  or set it to `"legacy"` for the original 0.72 linear ceiling (−2.85 dBFS).
  Set `{"ceiling_db": -6}` for a sample ceiling from −24 to 0 dBFS. Limiting
  adds no makeup gain. Use `"off"` to bypass only the master limiter.
  Excess gain can then clip the output.
- `render` and `check` report decoded `sample_peak_db` in dBFS and
  `true_peak_db` in dBTP. Clive estimates intersample peaks at 192 kHz
  (4× for exports), including the edges of the file, and takes the higher
  of that reading and the original sample peak. Silence gives null peaks.
  Reconstruction and lossy encoding can push true peaks above the sample
  ceiling.
- Optionally set `max_true_peak_db` from −120 to 0 dBTP. Each render
  checks the actual encoded range before publishing. An overshoot
  fails with the measured peak and limit and leaves no output. Use `show`
  and reapply the complete edit at its current revision with a lower
  `ceiling_db` or `master_db`, then render again. Omit the limit to measure
  without rejecting overshoots. A cut through a waveform can introduce a
  peak at the edge of a preview. Always verify the full deliverable.

See [export presets](export.md) for AAC and WAV output.
