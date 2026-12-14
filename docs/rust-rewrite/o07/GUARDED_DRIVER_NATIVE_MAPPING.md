# Guarded driver native mapping

This is a prospective O07 mapping for the guarded-driver slice. It supplements
the frozen exact O03 inventory at `c9da5356`; it does not rewrite that
snapshot or establish that any Python entrypoint can retire.

| Legacy entrypoint | Native replacement | Evidence boundary |
| --- | --- | --- |
| `python scripts/coverage_guarded_driver.py --status` | `ssx-coverage-replay guarded-driver --status` | Preserves the legacy status fields and values for this driver, and adds an explicit missing O08 source-qualified verifier dependency. It dispatches no providers. |
| `scripts.coverage_guarded_driver.prepare_no_call_selector_stage(...)` | Import `ssx_infra::coverage_guarded_driver::prepare_no_call_selector_stage`, passing a `PreparedStage` from a native preflight and a typed `AdmissionVerifier` implementation. | The API checks receipt digest and verifier bindings, then writes the private exclusive lease and terminal inventory in legacy order. It performs no provider dispatch and always records execution unauthorized. No CLI accepts an admission receipt or caller-supplied admission boolean. |

`PreparedStage::from_native_preflight` checks the summary's identities, pins,
operation inventory, and call bounds. It does not read registration files or
replace the full `scripts.coverage_study_core.preflight_stage` contract. The
current `verify-operator-inputs` command is also intentionally limited and
does not verify the external admission authority. A caller must run a suitable
native preflight before constructing the summary and inject a source-qualified
O08 verifier. The verifier interface is a trust boundary; a receipt digest
alone is not proof of authority.

The O08 authority issuer/verifier is not integrated. The API has no production
verifier implementation today, so status continues to report the driver as
no-call and the O08 dependency as missing. Tests use a test-only verifier and
synthetic receipt bytes solely to exercise binding checks and durable file
semantics. That fixture is not an authority receipt or study evidence.

Remaining #940 parity gaps include the complete Python static preflight,
source-reference closure verification, qualified acquisition and capture
admissions, frozen first-40/41-to-80 scope decisions, registered candidate
native pre-Jev fallback binding, and answer/scientific-assessor orchestration.
This mapping is component progress only, not acceptance of #940 or permission
to retire the Python driver.
