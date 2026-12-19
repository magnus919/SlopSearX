# Native answer handoff inspection and execution

The Linux commands share one handoff verifier and take the same arguments.
The inspector reads evidence and reports the verification result. The executor
consumes a verified, independently issued permit and writes the answer execution
evidence under the registered private roots.

```text
ssx-coverage-replay inspect-answer-stage-handoff --config PATH --config-sha256 SHA256 --checkout PATH --answer-pair-input PATH --answer-pair-input-sha256 SHA256
```

Both commands read the registered configuration and checkout, verify the
canonical request and artifact manifest digests, match private artifacts
against the registered inputs, and validate the active stage clock and the
independent issuer receipt pin. The permit binds the stage, protocol, cohorts,
operation manifest, endpoint, destination, mode, ordered operation IDs and
evidence limits. Both commands recompile every wire request from the frozen
prompt and pinned material and match its byte length and SHA-256 digest.

The inspector emits a read-only report and leaves the lease, response archive
and result directories untouched. The executor consumes one-shot claims and
records terminal outcomes within the verified stage clock. Independent issuer
identity and provider qualification are outside the evidence of the inspector
and the fixture.

Linux integration tests drive both CLI paths from synthetic registered
checkouts with independently pinned issuer-shaped receipts. The native fixture
clears the caller environment, removes Python from the command path, and
checks both inspection and an 18-operation execution against loopback. It
also checks handoff, runtime, pair and receipt pin refusals before network or
lease activity. The legacy fixture keeps its original environment schema.
Parser tests cover duplicate and extra fields, digest and scope drift, exact
operation order, and task and arm bindings.

## Native frozen request

Invoke either command with both `--native-request-sha256 SHA256` and
`--native-executable-sha256 SHA256` for a registered native stage. The Linux
operator also supplies these pins for both nonfrozen acquisition profiles
and registered saved development.
Obtain the first digest from an independently verified copy of the exact
canonical request bytes and the second from the qualified executable record.
The verifier compares the executable pin with the running binary. Supply both
pins through trusted custody outside the handoff tree. A digest calculated
from the handoff file at invocation does not establish independent custody.

The native request lives at
`operator_handoff/<stage_uuid>/answer-execution/requests/permit.json` and
uses the `coverage-native-answer-phase-handoff/1` schema. Its canonical
envelope keeps the stage UUID, `answer-execution` scope, `permit` request ID,
binding digest and phase artifact manifest of the original format. The
bindings keep the source closure, stage, revision, protocol, cohorts, operation
manifest, endpoint, resolved destination, security mode and ordered operation
IDs. Confirmation still requires the original development receipt bindings.
When the active registration differs from the initial registration, also pass
`--active-registration-sha256 SHA256` from independent issuer custody. The
inspector and executor compare the bound handoff artifact with the canonical
issuer response at
`operator_handoff/<stage_uuid>/late-registration/responses/registration-1.receipt`.
Only the task-input and source-capture manifest pins can change, and both must
match the phase artifacts. The source-capture manifest must also match the
retained capture stage. Native nonfrozen and saved-development handoffs
require the independent late-registration pin and an origin-matched capture
inventory. A saved inventory binds the pinned historical package and the
current import receipt with zero current search and capture calls. Native
frozen requests that use the initial registration and historical Python
requests omit this flag.

The native bindings include the independently supplied
`answer_pair_input_sha256` and a `native_runtime` object with exactly four
fields.

- `schema` is `coverage-native-answer-runtime/1`.
- `executable_sha256` matches the independently qualified running executable.
- `source_revision` matches the verified checkout.
- `source_closure_sha256` matches the registered closure bytes.

The original `coverage-operator-phase-handoff/1` request continues to use
`active_python_environment` and its digest with neither native flag. Mixed
binding sets, a single native flag and a mismatched request schema are refused.
The native inspector report includes `native_request_sha256`, the digest of the
complete envelope.

Both request forms require the independent issuer's `responses/permit.receipt`
and `pins/permit.sha256` files. The `coverage-operator-authority-receipt/1`
permit binds the approved operation manifest, endpoint and stage identities.
The independent native request and input pins bind the additional bytes. The
permit itself carries no claim about the native runtime, complete request or
pair-input pin. #941 owns native issuance and qualification. The existing
Python issuer accepts the historical request form. Offline tests use
issuer-shaped synthetic receipts and a loopback answer endpoint.

## Independent material input

The inspector requires a separately supplied, absolute private file containing the
canonical JSON array of eight sealed-context answer-pair inputs and an
independently obtained SHA-256 pin. The file must have mode 0600 in an owned
0700 directory outside the handoff tree. The inspector runs the native
`answer_pairs::prepare_material` producer and compares its complete canonical
artifact bytes with the handoff, including catalogs and delivered IDs. It also
recompiles and checks the approved request manifest.

For the native route, run the
[retained pair producer](rust-rewrite/o07/O07_COMMAND_EVIDENCE_LEDGER.md#retained-frozen-pair-preparation)
under independent custody. Supply the resulting `answer-pairs-input.json` and
its independently held digest to both answer commands. The producer verifies
the late registration, retained collection, protected capture and selector
archive evidence before deriving critical checks and both full-pool orders.
Its `answer-source-reference.json` and `answer-task-material.json` use the
existing handoff artifact encoding. The answer request and permit remain
independent inputs.

The lower-level `prepare-frozen-answer-pair-input PIPELINE SHA256 INPUT SHA256`
and `run-registered-stage` fixture commands remain available for offline evidence.
The lower-level command takes caller-supplied checks and orders and emits
the exact array to stdout. Preserve its bytes without appending a newline.

For the legacy route, use the registered-source reconstruction in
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

To roll back retained pair preparation, remove the
`prepare-registered-frozen-pairs` command registration, help entry and O07
links. To roll back late-registration verification for native answers, remove
`--active-registration-sha256`, its binding branch and tests, and restore the
prior active-registration restrictions. Keep the legacy request verifier.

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
