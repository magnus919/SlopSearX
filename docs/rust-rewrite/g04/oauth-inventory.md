# G04 initial slice: legacy OAuth census

This slice adds `OAuthStore::legacy_census_page` as a read-only primitive over
the exact legacy Python key families `mcp:oauth:{client,code,access,refresh}:*`.
The scan is one bounded Valkey `SCAN` page per call (count hint 32, hard cap
128 returned keys); callers keep an independent cursor for each family. Reads
are sequential and not a transactional snapshot. Repeat a full pass before
using the observations for reconciliation. The cap is checked after each
server reply because SCAN's count is only a hint; an oversized page is an
error with no returned cursor, never a truncated successful page.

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
`cargo xtask check T04` and runs in the existing private-Valkey T04 job. This
slice adds a library primitive only; it is not wired to a command, HTTP or MCP
surface.

This is only legacy OAuth inventory preparation. The legacy namespace has no
authority partition; the API makes no tenant attribution. Native T04 records
remain in their separate authority-fingerprinted namespace. This slice does
not export records, mutate either namespace, migrate or reconcile live data,
prove either reader can consume the other's writes, establish reverse
compatibility, rehearse interruption/retry/rollback, or authorize a cutover.
G04 remains incomplete until the other state families and the full acceptance
evidence are implemented and rehearsed under the F02 drain-and-migrate
decision.
