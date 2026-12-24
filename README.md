# Clive

Clive is a local audio and video editor for agents on Linux and macOS.
Inspect recordings, choose a cut and render on the CPU. The Rust engine
validates the edit, keeps microphones running across camera switches and
writes a new WebM or WAV. Originals stay in place. No network, GPU or display is
needed to edit.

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
containers are selected for local, single-file recordings. Exports remain
VP9/Opus WebM and 24-bit PCM WAV.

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
    "host": {"file": "host.mp4", "gain_db": 0},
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
  `master_db` adjusts the sum before a 0.72 peak limiter. `fade_ms` fades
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

## Compose title and end cards

Use one picture edit for the artwork and the timeline. Rebuild the media
bundle with `scripts/build-media` when upgrading for blur and alpha handling.
The CLI includes its fonts. No display, system font setup or runtime
download is needed. Put an opaque `cover.jpg` and a transparent `logo.png`
in the media directory. This example makes two silent cards at 30 fps.

```sh
clive-studio media work apply cards.clive 0 <<'JSON'
{
  "size": [1280,720], "rate": [30,1],
  "sources": {
    "cover": {"file":"cover.jpg","still":true},
    "mark": {"file":"logo.png","still":true}
  },
  "cards": {
    "title": {
      "background":"cover", "blur":36, "dim_pct":55,
      "layers":[
        {"kind":"image","source":"cover","rect":[80,120,480,480]},
        {"kind":"image","source":"mark","rect":[640,148,120,56]},
        {"kind":"text","text":"EPISODE 17","at":[640,300],"px":34,"color":[255,216,167]},
        {"kind":"text","text":"First light","at":[636,350],"px":108,
         "font":"Roboto Bold","color":[255,255,255]}
      ]
    },
    "credits": {
      "background":"cover", "blur":24, "dim_pct":60,
      "layers":[
        {"kind":"image","source":"mark","rect":[550,242,180,84]},
        {"kind":"text","text":"Thanks for listening","at":[382,386],"px":76,
         "font":"Roboto Bold","color":[255,255,255]}
      ]
    }
  },
  "storyline":[
    {"id":"intro","source":"title","range":[0,90]},
    {"id":"outro","source":"credits","range":[0,60]}
  ]
}
JSON
clive-studio media work card cards.clive title title.png
clive-studio media work card cards.clive credits credits.png
clive-studio media work render cards.clive preview cards.webm
clive-studio media work show cards.clive
```

- Register PNG or JPEG assets as still sources. Give cards distinct
  names outside the source keys. Clive center-crops the background to
  fill the canvas and composites it over black. `blur` is Gaussian sigma
  in canvas pixels and `dim_pct` darkens the background. Both default to
  zero and accept 0 through 100.
- Layers paint in list order. Coordinates start at the canvas top left.
  Images keep their aspect ratio, centered inside `[x,y,width,height]`.
  Use PNG alpha for logos. Text uses `at` for the line's top left,
  `px` for line height (minimum 8) and RGB values from 0 through 255.
  Place one line per layer. Clive rejects overflow and missing glyphs.
  Use simple left-to-right text. There is no automatic wrapping, kerning
  or complex script shaping.
- Choose `Roboto` (default) or `Roboto Bold`. Other names always use
  regular Roboto. Check `font_fallbacks` from `apply` or `card`.
  `card PROJECT NAME OUT.png` exports at full size without timeline fades.
- Use the card name as a clip's `source` with `"range":[0,duration]` in
  frames. Repeat with a new clip ID. For a 30-frame cutaway, add
  `{"source":"credits","at_frame":15,"frames":[0,30]}` to a clip's
  `b_roll`. Attach `sounds` to a card clip and leave its gain unset.
- To revise all uses, read `show`, update the named card and submit the
  full edit at that revision.
  Use `--dry-run` first. The project retains the layers and original
  fingerprints. Exported PNGs are independent copies.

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
supports up to 24 hours and needs at least one audio layer unless it
consists solely of card clips without B-roll. Each connected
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
the underlying picture. WAV exports skip picture entirely.

Run `clive-studio doctor | jq .audio_input_limit` to see how many audio
inputs Clive will mix at once on this machine. Each connected sound or
independent clip with audio counts once. Each program clip counts all its
enabled microphones. A crossfade between two four-mic program clips under
music peaks at nine inputs. Adjacent clips without overlap share capacity.

Clive budgets two inputs per available logical CPU with a floor of 24
to accommodate existing mixes. The process open-file limit can lower that
budget. Clive reserves 24 descriptors for the workspace, picture and
encoder, then budgets three per audio input for files and pipes. This is
an estimate. Other processes and memory pressure can still affect a render.
You can save and revise a project that exceeds the local budget. A render
over budget stops before encoding and reports the limiting resource,
peak input count and 48 kHz output sample. The peak can fall in the
limiter's preroll or lookahead. Reduce overlap or export a less demanding
range. Raising the open-file limit helps only when it sets the budget.

The render report includes `sources_used` (distinct keys), `peak_picture_inputs`
and `peak_audio_inputs`. Storyline ranges include up to one second of earlier
audio and 5 ms of lookahead for the master limiter. These extra samples
don't appear in the export.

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
Use a local filesystem with reliable timestamps. CPU exports and `sync`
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
  later in that file for **both** picture and sound. Cuts and omissions
  round to the nearest frame relative to the program start. Sample
  positions round from absolute frame boundaries at 48 kHz. Ties round up.
  Picture timestamps round to the output frame grid. A frame captured
  before `start_ms + offset_ms` can still be on screen at the start of the
  edit. For example, a slide held from 0 to 4 seconds remains visible for
  the first three seconds of a cut starting at 1 second.
  Preview indices refer to output frames after omissions.
  Validation checks decoder availability and coverage through the rounded end of
  the edit. A stream may start later than its container. For example, if
  video begins 7 ms late and its offset is zero, set `start_ms` and the
  first shot to at least 7 ms. When a stream has no duration, as in many
  Matroska files, Clive uses the container duration. A short stream may
  fail during render.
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
- Both WebM presets use software VP9 and Opus. Preview caps width at 640.
  `cpu-fallback` preserves the canvas size. Neither preset copies source chapters.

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
`compare` and `sync` sample a loud half second per minute. All three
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
Each selected clip or sound still decodes audio from the start of its
program or file to preserve processing and timing. Without a storyline,
previews process the microphone mix from the start. There is no
persistent worker, automatic relinking, drift correction, GUI or MCP server.
A killed process may leave an unpublished hidden temporary file.

## Development

Run `scripts/check` after building media. `scripts/check media` prints
release-mode timings for two synthetic 1280 × 720 cameras, moving markers
and independent 440 Hz and 880 Hz tones. The test decodes the export and
two previews to check source offsets, seek accuracy, shot boundaries, both
sides of the split, chroma values, tone placement, microphone lag and
sample count. The audio benchmark generates staggered stereo FLAC and AAC
in MP4 plus a WAV reference with a separate tone. It checks offset evidence
across a cut, overlapping signals, gain changes, exact samples, a preview
across the join, a revised mix and a repeat render after undo. Assembly
tests check cutaway boundaries, unchanged dialogue under B-roll,
crossfades, ducking and exact preview samples. They also exercise a late
preview across 501 clips with missing off-screen cameras and a mix that
exceeds the local input budget. A separate
test combines an AV1 keyframe in IVF with 24-bit big-endian AIFF and checks
the decoded WebM picture and tone. Timings are observational.

See [applications](apps/), [libraries](crates/), [security](SECURITY.md)
and [contribution rules](CONTRIBUTING.md). Clive uses [Apache-2.0](LICENSE).
