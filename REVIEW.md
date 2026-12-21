# Reviewing Clive changes

Report actionable findings with a file, line, impact and way to reproduce
or verify. Prioritize data loss, permission violations and regressions.

- Can a project, symlink or background job escape authorized locations,
  overwrite original media or leak private data?
- Do interfaces use the same engine rules? Check revision conflicts, dry
  runs without writes, atomic edits and undo. For timing changes, look for
  drift at fractional frame rates and differences between preview and export.
- Are new dependencies and assets justified and cleared under the
  [dependency policy](CONTRIBUTING.md#review-dependencies)? Inspect changed
  features, the lockfile and native build steps.
- Can untrusted contributions reach secrets, write permissions or private
  infrastructure? Check action commit pins and checkout credential handling.
- Check that links support upstream constraints, Rustdoc describes contracts
  and safety notes justify unsafe operations. Flag narration in any of these.
- Does the evidence cover the changed behavior on Linux and macOS? Distinguish
  skipped checks from passing tests.
