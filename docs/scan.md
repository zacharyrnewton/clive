# Scan source media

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
