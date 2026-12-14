# Native acquisition schedule

Prepare an offline schedule from a registered stage manifest and the companion acquisition call plan.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  prepare-acquisition acquisition-manifest.json "$manifest_sha256" acquisition-plan.json
```

Use the independently recorded digest of the canonical stage manifest. The command checks the manifest's companion-plan digest, then binds the plan to the stage UUID and to each ordered research and navigation operation. Research uses the registered two- or four-engine pool. Navigation uses GitHub alone. Each selected engine keeps its registered call budget and 20-result ceiling. The schedule records both the registered request count and the worst-case physical request reservation, each capped at 53.

The output carries the versioned acquisition timeouts, inter-operation delay and arXiv request delay. It authorizes zero provider calls and records `fresh_execution_authorized: false`. Any digest, scope, order or budget mismatch fails before a schedule is written.

Replay one operation from the verified schedule using a hash-pinned engine response bundle.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  replay-acquisition-operation acquisition-manifest.json "$manifest_sha256" \
  acquisition-plan.json C-R01 replay-bundle.json "$bundle_sha256"
```

The native search service uses the registered query, engine order and result limits. Its transport admits the scheduled number of recorded requests per engine and applies the registered arXiv request spacing. The receipt includes the canonical ranked response, request counts, and the research pool or exact rank-one navigation outcome. A replay with missing or unused responses, a failed engine, or a pool or navigation mismatch writes an inconclusive receipt and exits nonzero. The transport makes zero provider calls.

Replay an entire stage using an independently pinned bundle index.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  replay-acquisition-stage acquisition-manifest.json "$manifest_sha256" \
  acquisition-plan.json replay-index.json "$index_sha256"
```

Use schema `slopsearx-coverage-acquisition-replay-index/1` and the registered `stage_uuid` and `manifest_sha256`. List all operations in schedule order under `operations`, each with its `operation_id` and `bundle_sha256`. Store each fixture beside the index with the filename `<bundle_sha256>.json`. The command verifies the entire index and all bundle bytes before dispatch and caps the combined input at 32 MiB. Each operation gets its own fixture transport and keeps its registered request budget.

The receipt records each operation's scheduled time offset without a wall-clock delay between offline operations. The stage preserves successful and inconclusive operations in order. It lists any inconclusive operation IDs, reports the total admitted replay requests and zero provider requests, and exits nonzero if any operation was inconclusive.

For the continue-on-failure profile, an HTTP 429 observed during a physical exchange makes that engine unavailable for subsequent operations in the same stage. The later operation records the originating operation and, when snapshots are enabled, the receipt sequence. An operation with no exchanges can reference an empty replay bundle through the stage index. Any attempted exchange in that operation is denied. A new replay stage starts with no cooldowns. When an admitted replay reaches its finalization reserve between operations, remaining slots keep their registered order and record an inconclusive, uninvoked result with zero dispatches. A dispatched HTTP 401 likewise leaves later admitted replay slots uninvoked with the provider authentication failure recorded as the reason. A request-policy rejection, physical budget failure, oversized response, forbidden redirect, or pre-dispatch archive failure also stops later admitted slots. If the operation observes both a transport integrity or budget failure and a dispatched HTTP 401, the transport failure takes precedence. A blocked, authentication-required, or error outcome from an engine, or a search-service error, leaves later admitted slots uninvoked with `provider-security-or-integrity-failure`. Transport and dispatched-401 failures take precedence. A logical timeout alone does not trigger this stop. Snapshot publication still requires a valid finalization window.

Add `--snapshots OUTPUT_DIRECTORY` to retain the frozen result pools in a fresh directory on a filesystem that supports hard links. The command writes the pinned manifest and plan, then flushes each operation file with its registered task plan, canonical response and result order. A successful or inconclusive stage publishes `frozen-replay-pool-index.json` as its last step. The index binds every operation file by byte count and SHA-256, and the command prints the index digest in `snapshot_index`. An interrupted run may leave operation files. Selector preparation requires a valid final index and verifies each operation snapshot against it. The index records acquisition status and pool eligibility independently. A response with a rate-limited, unavailable, or timed-out engine can still supply an in-band research pool or an exact rank-one navigation target if the engine outcome inventory and replay integrity checks pass. Indexes recorded before the pool status field retain their original complete-operation projection rule. Use a fresh directory for each attempt.

With `--admission` and `--snapshots`, the replay retains `admission.json` after verifying the operator inputs and consuming the lease, before its first operation. This receipt uses `coverage-frozen-collection-admission/1`. The final index pins its bytes and selector preparation checks its manifest binding. Admitted replay makes zero provider requests.

The snapshot directory also carries private `http-attempts` receipts. Each archived request gets a numbered start file before dispatch and a terminal file with the outcome, dispatch status, and any available response status and body digest. The start file stores the request digest and byte count. It omits raw request fields. The index lists both file digests for each attempt and verifies the dispatch count before publication. An incomplete or overflowed attempt archive prevents the final index from being published.

The replay snapshot schemas are `slopsearx-coverage-frozen-replay-pool/1` and `slopsearx-coverage-frozen-replay-index/1`. These files carry offline replay evidence and explicitly record zero provider requests and zero quality credit. Authorized live collection uses its own permit and collection receipt.

Prepare selector inputs from a frozen stage using the independently recorded snapshot index digest.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  prepare-selector-inputs OUTPUT_DIRECTORY "$snapshot_index_sha256"
```

The reader verifies the original stage manifest, call plan, operation snapshots, any indexed HTTP attempt receipts, and the pinned engine availability document when present. It compares availability with the recorded engine status and result counts for each operation. Older snapshots omit the availability pin and remain readable. After verification, the reader emits a `slopsearx-coverage-frozen-selector-inputs/1` document. Complete operations carry candidate cards and their native order. Research inputs also include the registered purpose and facet descriptions. Card URLs omit user information, queries and fragments, and card text uses the native reranker's size limits. Inconclusive operations carry a null selector input. A verified inconclusive stage still produces a document and exits successfully. An integrity failure exits nonzero before writing one. Preparation makes zero provider requests and grants zero quality credit.

Prepare selector inputs from the operator's retained native collection on Unix. Supply the manifest, admission, and terminal evidence digests recorded by the operator.

```sh
ssx-coverage-replay prepare-collected-selector-inputs COLLECTION \
  "$manifest_sha256" "$admission_sha256" "$evidence_sha256"
```

The reader recomposes the terminal receipt and checks it against the retained evidence before reading the call plan and all 13 snapshots. It verifies operation order, pool digests, research bands, navigation rank, and engine availability. An eligible pool from an inconclusive individual acquisition remains usable when the collector completed the stage. A stage that ended inconclusively or has inconsistent evidence exits nonzero without selector output. The `slopsearx-coverage-collected-selector-inputs/1` document carries the terminal evidence and collector receipt digests and makes zero provider requests. The registered selector request still requires its separate admission. When the operator uses `native_frozen_collection`, it runs this reader with the same pinned executable before preparing the registered task inputs. It retains `native-selector-inputs.json` with the stage inventory and uses the verified cards for the operator's selector requests. The reader also returns each research card’s canonical capture URL and SHA-256 of its sealed snapshot metadata. The registered operator uses those bindings to build the capture manifest and card evidence directly from the wire records. A missing or mismatched binding stops before capture. For late registration, capture, selector admission and permits, and paired-answer approval, the external issuer independently reopens the retained collection and runs the pinned reader. It verifies the same collection and per-card bindings before rebuilding task and capture material. Historical collection and saved-corpus paths retain their original verification.

The same command emits `task_input_manifest_json` as an exact canonical UTF-8 string. It includes the native compiler's base request digest for each research task and the ordered navigation IDs and unique rank-one target for each navigation task. The registered operator and independent issuer verify the manifest's stage, operation order, and card projections against the retained collection, then use its bytes directly for late registration. This replaces task-manifest construction in `scripts/coverage_late_registration.py:build_postacquisition_materials` for native frozen collections. Existing registration preflight still checks the pinned manifest.


Compile a registered request directly from the retained native collection on Unix.

```sh
ssx-coverage-replay compile-collected-selector-request COLLECTION \
  "$manifest_sha256" "$admission_sha256" "$evidence_sha256" C-R01 coverage base
```

Use the acquisition operation ID, the `coverage` or `w0` arm, and the registered
`base`, `repeat`, or `rotate` variant. Coverage requires a research pool. W0 also
supports base navigation. Both arms use the same byte compilers as frozen replay.
The receipt includes the registered selector operation ID, exact operation-input and request text,
request and operation-input digests, and the collection evidence pins. The
command checks the collection before writing request material and makes zero
provider requests.

In `native_frozen_collection` mode, the operator compiles every scheduled request with the pinned Rust executable and builds the registered map from those input and request bytes. It checks the canonical inputs against the registered fixtures and task material, then carries the verified Rust bytes through admission and dispatch. The native W0 path binds its projected cards directly to the registration and uses the sealed candidate count to restore the untouched pool tail. Its permit artifact index has an empty `legacy_controls` list. Historical operator modes still submit the original replay materials. Before issuing selector map admission or operation permits, the external issuer independently reopens the retained collection, runs the pinned Rust compiler, and reconstructs the map from its own result. A mismatch stops the stage before dispatch. The operator sends the admitted Rust request bytes and uses the same pinned executable to parse the response after it is durably archived. Before authorizing paired answers, the external issuer independently compiles the requests again and replays each response used for the answer catalog. It verifies the recorded order, response identity, and token observations against the replay.

The registered operator carries the Rust replay's token counts through to
resource verification. The resource reader checks the operation input, request,
response, and archive receipt digests before comparing those counts to the
terminal and result receipts. Native selector execution and verification can
complete with Python backend imports blocked. The historical path continues
to derive usage from the original response bytes.

```sh
ssx-coverage-replay replay-collected-selector-response COLLECTION \
  "$manifest_sha256" "$admission_sha256" "$evidence_sha256" C-R01 coverage base \
  ARCHIVE "$archive_receipt_sha256"
```

The replay checks the retained collection, request digest, and complete response archive. It grants no authority to call a provider. The historical and saved-corpus authority still uses its original replay path.

Compile the research selector request for one complete operation in the verified stage.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  compile-coverage-request OUTPUT_DIRECTORY "$snapshot_index_sha256" C-R01
```

The receipt includes the exact canonical request string in `request_json` and its SHA-256 in `request_sha256`. It binds the operation input and its request to the source snapshot and stage. The compiler preserves the coverage study's score and facet-choice rubrics and rejects incomplete, unknown, and navigation operations. It makes zero provider requests and grants zero quality credit.

Compile the original V1 W0 control request from a complete frozen operation.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  compile-w0-request OUTPUT_DIRECTORY "$snapshot_index_sha256" C-R01 rotate
```

The default variant is `base`. Research ordinals 1, 4, 7 and 8 also support `repeat` and `rotate`. W0 retains the first 40 cards, rotates that prefix one position for `rotate`, and assigns fresh request-local IDs. The receipt records the order of the snapshot IDs in `candidate_source_ids`. Navigation uses the verified native order and requires at least two cards. The same command accepts `neutral-w0-first40` with its pinned synthetic fixture and the base variant. The receipt binds the exact V1 request and original input bytes by digest and makes zero provider calls.

Run `cargo xtask check O07` for the offline adapter, schedule, replay, frozen-pool, selector-input and request fixtures. The tests cover all 13 registered operations, profile timing, successful and inconclusive operations, order, budget and fixture tampering, and snapshot index bindings. The stage replay cases cover registered response order and archive inventory. Authorized collection qualification remains part of [O07 #940](https://github.com/magnus919/SlopSearX/issues/940).

### Replay an archived W0 response

Run `ssx-coverage-replay replay-w0-response SNAPSHOTS SHA256 OPERATION VARIANT ARCHIVE RECEIPT_SHA256`
with a verified snapshot index and the independently pinned receipt for the
selected W0 archive slot. Use `base`, `repeat`, or `rotate` where registered
by the request compiler. The command checks the stage, operation, source
revision, reconstructed request digest, and archived response bytes before
emitting a result.

The receipt records the frozen V1 ranking or fallback for the submitted cards,
their source IDs, and a separate current strict JSON compatibility result.
On fallback the effective IDs retain the compiled request order. Token counts
are decimal strings when valid and the usage field is null otherwise. The
command reads the archive without writing to it or contacting a provider.

### Replay an archived coverage selector response

Run `ssx-coverage-replay replay-coverage-response SNAPSHOTS SHA256 OPERATION VARIANT ARCHIVE RECEIPT_SHA256`
for a complete frozen research operation. Use `base` or a registered stability
variant. The command recomputes the request and independently checks the
archive slot for the matching selector operation.

The replay checks the model, question inventory, score and profile
probabilities, legends, confidence, and usage. It reserves qualified facet
leads and ranks the remaining cards using the registered tie key. Invalid
responses with verified archive bytes fall back to the incumbent order. The
receipt includes the ranking audit and makes zero provider requests.

### Dispatch an admitted selector request

On Linux, the native frozen coordinator invokes the pinned Rust executable
after validating the registered selector map and permit and writing the
operation claim. The Rust transport rechecks the permit and the exact request
digest against that claim. A separate write-once dispatch marker prevents a
second native dispatch for the slot, including after an interrupted attempt.

The bearer credential crosses an invocation-private stdin pipe. The transport
uses the registered HTTPS endpoint with proxy, redirect and retry handling
disabled. A bounded response stream preserves the existing decoded-byte cap,
partial archive, credential-reflection suppression and terminal outcomes.
The coordinator records `native-registered` for this wire path. Historical
and explicit fixture transports retain their existing evidence meaning.

The Python `_PinnedSelectorTransport` is the internal caller: it starts the
digest-pinned child with `dispatch-registered-selector` and streams the permit,
request, and credential over stdin. This Linux-only child route is deliberately
omitted from the binary's advertised public usage. A process-level regression
feeds malformed wire input and checks that Linux reaches the route-specific
parser refusal before any permit authority or network send; on other platforms
the same token falls through to the generic unknown-command refusal. The
existing wire test separately proves that an absent or mismatched one-shot
claim is refused without writing a dispatch marker. These checks do not verify
the upstream issuer's admission, establish a valid admission, or qualify live
provider behavior. The external issuer remains the authority for permits.

An offline loopback regression exercises the combined native path with a
synthetic private claim and bearer value. A changed request is refused before
claim consumption and before any loopback connection. A matching request
consumes one claim, sends the exact bound body once, checks response metadata
and framed payload, and refuses a retry. An already-expired deadline consumes
the one-shot claim but sends no request. The fixture listener binds only to
`127.0.0.1`; production still uses its fixed HTTPS endpoint and has no
endpoint override. This tests local admission-to-framing behavior only, not
issuer validity, provider behavior, O08, or archival authority.

### Replay the registered selector stage

Run `ssx-coverage-replay replay-selector-stage SNAPSHOTS SHA256 REGISTRATION SHA256 ARCHIVE INDEX SHA256`.
Use the original stage registration and its independent digest. The archive
index uses schema `slopsearx-coverage-selector-archive-index/1` with
`stage_uuid`, `source_revision`, `registration_sha256`,
`snapshot_index_sha256`, and an ordered `operations` array. Every row names
its registered `operation_id` and has a `receipt_sha256` string or explicit
null for an absent response. The archive directory is dedicated to this stage.
Missing or extra archive slots, reordered operations, and invalid bindings
fail the replay before a result is published.

The stage reports results in registration order. For complete base pairs it
reports the candidate ranking and the W0 order with the untouched incumbent
tail appended. An absent response, unavailable input, or replay fallback
makes the stage inconclusive. Every operation runs offline, including both
pinned neutral requests.

### Start the native operator and issuer

The operator runner, independent issuer, and frozen collection verifier load
without importing the Python search service or engine packages. Acquisition
profiles, snapshots, and native card assembly share the existing verified
wire data. Historical acquisition and projection still load their original
Python implementations when called. Source verification continues to bind the
historical reranker file by path and bytes. Only the historical executor also
checks the imported reranker module.

### Project source contexts for assessment packets

Run the offline command with a digest-bound private input.

```sh
ssx-coverage-replay project-capture-contexts INPUT.json "$input_sha256"
```

The input object contains `stage_uuid`, `inventory_json` with the exact capture
inventory text, its independently bound `inventory_sha256`, and
`context_artifacts` mapping each captured artifact name to its exact UTF-8
text. The receipt binds both digests and returns each task's source contexts.
It resolves same-stage aliases, verifies artifact provenance, digest, and
character count, and retains the recorded outcomes for unavailable sources.
It makes zero provider requests.

The native frozen coordinator and the independent answer issuer use this
command in place of `task_capture_contexts` when building assessment packets.
The packet builder verifies complete task and source membership and retains
the registered card-derived order. Historical and saved-corpus preparation
keep their original entry points.

### Prepare paired answer inputs

```sh
ssx-coverage-replay prepare-answer-pairs TASKS.json "$tasks_sha256"
```

Supply the digest of the canonical JSON array containing the sealed task
identities, source contexts, critical checks, and registered W0 and candidate
orders. The command verifies task order, card membership, capture digests,
and both full-pool permutations. Each arm opens its first ten cards and
receives at most five successfully captured sources. Passages use
600-character offsets and the same evidence IDs across arms. Duplicate and
unavailable sources stay visible in the opening outcomes.

The stdout receipt contains the paired request bodies, private catalog,
and their digests. It makes zero provider requests. This replaces
`scripts/coverage_consumer_inputs.py:prepare_pair` for native frozen
collections. The coordinator and the independent answer issuer run the
same pinned executable on inputs assembled from their verified sources.
Historical and saved-corpus preparation retain their existing interfaces.

### Compile the registered answer requests

Run `ssx-coverage-replay prepare-answer-requests INPUT SHA256` with the
operator's invocation-private input. The input contains the pinned frozen
answer prompt and all eight ordered tasks, each with its sealed W0 and
candidate input bytes. The command checks the prompt, task bindings, and input
digests, then returns the two readiness requests followed by 16 paired answer
requests. Each row carries its exact JSON text and SHA-256.

The operator uses these bytes to assemble the registered manifest it submits
for approval. The independent issuer reopens the retained acquisition, capture,
and selector evidence, rebuilds the paired tasks, and runs the pinned compiler
on that material. It approves only a byte-for-byte manifest match. The
operator then dispatches the compiled bytes against the approved digest.
The stage verifier and resource reader use the approved request bytes from
the executor. They check the schedule against the permit-bound manifest and
match each request digest to its Rust replay and durable response archive.
Historical execution and evidence retain the Python reference. The compiler
makes zero provider requests.

### Dispatch admitted paired-answer requests

A registered operator configured with `native_frozen_collection` sends both
readiness calls and all sixteen paired-answer calls through the same pinned
Linux `ssx-coverage-replay` executable. The `dispatch-registered-answer`
subcommand checks the independently pinned answer permit, the original request
manifest, and the durable stage and operation claims. It verifies each request
digest and byte count and takes an exclusive dispatch marker before sending.

The request uses the configured HTTPS endpoint or the pinned numeric destination
of an explicitly authorized private HTTP endpoint. Private HTTP retains the
original Host authority and accepts only loopback, RFC 1918, or IPv6 ULA
destinations. The child disables proxy inheritance, redirects, and retries
and reports the applied timeout within the stage budget. Credentials pass
through the private input pipe. The operator retains the existing bounded response archive. It passes the
archived request and response pins, ordered facet IDs, delivered citation IDs,
and pinned catalog to the same executable's offline
`replay-registered-answer` command. The replay checks the archive, validates the
structure and word count, and restores citation identities without changing
the prose. It reports provider usage when the response supplies valid counts.
Dispatch verification and resource evidence reopen the archived bytes and check
them against the Rust replay observations. Resource evidence also binds the
transport receipt to the independently configured executable digest.

### Qualify physical request controls

The native acquisition replay applies the registered HTTPS host and path,
credential checks, and per-engine request reservation before entering its
fixture transport. The request timeout includes the arXiv pacing wait.
Responses over 2,000,000 bytes and redirects outside the registered arXiv
endpoint are rejected after the dispatch is counted.

The operation receipt reports `physical_controls` per engine. It records
which attempts reached the transport, their outcome, and observed response
bytes without persisting request headers or response bodies. The offline
receipt still records zero provider requests and grants no collection authority.

### Compile the frozen request ledger

After the transport closes its receipt inventory, use the Unix command below
to produce canonical `coverage-frozen-request-ledger-index/1` bytes on stdout.

```sh
ssx-coverage-replay compile-frozen-request-ledger "$collection_directory" \
  "$collection_manifest_sha256" "$attempt_count"
```

Supply the digest of the persisted `acquisition-manifest.json` and the
transport receipt sequence count, including attempts rejected before
dispatch. The command reads the existing private start, final and raw
response files. It checks the sequence, operation and request bindings,
and indexes exact file sizes and digests. A response that exceeded its
limit retains the bounded one-byte overflow witness. The collector can
persist these bytes as `request-ledger-index.json` during finalization and
bind the digest in the collector receipt. The command makes zero network
requests and keeps the source inventory read-only.

### Compose the terminal frozen collection documents

After all collection components are closed, supply the independently recorded
manifest and admission digests to the Unix command below.

```sh
ssx-coverage-replay compile-frozen-collection-receipts "$collection_directory" \
  "$collection_manifest_sha256" "$collection_admission_sha256"
```

The command checks the private component files, operation order, terminal clocks,
and request ledger against the actual HTTP receipt files. Its stdout JSON object
has two string fields, `collector_receipt` and `frozen_pool_evidence`. Decode
each string as UTF-8, preserving the final line feed, to get the exact bytes
for the corresponding file. The collector owns deadline checks at publication
and write-once persistence. These documents confer no new collection authority
or quality credit.

For a current Linux operator collection, publish the two files using the exact
stage clock bytes pinned by the admission. The command verifies the local boot
identity and finalization deadline, then publishes the receipt before the evidence
through write-once links. A previous terminal file causes the command to fail.

The operator stage config accepts `native_frozen_publication` with the
absolute `executable` path and its independently pinned `executable_sha256`.
The coordinator validates the Linux executable before consuming the lease
or dispatching a provider request, then invokes that same open executable
after closing the collection components. A native publication failure ends
the collection. Configurations without this setting keep the current
Python publication path during the migration.

```sh
ssx-coverage-replay publish-frozen-collection-receipts "$collection_directory" \
  "$collection_manifest_sha256" "$collection_admission_sha256" "$stage_clock"
```

### Run the native frozen-pool collector

On Linux, set `native_frozen_collection` in the operator stage config to
the absolute `executable` path and its independently recorded
`executable_sha256`. Use the collector and `ssx-atom-parser` built together
from the verified revision in the same directory. Select one of
`native_frozen_collection` and `native_frozen_publication` for a frozen-pool stage.
The operator rejects `native_frozen_collection` during preflight when the
registered stage uses a different acquisition mode.

The operator verifies the executable and invokes it through its open file
descriptor. It writes the registered acquisition manifest, acquisition plan,
coordinator clock, external permit, and digest descriptor to a private
input directory. The command requires an empty private collection directory
and the existing shared one-shot lease directory.

```sh
ssx-coverage-replay collect-frozen-pools "$input_directory" \
  "$descriptor_sha256" "$collection_directory" "$lease_directory"
```

The collector checks its running executable digest, consumes the registered
lease, and dispatches through the guarded Rust transport. It writes the
physical request receipts, pool and availability index, transport controls,
and terminal collection documents under the stage deadline. The resource
reader checks the producer digest against the operator's configured pin.
If native collection fails, the operator terminates the stage. A spent
collection lease still applies to that stage UUID.

### Prepare a source-capture schedule

Run the offline scheduling portion of `coverage_source_capture.capture_sources_once`
against the registered source manifest and study protocol.

```sh
ssx-coverage-replay prepare-source-capture source-manifest.json "$manifest_sha256" \
  protocol.json "$protocol_sha256"
```

Use independently recorded SHA-256 digests of both files. The schedule preserves
manifest order, rejects conflicting source identities, and classifies unsupported
and merger-equivalent duplicate URLs. Each eligible row carries the canonical
scrape request bytes and their digest. The stage reserves one health request and
at most 640 scrape requests, with the protocol's response and timeout bounds.

The command writes a `slopsearx-coverage-source-capture-schedule/1` receipt to
standard output. It reports zero provider requests and zero quality credit.
Capture execution still requires its own authority and one-shot lease.
The native stage coordinator derives this schedule from the same pinned
executable and manifest before capture dispatch. It binds the ordered
operations to the resulting inventory and uses the scheduled request digests
to verify archived responses. An attempted slot must be the first eligible
occurrence of its URL. Duplicate and unsupported slots retain their skip
status. Historical inventory verification can still use the Python reference
path when no native schedule is present.

`cargo xtask check O07` requires both scheduling regression cases.

Add `--permit RECEIPT SHA256 CANDIDATE_IDENTITY` to check the operator receipt
against the schedule and the registered runtime identity. Use the receipt
digest supplied independently by its issuer. This form checks the public-CA
capture profile, whose receipt binds a null CA bundle digest. A verified
permit adds a witness to the schedule without consuming a lease or authorizing
the schedule itself to execute.

### Replay source-capture response fixtures

```sh
ssx-coverage-replay replay-source-capture source-manifest.json "$manifest_sha256" \
  protocol.json "$protocol_sha256" candidate-identity.json fixture.json "$fixture_sha256"
```

Use a `slopsearx-coverage-source-capture-fixture/1` object that binds the original
`stage_uuid` and `manifest_sha256`. Supply one `health` exchange and a `scrapes`
array with one exchange per eligible source, in schedule order. Each exchange
binds `operation_id` and `request_body_sha256`. The result is either
`{"kind":"response","status":200,"body":"..."}` with an exact UTF-8 response, or
`{"kind":"transport-failure"}`. The health request has an empty body.

The command validates every request binding before execution. It checks the
health runtime, reports context digests and character bounds, and preserves
the inventory order. HTTP or payload rejection for an individual source is
recorded and replay continues. Malformed successful responses, transport
failures, and byte-limit violations terminate replay and leave later rows
unattempted. The counts describe fixture dispatches. Live capture and publication of the full legacy inventory require
their own execution path.

On Unix, add `--archive DIRECTORY` to retain the exact source manifest and
legacy-compatible response slots in a fresh private directory. Each invoked
operation writes its raw response and a digest-bound receipt. Skipped and
unattempted operations have no response slot. The stage publishes
`replay-report.json` after flushing the slots. Its digest appears in the
command output. Use an existing non-symlink parent on a filesystem that
supports hard links. A terminal replay retains the attempted slots and
publishes the terminal inventory before returning a nonzero exit.

Captured sources also retain private `context-NNNN.json` files in the
`coverage-source-context/1` format. Each file preserves the registered source
metadata and includes the bounded Unicode context. The corresponding report
row carries the filename and exact file digest. Failed, skipped, and unattempted
sources have no context file.

### Execute an independently qualified source capture

The Linux coordinator uses the same host clock and persistent one-shot lease
directory as the registered operator run. Source capture has a distinct lease
slot from frozen-pool collection. Reissuing a permit for the same stage cannot
make another capture slot.

The issuer must independently qualify the selected scraper's protected fetch
boundary. Use `ssx-coverage-replay source-capture-source-sha256` to record the
capture implementation's fingerprint at the qualified revision. The protected
qualification receipt uses that fingerprint as its `capture_module_sha256` and
binds the exact registered candidate URL, HTTPS scheme, runtime, protocol and
stage. Keep the issuer-supplied receipt pins independent of the receipt bytes
received by the executor.

Write a pinned `slopsearx-source-capture-admission/1` descriptor with
`manifest_sha256`, `protocol_sha256`, `permit_sha256`,
`qualification_sha256` and `clock_sha256`. Place `permit.json`,
`qualification.json` and `clock.json` beside it. Run:

```sh
ssx-coverage-replay capture-sources source-manifest.json "$manifest_sha256" \
  protocol.json "$protocol_sha256" candidate-identity.json \
  admission.json "$admission_sha256" "$candidate_https_url" \
  "$lease_directory" "$private_receipt_directory"
```

Use only an approved endpoint. Both state directories are persistent and
operator-owned with mode `0700`. When the candidate requires authorization,
supply `--token-file PATH` with a private, operator-owned file of mode `0600`.
The command uses the system public CA roots. The coordinator rechecks the
clock before every dispatch and reserves the existing finalization window.

The stage first checks the registered runtime through its health route, then
sends the existing canonical scrape requests in manifest order. The client
uses one request at a time with redirects, retries and environment proxies
disabled. It preserves encoded wire bytes for the response receipts, bounds
both encoded and decoded content, and suppresses reflected credentials before
archiving. The stage updates `inventory.json` atomically and leaves
unattempted rows visible when it terminates. An interrupted or failed stage
keeps its spent lease. Data returned by the candidate gives no direct count of
the candidate's internal fetches.

The command replaces the request and archive execution performed by
`scripts/coverage_source_capture.py:capture_sources_once`. It consumes the
same stage-specific `source-capture` lease and writes the source manifest,
protected qualification, health and scrape receipts, context files, and
terminal inventory to the existing stage layout. The issuer compares the
registered driver fingerprint to the exact Git source and accepts the native
qualification only when the independently pinned proof already binds that
driver.

To select this executor from the Linux operator runner, add a
`native_capture` object to the externally pinned stage config:

```json
{
  "executable": "/opt/slopsearx/bin/ssx-coverage-replay",
  "executable_sha256": "<sha256 of the installed ELF executable>"
}
```

The runner requests qualification for the source fingerprint derived from the
configured Git revision. It verifies the installed executable against its
separate digest, stages the pinned permit, qualification, and clock as private
files, and passes the configured operator token file by path. The result joins
the native inventory and context receipts to the existing stage phases.
Resource accounting receives separate driver, transport, and qualification pins.
This mode uses the default public CA roots. Configurations without
`native_capture` continue to use the legacy capture executor.
