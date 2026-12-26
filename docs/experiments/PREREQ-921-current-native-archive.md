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

## Readout

Registration commit `3029e326b5a93db65f53bf0156ede9f394772bfc`.
[Run 51958455293](https://github.com/magnus919/SlopSearX/actions/runs/51958455293)
completed on `42fe6fdf`. The Apple Silicon qualification went from no
completed result in the earlier run to **1/1 passing** on the retry.
Both Linux jobs passed. The attestation job was skipped.

The downloaded [Apple Silicon artifact](https://github.com/magnus919/SlopSearX/actions/runs/51958455293/artifacts/17917032415)
contains archive version `0.1.0` and the install, runtime and upgrade receipts.
The [verification](evidence/PREREQ-921/macos-verification.json) recomputed the
tarball digest, matched the embedded release metadata and bound the receipts
to the same archive, target and source. Fresh install, reinstall, uninstall,
loopback smoke, denied non-loopback connections, upgrade, rejected upgrade,
and rollback all passed. The [workflow record](evidence/PREREQ-921/workflow.json)
preserves the exact job outcomes and timestamps.

To repeat the receipt verification, download the Apple Silicon artifact into
a directory and pass that directory to
`python3 docs/experiments/evidence/PREREQ-921/verify-receipts.py.txt`.

The Apple Silicon job recorded 20m 1s from start to finish. The retry used the
same workflow and source as the cancelled run. This verifies that the pinned
archive qualified once. It does not establish a change in runner reliability.
No live search or model requests were made. Hosted billing was unavailable.
Distribution and release status remain unverified.
