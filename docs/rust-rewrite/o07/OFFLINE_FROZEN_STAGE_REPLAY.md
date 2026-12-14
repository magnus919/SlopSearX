# Offline registered frozen-stage replay

The native coordinator composes registered frozen-pool inputs through the
offline acquisition, selector, source-capture, and answer replay components.
It provides a reproducible way to inspect how those pinned artifacts compose
for a registered development stage. It does not run live providers, import or
invoke the Python backend, calculate the frozen terminal gates, or grant
execution, quality, product, or study authority. The related static operator
input check is documented in [`../o07-operator-inputs.md`](../o07-operator-inputs.md).

## Invocation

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

For #940's frozen terminal path, the missing native gate calculation remains a
separate handoff. Python's
`scripts.coverage_gate_calculation.calculate_coverage_gate_report` consumes
typed closed inputs; its receipt does not validate the underlying receipts.
Native input-manifest creation, typed gate calculation, finalization and
closeout verification, and independent development-pass issuance are not
provided here. A complete replay therefore stops at
`offline-replay-complete-awaiting-native-gate-calculation`. It does not mean
`gates-pass-awaiting-independent-decision`, a development pass, product
authorization, or study admission.
