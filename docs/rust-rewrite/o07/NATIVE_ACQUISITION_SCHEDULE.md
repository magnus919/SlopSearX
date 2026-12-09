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

Replay an entire stage using an independently pinned bundle index.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  replay-acquisition-stage acquisition-manifest.json "$manifest_sha256" \
  acquisition-plan.json replay-index.json "$index_sha256"
```

Use schema `slopsearx-coverage-acquisition-replay-index/1` and the registered `stage_uuid` and `manifest_sha256`. List all operations in schedule order under `operations`, each with its `operation_id` and `bundle_sha256`. Store each fixture beside the index with the filename `<bundle_sha256>.json`. The command verifies the entire index and all bundle bytes before dispatch and caps the combined input at 32 MiB. Each operation gets its own fixture transport and keeps its registered request budget.

The receipt records each operation's scheduled time offset without a wall-clock delay between offline operations. The stage preserves successful and inconclusive operations in order. It lists any inconclusive operation IDs, reports the total admitted replay requests and zero provider requests, and exits nonzero if any operation was inconclusive.

Run `cargo xtask check O07` for the offline adapter, schedule, single-operation, and stage-replay fixtures. The tests cover all 13 registered operations, profile timing, successful and inconclusive operations, and rejection of order, budget and fixture tampering. Durable frozen-pool snapshot collection and live acquisition qualification remain part of [O07 #940](https://github.com/magnus919/SlopSearX/issues/940).
