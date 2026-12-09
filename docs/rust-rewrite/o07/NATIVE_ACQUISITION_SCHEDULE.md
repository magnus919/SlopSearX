# Native acquisition schedule

Prepare an offline schedule from a registered stage manifest and the companion acquisition call plan.

```sh
cargo run --locked -p ssx-infra --bin ssx-coverage-replay -- \
  prepare-acquisition acquisition-manifest.json "$manifest_sha256" acquisition-plan.json
```

Use the independently recorded digest of the canonical stage manifest. The command checks the manifest's companion-plan digest, then binds the plan to the stage UUID and to each ordered research and navigation operation. Research uses the registered two- or four-engine pool. Navigation uses GitHub alone. Each selected engine keeps its registered call budget and 20-result ceiling. The schedule records both the registered request count and the worst-case physical request reservation, each capped at 53.

The output carries the versioned acquisition timeouts, inter-operation delay and arXiv request delay for the future native executor. It authorizes zero provider calls and records `fresh_execution_authorized: false`. Any digest, scope, order or budget mismatch fails before a schedule is written.

The executable tests consume the committed confirmation manifest and call plan and check all 13 operations. They also cover legacy profile timing and reject rehashed plans with changed order, scope or call caps. Native execution and durable frozen-pool snapshot collection remain part of [O07 #940](https://github.com/magnus919/SlopSearX/issues/940).
