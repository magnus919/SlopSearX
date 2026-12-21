# Offline mixed-state checkpoint rehearsal

The `mixed` profile of `ssx-state-migrate` extends the
[workflow checkpoint profile](workflow-operator.md) for a single drained,
sanitized checkpoint. Use the same owner-only workspace, pinned Valkey binary,
capsule checks, and explicit file digests throughout. These commands are offline
and nonpromoting. The profile refuses unknown keys and requires the deployed
writer to be drained before capture.

```sh
"$operator" mixed inspect "$workspace" "$valkey" "$valkey_sha" drained.rdb "$drained_sha"
"$operator" mixed export "$workspace" "$valkey" "$valkey_sha" drained.rdb "$drained_sha" drained.capsule
"$operator" mixed validate "$workspace" "$valkey" "$valkey_sha" drained.capsule "$capsule_sha"
"$operator" mixed migrate "$workspace" "$valkey" "$valkey_sha" drained.capsule "$capsule_sha" forward forward.capsule
"$operator" mixed reconcile "$workspace" "$valkey" "$valkey_sha" drained.capsule "$capsule_sha" forward.capsule "$forward_sha"
```

| Checkpoint state | Executable disposition |
| --- | --- |
| Research jobs, indexes, idempotency and budget | Project only the other-version alias. Require owner drain, preserve the original deadline and exact records, and retain one interrupted charged attempt before the successful successor. Old admission finds the saved native job through the reverse alias. |
| Research, saved, and staged scheduling authority | Refuse active research and staged owners on a private Valkey checkpoint. Reuse the workflow profile's checks for saved leases, indexes, and tombstones. A persistent saved tombstone allows inspection and export of the mixed image and blocks the rollback projection to an old writer that could re-admit the ID. |
| Saved definition, report, baseline, event and staged records | Keep the same-tenant report link and staged admission. Commit a new saved result and staged completion in the native generation. Project the latest acknowledged cursor to the old reader. Reject a second staged completion and retain its exact report and operation bytes and absolute expiry. |
| Snapshot and retrieval receipts | Match the retained tenant and result ordinal, receipt ID, digest-bound group, index, one-to-one idempotency link, and matching physical expiry. A forward and backward logical clock change exercises the retained receipt and snapshot expiry after each handoff. Physical deadlines remain exact. A separate receipt retains all four Valkey records after its snapshot physically expires before export. The census records historical retention with the original deadlines. New result lookup remains missing. A malformed source, a foreign-only matching snapshot, or an ordinal outside a present snapshot refuses the candidate. |
| Canonical, answer and suggestion cache | Carry validated representative derived values with their exact deadlines. The native cache reader verifies the restored negative search and answer slots. Cache recomputation and credential isolation remain covered by the separate [search-state rehearsal](search-state-rollback.md). |
| Engine rate windows, portal rate window and upstream cooldown | Refuse a live quota bucket, then allow the private engine and portal windows to expire. Preserve the shared cooldown deadline and read its active state through the ordinary quota port. The operator never translates an old process-monotonic bucket into an authoritative new window. |
| OAuth clients, codes, access and refresh, portal transactions and sessions | Refuse live old authority. In the fixture, compare every retiring key and deadline before explicit revocation after writer quiescence. A mismatched deadline preserves every key. Neither the forward nor reverse image contains the retired authority. Native reauthorization flows remain in the separate [identity rehearsal](identity-handoff.md). |
| Portal mutations | Carry completed and pending legacy receipts, then record a real native acknowledgement claim and completion alongside a pending guard. On the reverse image the exact native command replays, a changed request conflicts, and the pending command remains denied. There is no cross-version pending-outcome translation. |
| Portal audit, query audit and engine statistics | Retain legacy audit stream entries and aggregate fields. Preserve redacted native telemetry, including the single transaction whose reply was lost, without a second observed transaction or retry. Compare stream serialization, hash fields and exact deadlines throughout readback. |
| OAuth client file and portal membership | Continue to use the separate T07 and T09 contracts. They are outside the Valkey checkpoint. |

An old checkpoint cannot reconcile against the latest native export. After
the native generation stops, restore its latest checkpoint under a separate
private process and verify the bytes before performing the reverse projection.
The test proves the former connection cannot reach the replacement, and
repeats that check after restoring and restarting the reverse image. It reaps
each private checkpoint writer before the next takes ownership. Operator
subprocesses open private offline copies. There is no simultaneous writer
admission or release control in the fixture.

Within the native generation, a separate worker process reserves an actual
research attempt and waits before settlement. A contender in another process
is denied while the first is alive. The supervisor kills and reaps the first
worker and verifies that another contender is still denied while its exact
lease remains live. The fixture then expires only that lease and recovers the
same charged attempt with the native worker APIs. A distinct pending portal
mutation is a retained receipt of an unresolved request. It is kept with its
original deadline and causes command replay denial. Live research and staged
ownership block an entire candidate export.

The first rollback subprocess writes its projected RDB and reaches the
start of independent readback. A test-only Valkey launcher pauses that
readback, and the fixture kills the operator process group before publication.
The selected output name stays absent, and both the source RDB and its
exported capsule retain their exact digests. The fixture reads the surviving
private RDB and compares its complete census with the independently verified
result of retrying the same source and output name.

That retry uses the pinned Valkey and commits the output before a second
interruption blocks its successful response. One more invocation must return
the same candidate digest and reconcile against the latest export. The test
records elapsed forward and rollback microseconds through candidate reopen and
reconciliation, including both rollback interruptions and retries. This
measures fixture restore time without assigning a production recovery objective.

```sh
cargo test --locked -p ssx-infra --test g04_research operator_case::mixed::mixed_checkpoint_operator_preserves_dispositions -- --show-output --include-ignored --exact --test-threads=1
cargo xtask check G04 --output "$SLOPSEARX_BUILD_RUN/G04.json"
```

The existing protected x64 G04 operator step retains
`G04-mixed-operator.json` with the exact compiler-emitted test binary, native
operator, Valkey, source, checkpoint and receipt digests. The corresponding
local partial receipt is `g04-executed-offline-mixed-operator`. For independent
legacy-reader replay use the synthetic reverse checkpoint and recorded reader
fields, capture original-reader source digests, and log expired or missing
keys as observed. Do not renew an old expiry to obtain a live replay.

The retrieval producers can round `submitted_at` when writing receipt JSON
with Valkey cjson while retaining the unrounded sorted-set score. The census
compares the JSON timestamp with the exact score or the pinned producer's
encoding of that score. It rejects a score outside that encoding and never
rewrites the captured score or expiry. The mixed fixture uses real writes in
both rounding directions and a separately corrupted score. An independent
original replay of the expired-source fixture can verify the same receipt
and alias with the exact original physical deadlines and an absent snapshot.
This disposition preserves evidence and grants no new discovery authority.

G04 remains incomplete. The production authority inventory, source cutoff,
writer teardown, exact release checkpoint and original-reader outcomes, and
cutover and recovery timing still need a release-scoped rehearsal. Resolve
retained tombstones, ambiguous admission or receipt bindings, and unknown
external outcomes before promoting any release candidate. G05, G06 and G07
own deployment fencing, operational objectives and live release evidence.

### Private saved-control writer check

After a successful mixed rollback migration, run the read-only check against
the reconciled rollback capsule and a protected witness.

    ssx-state-migrate mixed check-old-writer WORKSPACE VALKEY_BINARY VALKEY_SHA256 \
      ROLLBACK_CAPSULE ROLLBACK_SHA256 WITNESS WITNESS_SHA256

The schema-1 witness contains the native authority digest, its private admission
key, and the retained saved pause or resume commands with principal, tenant,
idempotency, saved ID, expected revision, and paused state. Use an owner-only
0600 file and synthetic fixture credentials. The check verifies the matching
native guard, exact request digest, atomic saved-control receipt, and the
durable saved outcome. It emits the capsule and witness digests.

The known saved outcome fences the matching original revision. The original
writer rehearsal tests the stale compare-and-set and a fresh resume on a
disposable rollback copy. The independent oracle source and digest belong
in the G04 qualification ledger. Its inputs are the verified mixed receipt,
the exact source checkout and pinned original module bytes, the Valkey binary
and its digest, and a disposable private socket directory. Run the oracle
under verified kernel nonloopback denial. Check that the old revision is
refused, a fresh original command commits exactly the next revision, and its
duplicate replays while the native receipt bytes and deadline remain exact.

Pending admissions in either namespace, missing or inconsistent receipts,
unattributed native guards, and unreconciled aliases keep the old writer
fenced. The persistent saved tombstone also keeps legacy rollback held. A
matching retained saved-control outcome establishes that fixture's
compatibility. The G04 namespace receipt reports blocked rows where
original-reader and authority evidence is incomplete.

### Saved definition and lease evidence

The saved-definition row binds the original writer receipt for the exact
synthetic checkout `ff52685777a0c17452c43911dc9a6641397b5d4a` from PR #1487.
The runtime archive is Actions artifact `17416935320` from run `50737560715`.
The receipt records stale revision refusal, independent resume to revision 3,
original replay and byte-exact preservation of the native command receipt and
its absolute expiry.

The saved-lease rehearsal runs the original Python scheduler and the native
Rust scheduler against the same private saved definition. It preserves the
native owner's token and deadlines across restart, then proves that only the
original scheduler acquires the expired lease. It preserves that replacement
owner across checkpoint rollback, then recovers exactly one native claimant
after the original lease expires. The rehearsal checks that stale renewal,
release and publication leave the current owner, deadline and saved state
intact in both directions. The mixed operator continues to refuse a checkpoint
with live or embedded undrained workflow authority.

The retained lease receipt records the successful private requalification of the native transition at
`fd45c187d80a6c58101fa7c2771f5671b185ce67`, the compiled test digest, the
original peer digest, the pinned Python baseline and the Valkey binary digest.
The independent Python peer stays with the private raw evidence. To repeat the
rehearsal, recover that peer by its recorded SHA-256, set
`G04_ORIGINAL_PYTHON` to the pinned environment's absolute interpreter path and
set `G04_ORIGINAL_LEASE_PEER` and `G04_ORIGINAL_LEASE_PEER_SHA256` to the
peer's absolute path and verified digest. Use a registered private Valkey
scratch root and the recorded Valkey binary. Run under a kernel profile that
permits only loopback and Unix sockets, with no credentials or provider calls.

```bash
cargo test --locked --offline -p ssx-infra --test g04_saved_workflows \
  lease_handover::saved_schedule_lease_handover -- \
  --exact --ignored --show-output --test-threads=1
```

These two dispositions cover the recorded private fixtures. G04 remains
incomplete for the unrelated state rows.

### Saved reports and baselines

The report and baseline row binds the private execution at
`f685e065296834b31c86f5aa38620f06d1216c7d`. The native writer published the
first report and baseline for one saved identity. The original writer was
stopped after it explicitly signalled readiness to publish the second report.
After restarting Valkey, the original writer retried from the preserved lease
and baseline. It was stopped again after the commit completed and before it
returned the outcome to the test driver. Restoring the latest checkpoint
preserved both report payloads, the replacement baseline, the index cardinality,
and their absolute expiration times. Both writers refused duplicate
publication and both readers recovered the same lineage and baseline.

The receipt records the exact original peer and native test executable
digests. The peer remains in the private evidence store. Run the following
command after verifying the peer and pinned original Python sources. Supply its
absolute path and digest as `G04_ORIGINAL_REPORT_PEER` and
`G04_ORIGINAL_REPORT_PEER_SHA256`, along with `G04_ORIGINAL_PYTHON`, pinned
Valkey and a registered private scratch root. Apply kernel non-loopback
network denial before starting the test.

```bash
cargo test --locked --offline -p ssx-infra --test g04_saved_report_handover \
  saved_report_handover -- --exact --ignored --show-output --test-threads=1
```

The disposition is limited to the recorded private report and baseline proof.
G04 remains incomplete for unrelated state rows.

### Saved event replay and consumer authority

The saved-event rehearsal publishes three transitions with the native store.
The original reader observes the older legacy acknowledgement while the native
reader uses the newer framed cursor. Both positions survive a Valkey restart.
Restoring the checkpoint and projecting the framed cursor advances only the
legacy acknowledgement record and preserves its absolute deadline. The original
reader then resumes from the newer cursor, including after another restart.
A retry of the projection writes nothing.

The original and native readers agree on the resumed event and its public and
redacted representations. Trimming the oldest entry simulates the retained
stream boundary. Both readers return the same gap metadata and retained
events. Both writers refuse the expired cursor. A foreign tenant sees an empty
stream and cannot acknowledge the source tenant's cursor through either writer.
Before the trim, the original acknowledgement retry keeps the newer position
and the native deadline while extending the legacy deadline and consumer
horizon.

Run the rehearsal after verifying the pinned original Python sources and
private peer. Supply the peer path and digest as `G04_ORIGINAL_EVENT_PEER`
and `G04_ORIGINAL_EVENT_PEER_SHA256`, alongside `G04_ORIGINAL_PYTHON`, pinned
Valkey and a registered private scratch root. Apply kernel non-loopback network
denial before running the rehearsal.

```bash
cargo test --locked --offline -p ssx-infra --test g04_saved_events \
  saved_event_original_handover -- --exact --ignored --show-output --test-threads=1
```

The disposition covers the private event and consumer authority proof.
G04 remains incomplete for unrelated state rows.

### Persistent saved deletion

Ordinary native and original deletion keep an expiring revision marker. The
private tombstone rehearsal explicitly makes one synthetic marker persistent
after native deletion. Native creation refuses that tenant and saved ID before
index repair or any other write. The marker bytes and persistent lifetime
survive restart and restoration of the latest private checkpoint. The same
textual ID can still be used by a different tenant. A separate control checks
that native creation retains its existing behavior for an expiring marker.

The pinned original reader observes the deleted definition as absent and still
reads the unrelated live definition. On a separate discarded checkpoint copy,
the original writer can recreate the deleted ID while the persistent marker
still exists. The original writer therefore stays held. The workflow operator
can export the latest checkpoint for inspection but refuses reverse projection
with `legacy_writer_hold_saved_tombstone` and produces no rollback capsule.
The existing hold also applies to expiring tombstones.

Follow [ADR 004](../../adr/004-rust-valkey-authority-and-migration.md) when reverse
compatibility fails. Keep mutation admission and workers stopped or read-only
while fixing forward. Keep the latest authoritative state and all tombstones.
A pre-cutover snapshot would discard writes accepted after cutover. Native
continuation in this rehearsal means resuming on the verified private checkpoint
under one native mutation owner, with the original process limited to reading.
Legacy writer readmission requires a pinned writer that atomically refuses a
persistent marker in the same tenant and restart, replay and reverse migration
evidence on the latest reconciled state.

Run this case with the private original peer and its digest as
`G04_ORIGINAL_TOMBSTONE_PEER` and `G04_ORIGINAL_TOMBSTONE_PEER_SHA256`. Also
supply `G04_ORIGINAL_PYTHON`, pinned Valkey, and a registered private scratch
root. Apply kernel non-loopback network denial before starting the test.

```bash
cargo test --locked --offline -p ssx-infra --test g04_research \
  operator_case::workflows::tombstone::persistent_tombstone_holds_rollback \
  -- --exact --ignored --show-output --test-threads=1
```
