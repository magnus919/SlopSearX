# Native MCP workflow qualification

[The behavior ledger](behavior.json) maps the 38 tools, five prompts, three resources, and one template in F01 to the Rust dispatch owner and named transport tests. The ledger check runs with `cargo test --locked -p ssx-mcp --test w09`. The mapped tests run in the native MCP qualification suite with private Valkey and deterministic providers.

The installed-process case compares all descriptor fields with the frozen Python capture and T06 template descriptor. The gateway forwards the HTTP catalog in the same order. Comparison with the Python capture uses descriptor identity because the two registries group tools differently.

The installed-process case also compares direct and gateway outcomes for successful retained reads, cross-tenant reads, malformed arguments, and a mixed sensitive-engine scope. The T06 transport suite separately tests the shared sensitive-engine gate with enabled and disabled engine configurations. W03, W05, and W07 exercise workflow-specific replay, durability, and policy behavior over their named transports.

The ledger uses the test that actually exercises the capability. A test can assert a refused operation, such as retrying a completed job, when that refusal is the contract being qualified. The standalone W09 evidence command remains tracked under [W09](https://github.com/magnus919/SlopSearX/issues/915).
