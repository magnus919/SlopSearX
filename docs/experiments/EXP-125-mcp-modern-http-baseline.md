# EXP-125: establish a pinned Python MCP HTTP compatibility baseline

## Registration

- Owner: daily improvement loop. Cycle start: 2026-11-29T14:03:28Z. Related [investigation #1249](https://github.com/magnus919/SlopSearX/issues/1249) authorizes investigation only.
- Problem: clients pinned to modern MCP need to know whether the Python Streamable HTTP endpoint can discover capabilities and enumerate tools without initialization. Package support and old native parity receipts cannot establish the behavior of this configured endpoint.
- Priority: modern connection bootstrap affects every client pinned to that era. The normal Python HTTP app is reachable with the repository fixture harness, so a finite decision is affordable. The proposed relevance-dependent routing, alias/fusion, and social discovery experiments require independent judged cohorts absent from the issue evidence. Those are a lower priority for this bounded cycle.
- Evidence class: compatibility measurement prerequisite. Baseline source `f320345c99de68d6da2b7439b00f0276f1ff089b`, using dependencies from its `uv.lock` and the actual SlopSearX Streamable HTTP ASGI app. The real app supplies the transport, tool catalog and static bearer boundary. Fake engines and memory state replace external dependencies through the existing server fixture seam. No engine dispatch requested.
- Contract references: [MCP 2026-07-28 Discovery](https://modelcontextprotocol.io/specification/2026-07-28/server/discover), [versioning](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning) and [Streamable HTTP](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http). [Exact schema revision](https://github.com/modelcontextprotocol/modelcontextprotocol/tree/5f5440bb26a62e2cf3440b92da5a667efa03b267/schema/2026-07-28). Legacy comparison revision: 2025-11-25.
- Hypothesis: the pinned current-main Python HTTP endpoint passes all four registered modern cases. Primary metric: exact case count out of four, comprising discovery, stateless tools/list, structured unsupported-version response, and header/body mismatch rejection. Practical threshold: 4 of 4 for this slice. Both the legacy initialization and catalog journey and unauthenticated 401 controls must pass for a dual-era interpretation. A partial result identifies gaps in this slice.
- Decision: success of the measurement prerequisite requires classified responses for all four modern inputs and the controls. An unstartable app, missing pinned dependency, or failed legacy control prevents an unqualified compatibility conclusion. No implementation candidate, deployment, or live service calls. No claim about Rust, gateway, OAuth, client fallback, release artifacts, or production behavior follows.
- Finite deterministic sample: six fixed first requests plus two legacy follow-ups if initialization succeeds. One run of the frozen script with a 45-second watchdog. Allow one setup recovery with identical inputs and preserve both attempts. No randomized sampling or population interval. Cycle budget 45 minutes and zero paid provider calls. Record package versions, results, and any phase failures.
- Commands from the isolated worktree: `uv sync --frozen --no-dev --no-install-project --python <existing Python 3.12>` into an owned environment. Then run `PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=. <environment>/bin/python - < docs/experiments/evidence/EXP-125/probe.py.txt` with a clean environment and watchdog. [Frozen probe](evidence/EXP-125/probe.py.txt). No portal or SearXNG change.

Lockfile SHA-256: `fc0f67902a00939182b4251028ab5c9932e5669a1cddf9062b3bb33b586bb437`.

## Readout

The measurement prerequisite passed. The modern contract slice scored **3 of 4**, below the 4-of-4 threshold. Both legacy and anonymous controls passed. This is a finite current-main Python HTTP baseline, with no implementation candidate or measured product uplift.

| Case | Observed result | Disposition |
| --- | --- | --- |
| Modern discovery | HTTP 200, complete result, tool capability, advertises `2026-07-28` | Pass |
| Modern catalog | HTTP 200, complete result, 38 tool names, no MCP session issued | Pass |
| Unknown protocol revision | HTTP 400, JSON-RPC `-32022`, requested revision and supported modern revision returned | Pass |
| Version header and body disagree | HTTP 200, JSON-RPC `-32601` for `server/discover`. HTTP header requested legacy, body declared modern | Gap against the modern binding's HTTP 400 and `-32020` contract for this input |
| Anonymous discovery | HTTP 401 | Pass |
| Legacy journey | `initialize` negotiated `2025-11-25`, notification returned 202 with no body, catalog returned HTTP 200 | Pass |

The result pinpoints one cross-era input whose response follows a different error shape. It does not determine whether an upstream reverse proxy behaves similarly, establish a security impact, or isolate ownership to FastMCP, its SDK, or SlopSearX. On this endpoint a modern client can bootstrap and list tools without legacy initialization. A catalog name is not evidence that specialist execution is enabled. The bounded next investigation for #1249 is comparing the same mismatch case against a stock pinned SDK and measuring the native server and gateway roles separately.

The isolated environment used CPython 3.12.11, FastMCP 4.1.2, MCP SDK 2.3.0, Starlette 1.3.1 and both HTTPX 0.28.1 and HTTPX2 2.13.1 from locked dependencies. The Starlette test client drove the actual in-process ASGI HTTP app and its lifespan. The registration is `3090502e88648dd9bbbc3589cfb9898897860fd7`. The first invocation exited 1 after the parser tried to decode an empty legacy notification body. [First transcript](evidence/EXP-125/attempt-1.jsonl), [stderr](evidence/EXP-125/attempt-1.stderr.txt). The preregistered recovery changed only empty-body handling in `19dcf481`. It replayed identical inputs and exited 0. [Final transcript](evidence/EXP-125/attempt-2.jsonl), [stderr](evidence/EXP-125/attempt-2.stderr.txt). Catalog output lists names rather than copying schemas. Neither transcript retains bearer values or session IDs. The first attempt sent seven ASGI requests and the second sent eight. Both used the same source tree and successful locked dependency resolution. No external search, model, or paid provider requests or charges. Subscription usage is unknown.

The repository's latest GitHub release reference at inspection was [v0.6.0](https://github.com/magnus919/SlopSearX/releases/tag/v0.6.0). The released artifact's digest and behavior were outside this slice. Release, native, gateway, and production behavior remain unverified. No product code or deployment changed.

Recent outcomes reviewed before selection: EXP-124 and EXP-121 through EXP-123 delivered bounded disclosure or gateway contract corrections. EXP-120 remained unmerged, EXP-119 failed its development comparison, and EXP-118 established a measurement prerequisite. This modern HTTP slice adds a baseline for interoperability rather than another retrieval-quality claim.
