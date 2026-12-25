# Contributing to Clive

## Set up Linux or macOS

Install Git, Bash, jq and a native linker. On Debian or Ubuntu, install
`git bash jq build-essential`. On macOS, run `xcode-select --install` for
Git and the linker, then install jq (for example, `brew install jq`).

Install [rustup](https://rustup.rs/) and run these commands from the repository
root. Rustup reads [the toolchain pin](rust-toolchain.toml) and installs Rust,
rustfmt and Clippy. No agent tools, media downloads or service credentials
are needed.

```sh
rustup show active-toolchain
cargo install cargo-deny --version 0.22.3 --locked
cargo install ast-grep --version 0.51.4 --locked --bin ast-grep
scripts/check
```

Run `scripts/check rust` for formatting, Clippy and tests, or `scripts/check deps`
for license, source and RustSec checks. Dependency checks need network access
to refresh advisories. With no workspace members, the checks validate workspace
metadata and fetch the advisory database, and explicitly skip target checks.

## Media tests

Run `scripts/check` after [building media](docs/build.md). `scripts/check media` prints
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

## Code comments

Run `scripts/check comments` to test the rules and scan Rust and Bash sources.
The full check and CI run this even when the Cargo workspace is empty.

Prefer precise names, types and regression tests. Put the history of a change
in the PR. The lint rejects narration, TODOs, banners and disabled code.
The exceptions are narrow.

- For a constraint imposed by another project, put only its HTTPS issue or
  specification URL after `// ` or `# `. Reviewers check the link's relevance.
- Reserve Rustdoc for module and public API contracts. A `// SAFETY: ...` line
  must explain the following unsafe operation. Unsafe code remains denied by
  default.
- Keep SPDX license and copyright lines and shell shebangs.

## Change the workspace

Add a package only with its first real use. Run `cargo new` under [apps/](apps/)
or `cargo new --lib` under [crates/](crates/). Check that Cargo registered it
in the root manifest and inherited the workspace package fields and lints.
Declare shared dependency versions in `[workspace.dependencies]`. Commit the
updated root `Cargo.lock` with the manifest changes.

Keep pull requests focused. Explain the behavior and include verification
steps. Use `cargo fmt --all` to fix formatting. Add regression tests for
behavior changes. For media work, use reproducible, redistributable fixtures
and assert the resulting frames, audio and timing.

## Review dependencies

[deny.toml](deny.toml) lists the default licenses. Check direct and transitive
dependencies across all features. Record the version, source, purpose, chosen
license for dual-licensed work, distribution method and notice obligations
when introducing a component. Flag native libraries, build scripts, generated
bindings, feature changes, plugins, models and assets for manual review.

- Exclude GPL, AGPL, SSPL, Business Source License, noncommercial, research-only
  and unlicensed material from the core and official packages. Do not copy
  or translate excluded code. `BSL-1.0` in the allowlist means **Boost**.
- Other terms, including LGPL, MPL and custom licenses, require documented
  approval before inclusion. Resolve unclear terms before merging.
- Check actual platform packages separately before release. Verify linking,
  codec patents, source distribution and replacement rights where applicable.
  Generate `THIRD_PARTY_NOTICES.md` from verified release contents.

The Rust standard library and the development tool cargo-deny are used under
their Apache-2.0 option. [ast-grep](https://github.com/ast-grep/ast-grep/releases/tag/0.51.4)
is an MIT-licensed development tool used only for linting. Keep tool pins and
CI archive checksums in sync.
