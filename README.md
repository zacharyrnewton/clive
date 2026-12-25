# Clive

Clive is a local audio and video editor for agents on Linux and macOS.
Inspect recordings, choose a cut and render on the CPU. The Rust engine
validates the edit, keeps microphones running across camera switches and
writes a new WebM, MP4, M4A or WAV. Originals stay in place. No network,
GPU or display is needed to edit.

This is a development build. The first interface is **clive-studio**.

## Build

Follow [Contributing](CONTRIBUTING.md) for Rust and check tools. The media build
needs a C compiler, make, pkg-config, curl, tar, xz, shasum, zlib, libvpx,
Opus, dav1d and on x86, NASM. On Ubuntu add `nasm pkg-config libvpx-dev
libopus-dev libdav1d-dev zlib1g-dev libdigest-sha-perl curl xz-utils`.
On Apple Silicon use Xcode command line tools and
`brew install libvpx opus dav1d pkgconf`.

```sh
scripts/build-media
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
clive-studio doctor
```

The build verifies the FFmpeg source archive and installs a private pair of
executables and replaceable shared libraries in `target/media`. Keep the
executable in a sibling directory or set `CLIVE_BUNDLE` to that trusted
installation. Clive never searches PATH for media tools. See the
[dependency inventory](DEPENDENCIES.md) before distributing binaries.

### Input support

The bundle enables FFmpeg's available decoders and parsers under
LGPL 2.1 or later. Clive uses dav1d for CPU decoding of AV1. Input
containers are selected for local, single-file recordings. See
[Choose an export](#choose-an-export) for output formats.

- Video containers include MP4/MOV, Matroska/WebM, AVI, MXF, MPEG-TS,
  MPEG-PS, DV, ASF, FLV, IVF and YUV4MPEG. Examples of video codecs are
  H.264, HEVC, AV1, VP8, VP9, ProRes and DNxHD/DNxHR. Clive rejects
  non-square pixels, including standard-definition DV and anamorphic
  DVCPRO HD picture. Their audio can still be used.
- Audio inputs include WAV, Wave64, AIFF, CAF, AU, FLAC, MP3, Ogg,
  AAC (ADTS or LOAS), AC-3, E-AC-3, DTS, AMR, APE, WavPack, TTA and
  audio in video files. Codecs include ALAC, AAC, Opus, Vorbis and
  big- or little-endian PCM.
- Still images use PNG or JPEG.

Run `clive-studio doctor | jq '{input_formats, input_codecs}'` to see the
installed demuxers and audio and video codec names. Compare them with
`format_name` and `codec_name` in `probe`. Format aliases stay grouped
(for example, `matroska,webm`). These lists describe separate capabilities.
The `rawvideo` and `f32le` readers serve internal pipes. Clive cannot
auto-detect those headerless formats in standalone files.
Check the actual file with `frame` or `levels` and try a short render.
The container, stream profile, timing and edit requirements also determine
whether a recording is usable. Use trusted local recordings. Clive restricts
media access to file descriptors and runs decoders without a sandbox.

## Choose a workspace

Choose an existing media directory and a separate, private work directory.
The operator supplies these trusted roots and executable locations.

- **Media** can stay in subfolders. Use the same path relative to the media
  root in inspection commands and in each source's `file` field. Separate
  names with `/`. Clive rejects absolute paths, empty components, `.` and `..`.
- **Work files** including projects, edit JSON, exports and other outputs use
  single filenames directly in the work directory. Keep it under your control.
  Clive checks for hard-link support before encoding so it can publish new
  outputs without overwriting existing files.

Both directories require regular files. Hidden names and symlinks are
rejected at every step below either root.

```sh
mkdir -p work
clive-studio media work probe left.mp4
clive-studio media work frame left.mp4 1500 640 left.png
clive-studio media work levels left.mp4 -38 500
clive-studio media work compare left.mp4 right.mp4 500
```

Each `.clive` project is one versioned JSON file. It stores the accepted
edit, source fingerprints, revision and history. Keep the original
recordings in place. Rename older `.clive.json` files to end in `.clive`
before opening them.

### Recordings with the same filename

Give each recording its own source key. For two synchronized tracks with
at least one second of audio, use the common folder as the media root.

```sh
clive-studio media work probe Host/Tracks/take.wav
clive-studio media work probe Guest/Tracks/take.wav
clive-studio media work apply session.clive 0 <<'JSON'
{
  "audio": {"end_sample": 48000},
  "sources": {
    "host":  {"file": "Host/Tracks/take.wav", "gain_db": -6},
    "guest": {"file": "Guest/Tracks/take.wav", "gain_db": -6}
  }
}
JSON
clive-studio media work show session.clive --edit
clive-studio media work render session.clive wav session.wav
```

Render again with the same media root or a copy of the tree. If a required
recording is missing, restore it at the saved path and retry. Clive never
substitutes another file with the same name.

`show` needs an existing media directory but never opens the recordings.
If the media drive is offline, use the work directory for both arguments
to recover the saved paths with `clive-studio work work show session.clive --edit`.

## Scan source media

Rebuild with `scripts/build-media` and `cargo build --release --locked`
for the sampling filters. Start with a summary, then read a page or narrow
the range around an event. These commands use only Clive and its bundle.

```sh
clive-studio media work scan video left.mp4 0 60000 500 --cache
clive-studio media work scan video left.mp4 0 60000 500 --page 20 8 --cache
clive-studio media work scan video left.mp4 10000 11000 0 --page 0 64
clive-studio media work sheet left.mp4 10000 14000 250 review.png
clive-studio media work scan audio left.mp4 0 60000 100 -45 --page 0 16
```

Times are integer milliseconds from the file's start, including the
start and excluding the end. Request up to two hours within the first
24 hours. Scans allow 8,192 intervals. The JSON includes `range`, `count`
and `summary`. Add `--page OFFSET COUNT` for 1–64 `rows` starting at a
zero-based measurement index. Continue at `next` until it is null.
Measurements stop at EOF. An empty range or missing stream is an error.

- Video selects the first frame in each step from the requested start.
  Empty intervals produce no rows. Step zero returns every decoded frame
  in range, up to 8,192. `pts_us` is its presentation timestamp rounded to
  microseconds. `change` is the mean absolute RGB channel difference
  (0–255) between consecutive 160 × 90 thumbnails, including black padding.
  The first value is null. `summary.max_change` gives the largest change
  and its index. Motion, a flash and a camera switch can all score highly.
- `sheet` uses the same sampling with a limit of 64 intervals or frames.
  It writes a new PNG with up to four columns. Read `frames` left to right,
  top to bottom for each tile's timestamp. Unused cells are black.
- Audio measures every sample of the first audio stream downmixed to mono
  at 48 kHz. Give a positive window length and an integer silence threshold
  from −100 to 0 dBFS. Each window reports absolute `start_sample`, actual
  `samples`, RMS and sample peak in dBFS rounded to tenths with a −120 floor.
  `silent` means the reported RMS falls below the threshold. The summary
  counts samples in silent windows and locates the peak window. Stream
  delays and timestamp gaps count as silence. Packet timing jitter up to
  1 ms is treated as continuous after the first packet. Opposite channel
  polarities can cancel.

Scans seek with a one-second lead-in. Audio scans extend it to cover
at least one video tick. To preserve timing, Clive decodes
MPEG-TS, MPEG-PS and Ogg from the beginning and does the same for
Matroska and WebM audio. Audio scans also start decoding at zero when
the seek point precedes the first picture. Late ranges can take longer
on these files.
Check MPEG-PS files with `probe` first. Without a program stream map the
bundle can mistake MPEG-2 video for MP3 audio, making both scans unusable.
Split files at timestamp resets or jumps before analysis or rendering.
For MPEG-TS, MPEG-PS and Ogg, `cuts`, `compare video` and rendering use
FFmpeg's timestamp correction. `scan` and `frame` preserve source timestamps,
so their times can diverge after a discontinuity.

Scans write nothing by default. Append `--cache` to save measurements in
the private work directory. Repeat with the same arguments and any page
to reuse them without decoding. `cache.hit` and `cache.file` identify reuse.
The cache key covers the scan version, track, threshold, range, step and
the file identity and timestamps used for project fingerprints. Use a
local filesystem with reliable timestamps. Clive checks the source before
and after analysis and rejects damaged cache entries. Remove old
`scan-*.cache` files when done or when replacing the media bundle.
Each entry is under 2 MiB. Sheets always decode from the original.

## Make an audio master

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

### Mute idle microphones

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

### Set and verify master peaks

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

## Find visual changes and compare video

Use `cuts FILE NUM/DEN` to find candidate hard cuts in one file. Use
`compare video` independently to measure how closely synchronized pictures
resemble each other. Both commands return JSON and write nothing. The
agent decides which changes matter, which sources to use and where to cut.

```sh
clive-studio media work cuts reference.webm 30000/1001
clive-studio media work frame reference.webm 567 640 boundary.png
clive-studio media work compare video reference.webm 30000/1001 \
  left left.mp4 0 right right.mp4 200 --range 0 17 --range 17 41
```

Choose a rate from 1 to 120 fps, usually the file's frame rate from
`probe`. Both commands use the renderer's frame grid starting at file time
zero. All ranges include the first frame and exclude the end. Held
pictures keep their duration. Changing rates can drop or repeat frames.

Both reports count frames on the output grid. Coverage starts at the
track's reported start, rounded to that grid after any offset. If the
first decoded timestamp comes later, the renderer can repeat the first
picture to fill the gap. Those repeats count toward coverage. For example,
an H.264 AVI can report a start at zero with its first picture at 67 ms.
Use `scan video` to check the original timestamps.

### Read a cut report

The report gives the video's `start_frame`, `end_frame` and an ordered
`cuts` array. Each candidate gives the first changed `frame`, its rounded
grid time `at_ms` and a `score` from 0 to 64. The score measures the
size of the change. Clive caps each channel difference at 64 before
averaging and looks for local peaks, short inserts and sudden color
shifts.

An empty `cuts` array doesn't prove the shot was continuous. Fast motion
can hide hard cuts. Clive can also miss dissolves, cuts between similar
pictures and runs of very short static shots, especially at the end of
a clip. Flashes can look like cuts, and dropped or held frames during
motion can produce low-scoring false candidates.

Use `inspect_ms` with `frame` to see a candidate. Clive estimates the
source time from the video start and rounds down because `frame` reads
at or after the requested time. Both `frame` and `scan video` convert
presentation timestamps to microseconds before subtracting the file
start. For variable or rounded timestamps, held frames or rate conversion,
check nearby timestamps with `scan video`.

### Read a comparison

Supply one or more `ID FILE OFFSET_MS` triples. Positive offsets read
later in the named source. In the example, reference time zero corresponds
to 200 ms in `right.mp4`. Clive applies each offset before rate conversion.
Use `align` to check shared audio first if needed. A fixed offset cannot
correct drift or missing passages.

Omit `--range` for the entire reference video, or supply sorted,
non-overlapping ranges inside it. For one picture use `--range 41 42`.
Clive decodes the ranges in one pass, including any gaps. Each row in
`ranges` gives `start_frame`, `end_frame` and independent `scores` by ID.

- Check each source's covered `frames`, `start_frame` and `end_frame`.
  Missing coverage gives zero frames and null bounds and errors.
- `mean_error` and `max_error` measure differences over covered frames
  on a 0–255 scale. Lower is closer. `max_error_frame` locates the first
  peak on the reference grid. A single mismatch can be hard to see in
  the mean.
- Both commands compare 32 × 18 YUV thumbnails using absolute differences
  with double weight on luma. Sources are fitted to the reference aspect
  ratio with padding. Crops, overlays, compression and different color
  tags can change the scores. Inspect similar angles by eye.

### Video analysis limits

- `cuts` and whole-video comparisons reject video extending beyond two
  hours on the reference clock. Split longer recordings before detecting
  cuts. With `compare video`, you can use `--range` within the first two
  hours of a longer reference.
- Use up to 10,000 cuts or ranges and eight sources with unique IDs of
  1–128 bytes and offsets within two hours of zero. The CLI reserves
  `--range` as an option.
- Use square-pixel SDR video. If rotated footage changes size or pixel
  format midstream, use a copy with a fixed size and format.
- MPEG-TS and MPEG-PS decode from the beginning for each seek. Many
  switches late in a long recording can make rendering slow. For faster
  seeks, remux a copy into MP4 or MKV without re-encoding if the codecs
  allow it. Check offsets again before editing. For Ogg, `frame` and
  `scan` decode from the beginning, while rendering and comparison seek.

When building an edit, check that each camera covers the entire program
even if it appears only briefly. Moving `start_ms` shifts the frame grid.
Check coverage with `apply --dry-run` and inspect tight cuts with `trace`
or a preview.

## Make a multicamera cut

Send a complete edit to `apply` on stdin. This example assumes two
synchronized recordings at least 13 seconds long, each with one microphone.
Revision zero creates a project. Add `--dry-run` after `0` to try it first.

```sh
clive-studio media work apply show.clive 0 <<'JSON'
{
  "size": [1280, 720], "rate": [30000, 1001],
  "start_ms": 1000, "end_ms": 12500, "fade_ms": 150,
  "sources": {
    "a": {"file": "left.mp4", "gain_db": 2},
    "b": {"file": "right.mp4", "gain_db": 0, "center_pct": 55}
  },
  "shots": [
    {"label": "Welcome", "at_ms": 1000, "angle": "a"},
    {"label": "Answer", "at_ms": 4300, "angle": "b"},
    {"at_ms": 8900, "angle": "a", "right": "b"}
  ],
  "omit_ms": [[7600, 8500]]
}
JSON
```

Once the edit is saved, preview and export directly from the project.

```sh
clive-studio media work show show.clive
clive-studio media work render show.clive preview sample.webm 30 160
clive-studio media work render show.clive cpu-fallback program.webm
clive-studio work work check program.webm
clive-studio media work sync show.clive program.webm
```

### Finish a long render in ranges

Rebuild the media bundle and CLI together before rendering. Read `frames`
and `revision` with `show`. The cut above has 318 output frames. Render
adjoining parts in the work directory and pass them in timeline order.

```sh
clive-studio media work render show.clive cpu-fallback part-1.webm 0 137
clive-studio media work render show.clive cpu-fallback part-2.webm 137 318
clive-studio media work assemble show.clive final.webm part-1.webm part-2.webm
clive-studio work work check final.webm
clive-studio media work sync show.clive final.webm
```

- Supply two or more parts. The first starts at frame zero. Each exclusive
  end is the next start, and the last end must equal `frames`. If a job
  times out, retry just that span or split it into smaller ranges.
- Settle the mix before rendering. Any edit, even a gain change, creates a
  new revision and requires rendering every part again.
- Use explicit bounds and the same saved revision for every part. Render
  all parts again if you upgrade from a version with different frame
  timing. Clive records the bounds and a digest of the frame timing
  version, revision, edit and original fingerprints in the WebM.
  Clive rejects previews, older untagged exports, gaps, overlaps and
  incompatible pictures. Keep the parts unmodified.
  Clive opens one file per part to verify coverage before starting the mix.
- Clive copies the VP9 frames from each keyframe start onto one continuous
  frame clock, preserving each part’s video quality. It ignores the parts’
  audio and renders a new 96 kbps Opus mix from the original audio
  sources. Keep those available. The report gives
  `video: "copy"`, `ranges`, `frames` and `samples`. Clive checks the
  decoded frame and sample counts and enforces `max_true_peak_db` on
  the full mix before publishing the new file.

## Choose an export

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

## Assemble an episode

Add a `storyline` to play any part of a cut more than once or in a new order.
This example takes a cold open from the middle of the multicamera edit
above, adds a title and plays the whole cut with a cutaway. Put an opaque
`card.png` and at least six seconds of `theme.wav` in the media directory.
The music starts under the title and drops 14 dB as the dialogue returns.

```sh
clive-studio media work show show.clive |
  jq '.frames as $end | .edit |
      .sources.card = {file:"card.png",still:true} |
      .sources.theme = {file:"theme.wav"} |
      .storyline = [
        {id:"quote",range:[140,230]},
        {id:"title",source:"card",range:[0,60],sounds:[
          {source:"theme",at_sample:0,samples:[0,288000],gain_db:-8,
           fade_in_samples:9600,fade_out_samples:48000,
           gain_points:[{at_sample:72000,db:0},{at_sample:96000,db:-14}]}
        ]},
        {id:"conversation",range:[0,$end],
         b_roll:[{source:"b",at_frame:15,frames:[30,75]}]}
      ]' |
  clive-studio media work apply episode.clive 0
clive-studio media work show episode.clive | jq '.layout'
clive-studio media work render episode.clive preview opening.webm 75 240
clive-studio media work render episode.clive wav episode.wav
```

- **Order.** Give each clip a unique, nonempty `id` of your choice. Insert,
  remove or move objects in the list. Later clips close up automatically.
  Copy a clip with a new ID to repeat it. Its connections move with it.
  `show` and `apply` report the resolved output `layout`, including overlap.
  Check `previous_layout` on a revision's dry run. Removing `storyline`
  returns to the underlying cut if it is a valid edit on its own.
- **Ranges.** Use half-open `[first,end]` ranges in output-rate frames for
  picture, or 48 kHz samples for audio-only projects. Without `source`, a
  clip reads the shared program **after** omissions and camera switches,
  with the microphone mix intact. Ranges stay numeric when you revise the
  underlying cut. Check them again after changing omissions.
- **Independent originals.** A clip with `source` reads that file from
  its own zero. Set `gain_db` on the clip to include its audio. Omit it
  for picture alone. To start without a shared program, use `size` and
  `rate` with no shots or time range, or `"audio": {}` and a gain on
  each audio clip. For example, two independent five-second audio clips
  with `"crossfade": 48000` on the second make nine seconds. Leave source
  gains unset when there is no microphone program.
- **Transitions.** `crossfade` on the incoming clip overlaps its start
  with the previous clip's end in the same units as `range`. Picture
  switches at the overlap start. Primary audio fades linearly across it.
  Leave the first clip at zero, keep incoming and outgoing fades disjoint
  and leave each clip some visible duration before the next starts.
  Hard cuts fade down and back up over as much as 5 ms on each side,
  even between adjacent ranges of the same recording. Keep continuous
  speech in one clip when possible. Fractional rates round absolute
  boundaries. Clive trims the last sample or adds one silent
  sample when needed to fit a moved clip without accumulating drift.
- **B-roll.** Each `b_roll` entry replaces picture alone at a clip-local
  `at_frame`. `frames` selects a range in the named file at the output
  rate. List entries in order, without overlap, within the clip's visible
  portion. For a still, use `[0,duration]`.
- **Music and effects.** Each `sounds` entry starts at a clip-local
  `at_sample` in that same visible portion and can run across later clips
  up to the end of the episode. `samples` selects a range in the file.
  Use `gain_db`, optional non-overlapping fades and `gain_points` to duck
  the sound. All positions use 48 kHz samples. Point zero is the start of
  the selected sound. These fades run independently of clip crossfades.

Named clips and connections read originals directly, ignoring shared
offsets, padding and microphone processing. Their audio is downmixed to
mono. Clive applies master gain, limiting and outer fades to the assembled
mix. Preview and render ranges use this final output clock. An assembly
needs at least one audio layer and supports up to 24 hours. Each connected
sound can have up to 512 gain points of its own, separate from the 512
shared across the microphones.

### Large projects and render capacity

Register media once under `sources` and reuse those keys throughout the
edit. Leave `gain_db` off a source to keep it out of the microphone mix.
There is no fixed count of sources, shots, clips or connections. Keep
each edit and the saved project including history within 16 MiB.

Applying an edit checks every registered file and probes the streams used
by the shared program, clips and connections. Rendering only needs originals
for the selected range, including audio processing around its boundaries.
Clive decodes one picture at a time, or two for a split. A cutaway replaces
the underlying picture. WAV and M4A exports skip picture entirely.

Run `clive-studio doctor | jq .audio_input_limit` to see how many audio
inputs Clive will mix at once on this machine. Each connected sound or
independent clip with audio counts once. Each program clip counts all its
enabled microphones. A crossfade between two four-mic program clips under
music peaks at nine inputs. Adjacent clips without overlap share capacity.

Clive budgets two inputs per available logical CPU with a floor of 24
to accommodate existing mixes. The process open-file limit can lower that
budget. Clive reserves 24 descriptors for the workspace, picture and
encoder, plus one per range during assembly. It then budgets three per
audio input for files and pipes. This is
an estimate. Other processes and memory pressure can still affect a render.
You can save and revise a project that exceeds the local budget. A render
over budget stops before encoding and reports the limiting resource,
peak input count and 48 kHz output sample. The peak can fall in the
limiter's preroll or lookahead. Reduce overlap or export a less demanding
range. Raising the open-file limit helps only when it sets the budget.

The render report includes `sources_used` (distinct keys), `peak_picture_inputs`
and `peak_audio_inputs`. With limiting enabled, storyline ranges include up
to one second of earlier audio and 5 ms of lookahead for the master limiter.
These extra samples don't appear in the export.

## Revise the cut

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

### Earlier projects

Clive reads version 1 projects in memory and moves their old shot names
into labels across the current edit and undo/redo history. Use `show --edit`
to get the new IDs before revising a cut. The next saved edit writes
version 2. To upgrade immediately without changing the edit, revision or
undo stack, use the current revision from `show`, for example
`clive-studio media work upgrade show.clive 4`.

### Picture timing and mix

- Times are integer milliseconds on a common source clock. Ranges include
  their start and exclude their end. A positive source `offset_ms` reads
  later in that file for **both** picture and sound by default.
- To advance a microphone by 25 ms without moving the picture, use
  `"a": {"file": "left.mp4", "gain_db": 2, "audio_offset_ms": 25}`
  in the `apply` example above. This reads 1,200 samples later at 48 kHz.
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
  size. No [export preset](#choose-an-export) copies source chapters.

### Evidence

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

### Compare audio over time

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

### Trace and verify a render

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

### Offline transcription

Clive uses NVIDIA Parakeet TDT 0.6B v3 in 25 European languages on CPU.
For this optional command, prepare a trusted Python 3.12 virtual environment
and the sherpa-onnx int8 model once. Run these commands in a fresh directory
with Python 3.12, curl, shasum and tar installed.

```sh
export CLIVE_SPEECH="$PWD/speech"
python3.12 -m venv "$CLIVE_SPEECH"
"$CLIVE_SPEECH/bin/python" -m pip install sherpa-onnx==2.0.4 numpy==2.2.6
model=sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8
curl -fLSs "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/$model.tar.bz2" -o "$model.tar.bz2"
echo "a2bc508667e1016024d4a335627c1f3d866a0b9e70a2279fed299b18e756e3d1  $model.tar.bz2" | shasum -a 256 -c - &&
  tar -xjf "$model.tar.bz2" && mv "$model" "$CLIVE_SPEECH/model"
```

Keep `CLIVE_SPEECH` set to the absolute virtual environment path in later
sessions. `clive-studio doctor` reports `speech_files` when the interpreter,
three model graphs and token file are present. Clive downloads nothing.

Use `clive-studio media work transcribe left.mp4 0 60000 review.srt`.
SRT times are relative to the excerpt. Clive splits long audio near quiet
points every 12–18 seconds. Review text and timing against the recording,
especially when speech continues across a split.

### Current limits

Clive uses the first video and audio streams
in each file. Use progressive SDR video with square pixels. Check
`field_order` in `probe` when available. Clive does not deinterlace
video, so interlaced footage can show combing in motion. Clive rejects
tagged HLG, PQ, BT.2020 primaries and non-square pixels. When a YUV
video has no matrix tag, frame extraction and rendering assume BT.709 at
1280 pixels wide or 720 lines and above. Smaller untagged video and JPEGs
use the decoder's BT.601 default. Inspect untagged footage visually.
`levels`, `align`, `compare` and `sync` reject audio longer than two hours per file,
even for a short edit.
Transcript requests cover up to two hours each. Projects and edit inputs
are capped at 16 MiB including history. Branch before reaching this limit.
Rendering runs in the foreground. Repeated short shots can be slow
because switching to another camera can require a new seek.
Rendering can fail if a video with rotation metadata changes resolution
or pixel format midstream. Use a copy with both held constant.
Each selected clip or sound still decodes audio from the start of its
program or file to preserve processing and timing. Without a storyline,
previews process the microphone mix from the start. There is no
persistent worker, automatic relinking, cross-camera drift correction, GUI or MCP server.
A killed process may leave an unpublished hidden temporary file.

## Development

Run `scripts/check` after building media. `scripts/check media` prints
release-mode timings for two synthetic 1280 × 720 cameras, moving markers
and independent 440 Hz and 880 Hz tones. The test decodes the export and
two previews to check source offsets, seek accuracy, shot boundaries, both
sides of the split, chroma values, tone placement, microphone lag and
sample count. A numbered 30 fps fixture includes a held frame, staggered
stream starts, a 25 ms microphone adjustment and sample markers. It checks
a cut and a seek at 30000/1001 fps. The audio benchmark generates
staggered stereo FLAC and AAC in MP4 plus a WAV reference with a separate
tone. It checks offset evidence across a cut, overlapping signals,
gain changes, exact samples, a preview
across the join, a revised mix and a repeat render after undo. Assembly
tests check cutaway boundaries, unchanged dialogue under B-roll,
crossfades, ducking and exact preview samples. They also exercise a late
preview across 501 clips with missing off-screen cameras and a mix that
exceeds the local input budget. A separate
test combines an AV1 keyframe in IVF with 24-bit big-endian AIFF and checks
the decoded WebM picture and tone. Timings are observational.

See [applications](apps/), [libraries](crates/), [security](SECURITY.md)
and [contribution rules](CONTRIBUTING.md). Clive uses [Apache-2.0](LICENSE).
