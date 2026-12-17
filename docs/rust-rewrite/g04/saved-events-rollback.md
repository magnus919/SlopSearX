# G04 saved event acknowledgement persistence and rollback

[Issue #939](https://github.com/magnus919/SlopSearX/issues/939) and the
[exclusive-writer decision](../../adr/004-rust-valkey-authority-and-migration.md)
govern this private rehearsal. The [F01 state row](../inventory/core-contracts.md#statesaved_events-w05)
covers saved-event streams, consumer membership and acknowledgement history.
This stage qualifies a finite fixture. G04 remains incomplete.

## Checkpoint and recovery

1. A native saved-store writer creates and pauses three synthetic definitions.
   The real outbox produces three ordered events. The pinned legacy
   acknowledgement Lua records the first cursor. The native writer advances
   to the second. An older acknowledgement replays the second without
   lowering it. A second consumer acknowledges through the native writer
   alone.
2. Record every fixture key's type, value digest and stored absolute expiry.
   Save and hash the disposable Valkey checkpoint. Advance the native
   acknowledgement once more after that checkpoint, then stop its writer
   and reap the Valkey process.
3. Restart Valkey in the same private directory. Read back every recorded
   key and the retained cursor. Stop that instance and load the exact
   checkpoint in a new private directory. The fresh restore must reproduce
   the same key census, digests, absolute expiries, cursor and remaining
   event. The acknowledgement accepted after the checkpoint is outside
   the restore boundary. A separate checkpoint crossing a real expiry
   must leave the expired key missing.
4. With writers stopped, check the current v2 acknowledgement, its unique
   v1 key, the tenant stream and the live consumer index before projection.
   Advance a missing or older v1 cursor to the backed-up native cursor using
   its absolute Valkey expiry. The pinned legacy reader resumes both
   consumers at the same next event. Save the projected state and restart again. Reconciliation
   writes zero aliases on retry and preserves the restored expiry and history.

The gate records elapsed time for the checkpoint and for each restart or
restore through readback. It counts the single fixture acknowledgement
outside the checkpoint. Those measurements establish this dataset's restore
boundary. Production recovery objectives and decisions belong to G05.

## Reverse-read preparation

Native acknowledgement keys encode the tenant byte length. The legacy
format concatenates tenant and consumer with a colon. A v1 key must have
exactly one valid partition under the existing tenant and consumer grammars.
An index entry cannot make an ambiguous key safe. Cursor comparisons preserve
the numeric range supported precisely by the legacy Lua. The rehearsal also
refuses newer legacy cursors, longer legacy horizons, orphaned v1 cursors
without matching native authority, and missing consumer authority. Before any
write it rechecks each consumer's logical horizon and every captured key's
bytes and absolute expiry. Denial controls verify the entire private census
stays unchanged even when captured key names and counts stay the same.

The rehearsal prepares v1 reads under exclusive ownership and leaves the
native v2 cursor intact. Resuming a legacy writer and later returning to a
native writer would require a separate reconciliation of any new legacy
acknowledgements. The retained hashed fixture checkpoint allows an isolated
original Python reader to verify the same event and cursor. The native gate
checks pinned Lua and Python source identities and runs without Python.

Restoring a checkpoint discards writes it does not contain. The fixture
demonstrates this explicitly. A production rollback decision must preserve
new writes and use the exact rollback image. Saved definitions are only
fixtures for outbox publication here. Saved reports, baselines, scheduling,
definition and tombstone lifecycle, staged records, and browser action
receipts keep their independent migration obligations.

## Run the gate

Use the [registered build and temp roots](../../RUST_BUILD_FOOTPRINT.md)
and set the qualified Valkey executable and SHA-256 through
`SLOPSEARX_TEST_VALKEY_SERVER` and
`SLOPSEARX_TEST_VALKEY_SERVER_SHA256`.

```sh
: "${SLOPSEARX_BUILD_RUN:?Set the registered absolute build root}"
export CARGO_TARGET_DIR="$SLOPSEARX_BUILD_RUN/target"
: "${SLOPSEARX_TEST_TEMP_ROOT:?Set the registered absolute short fixture temp root}"
export SLOPSEARX_TEST_TEMP_ROOT
export TMPDIR="$SLOPSEARX_TEST_TEMP_ROOT" TMP="$SLOPSEARX_TEST_TEMP_ROOT" TEMP="$SLOPSEARX_TEST_TEMP_ROOT"
cargo test --locked -p ssx-infra --test g04_saved_events g04_ -- --show-output --include-ignored --test-threads=1
cargo xtask check G04 --output "$SLOPSEARX_BUILD_RUN/G04.json"
```

`g04-executed-saved-event-rehearsal` requires both completed cases, valid
evidence and unchanged sources. The G04 source check compares the exact
33 F01 state IDs and owners, and publishes its scoped namespace census only
after revalidation. G04 still exits nonzero.
