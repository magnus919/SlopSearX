#!/usr/bin/env bash
# Run one scoped synthetic fixture using the existing Foundation compiler and
# private Valkey installation. All fixture work happens after isolation.
set -euo pipefail
umask 077

case "${1-identity}" in
  identity)
    suffix=identity
    target=g04_identity
    test_name=g04_identity_handoff_restart_and_rollback
    marker=G04_IDENTITY
    schema=g04-private-identity-handoff/1
    scope=private-identity-fixture
    ;;
  final-state)
    suffix=final-state
    target=g04_final_state
    test_name=g04_final_state_handoff
    marker=G04_FINAL_STATE
    schema=g04-private-final-state/1
    scope=private-final-state-fixture
    ;;
  research-operator)
    suffix=research-operator
    target=g04_research
    test_name=operator_case::research_checkpoint_operator_keeps_latest_writes
    marker=G04_RESEARCH_OPERATOR
    schema=g04-research-operator/1
    scope=private-research-checkpoint-operator
    ;;
  saved-lease)
    suffix=saved-lease
    target=g04_saved_workflows
    test_name=lease_handover::saved_schedule_lease_handover
    marker=G04_SAVED_LEASE_HANDOVER
    schema=g04-saved-lease-handover/1
    scope=private-saved-lease-handover
    ;;
  *) exit 2 ;;
esac
evidence=target/rust-evidence/partitions/runtime
test -d "$evidence"
test "$RUNNER_ARCH" = X64
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
printf '%s  %s\n' "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" "$SLOPSEARX_TEST_VALKEY_SERVER" | sha256sum --check

cargo test --locked -p ssx-infra --test "$target" --no-run --message-format=json-render-diagnostics \
  > "$evidence/G04-$suffix-build.jsonl"
test_bin=$(jq -ser --arg target "$target" '
  [.[] | select(.reason == "compiler-artifact" and .target.name == $target
    and (.target.kind | index("test") != null) and .executable != null) | .executable]
  | if length == 1 then .[0] else error("expected one exact G04 test executable") end
' "$evidence/G04-$suffix-build.jsonl")
test -x "$test_bin"
operator_sha256=
legacy_lua_sha256=
legacy_python_sha256=
if [[ "$suffix" == research-operator ]]; then
  operator_bin=$(jq -ser '
    [.[] | select(.reason == "compiler-artifact" and .target.name == "ssx-state-migrate"
      and .target.kind == ["bin"] and .profile.test == false and .executable != null) | .executable]
    | if length == 1 then .[0] else error("expected one exact migration operator executable") end
  ' "$evidence/G04-$suffix-build.jsonl")
  test -x "$operator_bin"
  operator_sha256=$(sha256sum "$operator_bin" | cut -d ' ' -f 1)
  legacy_source=slopsearx/research_store.py
  legacy_lua=crates/ssx-infra/src/valkey/scripts/research_idempotent_create_script.lua
  cmp "$legacy_source" <(git show "577973146b9c78c212dc6005a603156eb9cd65d7:$legacy_source")
  # Preserve the leading line break after the Python opening delimiter.
  awk '/^_IDEMPOTENT_CREATE_SCRIPT = """$/ { in_script=1; print ""; next }
       in_script && /^"""$/ { exit }
       in_script { print }' "$legacy_source" | cmp - "$legacy_lua"
  legacy_lua_sha256=$(sha256sum "$legacy_lua" | cut -d ' ' -f 1)
  legacy_python_sha256=$(sha256sum "$legacy_source" | cut -d ' ' -f 1)
fi
original_python=
if [[ "$suffix" == saved-lease ]]; then
  original_python=${G04_ORIGINAL_PYTHON:?}
  test -x "$original_python"
  original_baseline=577973146b9c78c212dc6005a603156eb9cd65d7
  original_paths=(slopsearx/saved_store.py slopsearx/saved_models.py slopsearx/saved_events.py)
  for path in "${original_paths[@]}"; do
    cmp "$path" <(git show "$original_baseline:$path")
  done
  legacy_sources=$(sha256sum "${original_paths[@]}" | jq -Rn '[inputs | split("  ") | {(.[1]): .[0]}] | add')
  original_peer_sha256=$(sha256sum docs/rust-rewrite/g04/saved-lease-original-peer.py | cut -d ' ' -f 1)
fi
test_root=$(mktemp -d "$RUNNER_TEMP/g04.XXXXXX")
trap 'rm -rf -- "$test_root"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Create a disposable namespace as the hosted runner's permitted sudo
# helper. Drop to the runner UID/GID before opening the fixture test.
host_net=$(/usr/bin/readlink /proc/self/ns/net)
runner_uid=$(/usr/bin/id -u)
runner_gid=$(/usr/bin/id -g)
test "$runner_uid" -ne 0
sudo -n /usr/bin/unshare --net -- /bin/bash -ceu '
  host_net=$1
  uid=$2
  gid=$3
  shift 3
  test "$host_net" != "$(/usr/bin/readlink /proc/self/ns/net)"
  /usr/sbin/ip link set lo up
  exec /usr/bin/setpriv --reuid "$uid" --regid "$gid" --clear-groups \
    --bounding-set=-all --inh-caps=-all --ambient-caps=-all -- /usr/bin/bwrap "$@"
' bash "$host_net" "$runner_uid" "$runner_gid" \
  --unshare-user --unshare-pid --disable-userns --cap-drop ALL --clearenv \
  --new-session --die-with-parent --ro-bind / / \
  --proc /proc --dev /dev --bind "$test_root" "$test_root" --chdir "$PWD" \
  --setenv PATH /usr/bin:/bin --setenv TMPDIR "$test_root" \
  --setenv G04_ORIGINAL_PYTHON "$original_python" \
  --setenv SLOPSEARX_TEST_TEMP_ROOT "$test_root" \
  --setenv SLOPSEARX_TEST_VALKEY_SERVER "$SLOPSEARX_TEST_VALKEY_SERVER" \
  --setenv SLOPSEARX_TEST_VALKEY_SERVER_SHA256 "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" \
  -- \
  /bin/bash -ceu '
    net=$(/usr/bin/readlink /proc/self/ns/net)
    test "$net" != "$1"
    test "$(/usr/bin/id -u)" = "$4"
    test "$(awk -F: '\''NR>2 {gsub(/[[:space:]]/,"",$1); print $1}'\'' /proc/net/dev)" = lo
    grep -Eq "^CapEff:[[:space:]]*0+$" /proc/self/status
    printf "G04_PRIVATE_NETWORK %s\n" "$net"
    "$2" --exact "$3" --ignored --show-output --test-threads=1
    if [[ "$5" == research-operator ]]; then
      "$2" --exact operator_case::workflows::workflow_checkpoint_operator_keeps_latest_writes \
        --ignored --show-output --test-threads=1
      "$2" --exact operator_case::mixed::mixed_checkpoint_operator_preserves_dispositions \
        --ignored --show-output --test-threads=1
    fi
  ' bash "$host_net" "$test_bin" "$test_name" "$runner_uid" "$suffix" | tee "$evidence/G04-$suffix.log"
test "$(grep -Fxc "test $test_name ... ok" "$evidence/G04-$suffix.log")" = 1
test "$(grep -c '^G04_PRIVATE_NETWORK net:' "$evidence/G04-$suffix.log")" = 1
test "$(grep -c "^$marker " "$evidence/G04-$suffix.log")" = 1
test_sha256=$(sha256sum "$test_bin" | cut -d ' ' -f 1)
if [[ "$suffix" == research-operator ]]; then
  test "$(sha256sum "$operator_bin" | cut -d ' ' -f 1)" = "$operator_sha256"
  test "$(sha256sum "$legacy_lua" | cut -d ' ' -f 1)" = "$legacy_lua_sha256"
  test "$(sha256sum "$legacy_source" | cut -d ' ' -f 1)" = "$legacy_python_sha256"
  sed -n "s/^$marker //p" "$evidence/G04-$suffix.log" | jq -e \
    --arg schema "$schema" --arg scope "$scope" --arg source "$GITHUB_SHA" \
    --arg test_sha256 "$test_sha256" --arg operator_sha256 "$operator_sha256" \
    --arg legacy_lua_sha256 "$legacy_lua_sha256" --arg legacy_python_sha256 "$legacy_python_sha256" \
    --arg valkey_sha256 "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" '
      select(.schema == $schema and .operator_sha256 == $operator_sha256
        and .legacy_original_script_sha256 == $legacy_lua_sha256
        and .commands == ["inspect","export","validate","migrate","reconcile"]
        and .source_job_count == 2 and .source_snapshot_count == 1 and .retained_index_count == 4
        and .retained_ready_cursor_count == 2
        and .unsettled_charged_attempts == 1 and .forward_aliases == 1 and .rollback_aliases == 1
        and .external_provider_calls == 0 and .production_promotion == false)
      | {source:$source,test_sha256:$test_sha256,valkey_sha256:$valkey_sha256,
         legacy_python_sha256:$legacy_python_sha256,
         network_namespace:"loopback-interface-only",scope:$scope,result:.}
    ' > "$evidence/G04-$suffix.json"
  workflow_test=operator_case::workflows::workflow_checkpoint_operator_keeps_latest_writes
  test "$(grep -Fxc "test $workflow_test ... ok" "$evidence/G04-$suffix.log")" = 1
  test "$(grep -c '^G04_WORKFLOW_OPERATOR ' "$evidence/G04-$suffix.log")" = 1
  sed -n 's/^G04_WORKFLOW_OPERATOR //p' "$evidence/G04-$suffix.log" | jq -e \
    --arg source "$GITHUB_SHA" --arg test_sha256 "$test_sha256" --arg operator_sha256 "$operator_sha256" \
    --arg valkey_sha256 "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" '
      select(.schema == "g04-workflow-operator/1" and .scope == "private-saved-staged-workflows"
        and .operator_sha256 == $operator_sha256 and .external_provider_calls == 0
        and .production_promotion == false and .legacy_writer_started_on_rollback == false
        and .forward_acknowledgements == 1 and .rollback_acknowledgements == 1)
      | {source:$source,test_sha256:$test_sha256,valkey_sha256:$valkey_sha256,
         network_namespace:"loopback-interface-only",scope:.scope,result:.}
    ' > "$evidence/G04-workflow-operator.json"
  mixed_test=operator_case::mixed::mixed_checkpoint_operator_preserves_dispositions
  test "$(grep -Fxc "test $mixed_test ... ok" "$evidence/G04-$suffix.log")" = 1
  test "$(grep -c '^G04_MIXED_OPERATOR ' "$evidence/G04-$suffix.log")" = 1
  sed -n 's/^G04_MIXED_OPERATOR //p' "$evidence/G04-$suffix.log" | jq -e \
    --arg source "$GITHUB_SHA" --arg test_sha256 "$test_sha256" --arg operator_sha256 "$operator_sha256" \
    --arg valkey_sha256 "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" '
      select(.schema == "g04-mixed-operator/1" and .scope == "private-mixed-state-checkpoint"
        and .operator_sha256 == $operator_sha256 and .external_provider_calls == 0
        and .production_promotion == false and .unknown_charged_attempts == 1
        and .forward.observations.mixed == .source.observations.mixed
        and .reverse.observations.mixed == .latest.observations.mixed
        and .forward.aliases_added == 1 and .reverse.aliases_added == 1
        and .forward.acknowledgement_aliases_projected == 1
        and .reverse.acknowledgement_aliases_projected == 1
        and .rollback_native_mutation_replay == true
        and .old_writer_readiness.old_native_channel_refused == true
        and .old_writer_readiness.receipt.status == "retained_saved_pause_outcomes_resolved"
        and .old_writer_readiness.receipt.observations.mixed.kinds.saved_control_receipt == 1
        and .old_writer_readiness.receipt.observations.mixed.pending_mutations == 0
        and .old_writer_readiness.resolved_revision == (.old_writer_readiness.expected_revision + 1)
        and .writer_contest.first_process_reserved == true
        and .writer_contest.owner_terminated_by_signal == 9
        and .writer_contest.competing_process_denied_before_kill == true
        and .writer_contest.competing_process_denied_after_kill == true
        and .disconnections == {old:true,native:true,reverse:true}
        and (.generation_roles | keys) == ["native","native_after_restart","old","reverse","reverse_after_restart"]
        and (.generation_roles | [.[]] | unique | length) == 5
        and (.retrieval_score_projections | map(.direction)) == ["down","up"]
        and .source.observations.mixed.retained_receipts_without_snapshot == 1
        and .latest.observations.mixed.retained_receipts_without_snapshot == 1
        and (.retained_after_physical_expiry_reader_input.physical_deadlines | length) == 4
        and (.prepublication_interruption as $interrupted
          | $interrupted.operator_signal == 9
          and $interrupted.output_absent_before_kill and $interrupted.output_absent_after_kill
          and $interrupted.input_capsule_sha256 == .latest.sha256
          and $interrupted.input_capsule_after_sha256 == .latest.sha256
          and ($interrupted.source_rdb_sha256 | test("^[0-9a-f]{64}$"))
          and $interrupted.source_rdb_after_sha256 == $interrupted.source_rdb_sha256
          and $interrupted.private_projection.status == "inspected"
          and $interrupted.private_projection.authority == "offline_nonpromoting"
          and $interrupted.private_projection.scope == "mixed-state-v1"
          and ($interrupted.private_projection.sha256 | test("^[0-9a-f]{64}$"))
          and $interrupted.private_projection.sha256 != $interrupted.source_rdb_sha256
          and $interrupted.private_projection.observations == .reverse.observations)
        and (.controls | length) == 21
        and (.controls | index("prepublication_interruption_retry")) != null)
      | {source:$source,test_sha256:$test_sha256,valkey_sha256:$valkey_sha256,
         network_namespace:"loopback-interface-only",scope:.scope,result:.}
    ' > "$evidence/G04-mixed-operator.json"
elif [[ "$suffix" == saved-lease ]]; then
  for path in "${original_paths[@]}"; do
    cmp "$path" <(git show "$original_baseline:$path")
  done
  test "$(sha256sum docs/rust-rewrite/g04/saved-lease-original-peer.py | cut -d ' ' -f 1)" = "$original_peer_sha256"
  sed -n "s/^$marker //p" "$evidence/G04-$suffix.log" | jq -e \
    --arg schema "$schema" --arg scope "$scope" --arg source "$GITHUB_SHA" \
    --arg test_sha256 "$test_sha256" --arg valkey_sha256 "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" \
    --arg original_baseline "$original_baseline" --argjson legacy_sources "$legacy_sources" \
    --arg original_peer_sha256 "$original_peer_sha256" '
      select(.schema == $schema and .tenant == "g04:saved" and .saved_id == "saved-g04-active"
        and .revision == 1 and .external_provider_calls == 0 and .production_promotion == false
        and (.generations | unique | length) == 3
        and .leases.native_deadline_ms == .leases.native_restarted_deadline_ms
        and .leases.original_deadline_ms == .leases.original_restored_deadline_ms
        and ([.leases.native_sha256,.leases.original_sha256,.leases.recovered_sha256] | unique | length) == 3
        and .native_expired_original_single_claim and .original_expired_native_single_claim
        and .live_original_and_native_contenders_refused and .stale_native_mutations_refused
        and .stale_original_mutations == {renewed:false,released:false,published:false}
        and .no_stale_report and .recovered_native_report_count == 1)
      | {source:$source,test_sha256:$test_sha256,valkey_sha256:$valkey_sha256,
         original_baseline:$original_baseline,legacy_sources:$legacy_sources,original_peer_sha256:$original_peer_sha256,
         network_namespace:"loopback-interface-only",scope:$scope,result:.}
    ' > "$evidence/G04-$suffix.json"
else
  sed -n "s/^$marker //p" "$evidence/G04-$suffix.log" | jq -e \
    --arg schema "$schema" --arg scope "$scope" --arg source "$GITHUB_SHA" --arg test_sha256 "$test_sha256" \
    --arg valkey_sha256 "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" '
      select(.schema == $schema
        and .external_provider_calls == 0 and .production_fencing_tested == false
        and .legacy_reader_executed == false)
      | {source:$source,test_sha256:$test_sha256,valkey_sha256:$valkey_sha256,
         network_namespace:"loopback-interface-only",scope:$scope,result:.}
    ' > "$evidence/G04-$suffix.json"
fi
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
test -z "$(find "$test_root" -mindepth 1 -maxdepth 1 -print -quit)"
