# Revise the cut

These examples continue the [multicamera cut](multicamera.md) in `show.clive`.

`show PROJECT --edit` prints the accepted edit with Clive's shot IDs.
Keep each `id` when changing its shot's time, camera or optional `label`.
Labels can repeat. Omit `id` only for a **new** shot, including a duplicate
of an existing shot. Leaving a shot out of the list deletes it. Clive
rejects unknown and duplicate IDs when revising a project. Undo and redo
restore the original IDs, and new shots never reuse retired IDs.

Read the edit and revision together with one `show` call. Using a newer
revision with an older edit can overwrite another writer's changes.
For example, move the answer shot (`shot-2`) earlier and preview the diff.

```sh
snapshot=$(clive-studio media work show show.clive)
revision=$(printf '%s\n' "$snapshot" | jq -r '.revision')
printf '%s\n' "$snapshot" |
  jq '.edit | (.shots[] | select(.id == "shot-2") | .at_ms) = 4000' |
  clive-studio media work apply show.clive "$revision" --dry-run
```

To commit, repeat the last pipeline without `--dry-run` using the same
snapshot and revision. Omit the filename for piped input or pass `-` to
read stdin even in a terminal. To work in a text editor, save the snapshot's
`.edit` as `work/edit.json`, edit it, then run
`clive-studio media work apply show.clive "$revision" edit.json --dry-run`.
The project never depends on this optional input file.

The first argument after the project in an edit command is the expected
revision. After committing revision 2, use `undo show.clive 2` and
`redo show.clive 3` to step back and forward. A fresh apply clears
redo history. Each change locks the work directory across Clive writers,
checks the revision and source fingerprints, and atomically publishes a
complete project. Dry runs report the proposed revision and diff without
writing. A stale revision returns `revision_conflict` and `current_revision`.
Review `show` and reconcile changes before retrying. Its `log` lists the
saved batches in order with the revision pair, command, duration change
and resulting shot count.

Clive hashes each new file. Edits and previews reuse a SHA-256 fingerprint
when the device, inode, size, modification time and change time still match.
Use a local filesystem with reliable timestamps. CPU exports, `trace` and `sync`
read and hash the selected originals again.

Shot IDs belong to a single project. To start an alternative cut with fresh
IDs and no history, pipe the edit into a new project at revision zero.

```sh
clive-studio media work show show.clive --edit |
  clive-studio media work apply alternate.clive 0
```

## Earlier projects

Clive reads version 1 projects in memory and moves their old shot names
into labels across the current edit and undo/redo history. Use `show --edit`
to get the new IDs before revising a cut. The next saved edit writes
version 2. To upgrade immediately without changing the edit, revision or
undo stack, use the current revision from `show`, for example
`clive-studio media work upgrade show.clive 4`.

## Picture timing and mix

- Times are integer milliseconds on a common source clock. Ranges include
  their start and exclude their end. A positive source `offset_ms` reads
  later in that file for **both** picture and sound by default.
- To advance a microphone by 25 ms without moving the picture, use
  `"a": {"file": "left.mp4", "gain_db": 2, "audio_offset_ms": 25}`
  in the [multicamera example](multicamera.md). This reads 1,200 samples later at 48 kHz.
  `audio_offset_ms` replaces the source's `offset_ms` for the microphone.
  With `offset_ms` of 33, use 58 for the same 25 ms advance or 0 to read
  audio from the unshifted program clock. Use a negative value to read
  earlier. Each stream must cover its own shifted range. This setting
  requires a picture program and source `gain_db`. Named originals and
  connected sounds still use their own clocks.
- Cuts and omissions round to the nearest frame relative to the program
  start. Sample positions round from absolute frame boundaries at 48 kHz.
  Ties round up.
  Clive rounds presentation timestamps to the output grid, including
  variable-rate input. Use `[30, 1]` for 30 fps and `[30000, 1001]` for
  the fractional rate. A frame captured before `start_ms + offset_ms` can
  still be on screen at the start of the edit. For example, a slide held
  from 0 to 4 seconds remains visible for the first three seconds of a
  cut starting at 1 second.
  Preview indices refer to output frames after omissions. On unusual
  clocks where exact shifts would exceed FFmpeg's time base or timestamp
  limits, Clive rounds the shift to the nearest source clock tick.
  Validation checks decoder availability and coverage through the rounded end of
  the edit. A stream may start later than its container. For example, if
  video begins 7 ms late and its offset is zero, set `start_ms` and the
  first shot to at least 7 ms. When a stream has no duration, as in many
  Matroska files, Clive uses the container duration. A short stream may
  fail during render. Clive preserves the initial audio delay and smooths
  rapidly changing packet timestamps. Audio scans measure the original
  timestamps and can differ from the render on irregular recordings.
  The first packet sets the initial delay. At startup and during jitter,
  Clive averages offsets until five consecutive packet intervals agree
  with the sample count to within 1 ms. After a steady run, Clive waits
  for two more packets to confirm a shift under 100 ms, or one more if
  the current packet lasts over 50 ms. This delays correction of real
  gaps and overlaps by the same amount. Clive may correct a gap in
  stages on a jittery recording. Repeated timestamp errors can still
  look like a real shift.
  Clive adjusts the sample rate by up to 0.1% for small errors on the
  smoothed clock. It inserts silence or removes samples for gaps or
  overlaps of about 10 ms or more. A sustained 5 ms shift can take
  several seconds to correct. Clive trims the tail or adds silence to
  match the decoded packet end with 1 ms tolerance. Even one early
  timestamp on the last packet can leave a render short of the requested
  end. If Clive reports insufficient audio coverage, shorten the edit
  to the last covered frame or sample.
  FFmpeg can remove jumps over 10 seconds in MPEG-TS, MPEG-PS and Ogg
  before Clive sees them. Clive decodes Matroska, WebM and MPEG-PS audio
  from the start to avoid inaccurate seeks. Late excerpts can take longer
  to render or transcribe.
- Clive assigns each shot a unique ID. Set the first shot's `at_ms` to
  `start_ms`. Omit up to 32 disjoint interior intervals, leaving at least
  one frame between them. Move any switches inside an omission to a kept
  frame. The edit closes the gap across every track, with 5 ms audio ramps.
- Give each source a stable key. For a split, the primary angle is on the
  left. `center_pct` sets the horizontal crop center from 25 to 75, default
  50. Use `"still": true` for an opaque PNG or JPEG title. Picture scales
  to fit the canvas. Use even heights and widths divisible by four.
- Only sources with `gain_db` enter the microphone mix. Clive combines all channels
  of each selected audio stream into mono. Route shared audio once.
  Each mic gets a 70 Hz high pass, gain and speech compression. Adjust
  `master_db` before the peak limiter. `fade_ms` fades picture and sound
  at the outer edges. Inspect loudness and true peaks after encoding.
- Preview caps width at 640. Both `cpu-fallback` and `mp4` preserve the canvas
  size. No [export preset](export.md) copies source chapters.
