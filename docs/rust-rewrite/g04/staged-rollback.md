# G04 staged workflow state rehearsal

This private Valkey fixture covers the three W11 rows in the [F01 inventory](../inventory/core-contracts.json). It complements the [W11 store qualification](../w11/README.md) with a single restart, recovery and reverse-read lifecycle.

| F01 state ID | Evidence required by the fixture |
| --- | --- |
| `state.staged_record` | Native read of a record written by exact legacy admission Lua. Stable tenant, operation ID and canonical plan digest across claim, interruption, retry and completion. Exact terminal record bytes and absolute retention survive independent RDB restore. |
| `state.staged_admission_index` | Admission mappings, tenant marker, index membership and ready/running scores survive restart. Recover a missing ready hint and an independently lost tenant index from retained records. Same-key replay and changed-plan conflict preserve bytes. The 32-record ceiling still applies after reindexing. |
| `state.staged_lease_budget` | Restore retains a live lease and its absolute deadline across process restart. A due running hint from a forward application-clock jump cannot invalidate the real lease. Actual Valkey expiry lets exactly one worker acknowledge interruption. The original unknown attempt stays charged, one explicit retry gets a distinct owner, and stale and duplicate completions cannot commit. |

## Rehearsal and limits

The fixture uses the same staged v1 Valkey keys and accepted codecs. It executes the original admission Lua from a pinned Python source over a Python-compatible synthetic record, then uses the native APIs to admit, claim, reconcile and save. The isolated lease-expiration control shortens only its own live lease after proving accurate restart. It lets Valkey expire the key before invoking recovery. A known zero-call synthetic retry does not turn the original unknown outcome into a known aggregate. No provider or production service participates.

The first checkpoint includes the live lease. The process stops before starting the same private store again. The terminal checkpoint contains only the represented history and authority at capture time. The process stops before loading that checkpoint in another private store. An expressly seeded operation admitted after the checkpoint is absent from the restored image. That exclusion is checkpoint data loss, so this drill supplies no rollout RPO or rollback preservation claim for later writes. Repaired indexes derive from current record authority and keep authoritative record and admission mapping horizons intact. Queue hint scores can change when recomputed.

After restore, exact original Lua looks up the same native-written record via the original admission key. It returns the existing bytes and adds no write. The native case records `legacy_admission_replay` and exports a checkpoint as `legacy_reader_input`. The independent test-only Python inverse exercises the pinned `StagedSearchStore.read` and `find_by_idempotency` on that exact isolated checkpoint. Its separate receipt records the observed native bytes and legacy results. The existing [W11 expiry-equality decision](../w11/parity.json) still applies. A physically retained record is logically expired at equality in the native read, while the old Python read accepts equality. Both claim/retry authorizations deny at equality.

This scoped result provides no authorization for a production restore or mixed-version writers. Exclusive writer handoff, live admission drain, external-outcome reconciliation, representative source images and remaining namespace obligations still require separate evidence. No process-local monotonic timestamp is persisted or migrated.

## Run the gate

Use the registered locations in the [Rust build footprint guide](../../RUST_BUILD_FOOTPRINT.md) for the Cargo target, prepared cache, and private fixture. On macOS use the registered Tank build root. Use pinned Valkey 8.1.10 and its verified executable digest.

```sh
run_root=/absolute/registered/run
export CARGO_TARGET_DIR="$run_root/target"
export CARGO_HOME=/absolute/registered/prepared/cargo
export SLOPSEARX_TEST_TEMP_ROOT=/absolute/registered/short/socket-root
export TMPDIR="$SLOPSEARX_TEST_TEMP_ROOT" TMP="$SLOPSEARX_TEST_TEMP_ROOT" TEMP="$SLOPSEARX_TEST_TEMP_ROOT"
export SLOPSEARX_TEST_VALKEY_SERVER=/absolute/pinned/valkey-server
export SLOPSEARX_TEST_VALKEY_SERVER_SHA256=REPLACE_WITH_VERIFIED_DIGEST
cargo xtask check G04 --output "$run_root/G04.json"
```

`g04-executed-staged-rehearsal` requires two actual passing cases, exact checkpoint digests, recorded durations, absolute deadlines, retention controls and bound source identities. Its partial receipt is eligible for publication only after all G04 families complete and staged source, admission Lua and the W11 record fixture are revalidated. Overall G04 remains incomplete and exits nonzero. `g04-namespace-coverage` lists all 33 F01 state rows and identifies only the 10 with scoped fixture evidence.

## Paired original and native record and admission rehearsal

The [paired staged receipt](staged-record-index-handover-evidence.json) records
two private Valkey runs. Each runtime admits and claims first in one run.
After an RDB restart, the other runtime recovers the interrupted attempt,
requests an explicit retry, and completes it. The fixture checks the exact
original attempt identity and unknown observation, the distinct terminal
attempt identity, and the unchanged canonical plan digest. While the successor
holds the live lease, the fixture submits stale settlement through original
Python in both directions. The native-first run also attempts settlement with
the retained Rust ownership handle. Each call returns refusal. The fixture
compares the entire staged key inventory before and after each attempt,
including exact bytes, sorted-set scores, and absolute expiries, and records
both matching digests. The successor then completes the retry, and both
runtimes read the terminal record through its original admission mapping.

After a second RDB restore, the fixture removes the tenant admission index
and a queued ready hint. The original and native stores each demonstrate
rebuilding in one run. Terminal records stay out of execution queues. Both
stores reject a changed plan and a reused operation identity without writing.
Both enforce the 32-record limit after reconstruction and replay the original
mapping at capacity. A substituted plan digest fails native record decoding
on a disposable copy. Exact record and idempotency bytes and their absolute
expiries survive restart and reconstruction.

The record disposition also binds the current mixed-checkpoint staged
payload witness and the original reader's retained same-tenant saved-report
and revision lineage observation. The mixed checkpoint fixture refuses a
staged record naming a missing saved report. The admission disposition
preserves record mappings and retention. Queue and membership hints can be
recomputed from the retained authorities.

Set `G04_ORIGINAL_PYTHON` to the verified original interpreter with the Valkey
client, `G04_ORIGINAL_STAGED_PEER` to the retained peer, and
`G04_ORIGINAL_STAGED_PEER_SHA256` to its digest in the receipt. Use the pinned
Valkey executable, registered short socket root, and egress guard.

```sh
cargo test --locked --offline -p ssx-infra --test g04_staged_record_index \
  -- --exact paired_staged_record_and_index_handover --ignored --show-output --test-threads=1
```

These dispositions cover private staged records and admission authority.
Production handoff and the separate staged lease and budget disposition
retain their existing acceptance requirements.
