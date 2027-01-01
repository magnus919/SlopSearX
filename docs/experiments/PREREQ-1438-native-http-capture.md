# PREREQ-1438 Native HTTP first-page capture

## Registration

- 2026-12-27, Codex. [Issue #1438](https://github.com/magnus919/SlopSearX/issues/1438). A first-page comparison needs the exact rank order, payload size and upstream dispatch evidence from a current normal service path. The previous scorer qualified historical broad-query pools at the ranker boundary. It did not capture the native wire response or distinguish a cold dispatch from a warm read.
- Prioritize validating that missing capture path against the now-available exact-source binary. Ranking and payload-budget comparisons still need independent judgments and native MCP expansion observations. The archive qualification already passed. Existing documentation PRs remain blocked with no changes to the policy.
- Class is a measurement prerequisite only. Use the normal packaged native HTTP `/search?format=json` path with private Valkey. Use Apple Silicon artifact 17917032415 from run 51958455293 at `42fe6fdfd1f3575d99e8361d9b02f8421ff95808`. SHA-256 of the tarball is `d3c1e6bf467014851d8645281f6de064273633a771fc8dd183a103a958836b72`. Verify the archive and its internal file checksums before starting.
- Fixed sample is an explicit npm package query and an explicit OpenAlex query with January 2025 date bounds, plus one reversed-date rejection. Each valid case uses a synthetic upstream feed with 12 distinct result URLs. Use distinct queries and private Valkey per run. In each arm issue one cold request and an identical warm request. Run the same probe twice in fresh stores. No live sources, independent grades, retention reads, or production claims. Package and publication dates are task-shape probes only.
- Primary metric is conforming cold/warm capture pairs per run. Baseline is zero native capture pairs in this artifact format in the previous scorer evidence. Threshold is 2/2 in both runs. A conforming pair records exact request and status, raw upstream reply and request path, actual response byte length, caller elapsed time, and the complete response with ordered result URLs. Record `cached` and `meta.engine_status`. Each cold request must dispatch once, each warm request zero times, and both responses must expose the same ordered URLs and complete result records. Require at least ten results and no duplicated URL.
- Guardrails. Verify OS-level non-loopback egress denial for IPv4 and IPv6, private test peers only, exact explicit engine and requested filter, and preserved publication dates on the date case. Reversed bound returns HTTP 400 without dispatch. Each run is five client requests and at most two fixture requests. Compare cold/warm and repeat rank order and records with no metric-based exclusions. Serialized bytes and elapsed time are observed separately and are not expected to be identical. Test subjects use only synthetic URLs, titles, and metadata.
- Command. Run the inert probe under `scripts/tests/run-native-release-smoke.sh` with the verified installed archive directory, Valkey executable, and a fresh owned scratch directory. Preserve probe, frozen inputs and outputs. Stop on an invalid guard, a failed setup retry, or the 45-minute daily budget. No statistical interval applies. A pass qualifies instrumentation and replay mechanics only. No product-quality or latency inference, contract change, or deployment.

## Readout

Registration commit `dafc070f20e5ce87f377c6b04c9b69d27e6adc81`.
The packed native HTTP service produced **2/2 conforming pairs in both runs**.
Each cold request dispatched once. Each warm request reported a cache hit
with zero fixture dispatches. Both returned 12 distinct URLs and identical
ordered result records. The first ten and complete result records matched
across the two fresh stores. OpenAlex received both exact date bounds and
returned each fixture publication date. Reversed bounds returned HTTP 400
before dispatch in both runs. Seatbelt denied non-loopback IPv4 and IPv6.

| Fixture | Cold response bytes | Warm response bytes | Cold elapsed, runs 1 and 2 | Warm elapsed, runs 1 and 2 |
| --- | ---: | ---: | --- | --- |
| npm | 10,784 | 10,783 | 57.1 ms, 43.1 ms | 11.4 ms, 10.5 ms |
| OpenAlex | 10,718 | 10,716 | 24.2 ms, 23.0 ms | 9.5 ms, 9.5 ms |

[Probe](evidence/PREREQ-1438-native-http/capture.py.txt),
[first capture](evidence/PREREQ-1438-native-http/capture-1.json), and
[second capture](evidence/PREREQ-1438-native-http/capture-2.json).
The report retains the request targets, upstream reply objects, result order,
complete parsed service responses, and measured body lengths and caller
times. Volatile counters and timings were excluded only from the cross-run
equality check. Ten local search requests and four loopback fixture requests
were observed. Live provider requests and charges were zero.

Run the probe with the [qualified archive](https://github.com/magnus919/SlopSearX/actions/runs/51958455293/artifacts/17917032415)
and the repository's Seatbelt wrapper. Pass the extracted release directory,
a fresh scratch path and the Valkey executable as the first three probe arguments.
Use a separate disposable store for every repetition.

This qualifies the HTTP capture path for fixed fixtures. The two timings per
case cannot establish a speedup. Independent relevance judgments, real
per-engine feeds, MCP result expansion, and held-out confirmation remain
pending under #1438. Production and release status remain unverified.
