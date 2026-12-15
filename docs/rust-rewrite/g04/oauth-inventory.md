# G04 initial slice: legacy OAuth census

This slice adds `OAuthStore::legacy_census_page` as a read-only primitive over
the exact legacy Python key families `mcp:oauth:{client,code,access,refresh}:*`.
The scan uses Valkey `SCAN` with count hint 32. Each returned page contains at
most 128 records. Because SCAN's count is only a hint, a single reply may
contain more keys. The API retains the exact remaining keys in an opaque,
process-local continuation and drains them before issuing another SCAN. The
continuation is bound to the originating Valkey connection and OAuth authority.
It is not serializable or printable and must stay in memory. A reply is rejected
if it exceeds 4,096 entries or 1 MiB of key bytes, or contains a key longer than
8 KiB or outside the selected family. Such a reply poisons the continuation and
returns a static error without a successful partial page. Restart the whole
family pass from cursor zero after the cause is resolved. Reads are sequential
and not a transactional snapshot. Repeat a full pass before using observations
for reconciliation.

A full cursor walk may return the same key more than once. Aggregate by
`(LegacyOAuthKind, record_id)` across all pages and collapse a duplicate only
when its complete observation row is identical. A duplicate with any differing
field, including content, status, identity/link digests, logical expiry, or
physical TTL, is a conflict. Mark the family pass inconclusive and repeat it
under stable keyspace conditions. Never choose the first or latest row. TTL is
sampled and naturally ages. This slice does not normalize time-dependent TTL
differences. Records added, deleted, expired, or updated during a cursor walk
may be missed even when no duplicate exposes the change. Any known keyspace
change during a pass invalidates completeness. Mark it inconclusive and repeat
from cursor zero after the keyspace is stable. A terminal SCAN cursor ends
iteration. It does not prove a point-in-time complete inventory. This page API
does not deduplicate across pages or claim inventory completeness.

Each row contains SHA-256 digests of the full key and exact bounded string
value, value/type/JSON status, physical TTL, key-to-payload identity binding,
hashed client and counterpart links, and logical expiry observations when
present. `GETRANGE` reads at most one byte beyond the 64 KiB record limit; that
sentinel marks an oversized value and no partial digest or JSON interpretation
is reported. An empty string is distinct from a key missing during observation.
Empty identities are malformed. Missing logical expiry remains unknown, not
unexpired. Raw keys, client IDs, authorization codes, tokens, client secrets,
subjects, scopes, metadata and record values are not returned. Digests are
stable correlation values, not anonymization; keep any resulting report
restricted and do not publish it.

The implementation reuses the T04 `OAuthStore` connection and shared
`census_support` digest/TTL primitives. Its private-Valkey test seeds only
synthetic source-shaped records and checks redaction, identity/link binding,
logical versus physical expiry, malformed/oversized/wrong-type outcomes and
that the observation leaves fixture bytes and types unchanged. The test also
confirms the existing native T04 client/code/access/refresh readers still deny
these legacy keys as missing. The exact test is required by
`cargo xtask check T04` and runs in the existing private-Valkey T04 job. A
deterministic private RESP loopback drives a synthetic 129-key SCAN reply
through the public `OAuthStore` API. It proves the reply drains as 128 records
and then one record, with no next SCAN request until the spill is consumed. It
also verifies continuation rejection for a different Valkey connection or
OAuth authority and fail-closed behavior for over-count, over-byte, and
wrong-family replies. The T04 gate runs this API integration test separately
from its private-Valkey inventory. It also qualifies the operator-only
`ssx-oauth-census inspect` executable. Build that binary from the `ssx-infra`
package and explicitly set `VALKEY_URL` in the operator's environment. The
command accepts no endpoint argument and has no implicit store default. No
arguments, `--help`, and `inspect --help` print usage before reading
configuration. Unknown arguments are rejected before configuration is read.
The executable is not invoked by the server, worker, HTTP, or MCP paths. It is
not included in the O04 release archive allowlist or the server/worker runtime
images. Operators must build and run it separately when this inspection is
authorized.

The command visits all four legacy key families sequentially in one process.
It bounds the pass to 60 seconds, 256 pages, and 32,768 row observations. It
deduplicates an identical full observation for the same family and opaque row
digest. Any conflicting duplicate or scan/read error makes the run
inconclusive. Exceeding any bound also makes it inconclusive. The command does
not emit a partial report on those paths. Its JSON output contains only family
and value-status counts and aggregate row/page counts. It omits keys, record
digests, values, TTLs, configuration, and endpoint details. Error output uses
static reason codes and does not include Valkey error text or credentials.

An `observations_returned` command result means only that the bounded pass
returned rows. It explicitly reports `point_in_time_complete: false`,
`authority_attribution: "none"`, and `compatibility_evaluated: false`. It is
not proof of a complete inventory, stable keyspace, tenant ownership, or
cross-version compatibility. The constructor's internal OAuth authority label
and default TTL values are library plumbing only and are not applied to, or
inferred from, legacy records. The process test supplies a disposable private
Valkey instance with synthetic malformed values, checks the redacted summary,
and verifies that every fixture value remains unchanged. It also checks help,
no-argument, invalid-argument, and unavailable-store paths with secret-like
configuration and verifies that output does not disclose it.

This is only legacy OAuth inventory preparation. The legacy namespace has no
authority partition. The API makes no tenant attribution. Native T04 records
remain in their separate authority-fingerprinted namespace. This slice does
not export records, mutate either namespace, migrate or reconcile live data,
prove either reader can consume the other's writes, establish reverse
compatibility, rehearse interruption/retry/rollback, or authorize a cutover.
G04 remains incomplete until the other state families and the full acceptance
evidence are implemented and rehearsed under the F02 drain-and-migrate
decision.
