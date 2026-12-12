# Native coverage engine replay

The offline replay driver feeds hash-pinned HTTP responses into the native GitHub, arXiv, OpenAlex, and Wikipedia adapters. It records the planned dispatch order, adapter outcomes, and consumed and unused scenarios. The receipt carries zero provider requests and zero retrieval-quality credit.

Build the driver and its native Atom helper into the same target directory.

```sh
cargo build --locked -p ssx-infra --bin ssx-coverage-replay --bin ssx-atom-parser
target/debug/ssx-coverage-replay replay \
  --plan plan.json --plan-sha256 "$plan_sha256" \
  --input "$bundle" --input-sha256 "$bundle_sha256" \
  --output replay-result.json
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

Supply independently recorded lowercase SHA-256 digests for the exact plan and canonical `slopsearx-coverage-engine-replay/1` bundle. The driver enforces the bundle and dispatch limits before running the fixture. Each engine uses its own replay transport over the shared ordered scenario set. An unmatched, credential-bearing, or exhausted request is denied and counted. A completed replay publishes the receipt to a new file. Incomplete replay also
publishes a receipt and returns a failing exit status. Invalid plan or bundle
inputs fail before dispatch and leave the destination absent. Use an existing
output directory that supports hard links. An existing destination is preserved,
including when publishers race. The positional `BUNDLE SHA256 PLAN.json` form
retains its stdout behavior.

Run the offline replay qualification from a clean checkout with cached locked dependencies. It writes a source-bound O07 receipt. Foundation also runs these executable tests as part of its existing workspace suite.

```sh
cargo xtask check O07 --output target/rust-evidence/O07.json
```

The qualification covers blocked and rate-limited HTTP responses, transport timeout and incomplete responses, malformed JSON, and unmatched requests. A fully consumed bundle can contain adapter failures. An unmatched request leaves the bundle unconsumed and exits unsuccessfully.

The accepted successor to the engine replay API in
`scripts/coverage_engine_replay.py` is the `ssx-coverage-replay replay` command
above. It runs the native adapters and Atom helper on the same machine as
the retained bundle. The standalone `ssx` client continues to use HTTP.
The remaining acquisition and replay drivers are tracked in
[#940](https://github.com/magnus919/SlopSearX/issues/940).
