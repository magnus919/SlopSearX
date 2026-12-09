# Native acquisition schedule

Prepare an offline schedule from a registered stage manifest and the companion acquisition call plan.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  prepare-acquisition acquisition-manifest.json "$manifest_sha256" acquisition-plan.json
```

Use the independently recorded digest of the canonical stage manifest. The command checks the manifest's companion-plan digest, then binds the plan to the stage UUID and to each ordered research and navigation operation. Research uses the registered two- or four-engine pool. Navigation uses GitHub alone. Each selected engine keeps its registered call budget and 20-result ceiling. The schedule records both the registered request count and the worst-case physical request reservation, each capped at 53.

The output carries the versioned acquisition timeouts, inter-operation delay and arXiv request delay. It authorizes zero provider calls and records `fresh_execution_authorized: false`. Any digest, scope, order or budget mismatch fails before a schedule is written.

Replay one operation from the verified schedule using a hash-pinned engine response bundle.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  replay-acquisition-operation acquisition-manifest.json "$manifest_sha256" \
  acquisition-plan.json C-R01 replay-bundle.json "$bundle_sha256"
```

The native search service uses the registered query, engine order and result limits. Its transport admits the scheduled number of recorded requests per engine and applies the registered arXiv request spacing. The receipt includes the canonical ranked response, request counts, and the research pool or exact rank-one navigation outcome. A replay with missing or unused responses, a failed engine, or a pool or navigation mismatch writes an inconclusive receipt and exits nonzero. The transport makes zero provider calls.

The executable tests consume the committed confirmation manifest and call plan and check all 13 operations. They also cover legacy profile timing, changed plan inputs, and successful and inconclusive single-operation replays. Whole-stage execution and durable frozen-pool snapshot collection remain part of [O07 #940](https://github.com/magnus919/SlopSearX/issues/940).
