# G04 search state rehearsal

This bounded private-Valkey rehearsal covers six F01 state rows. It uses an
exact source revision and a synthetic database created by the test. Each
case records timed backup, process restart, and an independent restore.
An atomic read-only inventory compares serialized Valkey values and absolute
expiry deadlines through both recovery paths.

| State | Fixture disposition | Executed checks |
| --- | --- | --- |
| `state.retrieval_receipt` | Durable read | Bind a retrieval observation to an immutable snapshot result. Two concurrent matching submissions yield one receipt. A changed command and capacity overflow leave storage unchanged. Restore preserves the 24-hour logical horizon, physical grace, sorted index and idempotency. A receipt remains readable after source snapshot expiry and becomes unavailable at its own logical expiry. A second tenant cannot read it. |
| `state.canonical_search_cache` | Derived recomputation | Keep the Python-shaped `search:v2` and native `search:native:v1` entries independent. Assert a one-result view preserves both canonical results. Retire the fixture cache entries by exact key and repopulate the native key from inert fixture evidence. The retained snapshot keeps its original bytes and deadline. |
| `state.answer_cache` | Derived recomputation | Restore the query-only `answer:v2` fixture through the native read boundary. Scope the drain to the exact captured key. The key conveys no additional tenant or request scope. |
| `state.suggestion_cache` | Derived recomputation | Restore a populated entry and a cached empty response with different deadlines. The uncached path reaches a private instrumented provider and returns a nonempty result. Both restored entries return with zero local provider requests and retain their original deadlines. Scope the drain to both exact captured keys. |
| `state.engine_rate_window` | Controlled drain | Preserve a known-provenance legacy-shaped counter through process restart. Refuse drain while it is retained, when its deadline is missing or when an unattributed counter exists. After private expiry, observe a new server-time native window and a charged denial. Bind its absolute expiry to the creating acquire and two quota windows. Preserve counter values and deadlines on restore. |
| `state.upstream_cooldown` | Shared expiry | Adopt a bounded legacy-shaped cooldown, verify a shorter publication preserves the original absolute deadline, then extend it. Measure the new deadline against Valkey time immediately before and after publication. Preserve it across restart and independent restore. Distinguish persistent malformed state from a missing cooldown. |

## Credential boundary

The GitHub adoption case assembles the real native search service with three
synthetic configurations. A current-generation anonymous cache hit is the
positive control. With only the historical generation retained, anonymous
search misses it. Both configured tokens bypass the shared cache, including
when the positive control entry is present. The cooldown denies every
would-be dispatch before HTTP and the historic payload remains in storage.
The runtime additionally points at an inert loopback endpoint. The rehearsal uses synthetic credentials and local fixture responses. External provider traffic remains zero.

## Reader and writer scope

The gate records a bounded checkpoint input for separate test-only
qualification against the pinned original Python reader. The native gate
makes no claim about the outcome of an independent Python process. The
read-only oracle can compare retrieval replay and snapshot expiry, legacy
cache hits and the original cooldown read against the restored checkpoint.
It cannot infer legacy authenticated cache provenance, authorize a writer
handoff, or merge divergent histories.

Only the owned rate fixture may shorten a synthetic legacy deadline after
verifying its retained value. Valkey applies the actual expiry. A production
drain requires stopped and fenced old writers, attributable keys with
verified expiry or an explicit reconciliation, and operator approval.
Legacy rate buckets use local monotonic time and native buckets use Valkey
server time. Similar key names provide insufficient evidence of compatible
accounting. The private test starts no legacy writer and does not copy the
legacy counter into the native window. Cache retirement in this rehearsal
uses the captured keys in its own private database. Immutable snapshot
authority and durable retrieval data remain intact.

## Running the finite fixture

Use a registered temporary root short enough for a Unix socket. Pin the
regular Valkey 8.1.10 executable and its SHA-256 under the
[build-footprint instructions](../../RUST_BUILD_FOOTPRINT.md). Set `TMPDIR` to
`SLOPSEARX_TEST_TEMP_ROOT`.

```sh
cargo test --locked -p ssx-infra --test g04_search_state g04_ -- --show-output --include-ignored --test-threads=1
cargo xtask check G04 --output "$EVIDENCE_DIR/G04.json"
```

The complete G04 command still exits nonzero with its incomplete status.
The partial receipt includes `g04-executed-search-state-rehearsal` only after
the three cases and final source revalidation pass. The coverage role has
20 scoped rows, 11 open rows, and two separate non-Valkey owners. Exact
rollback-image qualification, production writer reconciliation, and the
other open namespaces remain required for full G04.
