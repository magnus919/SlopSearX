# Native MCP workflow qualification

[The behavior ledger](behavior.json) maps the 38 tools, five prompts, three resources, and one template in F01 to the Rust dispatch owner and named transport tests. The ledger check runs with `cargo test --locked -p ssx-mcp --test w09`. The mapped tests run in the native MCP qualification suite with private Valkey and deterministic providers.

The installed-process case compares all descriptor fields with the frozen Python capture and T06 template descriptor. The gateway forwards the HTTP catalog in the same order. Comparison with the Python capture uses descriptor identity because the two registries group tools differently.

The installed-process case also compares direct and gateway outcomes for successful retained reads, cross-tenant reads, malformed arguments, and a mixed sensitive-engine scope. The T06 transport suite separately tests the shared sensitive-engine gate with enabled and disabled engine configurations. W03, W05, and W07 exercise workflow-specific replay, durability, and policy behavior over their named transports.

Artifact-backed research admission resolves the retained artifact under the current tenant and source policy. It records the retained projection, request digest, and lineage with the durable job. The installed-process case uses an owned PyPI snapshot with an explicit Wikipedia query, rejects a foreign tenant without creating a job, and checks replay and digest conflict through the gateway. W03-D06 records the earlier handoff for this capability. The worker revalidates retained evidence before reservation under W08-D01.

The ledger uses the test that actually exercises the capability. A test can assert a refused operation, such as retrying a completed job, when that refusal is the contract being qualified.

Run `cargo xtask check W09 --output target/rust-evidence/W09.json` to run the five mapped native MCP test targets and record the required passing cases. In Linux CI, `SLOPSEARX_W09_REUSE_T01=1` lets W09 use the preceding T01 package test output. W09 requires the same clean source, compiler, and passing named cases, and records the SHA-256 of the T01 receipt alongside those cases.
