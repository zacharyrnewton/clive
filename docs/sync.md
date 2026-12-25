# Align recordings and check sync

`levels` groups 20 ms RMS blocks above a dBFS threshold, joining gaps up
to the final argument in ms. `align REFERENCE FILE [AT_MS]` searches the
second recording for a shared half-second beginning at `AT_MS` in the
first. Omit the time for one loud window per minute. Clive shortlists
similar volume patterns and checks waveform correlation. Treat weak or
ambiguous matches marked `uncertain` as leads only. If a published mix
has music or a cut, check several cues on both sides. Offsets that jump
can reveal a missing passage. The editor chooses any omission.

`compare` verifies an estimated lag on **shared** audio.
A positive value means the event is later in the second recording. For
separately started cameras, find a shared cue with `levels` or a transcript.
If it occurs about five seconds later in the second file, run
`compare left.mp4 right.mp4 500 5000` to search within 500 ms of that
estimate. The radius is 1–2000 ms and the signed estimate defaults to zero.
The reported `lag_ms` includes the estimate. For example, a consistent 5044
means use `offset_ms` of 5044 on the second source when the first uses zero.

`sync` compares edited sources to a complete export. Its `microphones`
map also includes named clip audio and connected sounds. It checks
placement using the source waveforms. A quiet bed under dialogue can
give a weak match, so check its exposed sections too.
By default, `compare` and `sync` sample a loud half second per minute. All three
alignment tools analyze mono at 8 kHz and report `lag_ms` and its 48 kHz
equivalent `lag_samples` in steps of six samples. When the first file
has zero offset, use a verified `lag_samples` as `offset_samples` on
the second file in an audio-only edit. Silence, repeated
patterns and overlapping voices can give ambiguous correlations. A zero
lag in `sync` confirms mix timing only. Inspect frames and preview lip sync.

`check` decodes the result, counting frames and audio samples and reporting
EBU R128 measurements, black intervals and freezes. A title card can register
as a freeze. Run `clive-studio` with no arguments or with `--help` for a
plain-text command list. Commands return JSON on stdout and errors as JSON
on stderr.

## Compare audio over time

Use `compare REFERENCE --windows START_MS END_MS WINDOW_MS RADIUS_MS FILE CENTER_MS ...`
to measure several sources against the same reference. For example, after
estimating offsets with `align`, inspect ten seconds in half-second windows
with a search radius of 2 ms around each offset.

```sh
clive-studio media work compare mix.wav --windows 30000 40000 500 2 boom.wav 17 room.wav -4
```

The JSON `windows` cover the half-open reference range in order. Each has
`start_ms`, `end_ms`, reference `rms_db` and `peak_db`, and a `sources` map
keyed by path. Use the measurements to investigate timing, balance or a
change in the mix. The agent interprets the evidence and chooses any edits.

- Source RMS and sample peak use the fixed offset in `centers_ms`. Positive
  means later in that source. A null source lacks full coverage at that
  offset. Decoded silence has levels at the −120 dBFS floor. All levels
  use 8 kHz mono, so peaks can differ from a full-rate `scan audio`.
  Identical stereo channels can read 3 dB above a mono recording.
- `correlation` is the signed normalized dot product with the largest
  magnitude in the search. Ties favor the nearest offset to the center.
  `alternative_abs` is the strongest magnitude at least 1 ms from that
  peak, or null if unavailable.
  Weak or competing peaks make timing and gain unreliable. Use radius 0
  to measure just the supplied offset.
- `lag_ms` and `lag_samples` give the peak offset in ms and 48 kHz samples.
  `drift_ms` is the difference from the supplied center. Look for changes
  across windows. Each search starts at the same center, so rerun `align`
  after cuts or when peaks reach the search boundary.
- `gain_db` measures the magnitude of the least-squares gain at that peak.
  A strong, distinct negative peak suggests inverted polarity.
  `residual_db` is the RMS in dBFS left after subtracting all available
  signed projections from the reference. Clive fits each source
  independently. Bleed or similar sources can double-count sound and
  push the residual above the reference.
  Compression, extra sounds and timing between 0.125 ms steps can also
  raise the residual or distort gain. A weak peak alone cannot prove a mute.

Clive skips correlation when the reference or fixed source RMS is at or
below −120 dBFS and excludes search candidates at that floor. An exactly
zero correlation has no lag or gain. Clive rounds correlations to three
decimals and dB values to tenths only after calculation. A final window
shorter than 100 ms has levels only. Unavailable measurements are null.

Use 1–16 distinct sources, centers within ±2 hours, a 0–10 ms radius,
windows of at least 100 ms and up to 8192 windows within the reference.
For long comparisons, use the smallest radius that covers the expected
drift. Each additional millisecond of radius adds up to 16 offsets to
check per source per window. Each file is decoded in full. The command
writes nothing.
