# Native coverage engine replay

The offline replay driver feeds hash-pinned HTTP responses into the native GitHub, arXiv, OpenAlex, and Wikipedia adapters. It records the planned dispatch order, adapter outcomes, and consumed and unused scenarios. The receipt carries zero provider requests and zero retrieval-quality credit.

Build the driver and its native Atom helper into the same target directory.

```sh
cargo build --locked -p ssx-infra --bin ssx-coverage-replay --bin ssx-atom-parser
target/debug/ssx-coverage-replay "$bundle" "$bundle_sha256" plan.json > replay-result.json
```

Use a version 1 plan with one to 32 dispatches. Each dispatch names an engine, query, HTTPS adapter base URL, and result limit from 1 to 100.

```json
{
  "schema": "slopsearx-coverage-replay-plan/1",
  "plan_id": "baseline-wikipedia",
  "dispatches": [
    {
      "engine": "wikipedia",
      "query": "test query",
      "base_url": "https://replay.example/w/api.php",
      "max_results": 3
    }
  ]
}
```

Pass the exact canonical `slopsearx-coverage-engine-replay/1` bundle and its lowercase SHA-256 digest. The driver enforces the bundle and dispatch limits before running the fixture. Each engine uses its own replay transport over the shared ordered scenario set. An unmatched, credential-bearing, or exhausted request is denied and counted. Incomplete replay emits its receipt with a failing exit status. Invalid plan or bundle inputs fail before dispatch.

Run the native regressions with the workspace test suite or the focused commands below.

```sh
cargo test --locked -p ssx-infra --bin ssx-coverage-replay
cargo test --locked -p ssx-infra --test coverage_engine_replay
```

This driver is the first replay slice for [#940](https://github.com/magnus919/SlopSearX/issues/940). The proposed `ssx experiment replay` entry point and the remaining acquisition drivers are tracked in that issue.
