# Trace and verify a render

Use the project and export from the [multicamera cut](multicamera.md).

```sh
clive-studio media work trace show.clive 120
clive-studio media work verify show.clive program.webm
clive-studio media work verify show.clive program.webm --reference approved.webm
clive-studio media work verify show.clive excerpt.webm --range 90 210 --from-ms 1000
```

`trace` predicts a zero-based frame in a complete render of the current
revision. Each layer names its source and screen position. Clive runs
the renderer’s seek and frame selection on the original and reads the
selected decoder timestamp. The fps filter rounds input times onto the
output grid and holds the last eligible frame, extending the first
picture backwards if necessary. `source_ms` and `target_ms` are relative
to the file start. `error_ms` is selected minus requested time and can
be large for a held slide. `frame_from_decoder_start` counts decoded
frames including preroll for this seek, so use the timestamp to locate
the picture in the file. Stills always select frame zero and have no
timing error. This is a project prediction. It cannot establish which
file produced an encoded frame. Tracing late in a long shot can be slow
because Clive decodes from the start of the continuous camera run.

`verify` decodes the export in **work**. It compares against a fresh
Clive preview (WAV for audio-only projects) and optionally a same-range
reference in **media**. Use the same half-open range as the render for
intentional trims, in frames or in 48 kHz samples for audio-only projects.
The reference must start at the first exported frame or sample. Verification
needs space for a temporary render and timestamp logs in work.
Clive unlinks these files before use. The temporary comparison render uses
the project limiter. Only published outputs must pass `max_true_peak_db`.
Allow time for the render and decodes. Limits are two hours of project
output and audio per file, and 864,000 decoded pictures per file.

Read `against_project` and `against_reference` separately. A successful
command returns JSON even when it finds differences. Counts and timestamps
under `observed` come from decoded export streams. Deltas are export
minus baseline. `differences` flags discrepancies, `inconclusive` means
insufficient sync evidence, and `consistent` means the checks found no
difference within tolerance. A shared renderer defect can affect both
the prediction and export. Use an independent reference for that check.

- Picture projects count decoded frames. Audio-only projects flag unexpected
  video and leave its count null. Clive checks picture times against the project
  grid and adjacent steps within 1.1 ms. Reference comparisons check actual
  timestamps against each other. Clive pairs 32×18 YUV thumbnails within
  1.1 ms of presentation time, skipping unmatched pictures so a lost frame
  does not shift subsequent comparisons. Partial coverage means some
  frames were unpaired. RMS errors above 8 flag picture
  or camera differences. A large change on only one
  side suggests a cut. Neighbor matches suggest skips or repeats. These
  are leads, especially during fast motion, fades or compression changes.
  Low motion can hide a duplicated frame or a switch between similar views.
- Clive checks audio timestamps against sample progression before resampling
  (1.1 ms tolerance). It compares cumulative offsets directly with the
  reference before filtering individual gaps. When packet sizes differ,
  Clive waits for both clocks to advance or reach the end. It reports
  changes above 1.1 ms in the relative offset. Shorter discrepancies
  between packet boundaries can go undetected. For audio gaps,
  `at_ms` marks the expected playback boundary including prior jumps,
  `pts_ms` the next observed timestamp and `sample_clock_ms` the decoded
  sample position before timestamp compensation. Mono 8 kHz lengths
  must match within one sample after accounting for up to one AAC-LC frame (1,024 samples)
  beyond the declared track duration. Clive checks 100 ms blocks every
  20 ms and flags levels below −65 dBFS where the baseline exceeds −45 dBFS and
  the inverse. Planned silence, omissions and fades are in the prediction.
  For sync it searches ±100 ms around the loudest 250 ms block per 2.5 s.
  Low correlation on active sound suggests a mismatch or larger offset.
  Ambiguous peaks (including repeated tones) reduce confidence. A match
  requires at least two reliable windows and 80% of sampled windows.
  Positive lag means later in the export. Lag or change from
  the first match above 2 ms is flagged, with jumps above 10 ms called
  out separately. Drift needs two matches. This samples mix timing and
  cannot establish lip sync. Waveform lag can exclude timestamp gaps
  below 100 ms. Read `offset_ms` alongside lag and use `check` for loudness.
- Findings count affected frames or audio windows and include up to five
  examples per kind. Consecutive picture mismatches or silence and sound
  changes share an example with an exclusive `end_ms` (null when the
  next timestamp is missing or moves backward). Rerun with `--from-ms` to
  see later examples while retaining full counts. Times and frame indices
  start at zero in the export. For a project mismatch, add the trim start to
  `baseline_frame` before calling `trace`. The export frame can differ
  from that index after a drop.
