# Build

Follow [Contributing](../CONTRIBUTING.md) for Rust and check tools. The media build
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
[dependency inventory](../DEPENDENCIES.md) before distributing binaries.

Next, [choose a workspace](workspace.md) and inspect a recording.
