# Working on Clive

Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup and dependency policy and
[SECURITY.md](SECURITY.md) before executing untrusted code. Everything needed
to contribute belongs in this public repository or its public prerequisites.

- Use Clive for the product and `clive-studio` for the CLI and distribution
  package. Keep interfaces in `apps/` and reusable Rust code in `crates/`.
  Introduce a crate only when the change needs it.
- Agents make editorial choices. Clive validates and executes them through
  shared engine behavior. Keep interfaces independent and edits reversible.
- Preserve offline, headless CPU operation. Protect original media, validate
  paths against authorized workspaces and keep user data on-device. Never
  send diagnostics without explicit user consent.
- Keep proposals separate from accepted behavior. Avoid speculative formats,
  storage layers, dependencies and placeholder code.
- Express intent in names and tests. Follow the
  [comment policy](CONTRIBUTING.md#code-comments).
- Run `scripts/check` and report what ran, what was skipped and why. Follow
  [REVIEW.md](REVIEW.md) when reviewing a change.
