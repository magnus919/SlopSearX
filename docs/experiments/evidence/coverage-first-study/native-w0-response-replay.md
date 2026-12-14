# Native W0 archived-response replay limits

The Rust `ssx-coverage-replay` W0 commands compile a request from a pinned,
verified frozen selector input and replay a separately archived response. They
make no provider request and award no quality credit. The archive reader checks
the receipt and response bytes; replay checks the compiled request bytes and
both archive digests before passing the response to the existing native frozen
W0 parser.

The existing `slopsearx-coverage-w0-request/1` JSON receipt and
`slopsearx-coverage-w0-response-replay/1` output retain their existing fields.
The complete source-pool identities are carried only in a private prepared
request value. They are derived from the same verified selector input and are
used to map the first 40 candidates back to their source identities. The
serialized replay receipt retains the existing prefix-only `ordered_source_ids`
shape. The registered stage composes that prefix with the untouched tail once,
and checks the full result against the internally derived W0 order.

The historical [`w0-rerank-v1.py.txt`](w0-rerank-v1.py.txt) bytes are included
only by a binary test fixture, which checks the registered SHA-256 from the
request receipt. At runtime the request carries that digest as a provenance
label; the Rust command does not load or hash the Python source bytes. The
production binary does not contain or execute that Python file. Its response
behavior is the Rust implementation in
`ssx_infra::rerank::replay_frozen_w0_response`. The source pin test proves the
fixture artifact identity; it does not establish runtime Python equivalence.
The separate [source-parity record](control-source-parity.json) documents the
reviewed source observations and their limits.

For an invalid or unusable archived response, replay preserves the identity
order of the supplied W0 variant. The registered protocol defines a W0
rotation as rotating only the first 40 candidates, retaining the tail, and
using that variant's original production fallback. Therefore a rotated
fallback maps to the rotated first 40 source IDs followed by the original
tail. This describes the registered variant input. It does not claim that a
canonical, unrotated live `SearchService` invocation would produce a rotated
fallback.

The historical Python [`coverage_jev_execution.py`](../../../../scripts/coverage_jev_execution.py)
consumer has a fallback limitation: when replay status is `fallback`, it
synthesizes `c0..` identifiers from the length of `ordered_source_ids` instead
of consuming those source identities. That callback therefore cannot validate
rotated fallback identity. The native registered-stage path checks the
source-identity prefix and full tail; this does not repair or establish parity
for the Python callback. No Python code is changed here.

`replay-selector-stage` checks the registered stage schedule and operation
identity. The standalone `compile-w0-request` and `replay-w0-response`
commands verify one operation against the pinned snapshot and enforce the
operation's registered variant rules, but they do not admit or execute a full
stage. Neither path establishes live transport behavior, the complete Python
service/parser path, timing, source/runtime qualification, or study quality.
