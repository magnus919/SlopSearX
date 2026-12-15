# Native answer handoff inspection

The Python operator runner's `OperatorRunner._answer_authority` creates the
`answer-execution` request through `OperatorReceiptHandoff.request_async` and
waits for the external `coverage_external_issuer.py` process to write
`responses/permit.receipt` plus the independent `pins/permit.sha256` sidecar.
The native command is:

```text
ssx-coverage-replay inspect-answer-stage-handoff --config PATH --config-sha256 SHA256 --checkout PATH --answer-pair-input PATH --answer-pair-input-sha256 SHA256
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

## Independent material input

The inspector requires a separately supplied, absolute private file containing the
canonical JSON array of eight sealed-context answer-pair inputs and an
independently obtained SHA-256 pin. The file must have mode 0600 in an owned
0700 directory outside the handoff tree. The inspector runs the native
`answer_pairs::prepare_material` producer and compares its complete canonical
artifact bytes with the handoff, including catalogs and delivered IDs. It also
recompiles and checks the approved request manifest.

To reproduce the producer input, use the registered-source reconstruction in
`PhaseArtifactReceiptIssuer._rebuild_frozen_answer_tasks`. It verifies the
registration, capture inventory, selector receipts and archived responses,
then reconstructs orders and calls
`coverage_stage_orchestration._prepare_answer_tasks`. At that function's
`compile_pairs` boundary, the requests argument is the required array. In a
separately trusted reconstruction environment, wrap the compiler callback to
save `coverage_consumer_inputs._canonical(list(requests))` to the private input
file and delegate to the existing compiler. Preserve the verified stage UUID
and source revision with the independently recorded input digest. The callback
must run during reconstruction from registered sources, never from the
handoff's answer-task-material or a copy of its self-reported hashes.

The native producer can also be exercised directly with
`ssx-coverage-replay prepare-answer-material INPUT SHA256 STAGE_UUID`.
Its stdout contains the canonical material followed by one newline. The pin
must come from the trusted reconstruction channel. The inspector does not
authenticate that channel or independently reproduce the Python source
verification and selector replay. An operator who supplies an attacker-chosen
input and pin grants that input trust. The issuer receipt does not itself bind
the new independent input pin.

To roll back native answer inspection and coordination, remove the
`answer_stage`, `answer_authority`, and `answer_coordinator` module registrations
in `main.rs`. Remove the Linux dispatch arms for `inspect-answer-stage-handoff`
and `execute-registered-answer-stage`, their `ANSWER_STAGE_USAGE` and
`ANSWER_EXECUTION_USAGE` constants, and their `--help` entries. Remove both
commands' O07 command and test registrations and this document. Keep the
existing `dispatch-registered-answer` and `replay-registered-answer` commands.

The terminal inventory uses the shared answer-stage result schema and the
`coverage-native-answer-execution-controls/1` control schema. The producer
field hashes a canonical map of the replay binary's full source directory,
including `main.rs` and its local data, plus the explicitly listed external
source files and embedded production materials in
`answer_coordinator::source_sha256`. This conservative scope includes modules
unrelated to answer execution. The independent Python probe inventories the
flat source directory and checks its contents against the Rust declaration.
The controls field hashes the bytes of `answer_wire.rs`. The separately pinned
native transport digest identifies the running executable, including its
compiled dependencies. The source map does not enumerate all workspace or
third-party dependency sources. Operation timeout values and dispatch counts come from the native
wire invocation. The coordinator writes a correction if the stage deadline
passes while the final inventory is being made durable.

Resource evidence consumers must supply `NativeAnswerPins` with independently
verified producer, controls and executable digests through
`native_answer_pins`. The existing Python producer path retains its Python
control schema, including when it uses native wire transport. Supplying both
pin forms is rejected. The consumer also requires independently bound request
evidence and verified native response replays, as for the Python producer
path. A receipt alone cannot establish any of these pins.
The offline coordinator test can exercise the Python resource verifier by
setting `SLOPSEARX_TEST_PYTHON_ANSWER_CONSUMER` to the absolute path of a
Python interpreter with the repository dependencies installed. The test runs
the production coordinator against a loopback fixture, replays the archived
responses, and verifies the resulting inventory with independently calculated
source and executable hashes. It also checks missing controls, an invalid
result schema, and source or executable pin substitution. The test uses the
test executable as its producer identity. Production pins must identify the
separately qualified production executable.

Native usage counts are converted from the replay protocol's decimal strings
to JSON integers in the shared result inventory. Counts outside the native
inventory's unsigned 64-bit range terminate the stage with incomplete evidence.

The execution command requires the independently pinned `--answer-pair-input` and `--answer-pair-input-sha256` arguments used by inspection. It consumes the same verified compiled schedule and rebuilds task material from that independent input before execution.
