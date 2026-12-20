# Offline saved and staged checkpoint commands

The workflow profile of `ssx-state-migrate` extends the
[research checkpoint operator](research-operator.md) to a drained, sanitized
Valkey image containing saved definitions, report and baseline state, event
streams and acknowledgements, and staged records, indexes and admission
mappings. It compares research and snapshot state when those keys also occur
in the image. Both profiles use an owner-only workspace and a pinned disposable
Valkey process with a private Unix socket. The [mixed-state profile](mixed-operator.md) adds
co-located retained receipts, audit, caches and authority drain controls.

Use the same command arguments and file modes as the research profile, with a
`workflows` prefix for all five commands.

```sh
"$operator" workflows inspect "$workspace" "$valkey" "$valkey_sha" drained.rdb "$drained_sha"
"$operator" workflows export "$workspace" "$valkey" "$valkey_sha" drained.rdb "$drained_sha" drained.capsule
"$operator" workflows validate "$workspace" "$valkey" "$valkey_sha" drained.capsule "$capsule_sha"
"$operator" workflows migrate "$workspace" "$valkey" "$valkey_sha" drained.capsule "$capsule_sha" forward forward.capsule
"$operator" workflows reconcile "$workspace" "$valkey" "$valkey_sha" drained.capsule "$capsule_sha" forward.capsule "$forward_sha"
```

The operator verifies key identity and absolute expiry, saved definition
revisions and report authority, staged admission and index membership, and
composition links to retained same-tenant reports, staged attempts and
snapshots. It verifies saved event identities and retains the exact stream
serialization and order. Historical events can refer to reports or definitions
that have already left the live indexes. A staged or research composition with
an unexplained missing source is outside this profile.

The saved and staged claim scripts can round timestamps when they encode
record JSON while leaving the old sorted-set scores in place. For saved
definition expiry and recent scores with a retained run, and staged expiry
scores after execution, the operator compares the exact score and its pinned
Valkey cjson encoding against the stored timestamp. Saved due and report
scores still require exact equality. A rounded match can represent multiple
original scores. The operator keeps the actual captured score and rejects a
match that would change live versus expired classification or exceed the
captured physical expiry. It checks the tenant horizon against the actual
definition index score.

A staged admission alias can physically outlive its target when a rounded
expiry truncates the retention on completion. This profile refuses that
checkpoint with `staged_alias_outlives_target`. Retain the original archive
and use the platform's controlled drain or reconciliation procedure to resolve
the outliving alias before supplying a fresh checkpoint. The operator does not
rewrite either deadline.

The profile projects only the other-version research alias and saved event
acknowledgement required by the selected direction. The captured source cursor,
consumer authority and stream tail determine the projection. A conflicting
destination cursor or longer destination expiry refuses the whole candidate.
Each write preserves the source's absolute Valkey expiry. Candidate readback
requires exact equality of every other entry. An interrupted command may
leave owned private scratch. The candidate acquires its name only after
successful readback and an atomic link. Retry the exact inputs and output name
to reconcile a publication whose response was lost.

Active or unreconciled leases, ambiguous identities, unbound indexes, unknown
keys and invalid horizons cause a refusal before publication. A retained saved
tombstone permits inspection and export. It blocks workflow rollback
publication because the legacy admission script does not consult that
tombstone. Resolve retained deletion authority before considering old writers,
including a permanent tombstone with no expiry. The operator leaves the input
archive untouched.

## Rollback after a private handoff

Use the [exclusive-writer procedure](../../adr/004-rust-valkey-authority-and-migration.md)
to drain the writer and capture the **latest** checkpoint, including accepted
native activity. Export that checkpoint, migrate it with `rollback`, then
reconcile against that export. An earlier candidate cannot reconcile against
the latest source. The receipt verifies the isolated checkpoint. Starting
a deployment, stopping production writers and approving live rollback require
the separate release procedure.

The integrated test reaps the old Valkey process before starting a new private
socket. It verifies rejection through the disconnected old writer, retains
a staged operation linked to a saved report, commits a new saved publication
and a staged transition, advances a cursor, and restores a rollback candidate
built from those latest writes. The timed case also checks restart, active
ownership refusal, duplicate publication, a lost successful response, a stale
checkpoint and a persistent tombstone. The fixtures dispatch no providers.

```sh
cargo test --locked -p ssx-infra --test g04_research operator_case::workflows::workflow_checkpoint_operator_keeps_latest_writes -- --show-output --include-ignored --exact --test-threads=1
cargo xtask check G04 --output "$SLOPSEARX_BUILD_RUN/G04.json"
```

The protected x64 job includes the native rehearsal in its existing isolated
G04 operator step. The scoped receipt is
`g04-executed-offline-workflow-operator`. An independent test-only Python
reader may verify the exact synthetic checkpoint's definition, report,
baseline, event cursor, and staged admission. Preserve the raw archive and
the separately pinned reader receipt. If a key's physical retention has
elapsed before independent replay, record the missing observation. G04
remains incomplete for production fencing, other key families, and integrated
rollout timing.
