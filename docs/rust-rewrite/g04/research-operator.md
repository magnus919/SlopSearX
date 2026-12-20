# Offline research checkpoint commands

`ssx-state-migrate` is a native CLI for checking and transforming a drained
research checkpoint in private disposable Valkey. It is a G04 rehearsal tool.
It cannot pause writers, attach to an application datastore, publish a
deployment, or certify the migration of other state families. The separate
[saved/staged workflow profile](workflow-operator.md) has its own acceptance
scope. Keep the
[exclusive-writer procedure](../../adr/004-rust-valkey-authority-and-migration.md)
in force before capturing any source checkpoint. Start with a sanitized
representative fixture.

## Run the commands

Build with pinned Rust using the [registered build and temp roots](../../RUST_BUILD_FOOTPRINT.md).
Use a short canonical workspace owned by the current user with mode 0700.
Place the exact RDB in it with mode 0600. Set
`SLOPSEARX_TEST_VALKEY_SERVER` to the absolute canonical path of the reviewed
Valkey 8.1.10 executable, and `SLOPSEARX_TEST_VALKEY_SERVER_SHA256` to its
independently recorded SHA-256. Run under the established test process
egress guard. Valkey listens only on a new private Unix socket. Ensure the
workspace's socket path fits the host Unix path limit.

```sh
cargo build --locked -p ssx-infra --bin ssx-state-migrate
operator="$CARGO_TARGET_DIR/debug/ssx-state-migrate"
valkey="$SLOPSEARX_TEST_VALKEY_SERVER"
valkey_sha="$SLOPSEARX_TEST_VALKEY_SERVER_SHA256"

"$operator" inspect "$workspace" "$valkey" "$valkey_sha" drained.rdb "$drained_sha"
"$operator" export "$workspace" "$valkey" "$valkey_sha" drained.rdb "$drained_sha" drained.capsule
"$operator" validate "$workspace" "$valkey" "$valkey_sha" drained.capsule "$capsule_sha"
"$operator" migrate "$workspace" "$valkey" "$valkey_sha" drained.capsule "$capsule_sha" forward forward.capsule
"$operator" reconcile "$workspace" "$valkey" "$valkey_sha" drained.capsule "$capsule_sha" forward.capsule "$forward_sha"
```

Set `drained_sha` from the exact captured archive. Use the corresponding
successful export or migration receipt for `capsule_sha` and `forward_sha`.
For rollback, drain all admitted native work and export its **latest**
checkpoint, including native-created jobs, attempt charges, indexes and
linked snapshots. Pass that new capsule and digest to `migrate` with
`rollback`, then pass the same source and returned candidate digest to
`reconcile`. An older forward candidate cannot reconcile against the latest
capsule. If a migration process exits after publication but before printing
its receipt, retry the exact inputs and output name. An existing output is
accepted only if it reconciles against that source and requested direction
and its parent directory is synchronized successfully.
Before the atomic link there is no selectable output at that name. An
abrupt process stop before publication can leave a private staging
directory or a private Valkey process. Audit and retire only that run's
owned scratch state before reusing the workspace.

## Retained state and refusal

This profile preserves retained job bytes, attempts and budgets, legacy and
native idempotency aliases, recent and ready indexes, the persistent global
and scoped ready cursors and immutable snapshots.
It adds only the missing other-version alias for a bound job. It preserves
the exact absolute millisecond deadline using `PXAT NX`. Checkpoint reopens
and reconciliation compare the observed contents with the expected projection.
Logical snapshot expiry remains separate from physical retention. The tool
refuses active worker ownership, cancellation markers, ambiguous delimited
identities, missing linked evidence, conflicting declared snapshot query
IDs, active reconciliation throttles, malformed ready cursors, changed
aliases or expiries and unknown key families. Legacy links that omit the
query ID still require a retained snapshot in the same tenant. If time elapsed and retained content differs on reopen, stop
and inspect a fresh drained checkpoint. The pilot caps RDB input at 8 MiB,
capsules at 16 MiB and the census at 1,024 keys.

Capsules hold reversible raw checkpoint bytes and require private custody,
including any copies or backups. CLI receipts contain status, counters,
absolute deadline bounds and SHA-256 fingerprints. Keep checkpoint and
capsule contents out of public logs. Only the deterministic synthetic test
record includes emitted RDB bytes and the exact retained job and snapshot
payloads for independent legacy verification. If the archive has aged past
physical expiry, an isolated replay of those payloads can verify Python
decoding at the recorded logical clock. That check does not repeat the
physical restore proof.

The automated process-level case checks both directions, a real private
Valkey restart, a native-written post-handoff checkpoint, read-only replay
through the original legacy admission Lua, absolute deadlines, a refusal
before any named output, an interruption after the output is committed
but before the success response, and a concurrent publication race. Run it with the pinned Valkey and explicit registered short temp
root used by the [research rehearsal](research-rollback.md).

```sh
cargo test --locked -p ssx-infra --test g04_research operator_case::research_checkpoint_operator_keeps_latest_writes -- --show-output --include-ignored --exact --test-threads=1
cargo xtask check G04 --output "$SLOPSEARX_BUILD_RUN/G04.json"
```

`g04-executed-offline-research-operator` records this scoped case only on
success. Overall G04 remains incomplete while production fencing, mixed
family validation and integrated rollout timing remain open.
