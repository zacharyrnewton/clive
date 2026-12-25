# Clive

Clive is a local audio and video editor for agents on Linux and macOS.
Use `clive-studio` to inspect recordings, sync microphones, cut between
cameras and render a new file. Edits are reversible and originals stay
untouched. Editing runs offline on the CPU.

## Build from source

Clive is in development. Install [Rust and build tools](CONTRIBUTING.md)
and the media dependencies for your platform.

- **Ubuntu** — `sudo apt install nasm pkg-config libvpx-dev libopus-dev libdav1d-dev zlib1g-dev libdigest-sha-perl curl xz-utils`
- **Apple Silicon** — `brew install libvpx opus dav1d pkgconf`

From the repository root, run

```sh
scripts/build-media
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
clive-studio doctor
```

## Try it

With a trusted recording at `media/left.mp4`, inspect its streams and
extract a frame at 1.5 seconds to `work/left.png`.

```sh
mkdir -p work
clive-studio media work probe left.mp4
clive-studio media work frame left.mp4 1500 640 left.png
```

Run `clive-studio --help` for the full command list.

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Apache-2.0](LICENSE)
