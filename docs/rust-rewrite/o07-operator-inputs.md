# O07 operator input verification

The legacy callable is `scripts.coverage_operator_runner.OperatorStageRunner.preflight_from_file(path, expected_sha256)`. The current function loads the fixed operator config and then performs a broad static stage preflight. It verifies source revision and source closure, protocol and candidate identity, registered cohort and stage bindings, generated acquisition-plan and capture-plan pins, environment/lock evidence, registration inventory, confirmation development receipt, and private-root safety. Its success output is deliberately `static-preflight-passed`; it starts no stage clock, creates no configured roots, and issues no authority.

The native command added for the first migration slice is:

```text
ssx-coverage-replay verify-operator-inputs --config PATH --config-sha256 SHA256
```

It reads the private canonical config with the external SHA-256 pin, validates its required and optional key inventories and path forms, and reads each configured public artifact as a bounded regular file. It checks available direct bindings: the registration's stage identity and static file pins, the protocol's cohort digest, and the source closure's source revision and material pins. The diagnostic separates `measured_artifact_sha256` from named `verified_pin_bindings`, and explicitly lists `measured_unbound_artifacts` (currently the candidate identity). Its status is `operator-inputs-inspected`; it does not claim every measured file is bound or validated.

The registration, protocol, and source-closure documents are checked recursively for duplicate JSON object keys before their fields or pins are interpreted. On non-Unix platforms the command refuses private-config inspection with `operator-config-private-file-validation-unavailable`: it does not emit a successful diagnostic where it cannot verify both restrictive permissions and file ownership. The positive registered-bundle checks therefore run only on Unix; a non-Unix test asserts the fail-closed result.

This is not a replacement for `preflight_from_file` and its output is not a trusted preflight receipt. It does not compare the source revision with a live checkout, validate source-closure semantics, validate the full protocol/cohort/registration schemas and semantic constraints, regenerate acquisition plans, validate active Python environment or lock state, consume or validate admission and permit receipts, read credentials, inspect or create configured private roots, start a clock, or run a stage. Keep the Python callable in place for those checks. Do not use the native diagnostic as evidence of admission, stage qualification, or execution permission.

The executable contract test uses the checked-in `registered-2026-10-11-startup-amended` development registration, protocol, cohort, source closure, and stage shells. It obtains the coverage source and lock bytes from the registration's exact Git source revision `e3f2305ca8b52c50070bf23e8b2eec3e2e0eed37`; the reranker bytes match the registered source pin. Test copies are private and temporary so negative controls cannot modify tracked evidence. It asserts the artifact measurements and named registration/protocol/closure bindings, and exercises config pin, registration pin, recursive duplicate-key, cohort pin, canonical-input, missing-file, permissions, and symlink refusals without creating configured stage or lease roots.

Rollback is local to this slice: remove the `verify-operator-inputs` dispatch/help entry, `operator_inputs.rs`, its executable-level test and O07 gate entries, and this mapping note. No historical manifests, registrations, source materials, Python callables, or authority records are changed.
