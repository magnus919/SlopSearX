# Native answer handoff inspection

The Python operator runner's `OperatorRunner._answer_authority` creates the
`answer-execution` request through `OperatorReceiptHandoff.request_async` and
waits for the external `coverage_external_issuer.py` process to write
`responses/permit.receipt` plus the independent `pins/permit.sha256` sidecar.
The native command is:

```text
ssx-coverage-replay inspect-answer-stage-handoff --config PATH --config-sha256 SHA256 --checkout PATH
```

It reads the registered configuration and checkout, verifies the #1407 request
envelope and canonical request/manifest digests, checks every private artifact
against the manifest and registered input bytes, validates the stage clock and
the independent issuer receipt pin, and verifies that the permit binds the
registered stage, protocol, cohorts, operation manifest, endpoint, destination,
mode, operation IDs, and evidence limits. The command returns a
`VerifiedAnswerHandoff` report whose `dispatch` field states that this command
did not dispatch.

The Linux integration fixture invokes the actual CLI against a temporary
registered source checkout and private handoff tree. It supplies all registered
static inputs, a stage clock, the complete 8-task/18-operation task and request
manifests, a canonical #1407 request and artifact manifest, and an independently
pinned issuer-shaped receipt. It checks the inspector report and then changes
the receipt pin and checks that the real command refuses it. All values are
synthetic and the test never contacts the issuer or provider. Parser and
receipt unit tests add duplicate-key, extra-field, digest, scope, ordering,
task, arm, and binding refusal controls. This exercises the production file
loader and verifier composition, but does not prove interoperability with a
running Python issuer or a real stage's active environment.

This command does not invoke the provider, consume a stage or operation lease,
archive responses, replay model output, calculate a gate, or issue authority.
The receipt digest is trusted only because it is independently recorded in
the private handoff pin sidecar. The command does not cryptographically
authenticate who produced that receipt and does not replace Python's full
operator preflight or external issuer checks. Live answer execution remains
outside this native command.

The inspector recompiles each wire request from the frozen prompt and pinned task material, then verifies the ordered operation IDs, byte lengths and SHA-256 hashes against the approved manifest.

To revert this slice, remove `answer_stage` and `answer_authority` module
registration, the Linux dispatch arm and help entry in `main.rs`, their O07
test registrations, and this document. Existing answer dispatch and replay
commands remain independent of this inspector.
