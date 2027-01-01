# Finish the native release

This is the dispatch plan for [#879](https://github.com/magnus919/SlopSearX/issues/879).
Keep [the product contract](CASE_STUDY.md), [hard dependencies](ISSUES.md) and
[delivery cadence](plan.json). Preserve every acceptance criterion. During
completion, queue unrelated changes to affected contracts separately. Admit
security fixes, production regressions and required compatibility changes,
then reassess affected evidence. No production activation is authorized here.

## When asked to begin a milestone

Use the [machine-readable dispatch policy](completion-dispatch.json) alongside
the pinned plan. Recheck all prerequisites including already accepted items.

1. The latest **Astra** owns decomposition, risk decisions, conflict resolution,
   evidence judgment and integration. Resolve the latest available member of
   each family from the host model list at dispatch. Pin the exact resolved
   model in each worker invocation for its assignment. Keep versions out of
   this plan. Log the actual model in the handoff. If Astra is unavailable,
   report the orchestration gap. If a worker family is unavailable, reassign to
   another available worker family with an explicit pin and record why. If
   pinning is impossible, report it and continue independent planning only.
2. Fetch main and match the agent guide. Read live blocked-by edges, merged
   handoffs, open PRs and current CI. Confirm ownership before taking over.
   Start parallel sub-agents in the same round. Delegate **all coding**,
   including repairs, fixtures and workflow edits. Never default to a solo
   coding session or inherit Astra for implementation.
3. First dispatch after this plan, subject to live ownership and prerequisites:

   | Latest family | Assignment | Deliverable |
   |---|---|---|
   | Sol | Writer A, #1517 | Diagnose main, bound runner resources and restore required checks |
   | Luna | Writer B, #934 | Reconcile partial adapter cases starting with tests/test_adapters.py using existing fixtures and negative controls |
   | Terra | Independent reviewer | Inspect #1509 archive evidence, then portal predicates and browser evidence for #934 |
   | Astra | Integrator | Confirm baselines, resolve scope disputes, compare independent evidence, choose one merge candidate |

   Keep at most two implementation PRs actively changing code across the
   milestone, including previously claimed work. If occupied, assign read-only
   review or inventory tasks until a slot opens. Keep workers independent.
   Use Sol for complex state, security and Rust changes, Luna for bounded
   ports and tests, Terra for browser, packaging and workflow tasks. Rotate
   reviewers so authors never approve their own work. A reviewer finding a
   defect returns it to a pinned worker. Astra adjudicates.
4. Give each writer an isolated worktree and a written task with issue, model,
   baseline, owned paths, shared interfaces, starting failures, expected behavior,
   negative control, commands, storage budget and stop condition. Keep one
   owner for shared files such as rust.yml, xtask reconciliation and manifests.
   Use [host storage rules](../RUST_BUILD_FOOTPRINT.md) and one heavy local
   build at a time. Parallel reviews and hosted checks can proceed meanwhile.
5. On worker return verify the actual diff, revision, failures, tests and
   remaining gaps. After two equivalent failures, preserve logs and change
   the diagnostic approach. Dispatch the next ready item instead of waiting
   on a blocked lane. Follow [one-at-a-time integration](../CONCURRENT_WORK.md).
   Require current-head review, exact-head checks and post-merge verification.
   Reassess when main or head moves. Audit cleanup and fast-forward local main.

## Delivery repair and feedback

[Main run 53131852496](https://github.com/magnus919/SlopSearX/actions/runs/53131852496)
failed at d38741de during W03 test discovery. The linker received SIGBUS
building cancel-wire-qualification. O05 rejected the missing W03 pass.
Investigate disk, inodes, memory and linker behavior separately. Preserve the
failed output. Compare with [#1500's operator exit 124](https://github.com/magnus919/SlopSearX/actions/runs/51237603031/job/158265962138)
without assuming a common cause. Track this under [#1517](https://github.com/magnus919/SlopSearX/issues/1517).
An unavailable check cannot count as a pass.

- Development target under 10 minutes. Run affected package tests, fixture
  comparisons and refusal cases before requesting full hosted work.
- Integration target under 30 minutes. First measure a shadow x64 job for
  the entire O07 operator script. It took 2,087 of 5,546 seconds in
  [the runtime job](https://github.com/magnus919/SlopSearX/actions/runs/52929324251/job/163868005698).
  Keep its phases together, including the locked reference oracle. Recreate
  pinned tools, runner isolation, egress denial and clean source checks.
  Give it an exclusive target. Measure added build time, disk peak, total
  runner minutes and critical path. Exercise absent, stale, swapped and
  failing partitions. Ensure the x64 aggregate rejects each, preserving ARM
  coverage. Never use a shadow result to satisfy a required check.
- Compare proposed component reuse against full runs. Bind inputs to source
  and transitive dependencies, fixtures, policies, flags, target, toolchain,
  environment, verifier, workflow and authenticated result. Mutate each input
  and require invalidation. Test an unrelated edit as a reuse control.
  Unknown impact, missing provenance or conflicting output requires full
  execution. Keep current required workflows until reviewed equivalence and
  O09 approval. Current exact-head rules still apply.
- Release candidates run the full matrix on the exact integrated revision.
  Record binary and image digests. Promote the rehearsed artifacts without
  rebuilding. Time targets never excuse skipping tests.

## Five ready tracks at the baseline

Recheck native GitHub dependencies each time. A track can have work ready
for review without occupying a writer slot. Give the next free implementation
slot to O08, then advance the oldest ready delivery. Review existing branches
before commissioning duplicates.

| Track | Next work and exit evidence |
|---|---|
| O05 #934 | Group original predicates by behavior. Start with the 38 partial cases, then join the 140 coverage handoffs with O08 by source identity. Audit unresolved modules independently, including files with no mapped cases. Record every original assertion, expected result, executed native witness or reviewed redundancy, intentional difference and outstanding owner. Include portal predicates, optional wire isolation and baseline launcher separation. Replace the expected-incomplete wrapper only with a proven complete terminal and negative controls. |
| O08 #941 | Resolve each partial tool below against the active inventory. Combine shared implementations behind stable commands. Demonstrate versioned receipt compatibility, fresh execution and recovery. |
| O04 #921 | Review [#1509](https://github.com/magnus919/SlopSearX/pull/1509) on its current base. Reconcile supported architectures, libraries, signed archives, image promotion and install, upgrade, uninstall and rollback results by digest. |
| G02 #937 | Extend [packaged recovery](g02/PACKAGED-RECOVERY.md) to uncovered policy, tenant, stale writer, overload, resource ceiling and multi-process failure cases. Preserve existing worker-kill and lost-reply cases. G01 is independent. |
| G04 #939 | Coordinate with [#1500](https://github.com/magnus919/SlopSearX/pull/1500) on staged record and admission recovery. Reconcile [mixed rollback](g04/mixed-operator.md), identity drains, leases, retention, replay and restored stores. Demonstrate no duplicate charges or writers and timed reversal. |

### O08 ownership batches

Names below omit the coverage_ prefix and .py extension. Each tool has one
primary batch. Use the [live disposition rows](o08/tool-dispositions.json)
for exact gaps. Classify each as product, operations, release verification,
temporary migration or superseded. Temporary or redundant tools need reviewed
replacement evidence, a caller audit and explicit retirement authority.

| Order | Tools | Shared outcome |
|---|---|---|
| 1 | assessment_checkpoint, atomic_io, grade_closure, assessment_packets, native_grader_handoff | Resume interrupted grades without duplicate issuance and reject inconsistent child evidence |
| 2 | native_host_dispatch | Validate installed dispatch and authority against batch 1 packets |
| 3 | external_issuer, local_authority, operator_handoff, external_controller, external_invocation, operator_launcher, late_registration | Verify permitted origins and custody across issuance and invocation |
| 4 | resource_evidence, stage_runtime, stage_finalization | Measure settlement and finalization together with the controller from batch 3 |
| 5 | runtime_environment, saved_corpus, intent_ranking_receipts | Resolve remaining consumers, archived issuance and reuse accounting |
| Regression | band_companion, gate_calculation | Preserve both qualified witnesses |

No retirement is authorized by this inventory. Batch ordering is a scheduling
preference. No new hard edges are introduced.

## Convergence and release

- After O04 and O05, G01 #936 compares the same captured inputs through
  public Python reference and packaged native paths. Cover every adapter,
  ranking, scope and sensitive access, filters, errors, cache, pagination,
  MCP, portal and durable transitions. Compare semantic outputs and side
  effects. Preserve raw differences. Require reviewed expectations for
  intentional deviations and zero unexplained differences. Isolate the
  temporary reference. Avoid live spend and duplicate dispatch.
- After G01 and G02, G03 #938 measures local and upstream time separately,
  CPU, memory, throughput and startup under preregistered workloads and budgets.
  Retain negative results. Small port experiments cannot qualify the release.
- After O05, O02, O08 and O06, O09 #942 switches required checks only after proving
  native replacements and failure propagation. G05 #943 follows O04, O06, G04,
  O08 and O09 with runnable installation, monitoring and rollback instructions.
- G06 #944 requires G01, G02, G03 and G05. Rehearse exact artifacts on
  isolated state including rollback. G07 #945 requires successful rehearsal
  and explicit production go/no-go. Fence writers and schedules, canary in
  stages and roll back on policy or tenancy failure, state divergence,
  duplicate spend or breached preregistered limits. Keep reversal available.
- G08 #946 follows G07, O05, O06, O08 and O09. Remove Python backend, launchers
  and mandatory tooling only after cutover acceptance. G09 #947 follows G08 and S01 and checks the
  final Rust-only release afresh including dependency and image inspection,
  isolated optional clients, complete functional gates and operator evidence.
  Close #879 only after all acceptance records are reconciled.

## Completion report

At dispatch and after integration, report accepted capabilities, owners and
resolved models, waiting work and oldest blocker, next action, CI minutes,
refreshes due to unrelated edits, peak and reclaimed storage, unexplained
differences, install matrix, rollback cases, release defects and exact staging
runs. Mark missing measurements unknown. Reforecast by batch after measuring
throughput. Do not infer percent complete from closed PRs.

The [protected x64 report](https://github.com/magnus919/SlopSearX/actions/runs/52929324251)
from artifact 18320387569 at 77bf0c78 has the same Git tree as d38741de.
It records 195 modules (170 unresolved, 20 partially reconciled, three separate,
one reconciled and one retained wire client), 123 proved rows and 178 distinct
outstanding source identities across the two named lists. The 140 coverage
handoffs are included in 178. Module and case counts overlap. This is a
planning snapshot, neither an exhaustive assertion count nor a pass for main.

For a fresh report, verify the protected producer, source, target and digest.
From the matching clean checkout run the following with REPORT pointing at
the extracted rust-evidence/O05-reconciliation.json. Use a registered storage
directory for evidence. If no matching report exists, label the last snapshot
historical and show the failed or pending run. This read-only summary never
grants acceptance.

```sh
jq -e --arg tree "$(git rev-parse 'HEAD^{tree}')" \
  --slurpfile tools docs/rust-rewrite/o08/tool-dispositions.json '
def rows(key):
  if type != "array" then error("missing rows")
  elif any(.[]; (key|type) != "string" or key == "") then error("bad identity")
  elif length != (map(key)|unique|length) then error("duplicate identity")
  else . end;
if .schema != "slopsearx-o05-reconciliation/1" or .tree != $tree or $tree == ""
  or (.proved|type) != "array" or ($tools|length) != 1
then error("wrong schema, tree or inventory") else . end
| (.modules | rows(.path)) as $modules
| (.partial | rows(.source)) as $p
| (.remaining_handoffs | rows(.source)) as $h
| ($tools[0].rows | rows(.legacy_path)) as $t
| if ($t|length) != $tools[0].original_inventory_active_rows
  then error("tool inventory drift") else . end
| {source,tree,completion,coverage_handoffs,proved_count:(.proved|length),
   modules:($modules|group_by(.status)|map({status:.[0].status,count:length,paths:map(.path)})),
   outstanding:(($p+$h)|group_by(.source)|map({source:.[0].source,reasons:map(.reason)})
     |group_by(.source|split("::")[0])|map({file:(.[0].source|split("::")[0]),count:length,cases:.})),
   tools:($t|group_by(.status)|map({status:.[0].status,count:length,items:map({legacy_path,remaining})}))}
' "${REPORT:?set REPORT to the protected reconciliation file}"
```
