# Native intent-ranking manifest replay

`ssx-coverage-replay replay-intent-ranking` replays the existing
`intent-ranking-offline-replay-manifest/1` input without Python or provider
access. It accepts the manifest path and SHA-256, stage UUID, source revision,
archive root, externally supplied ordered operation IDs, and optionally the
expected result SHA-256:

```text
ssx-coverage-replay replay-intent-ranking MANIFEST SHA256 STAGE_UUID SOURCE_REVISION ARCHIVE_ROOT OP1[,OP2...] [--result-sha256 SHA256]
```

The caller remains responsible for supplying the authority-bearing pins. The
command binds every compiled request before archive access, verifies the exact
response archive inventory and each receipt/body digest before parsing any
response, then emits the legacy `intent-ranking-offline-replay-result/1`
diagnostic shape. Invalid provider response bytes produce the incumbent-order
fallback with `status=fallback`; archive corruption or inventory mismatch is a
hard error. Results are diagnostic only and do not authorize selection or
execution.

The frozen success and invalid-response result digests in
`coverage_acquisition_schedule.rs` were generated independently with the
legacy Python `replay_manifest` against the same deterministic fixture and
archives. The native test executable does not invoke Python.

## Migration state and rollback

The legacy surface is the callable
`scripts.intent_ranking_replay.replay_manifest`; it is a Python function, not a
standalone CLI command. O03 currently records the generic successor
`ssx experiment replay --plan <id> --input <path> --output <path>`. Its mapping
should be updated to the specific
`ssx-coverage-replay replay-intent-ranking MANIFEST SHA256 STAGE_UUID SOURCE_REVISION ARCHIVE_ROOT OP1[,OP2...]`
command when the shared inventory owner integrates that contract change.

Until then, call the Python function directly and compare its externally
pinned result digest with the native output when qualifying an existing
manifest/archive set. Keep the Python implementation and receipt format as the
rollback path until the O03 mapping and downstream qualification land. Revert
this change by reverting the native replay module, CLI dispatch, integration
coverage, and O07 required-test entry; retain existing Python scripts and
evidence unchanged.
