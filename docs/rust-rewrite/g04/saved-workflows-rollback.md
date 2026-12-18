# G04 saved workflow state rehearsal

This private-Valkey rehearsal qualifies four F01 rows on bounded synthetic state.

| State | Executed evidence |
| --- | --- |
| `state.saved_definition` | Native create, revision update and stale delete refusal. Remove and rebuild the definition and due indexes from retained authority. Check recent membership and exact absolute retention across restart and restore. |
| `state.saved_tombstone` | Delete the valid revision, verify the report, baseline and active indexes lose the deleted definition, and retain its revision tombstone with the original expiry. Repair cannot recover the deleted row. The fixture preflight reports a hold for independently restored and persistent tombstones. |
| `state.saved_schedule_lease` | Keep the original live token and absolute deadline through an actual process restart. The second worker waits for actual Valkey expiry, then two contenders yield one new owner for the same run. Stale ownership and changed policy refuse publication without changing bytes. |
| `state.saved_report_baseline` | Publish a comparable empty observation from no prior baseline. Two concurrent commit attempts yield one report, one baseline, and one event, and release the lease while advancing the next due time. Restore retains exact report, baseline and event bytes and their deadlines. An independent tenant cannot read the report. |

The fixture observes the complete bounded private database with an atomic
read-only inventory of Valkey types, serialized values, index scores and
absolute expiry timestamps. It times backup, process restart and independent
restore, compares full inventory digests, and confirms a definition written
after the final checkpoint is absent on restore. It shortens only the
synthetic active lease after checking its real restart deadline. Valkey
expires it under its own clock. The Rust path runs without Python, scheduled
engine calls or production traffic.

The separate optional oracle uses the exact original
`slopsearx/saved_store.py` and `slopsearx/saved_models.py` from the
source-pinned revision. On the final checkpoint it uses the original
`SavedSearchStore.load`, `reports` and `due_ids` methods over a read-only
private Unix socket adapter. It verifies native bytes and absolute deadlines,
baseline contents, next due time, report visibility and deletion. The oracle
checks logical expiry at the recorded boundaries while Valkey still retains
the fixture bytes. Its receipt identifies the native receipt and both legacy
source digests. The native gate records the checkpoint inputs and never
asserts independent Python execution.

## Exclusive writer hold

The pinned legacy and native create scripts check the definition key but do
not consult the revision tombstone. Both service entry points generate
random IDs, so an ordinary edit or create request has no caller-selected
same-ID route. Reusing IDs through supplied migration data or a direct store
call can collide with retained deletion authority. The rehearsal never
starts the legacy writer. Its bounded preflight refuses when any saved
tombstone is present or when the inventory differs from its exact allowlist
of key families, saved IDs and the report keys derived from the observed runs.
The fixture independently checks an unrelated namespace, a saved ID with the
expected prefix and an unexpected run for an allowed ID. A persistent
tombstone requires a hold with no assumed expiry. The scoped receipt records
this preflight decision and that no legacy writer was attempted.

A production writer handoff would require stopping and fencing all writers
and workers, proving a complete attributable inventory and no outstanding
work, and explicitly reconciling retained deletions and same-ID admission
before selecting a writer. Waiting for a deadline or silently discarding a
tombstone cannot substitute for that reconciliation. The paired scheduled
event is retained and validated here as part of the report transaction.
Saved-event acknowledgement projection and W07 retrieval receipts have
separate writer and rollback obligations.

## Running the finite fixture

Use a registered temporary root short enough for a Unix socket, pin the
regular Valkey 8.1.10 executable and its SHA-256, and set `TMPDIR` to
`SLOPSEARX_TEST_TEMP_ROOT`. Follow the
[build-footprint instructions](../../RUST_BUILD_FOOTPRINT.md).

```sh
cargo test --locked -p ssx-infra --test g04_saved_workflows g04_ -- --show-output --include-ignored --test-threads=1
cargo xtask check G04 --output "$EVIDENCE_DIR/G04.json"
```

The second command still returns nonzero with the G04 incomplete message.
A valid partial receipt includes `g04-executed-saved-workflow-rehearsal`
after the fixture and source checks. `g04-namespace-coverage` reports scoped
fixture evidence for 14 of 33 F01 state rows. The other timed migration,
production writer reconciliation and rollback gates remain open.
