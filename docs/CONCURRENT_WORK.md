# Concurrent work and integration

Use the issue and PR as the shared record. Authors can implement and review
changes in parallel. A designated integrator handles one ready PR at a time
against `main`.

## Claim and hand off work

- Record the owner, issue or deliverable, worktree and branch, upstream baseline
  SHA, expected write scope, dependencies, and validation plan. Use the issue or
  PR for public details and the task handoff for local paths. Check active issues
  and PRs for overlapping work before claiming a task.
- Give shared schemas, manifests, generated files, CI workflows, and migration
  contracts a single active writer when changes overlap. Land a compatible change
  to the shared contract first, then migrate consumers in parallel. Name any PR
  that must land first. Keep dependent PRs out of the ready lane until they can
  be verified against the landed prerequisite.
- Use the [agent guide](../AGENTS.md) to start from current upstream `main` and
  preserve other worktrees. Worktrees share Git metadata and can share caches,
  runner capacity, local services, and credentials. Use the existing host limits
  and [Rust build footprint rules](RUST_BUILD_FOOTPRINT.md) when using shared
  build resources.
- Hand off with the current head SHA, validation results, pending commands or
  services, and the next action. Before a takeover, confirm that the previous
  writer and any processes that can modify the branch or its artifacts have
  stopped. Inspect local changes and remote state before retrying an interrupted
  push, branch update, or merge. Preserve uncommitted and uncertain work.

## Land one ready PR at a time

1. Designate one integrator for `main` in the handoff or PR. Keep the rest of
   the ready PRs in order of readiness, subject to their declared dependencies.
   Authors can continue review and substantive fixes without refreshing their
   branches each time `main` advances.
2. Select a reviewed PR whose dependencies have landed. Record the selected
   PR head and the current tip of `main`. If the PR is behind, update only the
   selected PR through GitHub or its owning worktree. Return conflicts or changes
   to shared behavior to the owner. Recheck review state for the resulting head
   and renew review when the change or repository policy requires it.
3. Confirm `SlopSearX integration CI` and the other checks applicable to the
   change succeeded on this candidate. Record the workflow run and its tested
   revision alongside the PR head and base. The integration job covers the jobs
   in `CI`, including Python, Valkey, API contracts, the portal, and monitoring.
   Check the separate native, CodeQL, image, and scoped workflows as applicable.
   When a scoped check is needed but missing, dispatch it on the candidate if
   supported, or return the PR to its owner to obtain evidence.
4. Recheck the PR head and tip of `main` immediately before landing. If either
   changed, verify a fresh candidate. After server-side protection is active,
   GitHub's strict up-to-date check closes the race if `main` moves between this
   inspection and the merge. When authorized to land, use GitHub's normal merge
   path with the expected head guard, for example
   `gh pr merge <number> --squash --match-head-commit <validated-head-sha>`.
5. Confirm the observed merge and record its resulting SHA. Hand the lane to
   the next ready PR. If `main` regresses, pause new merges and identify the
   first failing revision. Use the normal reviewed repair or revert path.

Send failed candidates back to their owners with the PR head, base SHA, failing
job and run link. Retry only for a classified transient failure on the same
candidate. Changes to the head or base require fresh integration evidence.

## Activate server-side protection

Use the steps above in a pilot with one integration candidate. In a personal
GitHub repository, the lane is coordinated by its integrator. GitHub's native
merge queue requires an organization-owned repository. [GitHub merge queue eligibility](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue#who-can-use-this-feature)

1. Land the CI workflow and observe the `SlopSearX integration CI` result on
   regular PRs. Confirm it fails when a prerequisite fails or is skipped and
   that a cancelled candidate cannot satisfy it. Keep the workflow unfiltered
   for PRs to `main`, and add any new mandatory CI job to its `needs` list.
2. Review the current native workflow failures before rollout. Establish a
   healthy baseline and identify which always-running native and security
   checks also belong in branch protection. Preserve each scoped workflow's
   evidence requirements. For a bot-created release or maintenance PR, approve
   pending workflow runs after inspecting the diff. If an older bot PR has no
   runs, refresh the branch through the normal GitHub branch update or reopen
   the PR to request checks. Experiment-only PRs follow the signed-commit and
   required-check procedure in the [experiment guide](experiments/README.md).
   [Workflow runs for automation-created PRs](https://docs.github.com/en/actions/concepts/security/github_token#when-github_token-triggers-workflow-runs)
3. Protect the exact `main` branch with PR-only updates, strict up-to-date
   status checks, and enforcement for administrators. Require
   `SlopSearX integration CI` from GitHub Actions and the other agreed checks.
   Preserve existing review protections and force-push and deletion restrictions.
   Capture the previous settings so the maintainer can restore them if the
   pilot prevents legitimate work from landing.
4. Exercise a passing PR and two conflicting-in-behavior PRs that pass
   individually. Land the first and verify the second cannot land with stale
   results. Update the second against the new `main` and verify its combined
   failure blocks the merge. Use a disposable protected branch with equivalent
   checks for destructive or deliberately failing scenarios.

Record ready-to-merged time, runner wait, refreshes, candidate failures, and CI
reruns per landed PR during the pilot. Use those measurements to decide whether
integration or review is limiting throughput. If the repo later moves to an
eligible organization, wire every required workflow to `merge_group` and
validate on actual queue candidates before requiring the queue. Start with one
candidate, one PR per merge, and **Only merge non-failing pull requests** enabled.
[GitHub merge queue configuration](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue#configuring-continuous-integration-ci-workflows-for-merge-queues)
