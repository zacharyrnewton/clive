# Clive

Clive is an open-source, local-first video editing engine for AI agents on
Linux and macOS. The goal is to let agents inspect footage, make reversible
edits and render finished videos while keeping original media on the device.

**Status** — This repository contains the development workspace. There is
no runnable editor or installable package yet. The CLI executable and
distribution package will both be named `clive-studio`.

## Development

- [Applications](apps/) will provide interfaces to the shared Rust engine.
- [Libraries](crates/) will hold reusable engine code.
- [Contributing](CONTRIBUTING.md) covers setup, local checks and dependency review.
- [Security](SECURITY.md) explains how to report a vulnerability privately.

Clive is licensed under [Apache-2.0](LICENSE).
