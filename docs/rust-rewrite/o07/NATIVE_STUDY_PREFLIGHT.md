# Native study preflight

The offline command verifies a sealed study registration and its supplied
materials, recompiles the eight research requests, checks the five navigation
rows and selector schedule, validates acquisition and capture plans, and checks
the separately pinned development receipt for confirmation. It returns
`preflight-verified-not-admitted` with `fresh_execution_authorized=false`.
It performs no provider calls, checkout inspection, environment qualification,
private-root creation, admission, or authority issuance.

## Invocation

```sh
ssx-coverage-replay preflight-study INPUT.json INPUT_SHA256
```

The input is a UTF-8 JSON envelope. The command requires the SHA-256 of the
exact envelope bytes as a separate argument. The envelope contains
`registration_base64`, `expected_registration_sha256`,
`expected_stage_uuid`, `forbidden_stage_uuids`, `expected_source_revision`,
`observed_source_revision`, `materials_base64`, `expected_pins`,
`acquisition_plan_base64`, `capture_plan_base64`, `task_ids`, and
`navigation_skip_reasons`. The optional fields are
`development_receipt_base64`, `expected_development_receipt_sha256`,
`expected_development_stage_uuid`, `band_companion_base64`,
`expected_band_companion_sha256`, and `expected_source_pins`.
Base64 uses the standard padded alphabet. The material and pin maps have the
same eleven names listed in `scripts/coverage_study_core.py` under
`PIN_NAMES`. The separate plan bytes must match their registered material pins.

Obtain the expected registration digest, material pins, stage inventory,
freshness exclusions, source revision, source-code pins for closure v2, and
companion and development-receipt pins from the independently approved
registration and qualification records. Obtain the observed revision from the
operator's checkout verification. Supply the envelope digest through the
trusted handoff channel. Computing expected pins from the same untrusted
envelope or material being checked provides integrity against accidental
change only. This command cannot establish the provenance of these values or
verify that a revision label identifies the code actually running.

## Bounds and compatibility

The raw envelope is limited to 192,000,000 bytes. Its file size is checked
before allocation, and the raw buffer is released before material decoding.
Every Base64 field is limited to 64,000,000 decoded bytes. All decoded fields
together are limited to 128,000,000 bytes, including the separately supplied
plans and any companion or development receipt. The aggregate is checked
before the first decode. Protocol objects have a maximum nesting depth of 100 and
integer literals are limited to 4,300 digits. JSON parsing also applies the
underlying parser's recursion and number limits. A structural scan checks each
input before owned containers are built. Structured JSON is limited to depth
100, 1,000,000 values, 1,024 decoded bytes per object key and 4,000,000 decoded
key bytes in total. Raw string tokens are capped at 85,333,338 bytes and number
tokens at 4,301 bytes. The scan retains only bounded object keys and validates
scalar tokens individually. The freshness exclusion list is capped at 4,096
UUIDs and the v2 source pin map at 64 SHA-256 values. These are additional
fail-closed limits. Object-shaped protocols that cannot be decoded or validated within these limits fail closed. Python
can treat an invalid protocol as opaque, so this is a deliberately stricter
boundary for such objects. Non-object opaque protocol bytes remain supported.
Duplicate keys in structured inputs are rejected. Acquisition is capped at 53
calls, capture at 640 scraper calls and one separate health call.

The synthetic fixture in
`crates/ssx-infra/tests/fixtures/study-preflight-development.json` is generated
from the independent Python contract. Its SHA-256 is
`a4341da0a049f0715adfc3010dfc275bfe3ba5b8b6e0f0f58811d4adf37da274`.
For a local demonstration using the checked-in fixture only

```sh
ssx-coverage-replay preflight-study \
  crates/ssx-infra/tests/fixtures/study-preflight-development.json \
  a4341da0a049f0715adfc3010dfc275bfe3ba5b8b6e0f0f58811d4adf37da274
```

The existing Python test module generates the synthetic fixture and compares
the real binary's output and refusal decisions against the Python preflight.
Run the differential test with an existing temporary root on the configured
build volume

```sh
SSX_STUDY_PREFLIGHT_BINARY=/absolute/path/to/ssx-coverage-replay \
  SLOPSEARX_TEST_TEMP_ROOT=/absolute/path/to/test-temp \
  python3 -m unittest discover -v -s tests -p test_coverage_study_core.py
```

The test also verifies the checked-in fixture against independently generated
Python bytes. Its generator is `native_preflight_envelope(make_fixture()[0])`,
encoded with `canonical` and a final newline. The native command grants no
authority and these checks do not establish live-provider or O08 qualification.
