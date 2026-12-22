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

## Research job and alias reconciliation

The private paired rehearsal uses the original Python research store and the
native store with two tenants. Each tenant has one original-written job and one
native-written job, and both tenants reuse the same idempotency strings for their
own jobs. The operator projects the missing aliases in each direction. The
rehearsal checks every retained legacy and framed alias against the one job
authorized for that tenant and idempotency string. Job and alias bytes and
absolute deadlines remain exact across the reconciled checkpoints.

Original jobs retain their terminal attempt and charge. Native reservations are
interrupted across a private Valkey restart, then recovered without issuing
another attempt or refunding an existing charge. After rollback, both readers
resolve identities by job ID and alias. Replaying a valid alias with a different
proposed ID returns the existing job without issuing a new one. Native
admission also refuses a new alias for an occupied job ID.

The retained job and alias checks cover authority bytes and deadlines.
Online replay can refresh derived indexes. The drained operator reconciles
the complete admitted inventory, including indexes, against its exact expected
projection.

Each of the eight aliases is retargeted in its own disposable checkpoint.
Export refuses each divergent mapping and produces no capsule. Native admission
refuses a corrupted framed mapping. The original online reader can still return
the wrong same-tenant job for a divergent legacy alias. With a stale legacy-only
alias, the original admission returns no job, and native online admission can
issue a replacement on the discarded control. The drained census refuses both
invalid inputs before handoff. The research idempotency row remains blocked for
broader admission acceptance. Stale or divergent input keeps writer handoff
held. Do not use online admission to repair an unverified checkpoint.

A separate forward migration on private Valkey with `noeviction` verifies
that the legacy and framed aliases share one absolute deadline. Both disappear
under the server clock while the canonical job and its charges remain exact.
After the alias window ends, native online admission can accept a new ID.
That does not make the surviving old job exportable without its alias.

Another copy removes only the target job while both valid aliases remain in
their window. The surviving framed mapping makes native lookup malformed and
native admission refuses. Original admission returns neither a job nor a
creation. The remaining authority is unchanged and the drained operator
refuses export. These cases apply to the observed private retained window and
exact forward projection. They provide no production eviction, writer-fencing,
or arbitrary alias-deletion qualification.

A separate lifecycle copy adds synthetic successful evidence to one job per
runtime before testing the fenced retry and extension mutations. A live owner
refuses retry while the prior failed query is still eligible. A retry resets
only that query, and extension appends one pending query. Both preserve the
successful query and attempt IDs, cursor, snapshot bytes and deadlines, prior
attempt history, and charges. Expiry at deadline equality blocks a new
mutation, and terminal retry leaves the expired job terminal. The evolved
checkpoint reconciles in reverse and both readers return the retained evidence.

Cancellation is exercised in both runtimes on separately copied state. Each
terminal cancellation and its original marker survive restart. Retry leaves
the job cancelled. The operator holds export while the marker remains, with
no rollback output. The research job proof covers these private storage
transitions and readback. Retry and extension stop at fenced admission without
running the public execution path or any provider.

Set `G04_ORIGINAL_RESEARCH_ALIAS_PEER` and
`G04_ORIGINAL_RESEARCH_ALIAS_PEER_SHA256` from the retained evidence, and supply
`G04_ORIGINAL_PYTHON`, pinned Valkey, and a short registered private scratch
root. Apply kernel non-loopback denial before running the test.

```sh
cargo test --locked --offline -p ssx-infra --test g04_research_alias_handover \
  research_job_and_alias_authority \
  -- --exact --ignored --show-output --test-threads=1
```

## Research lease and index handover rehearsal

The paired private Valkey test uses the retained Python research store and
the native store against the same storage contract. Each runtime starts with
the lease in one case. A private RDB checkpoint and restart preserve the
lease token and absolute expiry, and the job bytes and retention deadline.
The test inserts a due ready score while that lease remains live. It holds
the reconcile lock so both readers must check the candidate against the
actual lease and return it to the future ready score.

After Valkey physically expires the lease, both runtimes reject a stale
charge or write. The other runtime reclaims the job, and the stale token
cannot write, renew, or release the reclaimer's lease. A separate deliberate
two-writer control synchronizes both claimants in the disposable fixture.
Exactly one claim succeeds. The previously released token cannot charge or
publish against the winning lease.

The native repair reconstructs the target's ready and recent members with
their expected scores. Both readers recover the same recent job, and the
shared ready tenant set includes the untouched bystander. The two tenants
use the same job identifier. The bystander's job bytes, deadline, and indexes
remain exact. The independently pinned [lease and index receipt](research-lease-index-handover-evidence.json)
records the two observed directions and source bindings.

Use the private pinned Valkey, registered short socket root, and kernel egress
guard described above. Set `G04_ORIGINAL_PYTHON` to the verified Python
interpreter with the Valkey client installed. Set
`G04_ORIGINAL_RESEARCH_CLAIM_PEER` to the retained external peer and
`G04_ORIGINAL_RESEARCH_CLAIM_PEER_SHA256` to the digest in the receipt. Match
the original source pins before running either fixture process.

```sh
cargo test --locked -p ssx-infra --test g04_research_lease_indexes -- --exact paired_lease_restart_and_index_repair --ignored --show-output --test-threads=1
```

The resulting G04 dispositions cover representative private lease handover
and index recomputation. The production writer drain, exact checkpoint
review, and rollback procedure in [ADR 004](../../adr/004-rust-valkey-authority-and-migration.md)
remain required before an operational handoff.

## Research budget handover rehearsal

The paired private Valkey test starts once in the original Python research
store and once in the native store. It preserves the attempt history, budget
counters, and absolute job retention through restart, ownership change,
and rollback. The fixture covers planned attempts, a bounded retry, an
interrupted attempt with unknown outcomes, and caller, original, decomposition,
terminology, and evidence follow-up queries. Two admitted results with the same
lead identity still consume two result slots. Exhausted budgets prevent a new
attempt, and the old owner cannot settle the interrupted attempt.

The drained migration census refuses initialized ledgers that lack a required
counter or undercharge retained attempts, reserved engine slots, or admitted
results. The export/reopen controls preserve the bytes and retention of an
uninitialized legacy record and of a conservatively charged record above a
later lowered ceiling. A refusal creates no capsule. The
[budget handover receipt](research-budget-handover-evidence.json) records both
directions and all six census controls. The job and alias proof was rerun with
this census check. Its original receipt remains available at commit `acca1f58`
at the same path.

Use the pinned private Valkey, short socket root, and kernel egress guard from
the preceding rehearsals. Set `G04_ORIGINAL_PYTHON` to the verified interpreter
with its Valkey client. Set `G04_ORIGINAL_RESEARCH_BUDGET_PEER` to the retained
private peer and `G04_ORIGINAL_RESEARCH_BUDGET_PEER_SHA256` to the digest in the
receipt. Match the original source pins before launching the fixture.

```sh
cargo test --locked --offline -p ssx-infra --test g04_research_budget \
  -- --exact paired_budget_handover_and_rollback --ignored --show-output --test-threads=1
```

This disposition covers the private drained checkpoint rehearsal. The
operational handoff still requires the production writer drain, exact checkpoint
review, and rollback procedure in ADR 004.
