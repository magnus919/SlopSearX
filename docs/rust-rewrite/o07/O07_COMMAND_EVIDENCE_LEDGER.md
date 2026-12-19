# O07 command and evidence migration ledger

[`o07-command-evidence-ledger.json`](o07-command-evidence-ledger.json) is a prospective, machine-checked mapping for every O07-owned script in the frozen O03 inventory. Each row selects the legacy callable(s) that define its workflow boundary; every other function/API symbol listed by O03 is explicitly excluded with a reason. Exclusions bound this mapping only; they do not remove Python APIs or authorize retirement. Rows record real native CLI or importable library surfaces, linked O07 tests and their selected Cargo targets, the tested parity boundary, and remaining gaps.

The ledger does not modify O03, assert that a Python entrypoint can retire, or claim O08 authority/receipt acceptance. O08-owned receipt issuance, authority, accounting, qualification, and verification remain separate. Programmatic Python modules map only to existing native commands or importable library functions when they expose a real contract; otherwise their native surface is empty or explicitly partial. The generic O03 `ssx experiment ...` proposals are not treated as implemented commands. In particular, the guarded-driver row maps the production `guarded-driver --status` and nested `guarded-driver inspect` CLI. Its no-call verifier seam and associated write tests are compiled only under `cfg(test)` in the `ssx-coverage-replay` binary; they are not a production CLI path or an importable `ssx-infra` API. No production O08 verifier exists.

`documented_native_successor` means the native command is documented and has deterministic native fixture coverage, but no independent cross-language result-byte golden is recorded. `partial_native_subset` means only the linked native subset has coverage. `no_native_successor` means no accepted native mapping is present in this ledger. The intent-ranking row has native pinned replay tests only; they do not run the legacy Python callable or compare an independent result-byte golden. This schema rejects the `exact_replay_fixture` claim until a distinct independent-evidence contract is added. None of these statuses authorizes retirement.

The regression checks the exact 20-row `owner == O07` set and source blobs against O03, partitions every O03-listed symbol into a mapped callable or a reasoned exclusion, and rejects duplicate/unknown rows and unsupported completion claims. Revision provenance is carried by Git and the exact O07 receipt: review the receipt's `source.head` against the checkout's `HEAD` and require `source.working_tree` to be empty; the receipt also carries the source identities used by the gate. The ledger intentionally has no mutable `baseline_revision` field.

The checker validates that component files stay under `crates/ssx-infra/src`, match exact reviewed SHA-256 pins, and do not resolve through symlinks. Component entries remain source-location pointers; they are not proof of CLI dispatch or runtime reachability. Required-test links must equal the reviewed tuples in `crates/ssx-infra/tests/o07_migration_ledger/test_links.rs`: full test name, Cargo target, source path, platform and source SHA-256. The checker hashes each linked source file and rejects missing, duplicate, changed or unreviewed links. These source associations are reviewed metadata; they do not infer semantic coverage or completeness. CLI probes check spelling/help plus safe missing-argument refusal (and the read-only status command); these checks do not prove a valid invocation's full behavior or cross-language parity. The O07 gate runs each selected Cargo target separately, checks the linked test's exact full `test <name> ... ok` line against its target and active platform, and records that target's output and linked source hashes. It also retains aggregate required-test assertions. These checks do not establish Python parity or retirement acceptance.

`coverage_jev_execution.py` has no advertised selector-dispatch CLI mapping: an implementation branch exists in source, but the command is omitted from usage/help. The ledger does not treat that branch as a supported command replacement.

`coverage_legacy_control.py` now has a `partial_native_subset` mapping for the
offline `compile-w0-request`, `replay-w0-response`, and registered
`replay-selector-stage` commands. Its links cover request/source identity,
archive pinning, ranked and invalid-response fallback order, and the registered
pool tail. This mapping does not execute `replay_legacy_v1_control`, its
HTTPX response parser bridge, or its current `SearchService` method-fingerprint
gate. The production Rust binary uses the native frozen-response parser; the
historical Python bytes are checked only by a test fixture.

The separate Python `coverage_jev_execution.py` fallback consumer synthesizes
`c0..` identifiers from the count of `ordered_source_ids` instead of preserving
those source identities. Its callback therefore cannot validate a rotated
fallback identity; the native stage's source-identity check does not repair that
Python caller or establish full parity. Neither row accepts Python retirement,
live provider behavior, runtime qualification, or study-quality results.

The `preflight-study` mapping verifies independently pinned study inputs and
returns a non-admission summary. See [Native study preflight](NATIVE_STUDY_PREFLIGHT.md)
for the input contract, trust boundaries, resource limits, and differential
test instructions. It does not establish source checkout or runtime qualification.

## Registered frozen pipeline and consumer inputs

`prepare-frozen-pipeline-inputs COLLECTION MANIFEST_SHA256 ADMISSION_SHA256 EVIDENCE_SHA256`
is a read-only Unix command. Supply the collection directory and the three
independently recorded pins. It verifies the native profile-2 terminal
collection, preserves all eight research pools and five navigation targets in
registered order, and returns the canonical capture manifest and its digest,
full card and source bindings, and the registration task-input manifest.
Repeated public URL identities across tasks keep one source ID. A repeated
canonical URL within one pool is refused.

`prepare-frozen-consumer-inputs PIPELINE SHA256 INPUT SHA256` accepts that
pipeline receipt and a separately pinned JSON object. Its top-level keys are
`stage_uuid`, `capture_manifest_sha256`, `capture`, and `tasks`. The `capture`
object contains `stage_uuid`, `inventory_json`, `inventory_sha256`, and
`context_artifacts`, with the inventory and each artifact carried as their
original JSON text. Use the terminal inventory's independently recorded
digest. Its `source_manifest_sha256` must match the pipeline. Each member of
the ordered eight-task `tasks` array carries `task_id`, `critical_checks` from
the selected reference, and complete `orders` for `w0` and `candidate`. The
consumer requires the exact capture row order, provenance, owner artifact
hash, task identities, and card permutations. It emits paired answer task
material and the input, inventory, and output digests. Failed and unsupported
sources stay unavailable. Context requires the capture schedule's structural
URL eligibility. A duplicate can reuse context only from its same-stage
owner on the same eligible canonical URL. The sibling command
`prepare-frozen-answer-pair-input PIPELINE SHA256 INPUT SHA256` checks the
same inputs and writes the exact canonical pair array to stdout without a
newline. It exports the bytes behind `answer_pair_input_sha256` for the
native answer inspector and executor. All three projections perform zero
provider requests. See [Native answer handoff](../../O07_ANSWER_STAGE.md#native-frozen-request)
for independent custody requirements and the #941 issuer boundary.

The O07 fixture composes a native sealed 13-operation collection with Unicode
capture contexts, cross-task aliases, ordinary failures and two answer arms.
It rejects reordered source rows and tasks, changed artifacts and invalid
selector membership even when the outer input is resealed. For the independent
Python differential, set `SSX_FROZEN_PIPELINE_DIFFERENTIAL_DIR` to an empty
task-owned directory when running the binary test
`acquisition_live_stage::tests::collected_selector_inputs_preserve_order_and_require_intact_receipts`.
Then set `SSX_FROZEN_PIPELINE_BINARY` to the built replay binary and run
`python -m unittest discover -v -s tests -p test_coverage_study_core.py` with
the same fixture directory. It runs both CLI commands and compares capture
manifests, card bindings, catalogs, and answer-body bytes against the Python
projection and consumer logic.

Current frozen registrations use acquisition profile 2. The native
`run-registered-stage` command composes frozen acquisition, selector, capture
and answer phases and publishes digest-bound pre-gate evidence for #941. It
accepts separately typed synthetic fixtures and verified retained native
collections. See [offline registered frozen-stage replay](OFFLINE_FROZEN_STAGE_REPLAY.md#native-registered-operator).
Synthetic success and retained collection evidence cover the registered fixture
and archive contracts. Live provider qualification, terminal gate acceptance
and Python retirement remain open.

## Registered nonfrozen acquisition and late-registration inputs

```text
ssx-coverage-replay run-registered-live-acquisition --config PATH --config-sha256 SHA256 --checkout PATH --authority-directory PATH --authority-sha256 SHA256 --output-directory PATH
```

The Linux command accepts pinned `live-acquisition/1` registrations. It checks
the exact clean source checkout, registration and defined plan before requesting
the existing `source-acquisition` permit from the independent native operator
authority directory. The control binds the executable, config, revision and
same-host stage clock. The permit binds the full acquisition manifest and plan
and uses the existing one-shot `acquisition` lease slot shared with the Python
runner. The custodian can fulfill the file protocol programmatically. The
command consumes an independently pinned response and permit. #941 owns
authority issuance and acceptance.

Profile 1 keeps the ten-second request/query bound and stops after the first
incomplete operation. Nonfrozen profile 2 keeps the thirty-second request/query
bound, continues after eligible ordinary outcomes, and stops after terminal
transport, admission, or provider failures. Both preserve the registered
eight research and five navigation operations, natural pool bands, rank-one
navigation targets, request pacing and caps. The native operator uses the
300-second evidence finalization window of its independently pinned same-host
clock. This is an additional dispatch cutoff for this native entry point.

The acquisition directory holds the native admission, physical HTTP receipts
and responses, ordered operation files and the terminal
`coverage-native-registered-live-acquisition/1` receipt. The receipt identifies
each operation and distinguishes observed requests from attempts. Successful
acquisition publishes the capture manifest, task input manifest and ordered
pipeline inputs to the output directory for independent late registration.
Incomplete acquisition leaves no usable pipeline or downstream admission.
The operator retains admission after the one-use lease is created, before
rechecking the dispatch window. Post-claim errors seal a terminal receipt with
the phase, known operation state and verified artifact pins. If execution
started and no complete request ledger was sealed, exact counts stay null.
The receipt can still carry observed attempt and dispatch counts as lower
bounds. The collection and output evidence paths use exclusive writes. Historical Python archive schemas remain
immutable. The current native receipt is a separate schema.

The hosted Linux x64 proof runs the shipped executable with no Python on its
PATH, under verified IPv4 and IPv6 denial of off-loopback traffic. A synthetic
custodian binds each request to its separate permit and a synthetic HTTP peer
provides deterministic result pools. The cases cover complete execution under
both profiles, wrong rank-one navigation with the profile-specific stop or
continue behavior, terminal rate limiting, permit tampering, prior lease
consumption and a stale host clock. The existing CLI proof and O07 gate link the
tested source anchors. End-to-end nonfrozen late registration, capture,
selector, answer orchestration and #941 acceptance remain separate.

## Saved-development import

`import-registered-development-corpus` replaces the saved-input branch of
`OperatorStageRunner._import_saved_corpus`. It takes the existing pinned
operator config and independently issued `saved-corpus-import` permit
directly. It verifies the retained historical frozen collection and capture
package, including its acquisition plan and historical producer sidecar,
and uses the original native card order to produce current-stage inputs.
The source module is verified as bytes and never executed.

The import receipt and reference bind the fresh development stage to the old
package. The current-stage capture inventory records zero requests and
preserves original capture outcomes, including failed and ineligible rows.
Historical call counts remain separate. The command produces the import
receipt, reference, capture manifest, capture inventory, context artifacts
and pipeline wire document for late registration. Saved-development
selector and answer orchestration and independent authority issuance remain
separate work. See [the operator command and proof](OFFLINE_FROZEN_STAGE_REPLAY.md#native-saved-development-import).

## Retained frozen pair preparation

Run this Unix command from the independently verified native operator environment
after the registered collection, capture, reference closure and selector work
have produced their retained evidence.

```text
ssx-coverage-replay prepare-registered-frozen-pairs --config PATH --config-sha256 SHA256 --checkout PATH --retained-input PATH --retained-input-sha256 SHA256 --output-directory PATH
```

Use a registered profile-2 `frozen-pool/1` operator configuration with the native
collector configured. The independent custodian supplies the config and
retained-input digests. The retained input is a private JSON file with exactly
these fields.

| Field | Independently recorded value |
| --- | --- |
| `schema` | `slopsearx-coverage-retained-pair-input/1` |
| `stage_uuid`, `source_revision` | Registered stage identity |
| `active_registration_sha256` | Late-registration issuer response |
| `collection_admission_sha256`, `collection_evidence_sha256` | Admitted collection and terminal evidence |
| `capture_inventory_sha256`, `capture_qualification_sha256` | Completed capture inventory and protected qualification |
| `capture_producer_sha256`, `capture_transport_sha256` | Qualified capture source and transport controls module |
| `reference_grade_receipt_sha256` | Completed preassessment receipt |
| `selector_terminal_sha256` | Terminal selector inventory |

The command reads those artifacts under the configured private roots. It matches
the late receipt to the initial registration and the reconstructed task and
capture manifests. For every captured source, it reopens the archived receipt
and response under their original size limits and checks the registered request,
operation, stage and revision against the pinned inventory before reading the
context. Ordinary failures, URL eligibility and source aliases keep their
registered disposition. The command checks selector result and
observation pins in registered order and replays the archived request bindings
and raw responses. Neutral, repeat, rotation and navigation operations must be
complete. Only the base research orders enter the pairs, with the W0 prefix
followed by the untouched incumbent tail. The separate preassessment receipt
binds the packet stage. Its digest is an external prerequisite and the selector
terminal schema has no corresponding digest field.

The command writes `answer-pairs-input.json`, `answer-task-material.json`,
`answer-source-reference.json`, and `retained-pair-evidence.json` under a fresh
private output directory outside the checkout and custody roots. The final
receipt binds the output hashes. The native answer inspector and executor can
consume the independently held pair file and pin. Keep the independent
answer request and issuer permit workflow. Pair preparation creates no permit,
grade, lease, provider request or terminal gate decision.

This replaces the paired-material preparation branch of
`coverage_stage_orchestration._prepare_answer_tasks`, the associated
`coverage_consumer_inputs` projections, and the retained selector
reconstruction needed by that branch in the native profile-2 operator path.
The authority-directory form of `run-registered-stage` also composes both
registered nonfrozen profiles and saved development through selector replay,
pairing and native answer execution. Saved development verifies the origin
archives, reconciles historical request counters and reuses captured context
with zero current search or capture calls. The independent #941 authority
and existing confirmation check-count contract still apply.

The deterministic retained fixture uses the native collection and capture
artifact writers and the production selector file formats, with synthetic raw
responses and offline controls. For the cross-language byte check, set
`SSX_RETAINED_PAIRS_DIFFERENTIAL_DIR` to an empty private path during the
`collected_selector_inputs_preserve_order_and_require_intact_receipts`
binary test, then run `python -m unittest discover -s tests -p
test_coverage_study_core.py` with the same directory. The Python test
reconstructs source availability, critical checks, pair inputs, and task
material through the historical consumer from the fixture bytes.

### Remaining registered callers

| Existing Python caller | Tested native surface | Remaining work |
| --- | --- | --- |
| `coverage_operator_launcher.py` → `coverage_operator_runner.py` | `verify-operator-inputs`, Linux `run-registered-stage` for frozen profile 2, both nonfrozen live profiles, and registered saved development | The native runner is the O07 handoff. The outer `coverage_external_invocation.py` controller, issuer preflight, process-exit receipt and active cutover belong to O08 in O03. |
| `coverage_stage_orchestration.py` saved preflight, selector-map build and verification, and selector dispatch | `derive-registered-selector` reconstructs the ordered map material. Linux `run-registered-stage` consumes separately admitted maps and permits and executes the registered schedule. | Migrate the external caller and keep the prior Python pathways available until their historical variants are dispositioned. |
| `coverage_external_issuer.py` and `coverage_local_authority.py` selector-map, selector-permit and answer-handoff rebuilds | `derive-registered-selector` gives an independent consumer exact scope and hashes. `prepare-registered-frozen-pairs` and the native answer handoff inspector cover retained frozen pairing and answer input checks. | #941 must integrate an independent issuer and authenticate its custody. The legacy issuer still builds its Python-shaped map and answer handoffs. |
| `coverage_guarded_driver.py --status` and its previously injected no-call helper | `guarded-driver --status` covers the advertised command. `guarded-driver inspect` checks registered facts, and the binary-local tests check the no-call write contract. | The Python write helper has no in-repo production caller. Trusted no-call receipt verification belongs to O08. |
| Standalone selector dispatch and historical replay | `run-registered-stage` owns the active selector dispatch. `replay-selector-stage` and `replay-intent-ranking` provide pinned offline replay for the documented contracts. | The hidden dispatch branch has no independent advertised driver. Preserve the historical source and distinguish the replay cases with an independent byte oracle from native-only fixtures. |

The hosted O07 operator fixture exercises derivation for four registered origins
with an empty tools path for the derivation itself. The independent synthetic
custodian verifies the retained inputs. The hosted run compares every ordered
operation digest against a witness generated by the historical oracle from
archived exact #1465 synthetic pools. The raw derivations and their corresponding
task and selector projections are retained for independent comparison. The cases
cover candidate and W0 base, repeat and rotation, navigation, a
registered one-card navigation skip, and W0 truncation when a research pool has
more than forty cards. Refusals cover substituted origin pins, missing
archives, a retained live terminal marked inconclusive, and both an unpinned
and independently resealed wrong late registration. Production traffic,
issuer integration and final #940 acceptance remain open.

The x64 Foundation qualification also runs the full
`cargo xtask check O07 --output PATH` after the separately selected isolated
operator cases. The full gate checks all seven native test targets, keeps the
checkout read-only, and uses a fresh loopback-only network namespace with
offline Cargo and the existing job target. Foundation retains `O07.json`
with the exact checkout, toolchain and named test evidence, its SHA-256,
and the command output and exit. The full O07 gate and the separate historical
comparison must pass on the accepted revision before handing the native
execution and replay interfaces to O08. Independent production issuance,
final qualification and Python retirement require the O08 cutover, while
production provider runs require separate authorization.
