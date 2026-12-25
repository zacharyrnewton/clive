# Find visual changes and compare video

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

## Read a cut report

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

## Read a comparison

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

## Video analysis limits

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
