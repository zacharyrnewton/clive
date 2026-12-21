# Security

## Report a vulnerability

Use [GitHub private vulnerability reporting](https://github.com/zacharyrnewton/clive/security/advisories/new)
when available. If the form is unavailable, open an issue asking only for
a private reporting channel. Wait for a maintainer to provide one before
sharing any details.

Privately include the affected commit, platform, impact and minimal reproduction
using synthetic data. Remove credentials, personal paths, media, transcripts,
prompts and raw logs. No releases have been published yet.

## Review untrusted contributions

Build scripts, procedural macros, tests and workflow changes can execute code.
Review changes before running them locally. Use a disposable environment
without credentials, private files or access to internal services.

Run pull requests on GitHub-hosted runners with read-only repository access.
Keep secrets, signing keys, writable tokens and private runners out of PR
jobs. Never run PR code under `pull_request_target` or pass untrusted artifacts
to a privileged workflow.
