# Make a multicamera cut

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

## Finish a long render in ranges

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

Next, [revise the cut](revisions.md), [assemble an episode](episode.md) or
[verify the render](verify.md).
