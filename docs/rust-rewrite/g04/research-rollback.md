# G04 private research rollback rehearsal

[Issue #939](https://github.com/magnus919/SlopSearX/issues/939) follows the
exclusive-writer decision in [ADR 004](../../adr/004-rust-valkey-authority-and-migration.md).
This stage exercises research state and linked immutable snapshots. Full
G04 migration qualification remains incomplete.

## Rehearsal

The native test owns a new Unix-socket Valkey with TCP disabled. It uses
Valkey 8.1.10 and an explicitly pinned executable. It accepts no application
store URL. The legacy admission program is the unchanged F07 Lua asset,
verified byte for byte against pinned Python source. The native runner uses
no interpreter or provider. Its receipt includes synthetic native job and
snapshot bytes for an isolated legacy reader check.

1. Seed a source-shaped job with the exact legacy Lua and adopt it through
   the real research store. Verify the original alias, job ID and expiry.
   Admit a new native job with a v2 alias and no legacy alias.
2. A native process exits after durably charging an attempt. A second claim
   is denied during its lease. The fixture expires that lease in Valkey,
   leaving persisted job timestamps untouched. A fresh process recovers the
   unknown attempt, retains its charge, and commits one result linked to an
   immutable native snapshot. Stale writes are denied. The existing repair
   operation restores a removed recent-index member.
3. Join native writers before reverse migration. Read the bounded v2 aliases
   and exact jobs, recheck authority and physical expiry, and write missing
   legacy aliases with Valkey absolute millisecond expiry and `NX`.
4. The migration process exits after its write and before reporting success.
   A fresh connection rediscovers the durable result and retries without a
   write or expiry change. The exact legacy admission Lua then replays the
   native-created job ID. Verify the same retained bytes and physical expiries.
   Read the snapshot with fresh logical clocks at expiry, just past it and
   earlier again while the same physical retention remains.
5. Deny conflicting and unattributed legacy aliases, active leases, changed expiry,
   a missing v2 mapping and a delimiter collision. Verify zero legacy publications.

A v2 alias is eligible only if the current mapping and job bind exactly,
the job outlives the alias and neither the tenant nor the request key
contains a colon. A legacy concatenated key can alias a different tenant
and request even if the scan shows no current collision. Existing legacy
aliases must resolve the same job with the same physical expiry. Refuse
unresolved or changed authority. A bounded scan is an observation of the
owned fixture after its writers stopped. In particular, the test's
reverse operation is scoped to this private rehearsal.

## Running the gate

Use the pinned Rust toolchain and [registered build and temp roots](../../RUST_BUILD_FOOTPRINT.md).
Set the absolute `SLOPSEARX_TEST_VALKEY_SERVER` and matching
`SLOPSEARX_TEST_VALKEY_SERVER_SHA256` for the locked Valkey executable.

```sh
: "${SLOPSEARX_BUILD_RUN:?Set the registered absolute build root}"
export CARGO_TARGET_DIR="$SLOPSEARX_BUILD_RUN/target"
: "${SLOPSEARX_TEST_TEMP_ROOT:?Set the registered absolute short fixture temp root}"
export SLOPSEARX_TEST_TEMP_ROOT
export TMPDIR="$SLOPSEARX_TEST_TEMP_ROOT" TMP="$SLOPSEARX_TEST_TEMP_ROOT" TEMP="$SLOPSEARX_TEST_TEMP_ROOT"
cargo test --locked -p ssx-infra --test g04_research g04_ -- --show-output --include-ignored --test-threads=1
cargo xtask check G04 --output "$SLOPSEARX_BUILD_RUN/G04.json"
```

`g04-executed-research-rehearsal` requires successful completion and valid
receipts for both cases, plus unchanged source after execution.
`g04-namespace-coverage` lists the remaining families. Overall G04 returns
nonzero while that work remains. A build, execution or evidence failure
gets no successful rehearsal receipt.

The original research stage restarts workers and the migration process
while the same disposable Valkey instance remains authoritative. The
separate [saved-event rehearsal](saved-events-rollback.md) covers real
Valkey restart and timed checkpoint restore for its fixture.

The [offline checkpoint commands](research-operator.md) separately exercise
research Valkey restart and read-only legacy replay over a new candidate
derived from the latest native checkpoint. Integrated multi-family
qualification, production cutover and its timing remain separate. OAuth
reauthorization, browser relogin, staged state and retrieval receipts keep
their existing obligations.
