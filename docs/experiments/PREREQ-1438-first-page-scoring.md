# PREREQ-1438 First-page scoring from retained search pools

## Registration

- Date 2026-12-25, owner Codex, related [issue #1438](https://github.com/magnus919/SlopSearX/issues/1438). Evidence class is measurement prerequisite. Developers need to know that a scorer preserves the ten-slot denominator, counts an identity once, and exposes incomplete judgments before comparing search changes.
- Priority. First-page quality and compact-result experiments share this missing qualified scoring input. Provider and MCP App proposals need other inputs or an active upstream feature. A deterministic scoring qualification is reachable with redistributable evidence already tracked. It needs no provider acquisition, confirmation labels, or runtime changes.
- Baseline `42fe6fdfd1f3575d99e8361d9b02f8421ff95808`. The EXP-036 retained analysis has nDCG and useful-result comparisons for its original experiment. It emits zero records in the proposed first-page format with a ten-slot denominator, unique pooled recall, duplicate slot count, and explicit per-metric unknowns. Existing native transport replay compares response structure.
- Candidate. An inert, stdlib-only scorer and fixed intake for the two EXP-036 broad query pools q9 and q10, with root and peer references kept separate. These are archived shared-service cards captured at ranker return. The order is the archived pool order. The full deployed revision is unverified. This prerequisite does not use the old scores as judgments or claim current HTTP, MCP, per-engine, cache, or retained-read parity. The two reviewer sets are best-effort assistant references.
- Input SHA-256. `q9-frozen.json` 64eb988e55e0ba24c94e8e273129f46a894eaee66f021aeeb49e4743dd5a81e3. `q10-frozen.json` 1d472ef33f4a251711090aee3744bc4f75d3c44b90e88a13ab3797a72947f10c. `labels-peer-extension.json` 6ecc8bc4a290c8dd4243a76896b4dac4754dbbb585e7a3b313bcb41bc5be062b. Root grades are aligned to the frozen card list. Join the independent peer file by exact query and card ID and reject disagreement with its archived grade and uncertainty vectors.
- Primary is count of conforming reports for the two pools and two references, baseline 0/4. Minimum 4/4 with exact 38 and 44 cards respectively, all uncertainty flags preserved and no missing or extra reference rows. A single dropped observation compromises a comparison.
- Scoring. Use fixed ten slots and count an identity only at its first occurrence while retaining the occupied rank of duplicates. The archives have unique card IDs and must have unique exact URLs within each pool. Collapse archived grades 0–1 to 0, 2 to 1 and 3 to 2 for this intake and preserve the original files. A positive means grade 1 or 2. Precision@10 is unique positives on the page divided by ten. Pooled recall@10 uses unique positives in the fixed judgment pool as denominator. nDCG@10 uses gain 2^grade−1 and log2(rank+1), with ideal order derived from the judgment pool. Known zero-positive pools have null recall and nDCG. Uncertain judgments remain unknown. If an unknown is on the first page, precision is null; if one is anywhere in the pool, recall and nDCG are null. Report affected counts. Refuse ranks outside the declared pool, malformed/missing grade rows, and fixture digest drift.
- Guards frozen before candidate work. Hand cases cover ten-slot padding, retained duplicate positions, tie behavior, empty ranks, known-zero pools, a first-page unknown, a tail unknown, and rejection of out-of-pool/ungraded IDs. Repeated output must be byte-identical. No network, new assessments, runtime change, or promotion decision. Requests and provider cost zero. Timing and serialized service bytes remain unknown.
- Commands from repository root. Inspect the baseline with `jq keys docs/experiments/evidence/EXP-036/analysis.json`. Run `python3 docs/experiments/evidence/PREREQ-1438/score.py.txt` twice and compare outputs byte for byte. Candidate evidence is the script and report under the same evidence directory. Stop at the first invalid input or guardrail, or the daily 45-minute ceiling. This fixed deterministic qualification uses no confidence interval.
- Decision. Supported as a scoring prerequisite only if 4/4 reports and all guards pass. Any uncertainty continues to prevent affected quality comparisons. Both tasks are historical broad-search development material. Date-constrained and package tasks, independent confirmation inputs, authoritative judgments, and real current-native service-path verification remain outside this qualification. There is no portal contract change.

## Readout

The prerequisite passed **4/4** checks for conforming reports, up from zero
records in the new format at baseline. Registration commit
`8184e6b751e5a69535b2240723f5311eb7563dfb`. The scorer matched both preserved
reference vectors against their historical pool order. All hand controls passed,
and separate executions returned byte-identical JSON.

| Archived query | Reference | Cards | Precision@10 | Unknown grades in pool |
| --- | --- | ---: | ---: | ---: |
| q9 climate impacts, adaptation, mitigation | root | 38 | 1.0 | 5 |
| q9 climate impacts, adaptation, mitigation | peer | 38 | 1.0 | 5 |
| q10 cardiovascular disease prevention | root | 44 | 1.0 | 6 |
| q10 cardiovascular disease prevention | peer | 44 | 0.9 | 7 |

Precision is descriptive for the archived first page and differs by reviewer
on q10. All four pooled recall and nDCG values remain unknown. The corpus is
fixed, with partial historical engine coverage. These are development inputs.
No performance, relevance gain, independent human judgment, or current native
service claim follows. The result covers one of the three proposed task families.
The remaining replay, package and bounded-date inputs, and reserved confirmation
judgments are pending work in #1438.

[Scorer](evidence/PREREQ-1438/score.py.txt) and
[deterministic report](evidence/PREREQ-1438/report.json). Zero provider requests
and zero provider charges. Local compute and subscription usage were unavailable.
