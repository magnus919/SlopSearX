# Offline registered frozen-stage replay

The native coordinator composes registered frozen-pool inputs through the
offline acquisition, selector, source-capture, and answer replay components.
It provides a reproducible way to inspect how those pinned artifacts compose
for a registered development stage. It does not run live providers, import or
invoke the Python backend, calculate the frozen terminal gates, or grant
execution, quality, product, or study authority. The related static operator
input check is documented in [`../o07-operator-inputs.md`](../o07-operator-inputs.md).

## Native registered operator

Use the pinned Rust binary and a fresh private output directory.

```text
ssx-coverage-replay run-registered-stage \
  --config CONFIG.json --config-sha256 CONFIG_SHA256 --checkout SOURCE_CHECKOUT \
  --offline-input INPUT.json --offline-input-sha256 INPUT_SHA256 \
  --output-directory NEW_OUTPUT_DIRECTORY
```

This entry executes the profile-2 workflow offline. It reads the registered
source checkout with Git, derives the capture manifest from verified pools in
registered order, replays the selector observations, verifies captured context
ownership, digests, and the same structural retrieval eligibility used by the
capture schedule. An alias can reuse context only from the first owner of the
same eligible canonical URL. Failed and unsupported sources remain unavailable.
The operator derives the paired answer material from the registered questions,
critical checks, and verified selector orders. Every
archived answer is replayed against its recompiled request digest. There is no
Python runtime dependency or fallback, live dispatch, credential loading, or
receipt issuance.

The pinned input uses schema
`slopsearx-coverage-registered-stage-offline-input/1`. It includes the exact
`stage_uuid` and `source_revision` from the config, the `selector` and
`answers` archive references described below, and one of these two sources.

| Provenance | Acquisition | Capture |
| --- | --- | --- |
| `synthetic-offline-test` | The fixture's `replay_index` and `replay_index_sha256`; every acquisition bundle must be a synthetic scenario. | `fixture`, `fixture_sha256`, and `synthetic_candidate_endpoint_sha256`. The archived capture fixture pins the manifest the operator derives. |
| `retained-native-collection` (Unix) | `collection` (relative directory), `admission_sha256`, and `evidence_sha256`. The stage manifest digest comes from the verified config and must match the collection. | `retained_contexts`, a pinned file reference to the exact context input described in [Native acquisition](NATIVE_ACQUISITION_SCHEDULE.md#project-source-contexts-for-assessment-packets). Its original inventory bytes must bind the derived source manifest and all source rows in order. Context bytes must bind the original digest and first source owner. |

Each mode accepts only its own acquisition and capture fields. There is no
caller-supplied capture manifest or answer-pair input. The answer section
carries `archive` and `response_receipt_sha256`. Provide the original archives
and out-of-band pins. Retained collection mode checks the real collector
receipt and frozen evidence via the native collection verifier. It does not
promote replay snapshots into collector evidence or establish the independent
origin of retained downstream capture and answer archives. The current
registered C27 confirmation material still fails its two-critical-checks-per-facet
contract before a new output directory or handoff is created.

### Handoff to O08

The command publishes `registered-stage-execution.json` and emits the same
document on stdout. It binds the stage and source identities, observed
executable digest, config, input, initial registration and native acquisition
manifest. The ordered `phases` array contains SHA-256 references to phase
files in `artifact-inventory.json`, or explicit non-execution states. The
answer phase preserves archive receipt, request and replay outcomes in
operation order. Retained acquisition includes the original collection
evidence, collector receipt, and admission digest; synthetic replay reports
only its fixture provenance. Keep the pinned inputs, original archives and
the handoff digest for independent verification. The output directory and its
parent are synced before the command returns a completed handoff.

The `slopsearx-coverage-stage-pregate-handoff/1` terminal section identifies
the independent grades, accounting and gate calculation still outstanding.
This invocation makes zero provider requests. That observation does not
describe historical dispatches, live timing or total historical resource
usage. Inconclusive phase outcomes retain their available evidence and return
nonzero. Invalid bindings refuse the command without a final handoff. An
existing output directory is refused, including a retry against a prior
partial or final directory.

## Independently admitted execution on Linux

The authority-directory form supports frozen profile 2, registered nonfrozen
profiles 1 and 2, and registered saved development.

```text
ssx-coverage-replay run-registered-stage \
  --config CONFIG.json --config-sha256 CONFIG_SHA256 --checkout SOURCE_CHECKOUT \
  --authority-directory INDEPENDENT_PRIVATE_DIRECTORY --authority-sha256 CONTROL_SHA256 \
  --output-directory NEW_PRIVATE_OUTPUT_DIRECTORY
```

The operator checks the exact registered config, checkout and cohort before
writing requests or claiming an execution. The existing C27 confirmation
refusal applies here. Give each invocation a fresh stage identity and disjoint
private custody and output directories. Frozen registrations require the native
collector binding. Saved development requires a pinned protocol-v3
`saved-corpus/1` development registration, distinct saved-origin archives and
the independent import permit. The native
binary requires no Python runtime. Existing registrations still verify their
historical source bytes, including the legacy files named in their source
closure. The independently recorded control pin
binds `operator.json`, a canonical UTF-8 JSON file with a final newline.

| Control field | Required value |
| --- | --- |
| `schema` | `coverage-native-operator-control/1` |
| `stage_uuid`, `source_revision` | Exact registered stage and source |
| `config_sha256`, `executable_sha256` | Exact config and measured replay executable digests |
| `clock_sha256` | Exact existing same-host `clock.json` bytes under the authority directory |

The independent custodian holds the control pin and supplies each response.
The operator publishes each `<scope>.request.json` only once to its own
`stage_inventory/<stage_uuid>/authority-requests` directory. The registered
clock bounds how long it waits. Each scope directory under
`--authority-directory` contains its exact evidence files and a restricted
`response.json`. The response is canonical with a final newline and contains
`schema: coverage-native-operator-response/1`, the exact `scope` and
`stage_uuid`, `request_sha256` over the original request bytes, and an
`artifacts` object mapping exactly the scope's file names to their SHA-256
digests. Publish the one-line digest in `response.sha256` last.

| Scope | Independently supplied files or bindings |
| --- | --- |
| `acquisition` with frozen pools | `descriptor.json` and its associated native manifest, plan, permit, candidate identity, and clock |
| `acquisition` with either nonfrozen profile | `permit.json` for the registered source acquisition manifest and plan, with the shared one-shot acquisition lease |
| `saved-corpus-import` | `permit.json` for the current development identity and exact historical package digest |
| `late-registration` | `registration-1.receipt`, against the derived task and source capture manifests |
| `source-capture` | `descriptor.json`, `qualification.json` and the existing native permit and clock artifacts for frozen and nonfrozen live acquisition. Saved development reuses audited contexts without this request. |
| `reference-closure` | `grade-closure-receipt.json` pin for the original O08 receipt in the registered grader root |
| `selector` | `input-map.json`, `map-admission.json`, and `permits.json` binding one canonical permit per registered operation in order |
| `answer-execution` | `request.json` and `permit.receipt` pins for the custodian's existing native answer handoff request and artifacts |

The operator validates the authority response and then the underlying
native admission or receipt contract. An outer response never substitutes
for a permit, registration, grade closure, archive or exact request binding.
The custodian stages the answer request, artifacts and permit under the
registered `operator_handoff/<stage_uuid>/answer-execution` layout used by
the [native answer executor](../../O07_ANSWER_STAGE.md#native-frozen-request).
The directory and supplied control pin are the explicit custody boundary.
This exchange does not authenticate a remote signer or create independent
authority itself.

The operator owns dispatch ordering and does not retry an already claimed
selector operation. Frozen stages preserve the existing frozen evidence
binding. Live acquisition binds the exact acquisition terminal, ordered pool
archive and physical request ledger. Saved development binds the current
import receipt to the separately pinned historical collection, response and
capture package. Late registration and selector admission each bind the
origin-specific evidence digest. The operator replays the selector and verifies
every captured context before deriving the paired answer input. Capture can use the
system-default trust roots or exact private PEM certificate bytes bound to
the approved capture qualification and permit. Custom roots are used only
by the capture client. Its archive records the trust mode and pin.

The final `operator-execution.json` records phase order, outcome, artifact
digests, and the resulting pre-gate handoff. Missing phase authority and
terminal-incomplete provider operations leave later work uninvoked. Ordinary
capture source failures allow later structural evidence collection while the
stage remains inconclusive. Assessment grading, final gate calculation and
authority issuance remain #941 work. The standalone nonfrozen acquisition,
saved-development import and retained frozen replay commands retain their
own invocation contracts. The saved-development operator records historical
counts separately from its zero current search and capture calls. Its selector
and answer execution still require fresh independent permits.

### Hosted positive execution proof

The Linux x64 Foundation runtime job starts the exact built CLI in a
disposable loopback-only network namespace. It verifies IPv4 and IPv6 egress
denial before starting any peer or adapter. The fixture binds the shipped
provider authorities to loopback through a private hosts file, trusts the
fixture CA for the command, and keeps the checkout read-only. The fixture
custodian reads each exact phase request and publishes separate synthetic
receipts. The acquisition peer serves the existing deterministic O07 adapter
responses, and the capture, selector and answer peers verify the registered
request bodies. The answer peer uses the existing permit-bound private HTTP
destination.

The runtime artifact `O07-operator` includes the exact source and executable
pins, request and response digests, phase reports, observed operation counts,
and the terminal receipt for each scheduled phase. Separate reports identify
both complete nonfrozen profiles and fresh selector and answer execution
after saved-development import. The test requires all
acquisition requests and 18 answer requests and reconciles the actual capture
and selector wire results with the archived response receipts in registered
order. The retained fixture evidence carries synthetic provenance, no
production authority, and no semantic or terminal gate acceptance.

## Archived fixture replay invocation

Build `ssx-coverage-replay` with the repository's locked Rust toolchain, then
run:

```text
ssx-coverage-replay replay-registered-frozen-stage \
  --config CONFIG.json \
  --config-sha256 CONFIG_SHA256 \
  --checkout SOURCE_CHECKOUT \
  --fixture FIXTURE.json \
  --fixture-sha256 FIXTURE_SHA256 \
  --output-directory NEW_OUTPUT_DIRECTORY
```

`CONFIG_SHA256` pins the exact config bytes. The config must select a
registered `frozen-pool/1` development stage, and its development receipt is
verified before replay. `SOURCE_CHECKOUT` must match the registered revision
and native source pins. Private-root checks inspect metadata only; this command
does not create the configured roots. `NEW_OUTPUT_DIRECTORY` must be an
absolute path that does not exist yet, with an existing real directory as its
parent. The fixture itself must be a regular non-symlink file. Each fixture
member path is relative to the fixture's containing directory, uses only
ordinary path components, and resolves through non-symlink files or
directories.

The top-level fixture is limited to 1 MiB. Each step has a 120-second
timeout, stdout is capped at 64 MiB, and stderr capture is capped at 64 KiB.
The output inventory allows at most 8,192 files and 512 MiB total; individual
output files are bounded at 64 MiB. These bounds apply to offline child
processes and files; they are not a qualification of live provider latency or
resource behavior.

## Fixture contract

The top-level JSON object has schema
`slopsearx-coverage-offline-stage-fixture/1` and these fields:

| Field | Required binding |
| --- | --- |
| `provenance` | `synthetic-offline-test` or `pinned-recorded-offline` |
| `stage_uuid`, `source_revision` | Exact values from the verified operator config |
| `acquisition` | `replay_index` file reference and `replay_index_sha256` |
| `selector` | Registered selector `archive`, plus pinned `archive_template` and `archive_template_sha256` |
| `capture` | Pinned `manifest`, `fixture`, and `fixture_sha256` |
| `answers` | Pinned `pairs_input`, `pairs_input_sha256`, answer `archive`, and the `response_receipt_sha256` map |

Each file reference is `{ "path": "relative/path", "sha256": "64 lowercase hex digits" }`.
The individual pins bind those exact bytes; the CLI's `--fixture-sha256`
binds the top-level fixture bytes. The coordinator checks stage and source
identity, registered operation and archive bindings, generated snapshot
identity, answer-pair task/query/check bindings, and response receipt hashes
as it invokes the native replay commands. Unknown and duplicate JSON keys,
oversized inputs, symlink paths, and digest or registration mismatches fail
closed.

`synthetic-offline-test` means the fixture is constructed test data. The
result and each stage handoff retain the fixture's declared
`fixture_provenance` and set
`fixture_provenance_basis: "declared-only-not-independently-verified"`;
synthetic results also set `synthetic_fixture`. These fields do not attest
that a provider request or source capture occurred. Use
`pinned-recorded-offline` only when the inputs are actual archived observations
with their original writer-produced receipts and exact byte digests. Never
replace missing observations with fabricated receipts under that label. The
coordinator cannot independently establish the historical origin of arbitrary
files supplied by an operator, so preserve the acquisition and archive custody
chain separately.

For confirmation stages, `development_receipt.status: "verified"` means the
receipt's private-file checks, exact digest, schema, stage identity, protocol,
source revision, and source-closure bindings match the registered config.
This verifier does not cryptographically authenticate an issuer; the pinned
config and its custody are the trust boundary. The process fixture creates a
synthetic receipt to test this binding and must not be mistaken for a real
development pass. In both registered C27 frozen-v4 material sets, the
confirmation cohort has one critical check per facet, while the legacy packet
contract requires two. A valid receipt therefore reaches receipt status
`verified` and then fails closed at the cohort check-count boundary; no
coordinator success receipt is produced for these registered confirmation
inputs. The matching process test also reseals a protocol-mismatched receipt
and confirms refusal at the receipt-binding boundary; a unit test separately
asserts that the matching receipt verifier returns `verified`.

## Results and evidence boundary

The command writes `offline-stage-replay.json`,
`artifact-inventory.json`, and each native component's intermediate artifacts
under the fresh output directory. It also emits the summary JSON on stdout.
The inventory records the relative paths and SHA-256 digests of output files;
the summary binds the inventory digest and input fixture pins.

On complete component replay the status is
`offline-replay-complete-awaiting-native-gate-calculation`. If a component
returns a well-formed bound receipt with a non-success outcome, the coordinator
preserves that receipt and outputs, returns `offline-replay-inconclusive`, and
makes the completed work and remaining stages explicit. Acquisition and
selector inconclusive outcomes, capture-schedule failure, and
terminal-incomplete capture stop before any later child is invoked. The same
stop rule applies to inconclusive context/answer preparation and individual
answer replay outcomes; unstarted answer operations are listed. Ordinary
capture source failures remain visible in the capture inventory and preserve
the legacy continuation behavior: contexts and answer archives are still
replayed so observations remain available, while the aggregate result stays
inconclusive and earns no gate or quality credit. Malformed output, identity/schema
mismatches, digest mismatches, and invalid archive bindings remain hard
refusals without a success or inconclusive receipt. A
process or validation error can leave partial output files. Treat the command
exit status as authoritative for whether the requested replay completed, and
retain any partial output for diagnosis rather than treating it as a pass.

All results report zero provider requests and explicitly keep
`fresh_execution_authorized`, `quality_credit`, `product_authorized`, and
`admission_created` false. The terminal handoff reports
`native-gate-calculation-not-present`; the remaining work includes the typed
gate input and canonical manifest, gate calculation receipt, verified
finalization and closeout, and an independent development-pass issuer. Even a
future development pass would not itself authorize product use or study
admission. This coordinator's successful replay is therefore component
evidence only, not a completed #940 terminal gate or permission to execute the
stage.

## Test coverage and qualification

The deterministic integration fixture uses a synthetic frozen registration
and controlled local archives. It exercises full acquisition-to-answer
composition, acquisition-inconclusive and selector-inconclusive boundaries,
terminal-incomplete capture, ordinary capture source-failure continuation,
an invalid pinned fixture, and
resealed query/check and capture-title/engine substitutions. A second process
case supplies each registered C27 confirmation material set with a synthetic
development receipt. It checks that a matching receipt passes the
receipt-verification boundary before the real cohort contract refuses the
single-check facets, then re-seals a wrong protocol binding and requires
refusal at receipt verification. These generated receipts are test fixtures,
not historical authority evidence. The tests assert zero provider requests and
no authority claims. This is test-only synthetic evidence; it is not a
recorded-provider replay. O07 registers these process tests on Unix alongside
the component compatibility tests. Live-provider qualification and the native
terminal gate calculation remain separate follow-on work.

## Native saved-development import

Use the existing `coverage-operator-stage-config/1` file for a registered
`saved-corpus/1` development stage and the independent issuer's existing
`saved-corpus-import` receipt. Supply both pins from their registration and
custody channels. The command needs the historical archive and any sidecars
already named by that config. It reads no configured credentials and runs no
Python or provider process.

```bash
ssx-coverage-replay import-registered-development-corpus \
  --inputs "$REGISTERED_CONFIG" --inputs-sha256 "$REGISTERED_CONFIG_SHA256" \
  --authority-receipt "$IMPORT_PERMIT" --authority-receipt-sha256 "$IMPORT_PERMIT_SHA256" \
  --output-directory "$FRESH_PRIVATE_IMPORT_DIRECTORY"
```

Use absolute canonical paths and a fresh output directory under a private
0700 parent. Keep the source archives private and immutable. The importer
checks their bounded package inventory, flat frozen-collection receipts,
the registered cohort and candidate, source order, capture qualification and
each attempted capture response. It retains original context bytes and
publishes the current-stage `import-receipt.json`, `capture-manifest.json`,
`capture-inventory.json` and `pipeline-inputs.json`. The last file written,
`import-reference.json`, binds the receipt and capture document digests.
Historical acquisition, health and scrape counts remain in the import
receipt. The reference's source count covers attempted rows. The capture
inventory and import receipt separately count every row, including verified
omissions. Late registration and resource accounting use the same total and
dispatch counts. The new stage records zero search and capture calls and no
quality credit. Downstream consumers use the separate manifest file for its exact
bytes. The importer ends at the existing late-registration handoff.

The Foundation O07 Linux x64 qualification builds the shipped binary, then
runs the saved-development differential in a private network namespace.
The independent synthetic custodian and legacy oracle construct a profile-2
archive in the historical format and issue fixture-only evidence. The native
process receives an empty executable search path. The comparison covers
the existing operator-config entry point, receipt, manifests, ordered
pipeline and capture contexts, including a skipped duplicate URL. Refusal controls cover a mismatched permit
pin, confirmation mode, and a tampered or missing archived response.
This evidence is fixture-based. It grants no fresh provider execution,
historical ranking credit, O08 authorization, or Python retirement.

## Relationship to the Python stage and issue #940

The legacy operator entry path remains
`scripts.coverage_operator_runner.OperatorStageRunner.preflight_from_file`;
the Python runner also owns the broader acquisition and answer execution
contracts. This command reuses native counterparts for acquisition replay,
registered selector replay, source-capture scheduling and replay, capture
context projection, answer-pair/request preparation, and archived answer
replay. This is a replay coordinator over supplied pinned inputs. It is not a
replacement for the Python stage runner and does not establish parity for
live admission, credentials, clocks, dispatch, or stage cleanup.

| #940 pipeline responsibility | Existing Python owner | Native components composed here |
| --- | --- | --- |
| Verify registered frozen config, development receipt, source checkout, and source pins | `coverage_operator_runner.OperatorStageRunner.preflight_from_file` plus frozen operator-input validation | `operator_inputs.rs`, `operator_checkout.rs` |
| Replay registered acquisition and project its frozen snapshot | `coverage_study_acquire.py` acquisition contract | `acquisition_stage.rs`, `acquisition_archive.rs`, frozen-pool and selector-input helpers |
| Replay the registered selector archive and derive captured context | selector archive contracts and `coverage_source_capture.py` inputs | `selector_stage.rs`, `capture_schedule.rs`, `capture_execution.rs`, `capture_artifacts.rs`, `capture_contexts.rs` |
| Prepare answer tasks/requests and replay archived answer bodies | `coverage_answer_execution.py` | `answer_pairs.rs`, answer request schedule, `answer_replay.rs` |
| Calculate terminal gates and issue a development pass | `coverage_gate_calculation.calculate_coverage_gate_report` plus separate finalizer and issuer | Not implemented by this coordinator |

This table identifies the reused stage boundaries, not full Python parity.
The Python gate calculator consumes typed closed receipts and does not itself
verify those receipt chains; the separate native work must bind and validate
all inputs before calculation.

For #940's frozen terminal path, the registered native operator now publishes
the pre-gate execution handoff described above. Native gate calculation remains
a separate #941 responsibility. Python's
`scripts.coverage_gate_calculation.calculate_coverage_gate_report` consumes
typed closed inputs; its receipt does not validate the underlying receipts.
Native gate-input creation, typed gate calculation, finalization and closeout
verification, and independent development-pass issuance remain open. A complete replay therefore stops at
`offline-replay-complete-awaiting-native-gate-calculation`. It does not mean
`gates-pass-awaiting-independent-decision`, a development pass, product
authorization, or study admission.
