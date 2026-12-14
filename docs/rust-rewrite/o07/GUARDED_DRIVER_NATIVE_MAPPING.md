# Guarded driver native mapping

This is a prospective O07 mapping for the guarded-driver slice. It supplements
the frozen exact [O03 inventory](../inventory/o03-active-tooling.json), whose
`baseline_sha` is `cfd7a0af61a22cfd040a7fcd41ad950f82005959`; it does not rewrite
that snapshot or establish that any Python entrypoint can retire.

| Legacy entrypoint | Native replacement | Evidence boundary |
| --- | --- | --- |
| `python scripts/coverage_guarded_driver.py --status` | `ssx-coverage-replay guarded-driver --status` | Preserves the legacy status fields and values for this driver and reports the missing source-qualified O08 verifier. It dispatches no providers. |
| Operator facts needed by `scripts.coverage_guarded_driver.prepare_no_call_selector_stage(...)` | `ssx-coverage-replay guarded-driver inspect --config PATH --config-sha256 SHA256 --checkout PATH` | Runs registered input inspection, source checkout verification, private-root metadata inspection, and the development receipt binding check for confirmation stages. It derives selector order and navigation skips from the verified registration and acquisition/capture budgets from the reconstructed and registered plans. The output is explicitly untrusted facts, not a preflight receipt or authority. |
| `scripts.coverage_guarded_driver.prepare_no_call_selector_stage(...)` | Test-only binary-local `coverage_guarded_driver::prepare_no_call_selector_stage`, passing `UntrustedStageFacts` and an `AdmissionVerifier` implementation inside the `ssx-coverage-replay` test harness. | The test-only seam requires a typed verifier and binds its result to the complete canonical facts digest, scope, receipt digest, stage UUID, registration digest, and pins before writing. It writes the Python-compatible lease then terminal artifact bytes, dispatches no providers, and records execution unauthorized. It is not compiled into the production binary or importable from `ssx-infra`; no production caller or CLI path accepts an admission receipt or invokes this seam. Binary-local tests exercise the serialized facts and verifier-binding contract until the O08 dependency is integrated. |

`UntrustedStageFacts::from_untrusted_inspection` checks the shape and bounds of
the inspection output; it does not grant trust. The production facts producer
is inside the coverage replay binary and composes the existing native
`operator_inputs` and `operator_checkout` verifiers with the confirmation
receipt digest, schema, and config-binding check. The output labels the receipt
as digest/schema/config-bound only and explicitly says the issuer was not
authenticated. The full Python `coverage_study_core.preflight_stage` contract
is not implemented by this inspection flow.

An O08 implementation must validate the admission issuer and independently
bind all canonical facts, receipt bytes, stage scope, and required source
materials. Its return value must include the digest of the exact canonical
facts bytes. The O08 issuer/verifier is not integrated, so there is no
production verifier implementation. A test-only verifier exercises this
contract with synthetic receipt bytes; those fixtures are not authority or
study evidence.

The durable artifacts preserve the legacy Python schemas and canonical bytes.
The expected lease and terminal digests were generated independently from the
expected artifact values using the legacy Python JSON byte profile:
`json.dumps(sort_keys=True, separators=(",", ":"), ensure_ascii=False)`. The
test compares the Rust-produced artifact bytes to those digests.
This checks canonical serialization parity only; it does not execute the
Python driver or establish runtime behavior. The tests also cover mismatched
facts refusal, a terminal create failure that preserves the exclusive lease,
and fail-closed behavior on platforms that cannot guarantee private directory
semantics. A rejected API call creates no files; a failed terminal create
keeps the first lease so a retry cannot replace it.

Remaining #940 parity gaps include the complete Python static preflight,
source-reference closure verification, qualified acquisition and capture
admissions, frozen first-40/41-to-80 scope decisions, registered candidate
native pre-Jev fallback binding, and answer/scientific-assessor orchestration.
This is component progress only, not acceptance of #940 or permission to
retire the Python driver.
