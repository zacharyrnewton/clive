# Clive

Clive is a local audio and video editor for agents on Linux and macOS.

[Build from source](docs/build.md) · [Documentation](docs/README.md) · [Contributing](CONTRIBUTING.md)

An agent chooses the shots, timing and mix. Clive validates the edit and
renders a new file on the CPU. Your recordings stay on your machine and
the originals stay untouched. Editing works offline without a GPU or display.

## What you can do

- **Inspect recordings.** Find scene changes, extract frames and line up
  microphones using a sound they recorded in common.
- **Cut between cameras.** Switch angles or show two cameras side by side
  while the conversation continues across cuts.
- **Mix an episode.** Mute idle microphones, add a cold open and lower
  background music under dialogue.
- **Review changes.** Preview a range, undo a revision or trace an exported
  frame back to its source.

## Get started

Clive is in development. Build the `clive-studio` CLI from the repository
root after installing the [build prerequisites](docs/build.md).

```sh
scripts/build-media
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
clive-studio doctor
```

With a trusted recording at `media/left.mp4`, inspect its streams and
extract a frame at 1.5 seconds to `work/left.png`.

```sh
mkdir -p work
clive-studio media work probe left.mp4
clive-studio media work frame left.mp4 1500 640 left.png
```

Run `clive-studio --help` for the command list. Commands return JSON on
stdout and report errors as JSON on stderr.

## Guides

- [Make a multicamera cut](docs/multicamera.md)
- [Make an audio master](docs/audio.md)
- [Assemble an episode](docs/episode.md)
- [Choose an export format](docs/export.md)

See [all documentation](docs/README.md) for workspace setup, supported
formats, analysis tools and render verification.

## Contributing

See [Contributing](CONTRIBUTING.md) for setup and tests and
[Security](SECURITY.md) for private vulnerability reporting.
Clive is licensed under [Apache-2.0](LICENSE).
