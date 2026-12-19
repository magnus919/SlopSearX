# Native profile 1 acquisition evidence

Use `ssx-coverage-evidence run-acquisition` and `verify-acquisition` with the registered O07 `run-registered-live-acquisition` profile 1. This qualification uses a non-production issuer and synthetic peers in a Linux network namespace with only loopback. The process checks the signed namespace and verifies that it holds no capabilities. The hosted fixture also verifies IPv4 and IPv6 egress denial before operator execution. The scope excludes actual providers, paid credentials and production approval.

```bash
ssx-coverage-evidence run-acquisition \
  --reservation /private/issuer/reservation.json \
  --reservation-sha256 "$reservation_sha256" \
  --issuer-key /private/trust/issuer-key.bin \
  --issuer-key-sha256 "$trusted_issuer_key_sha256" \
  --bundle /private/run/new-bundle

ssx-coverage-evidence verify-acquisition \
  --reservation /private/issuer/reservation.json \
  --reservation-sha256 "$reservation_sha256" \
  --issuer-key /private/trust/issuer-key.bin \
  --issuer-key-sha256 "$trusted_issuer_key_sha256" \
  --bundle /private/run/new-bundle \
  --observation-sha256 "$independent_observation_sha256" \
  --settlement /private/issuer/settlement.json \
  --settlement-sha256 "$settlement_sha256"
```

The trusted key is a separately pinned raw 32-byte Ed25519 public key. The reservation and settlement are private `slopsearx-o08-signed-document/1` files containing standard base64 `payload` and `signature` fields. The signature covers the decoded payload bytes. The hosted fixture constructs and signs its manifests and terminal witness independently of the operator. The measured operator receives the matching O07 permit after its request and running image have been verified. The signing key stays with the custodian.

The `slopsearx-o08-acquisition-reservation/1` payload binds the issuer, plan and run, reservation and stage identities, exact registered O07 request and permit bytes, source and executable, locked build record, configuration, same-host stage clock and deadline, synthetic namespace and CA, and the signed logical operation and wire plan. This profile uses the existing O07 cap of 53 physical requests. A different cap is refused until the corresponding transport guard can enforce it. The fixture cost cap is zero. O08 durably consumes the reservation and stage in the registered lease directory before spawn. A fresh bundle or a different reservation ID cannot restart the same consumed stage in that directory. The existing O07 lease separately guards the native invocation. O08 leaves both claims in place after an interruption and does not retry. The child launches from the verified read-only image, and O08 checks the actual running executable before releasing the permit. The same absolute deadline binds the signed authorization, the O07 stage clock and the O03 receipt. O08 validates the original pinned O07 clock with the shared native decoder and checks its same-host dispatch window before releasing the permit.

Keep the observation pin outside the operator's output. Run emits an observation after the subprocess reaches a terminal exit. Inspect its recorded exit code to distinguish a completed acquisition from a retained native failure. A launcher timeout, invalid running image or pre-permit error leaves an unsealed attempt. Verification reads retained evidence without performing another acquisition. The authenticated settlement must occur after the run finishes. The qualification decision records the actual verification time and refuses a clock that precedes the signed settlement. Re-verification can produce a different decision timestamp for identical runtime receipt bytes.

The separate `slopsearx-o08-acquisition-settlement/1` payload signs the observation, native ledger digest and synthetic peer trace. Verification reconciles the ordered O07 invocation and operation archive with start, final and response receipts. It checks each native dispatch offset against its operation window and matches each peer request to the signed wire plan. Engine tasks may race within one operation. The receipt preserves native attempt order and reconciles peer observations by commitment after execution. O08 reconstructs the native commitment from the independently observed GET method, raw origin-form target and host, signed direct header order and values, and empty body. It checks transport-added headers separately. The actual target bytes must match even when a different spelling normalizes to the same URL. The signed permit controls admission before dispatch. Canonical native archives retain fractional timing and result metadata. Dispatch offsets, response status and the O03 accounting counters require their exact integer types.

Request conservation uses `reserved = dispatched + released` and `dispatched = settled + unresolved`. A complete HTTP error with matching response bytes is a known failure and carries an exact terminal evidence reference. Cost can still be unknown for a known failure. A dispatched request received by the synthetic peer without a terminal response remains `outcome_unknown`. A settled run without conclusive application evidence remains `inconclusive`. A present signed empty peer trace can prove zero dispatch for a sealed empty native ledger. Such a cutoff stays inconclusive. A missing trace or an incomplete or mismatched archive fails verification. A signed synthetic nonbillable settlement permits a known zero only when the recorded requests are settled. The emitted O03 source, runtime and qualification records undergo the shared schema and binding checks. Acceptance here qualifies acquisition and accounting for this fixture.

The existing protected Linux O07 step exercises complete, known HTTP failure and unacknowledged cases, signature and clock refusals, a cap mismatch, one-shot reuse, a missing archive, a re-signed request outside the registered wire plan, and a fully rehashed substituted native request commitment with the original peer observation. A separately selected protected native check consumes an empty ledger from the real O07 ledger compiler and distinguishes securely present empty payloads from missing evidence. The step requires one execution of that specific test and fails if its fixture inputs are missing. The ordinary suite covers the zero-dispatch outcome without a fixture. An unsealed terminal without a ledger is still refused, even if it contains a zero count. The custody control reads both path and descriptor modes immediately after setting the forbidden mode. If either mode changed, record `setup_inconclusive` under #1111.

## Remaining O08 gate

The partial qualification runs through the established isolated O07 job. Register `cargo xtask check O08` with a reviewed additive successor for the pinned dispatcher source. The full gate must run or verify source-bound artifacts for authenticated authority, source and binary custody, deadlines, request and cost conservation, and accepted, rejected, inconclusive, unknown and corrupt evidence across every supported phase and origin. It must reject an absent case, stale artifact or unverifiable control and keep original Python records immutable. Then connect grading, material lock and native stage finalization. Frozen and profile 2 dispatch accounting, saved-development reuse verification, capture, selector and answer settlement, production authority, the remaining O08 readers and Python retirement stay open in #941. The earlier read-only selector receipt remains in use.
