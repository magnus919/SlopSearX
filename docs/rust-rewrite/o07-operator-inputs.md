# O07 operator input verification

The legacy callable is `scripts.coverage_operator_runner.OperatorStageRunner.preflight_from_file(path, expected_sha256)`. The current function loads the fixed operator config and then performs a broad static stage preflight. It verifies source revision and source closure, protocol and candidate identity, registered cohort and stage bindings, generated acquisition-plan and capture-plan pins, environment/lock evidence, registration inventory, confirmation development receipt, and private-root safety. Its success output is deliberately `static-preflight-passed`; it starts no stage clock, creates no configured roots, and issues no authority.

The native command added for the first migration slice is:

```text
ssx-coverage-replay verify-operator-inputs --config PATH --config-sha256 SHA256
```

It reads the private canonical config with the external SHA-256 pin, validates its required and optional key inventories and path forms, and reads each configured public artifact as a bounded regular file. It validates the capture protocol's native schema/bounds and cohort binding, the candidate identity's canonical shape, the stage's 8 research + 5 navigation task order, the registration's ordered selector operation inventory, the reconstructed compact acquisition plan pin, and the capture plan's stage/task/health/call-limit contract. It supports both `live-acquisition/1` profiles, the exact registered frozen-v4 plan, and the registered protocol-v3 saved development plan. The diagnostic separates `measured_artifact_sha256` from named `verified_pin_bindings`, and explicitly lists `measured_unbound_artifacts` (the candidate identity is shape-validated but has no static identity pin in the initial registration). Its status remains `operator-inputs-inspected`; it does not claim full preflight or authority.

The registration, protocol, and source-closure documents are checked recursively for duplicate JSON object keys before their fields or pins are interpreted. For the live profile, the protocol's stage-specific input-mode map must be absent or JSON `null`, and a present global mode must be a string equal to `live-acquisition/1`. The exact registered frozen-v4 profile is also supported: the protocol schema must be `coverage-first-study-protocol/4`, the global mode must be `frozen-pool/1`, and both development and confirmation stage maps must select `frozen-pool/1`. Registered saved development uses `coverage-first-study-protocol/3`, global and confirmation mode `frozen-pool/1`, development mode `saved-corpus/1` and development-only source reuse. Its development config requires `saved_origin` and refuses native capture and frozen publication. Other non-null maps, incomplete or malformed maps, and unsupported profiles fail closed. `native_frozen_collection` requires `frozen-pool/1` and conflicts with `native_frozen_publication`. On non-Unix platforms the command refuses private-config inspection with `operator-config-private-file-validation-unavailable`: it does not emit a successful diagnostic where it cannot verify both restrictive permissions and file ownership. The positive registered-bundle checks therefore run only on Unix; a non-Unix test asserts the fail-closed result.

Historical saved-origin inspection is a separate, read-only command:

```text
ssx-coverage-replay inspect-saved-origin COLLECTION CAPTURE
```

It is pinned to the protocol in `saved-development-method-materials/protocol.json` and checks only the exact origin stage, source revision, and package digest listed there. It runs the existing no-follow, private-file package-tree digest verifier and reports `historical-origin-package-integrity-only`, `target_stage_eligible: false`, no authority/import/quality credit, and zero current search/capture calls. For this registered bounded path, it records each entry's identity and checked metadata, including parent directories, then compares the complete entry inventory in a final no-follow rewalk before returning. The report describes the observed package across those reads; there are no locks or atomic snapshot, and entries can change after their last observation. The public protocol does not pin the origin acquisition-plan or historical runner sidecars, so this command explicitly reports those as unverified; it does not accept caller-supplied replacement pins. For the target stage, `verify-operator-inputs` checks the saved development config and registered plan. `run-registered-stage` separately verifies the pinned origin archives, receipt lineage and independent authority before composing the saved development run. The older schema-fixed registration is retired; the later atomic-handoff target was invoked and ended at selector-map admission, and that target identity is retired. The still-later float-compatible registration is marked prospective, unadmitted, and uninvoked; it is not qualification or authorization. This change grants none of these target registrations fresh-stage eligibility. The exact private origin package is not in the checked-in evidence bundle, so real CLI attempts currently refuse missing or substituted package trees. A unit test injects a visibly synthetic registration only into the shared inspection function to exercise success semantics; it is not an authentic historical package or a CLI option.

The origin-only walk stops at 8,192 total directory entries across both roots (files and directories, including empty directories), 1,024 directories, depth 32, 64,000,000 bytes per file, or 512 MiB aggregate. Its per-file limit is stricter than the offline-stage 64 MiB per-file limit; its aggregate-byte limit matches the offline-stage 512 MiB limit. Entry, directory, and depth bounds limit traversal overhead and recursion. These are defensive limits, not dimensions registered by the protocol. `verify-saved-package` continues using its preexisting traversal behavior.

An optional `--checkout PATH` asks the native verifier to bind registered source inputs to the source revision recorded in the config and to inspect configured private-root metadata. Treat `PATH` as a trusted, operator-managed checkout: Git status necessarily walks the checkout working tree to determine whether it is clean, even though source material is read and hashed only for the three registered files (`scripts/intent_ranking_coverage.py`, `slopsearx/rerank.py`, and `uv.lock`; frozen and saved development allow the exact retained rerank source). Before any repository-aware Git command, the verifier reads only bounded local/common and per-worktree config metadata with a scrubbed environment and Git's `--no-includes` parser; a local `include` or `includeIf` directive is refused without opening its target. Linked worktrees are supported. Sparse or incomplete checkouts and index entries marked `assume-unchanged` or `skip-worktree` are refused because Git status can otherwise hide working-tree changes. Private-root inspection reads metadata only, not root contents. This mode does not establish that arbitrary checkout contents are trustworthy.

The executable integration suite and saved-package replay-binary unit tests require `SLOPSEARX_TEST_TEMP_ROOT` to be set to a non-empty, existing, task-owned directory; they fail closed when it is missing or invalid and never fall back to the system temporary directory. They create and remove unique child directories there. Local O07 runs should point it at the task's registered temporary directory under the persistent Rust build root, with `TMPDIR`, `TMP`, and `TEMP` set there as prescribed by [`RUST_BUILD_FOOTPRINT.md`](../RUST_BUILD_FOOTPRINT.md). The Rust workflow's xtask test step provides an explicit runner-owned value.

This is not a replacement for `preflight_from_file` and its output is not a trusted preflight receipt. The command reconstructs and checks the live acquisition plan and fixed task/selector inventories, but it does not validate every protocol/cohort/registration semantic constraint or produce a source-bound plan receipt. Without `--checkout`, it does not compare the source revision with a live checkout or inspect configured private-root metadata; even with checkout mode, it does not validate source-closure semantics, validate the active Python environment or lock state, consume or validate admission and permit receipts, read credentials, create configured private roots, start a clock, or run a stage. Keep the Python callable in place for those checks. Do not use the native diagnostic as evidence of admission, stage qualification, or execution permission.

The executable contract test preserves the checked-in `registered-2026-10-11-startup-amended` bundle as a negative control. Its checked-in runtime identity is pretty-printed although the legacy `scripts.coverage_source_capture._validate_candidate_identity` requires canonical bytes; after canonicalizing only the temporary copy, its registration's `acquisition_plan` digest still binds the checked-in pretty plan file, whereas legacy `scripts.coverage_operator_runner._build_acquisition_plan` emits compact canonical bytes. The command refuses both mismatches. A positive executable case uses the same registered cohort, protocol, source closure and stage shells with a synthetic registration built entirely in a private test scratch directory; the candidate identity is canonicalized there and the acquisition pin is independently fixed to the legacy compact-plan golden digest `ba891f165859d7262ae3e691c8fe9512755ee06039524b5dc159c5dbd218fb51`. This preserves historical evidence and exercises the path against real task rows. Tests also verify task/operation order, capture call bounds, config and artifact pins, recursive duplicate-key, wrong-schema and tampered-plan refusals. No test mutates checked-in fixtures, creates configured stage/lease roots, dispatches providers, starts a clock, or creates authority.

The separate [`offline registered frozen-stage replay`](o07/OFFLINE_FROZEN_STAGE_REPLAY.md) composes the verified frozen registration through offline acquisition, selector, capture, and answer replay. That coordinator is still replay evidence only: it does not invoke the Python backend, calculate terminal gates, or issue an authority receipt.

The guarded-driver replacement is mapped prospectively in
[`GUARDED_DRIVER_NATIVE_MAPPING.md`](o07/GUARDED_DRIVER_NATIVE_MAPPING.md).
Its read-only `guarded-driver inspect` command composes registered config,
checkout, stage-plan, and confirmation receipt-binding checks, then emits
explicitly untrusted stage facts. It refuses saved development before opening
the checkout because the facts schema expects a current capture health call.
This is not a trusted receipt and does not
replace the full Python `coverage_study_core.preflight_stage` contract or
authenticate a receipt issuer. A test-only binary-local no-call seam exercises
the typed O08 verifier contract and Python-compatible dry lease and terminal
inventory. It is not compiled into the production binary, is not a public
`ssx-infra` library API, and has no trusted CLI receipt path. O08 issuance and
verification remain separate dependencies, so the Python driver remains in
place.

## Independently derive the registered selector map

```text
ssx-coverage-replay derive-registered-selector \
  --config PATH --config-sha256 SHA256 --checkout PATH \
  --retained-input PATH --retained-input-sha256 SHA256
```

Run on Linux after collection and late registration. Supply the configuration
and its pin from the registered workflow, a clean checkout at the registered
revision, and a private retained-input document with its independently held
digest. Obtain the terminal and late receipt pins through the workflow's
independent custody. An operator's proposed selector map is never an input.

The retained-input schema is `slopsearx-coverage-retained-selector-input/1`.
The top-level fields are `schema`, `stage_uuid`, `source_revision`,
`active_registration_sha256`, and `origin`. Choose the origin that matches the
registered pool mode.

| `origin.pool_input_mode` | Additional origin fields | Retained source |
| --- | --- | --- |
| `frozen-pool/1` | `collection_admission_sha256`, `collection_evidence_sha256` | Complete native collection at `stage_inventory/<stage>/collection` |
| `live-acquisition/1` | `acquisition_execution_sha256` | Sealed native live profile 1 or 2 operation archive and HTTP ledger at `stage_inventory/<stage>/acquisition` |
| `saved-corpus/1` | `import_permit` (absolute private file), `import_permit_sha256`, `import_receipt_sha256` | Original registered package and retained `capture_receipts/<stage>/import-receipt.json` |

The command rebuilds the task and source-capture manifests and checks the exact
`operator_handoff/<stage>/late-registration/responses/registration-1.receipt`
against the independently held active pin and the initial registration. It
fails before emitting map data for corrupt or incomplete archives, changed
registration fields, or a mode mismatch.

The JSON report carries `operation_input_map` with the acquisition manifest,
snapshot index and task-manifest digests plus the ordered operation IDs, parser
modes, input digests and request-body digests. These are the same deterministic
values that `run-registered-stage` sends to independent selector admission.
The derivation only reads custody and emits the report. The saved import permit
is a retained lineage input. O08 still owns admission, signer trust, permits and the independent
execution and quality decision.

Rollback is local to this operator-input and coordinator work: remove the associated CLI dispatch/help entries, `operator_inputs.rs`, `offline_stage.rs`, `registered_stage.rs` and `registered_selector.rs`, their executable-level tests and O07 gate entries, and these mapping notes. The associated command entries include `verify-operator-inputs`, `replay-registered-frozen-stage`, `run-registered-stage` and `derive-registered-selector`. Keep the operator-input module if the coordinator is retained, since it verifies the config and development receipt consumed by the coordinator. No historical manifests, registrations, source materials, Python callables, or authority records are changed.
