# PREREQ-921 Current Apple Silicon archive qualification

## Registration

2026-12-26, Codex. Related [native packaging issue #921](https://github.com/magnus919/SlopSearX/issues/921).
An Apple Silicon installer needs an archive whose packaged binaries complete
the install, runtime smoke, upgrade and rollback checks on the current source.
The [previous workflow run](https://github.com/magnus919/SlopSearX/actions/runs/51380636076)
passed both Linux targets. Its macOS job was cancelled with zero recorded steps.
The most recent prior Apple Silicon success used `8aa7fdb2`.

Choose the archive qualification gap ahead of quality comparisons that still
require native replay inputs and independent judgments. This is a bounded
qualification prerequisite for the normal archive install and service paths.
It does not measure application improvement or runner reliability.

- Pin source and workflow to main `42fe6fdfd1f3575d99e8361d9b02f8421ff95808`.
  Use the existing O04 native release archives workflow. No workflow or runtime changes.
- Primary metric is a completed, passing Apple Silicon archive qualification at
  the pinned source, with the workflow's exact archive and smoke evidence
  retained. Baseline is 0/1 from the cancelled job. Threshold is 1/1.
- Guardrails require fresh Linux x86-64 and arm64 jobs to pass unchanged, exact
  source identity, and completion of the archive install, runtime smoke,
  upgrade and rollback checks. Artifact provenance must identify this workflow
  run and source. Disable attestation and preserve normal runner checks.
- Dispatch once via `gh workflow run rust-o04-release-archive.yml --ref main
  -f attest=false`, then verify the run's head. Stop after the workflow reaches
  a terminal state or at the scheduled cycle's 45-minute limit, whichever
  comes first. No additional attempt if capacity or qualification fails.
- No live search or model provider calls. Archive checks use their standard
  isolated qualification fixtures. Hosted compute usage and runner charges
  are unknown unless reported. No production or release change.
- Fixed qualification. No statistical interval. A successful run establishes
  archive qualification for the pinned revision only. Cancellation or deadline
  leaves qualification unconfirmed. Preserve the run link and guard outcomes.
