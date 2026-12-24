# EXP-126 Native Brave News routing and category

## Registration

- 2026-12-22. Related [operator report #1494](https://github.com/magnus919/SlopSearX/issues/1494). An explicit Brave News search can send a Web request and return general leads when the startup flag is omitted. The operator observed the endpoint difference on the deployed Python adapter. Rust source independently shows the runtime default and result projection discrepancy.
- Priority is the correctness of explicit category requests. A packaged HTTP replay can decide the defect with a fixed fixture. The first-page quality proposals need independent judgments and are outside this comparison.
- Source baseline is main at 900900a4ff5f662fef9c8589af9defff12cea8df. Baseline executable is the verified Apple Silicon CI archive artifact 17301295892 at 8ee1c06ab8e284b165e340ff79a67dd24fb078cc. The lockfile, HTTP runtime, configuration, Brave adapter, domain and application source paths relevant to this contract agree with baseline. Record the binary digest and exact source difference in the readout.
- Candidate scope is the shared native Brave startup configuration and category produced by the dedicated News endpoint. The explicit false opt-out remains supported. No live providers, defaults outside the native Brave flag, or production changes.
- Primary is the count of two fixed default-configuration News cases with the expected endpoint and public result or outcome. The successful case must use /res/v1/news/search once and return the fixture result as news. The denial case must use the same News endpoint once, return no result and expose a blocked or non-successful Brave outcome. Minimum useful effect is 2/2 on candidate with at least one observed baseline failure. There is no sampling uncertainty estimate for these fixed cases.
- Guardrails require one dispatch per query, ordinary General via Web with general classification, explicit Image via Images, explicit Video via Videos, and explicit false plus News via Web with general classification. Both provider peers and private Valkey use IPv4 loopback, with processes under the repository's OS-level egress restriction. Synthetic credential only, zero paid/provider requests. Unique fixture queries prevent the cache from substituting prior measurements. Keep existing portal and policy behavior outside the changed category contract.
- Run the same frozen local HTTP probe once per binary using scripts/tests/run-native-release-smoke.sh to inherit the macOS restriction. Use one owned disposable Valkey for each arm. Record request paths, status, category, and result count without credential material. Stop on an unexpected peer request, setup failure beyond one retry, failed guardrail, or the 45-minute cycle ceiling. A failed baseline setup is inconclusive. A completed candidate missing any requirement is unsupported. Record the probe, both outcomes and any setup failure in the experiment evidence.

## Measured outcome

The native HTTP candidate satisfied 2 of 2 News cases, up from 0 of 2.
With the environment flag absent, a successful request used
`/res/v1/news/search` once and returned the result under `news`. The provider
denial used the same endpoint once and returned HTTP 503, a `blocked` Brave
outcome, and zero results. Both cases used Web and returned `general` on
baseline. The General, Images, Videos, and explicit opt-out controls all passed.
Images and Videos had used Web on baseline. Each candidate case dispatched once.

This fixed six-case replay measures native HTTP contract behavior against a
controlled loopback provider. No sampling interval was calculated. Live
provider availability, traffic prevalence, ranking, and release status were
unmeasured. The operator observation concerned Python, whose behavior is
outside the candidate.

[Baseline output](evidence/EXP-126/baseline.json) and
[candidate output](evidence/EXP-126/candidate.json) come from isolated Valkey
instances and the same [frozen probe](evidence/EXP-126/replay.py.txt). Both
candidate and baseline ran under the repository's macOS Seatbelt archive smoke
wrapper. Reading the normal HTTP 503 body required a probe transport correction
before running the candidate. The repeated baseline was byte-identical.
One candidate invocation rejected a relative script argument before starting
processes. Its absolute-path retry completed. Total measured traffic was 18
local SlopSearX search requests and 18 loopback fixture requests, including
the baseline retry. Zero live provider requests and zero provider charges.
Subscription usage was unavailable.

The baseline archive is from [CI run 50464312484](https://github.com/magnus919/SlopSearX/actions/runs/50464312484)
at `8ee1c06ab8e284b165e340ff79a67dd24fb078cc`. Archive tar SHA-256 was
`97854bd362e3b41b7f23f375fcedbf6592fe85f5c778ec7048df227283bcd5f8`.
The verified baseline executable SHA-256 was
`6fad708ed85faa890a9a6f360337ba9b22cd8c27f183f33138dd2a4c3244782d`.
The candidate was built from the registered main revision plus the
[measured patch](evidence/EXP-126/candidate.patch.txt) using Rust 1.99.0,
`cargo build --locked -p ssx-server --bin ssx-server`, on Apple Silicon.
The candidate executable SHA-256 was
`b1b5a57939d1f663bee324209f876068ff79ff6cc84070805302e84b017c2d2a`.

Delivery qualification is pending. See [issue #1494](https://github.com/magnus919/SlopSearX/issues/1494).

## Local delivery qualification

The packaged O04 HTTP process regression passed on macOS with OpenSSL 3.6.4,
private Valkey, and loopback-only network access. It exercised the News endpoint
and category from a clean startup environment, then verified the Web result with
the flag set to `0`. An initial attempt stopped in the existing TLS fixture
because the system LibreSSL did not accept the fixture bind syntax. The OpenSSL
retry passed. The A04 source custody controls and the T08A historical custody
and binding controls also passed. All four new reversible source records
independently reconstructed the exact baseline Git bytes.

All-files pre-commit passed every hook except Ruff formatting on the unrelated
baseline file `tests/test_coverage_saved_method_materials.py`. The hook's
formatting change was left out of the candidate. The native regression and
source-custody changes preserve the frozen service comparison.

## December 23 integration follow-up

[Hosted Rust run 51080923385](https://github.com/magnus919/SlopSearX/actions/runs/51080923385)
found that the full A04 differential still expected the frozen Python
`general` category for `brave.news.route`. Both architectures exposed the
same mismatch. That assertion also failed in the F03 and F15 workspace
or adapter-library runs. A04 initially passed 22 of 23 tests.

The native comparison now expects `news` for that one result and still
compares the entire normalized output and ordered requests. It asserts the
historical value before applying the expectation. The Python source capture
is byte-identical, and an exact source record reconstructs the earlier test
file for the custody checks. The production patch is unchanged.

The preceding PR run also lost its macOS native CLI matrix job. Current
main uses a newer macOS runner, and its [latest CLI run](https://github.com/magnus919/SlopSearX/actions/runs/51342517046)
also classified that job as abandoned. Fresh CLI acceptance is still required.

On the integrated candidate, A04 passed all 23 adapter replay tests.
The A04 and T08A source-custody controls also passed, including the new test
source record. A broader local macOS library attempt passed 364 tests and
encountered 20 failures in fixture setup and helper-process checks, including
missing helper binaries, a Unix socket path-length limit, and process
inspection denied by the sandbox. Hosted Linux F03 and F15 remain required.

A fresh native server build on main `805c6444` reproduced the earlier
candidate output byte for byte. The two News cases and all four controls
passed again under Seatbelt. This follow-up used six local searches and six
loopback provider requests. It made zero live provider calls.

## Delivery verified December 24

[PR #1502](https://github.com/magnus919/SlopSearX/pull/1502) merged on
December 23 at 16:20:57 UTC as
`42fe6fdfd1f3575d99e8361d9b02f8421ff95808`. The merged tree matches
the reviewed candidate `e7952fbb4d0008a8987c2f1a217042e4416dcbb5`.
All ten required checks passed on that head, including
[Linux Foundation on both architectures](https://github.com/magnus919/SlopSearX/actions/runs/51353083710),
[native CLI acceptance](https://github.com/magnus919/SlopSearX/actions/runs/51353083942),
and [integration CI](https://github.com/magnus919/SlopSearX/actions/runs/51353083640).
The [runner review](https://github.com/magnus919/SlopSearX/pull/1502#pullrequestreview-6480849576)
is attached to that exact head.

The fixed-case result remains 0/2 to 2/2 with four controls passing. No new
replay or live provider requests were needed to verify the merge. Release
status remains unverified.
