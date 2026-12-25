# Clive documentation

Start by [building Clive](build.md) and [choosing a workspace](workspace.md).
The examples read recordings from `media/` and write projects and exports
to a separate `work/` directory.

## Inspect recordings

- [Check supported inputs](formats.md) and [current limits](formats.md#current-limits)
- [Scan audio and video and make contact sheets](scan.md)
- [Find visual changes and compare video](video.md)
- [Align recordings and check sync](sync.md)
- [Transcribe speech offline](transcription.md)

## Edit a project

- [Make an audio master](audio.md) with two microphones and sample-accurate cuts.
- [Make a multicamera cut](multicamera.md) with two angles and a split screen.
- [Revise the cut](revisions.md) with a dry run, then undo or redo changes.
- [Assemble an episode](episode.md) with a title, cutaway and music.

## Render and review

- [Choose an export](export.md) for WebM, MP4, M4A or WAV.
- [Finish a long render in ranges](multicamera.md#finish-a-long-render-in-ranges).
- [Trace and verify a render](verify.md) against the project or a reference.

## Development

- [Contributing and tests](../CONTRIBUTING.md)
- [Applications](../apps/) and [Rust libraries](../crates/)
- [Dependency inventory](../DEPENDENCIES.md)
- [Security](../SECURITY.md)
