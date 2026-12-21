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
scripts/check
```

Run `scripts/check rust` for formatting, Clippy and tests, or `scripts/check deps`
for license, source and RustSec checks. Dependency checks need network access
to refresh advisories. With no workspace members, the checks validate workspace
metadata and fetch the advisory database, and explicitly skip target checks.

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
their Apache-2.0 option. Keep tool pins and CI archive checksums in sync.
