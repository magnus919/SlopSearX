#!/bin/bash
set -euo pipefail

evidence=$1
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
test "$(uname -s)" = Linux
test "$(id -u)" -ne 0
case "$evidence" in target/rust-evidence/partitions/runtime/O07-operator) ;; *) exit 1 ;; esac
mkdir -p "$evidence"
test_name=positive::shipped_operator_executes_complete_registered_stage_with_synthetic_peers
refusal_cases=(
  saved_development_answer_commands_require_native_and_late_registration_pins
  guarded_driver_inspection_refuses_saved_development_before_checkout
)
composed_cases=(
  positive::shipped_operator_composes_both_live_profiles_through_answer_execution
  positive::shipped_operator_imports_saved_development_and_executes_fresh_selector_and_answers
  positive::evaluation::signed_evaluation_and_finalization_match_original_oracle_in_isolation
)
live_cases=(
  positive::live_profiles::profile_one_acquires_complete_inputs_and_stops_on_an_ordinary_failure
  positive::live_profiles::profile_two_acquires_complete_inputs_and_continues_only_after_ordinary_failure
  positive::live_profiles::nonfrozen_acquisition_refuses_wrong_permit_reused_lease_and_stale_clock_without_dispatch
  positive::live_profiles::accounted_profile_one_distinguishes_known_failure_and_unresolved_dispatch
)
target_debug="$PWD/target/debug"
test -d "$target_debug"
test "$(realpath -e -- "$target_debug")" = "$target_debug"
test_root=$(mktemp -d "$RUNNER_TEMP/o07-operator.XXXXXX")
gate_started=0
gate_finished=0
gate_retirement_attempted=0
cleanup() {
  local status=$?
  if (( gate_finished && ! gate_retirement_attempted )); then
    if ! retire_gate_outputs && (( status == 0 )); then
      status=1
    fi
  fi
  if (( ! gate_started || gate_finished )); then
    if rm -rf -- "$test_root" && test ! -e "$test_root"; then
      if (( gate_finished )) && ! record_gate_storage after_scratch_retirement && (( status == 0 )); then
        status=1
      fi
    elif (( status == 0 )); then
      status=1
    fi
  else
    echo "O07 child may still be active; leave its scratch to runner cleanup" >&2
  fi
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
# Synthetic grading repeatedly verifies retained bytes under a fixed deadline.
# Optimize only ssx-infra and keep its test assertions. Strip linked debuginfo
# to stay within the executable custody bound. Reuse this config in the
# private full gate so Cargo can reuse compatible package artifacts.
ssx_infra_profile="$test_root/ssx-infra-profile.toml"
cat > "$ssx_infra_profile" <<'TOML'
[profile.test.package.ssx-infra]
opt-level = 1
debug = 0
debug-assertions = true
strip = "debuginfo"
TOML
# This runner step is the only writer to this target during qualification.
# Preserve pre-existing files, pinned tools, and native build directories.
# Build scripts can use a directory as a marker that extraction is complete.
# The isolated compilation also retires its private incremental cache.
inventory_gate_outputs() {
  {
    for directory in .fingerprint deps; do
      path="$target_debug/$directory"
      test ! -L "$path" || exit 1
      if test -e "$path"; then
        test -d "$path" || exit 1
        find "$path" -xdev -type f -print0 || exit 1
      fi
    done
  } | LC_ALL=C sort -z
}

record_gate_storage() {
  local allocated available private_incremental=0
  allocated=$(du -skx "$target_debug" | cut -f1) || return
  available=$(df -Pk "$target_debug" | awk 'NR == 2 { print $4 }') || return
  if test -d "$test_root/full-gate/incremental"; then
    private_incremental=$(du -skx "$test_root/full-gate/incremental" | cut -f1) || return
  fi
  [[ "$allocated" =~ ^[0-9]+$ && "$available" =~ ^[0-9]+$ && "$private_incremental" =~ ^[0-9]+$ ]] || return 1
  printf '%s\t%s\t%s\t%s\n' "$1" "$allocated" "$available" "$private_incremental" |
    tee -a "$evidence/O07-full-storage.tsv"
}

retire_gate_outputs() {
  gate_retirement_attempted=1
  # The integration harness must still match its original pin. Cargo can
  # relink the root tool aliases during the full gate. Pin their current
  # bytes across retirement without replacing the early qualifier receipt.
  head -n 1 "$evidence/binary-pins.txt" | sha256sum --check - || return
  sha256sum "$test_bin" "$operator" "$parser" "$verifier" > "$gate_root/retirement-pins.txt" || return
  {
    cat "$test_root/before-qualifier.z" || return
    printf '%s\0' "$test_bin"
  } | LC_ALL=C sort -zu > "$gate_root/qualifier-keep.z" || return
  record_gate_storage after_gate || return
  inventory_gate_outputs > "$gate_root/after.z" || return
  LC_ALL=C comm -z -13 "$gate_root/qualifier-keep.z" "$gate_root/after.z" > "$gate_root/new.z" || return
  LC_ALL=C comm -z -12 "$gate_root/qualifier-keep.z" "$gate_root/after.z" > "$gate_root/keep.z" || return
  if test -s "$gate_root/new.z"; then
    # Refuse paths whose ancestry changed or which resolve through symlinks.
    xargs -0 realpath -ez -- < "$gate_root/new.z" | LC_ALL=C sort -z > "$gate_root/resolved.z" || return
    cmp "$gate_root/new.z" "$gate_root/resolved.z" || return
  fi
  gzip -cn "$gate_root/new.z" > "$evidence/O07-full-retired-paths.z.gz" || return
  if test -s "$gate_root/new.z"; then
    xargs -0 rm -- < "$gate_root/new.z" || return
  fi
  inventory_gate_outputs > "$gate_root/retired.z" || return
  cmp "$gate_root/keep.z" "$gate_root/retired.z" || return
  sha256sum --check "$gate_root/retirement-pins.txt" || return
  record_gate_storage after_retirement
}

printf '%s\n' $'phase\ttarget_debug_kib\tfilesystem_available_kib\tprivate_incremental_kib' > "$evidence/O07-full-storage.tsv"
record_gate_storage before_qualifier
inventory_gate_outputs > "$test_root/before-qualifier.z"
cargo test --config "$ssx_infra_profile" --locked -p ssx-infra --test coverage_operator_inputs --no-run \
  --message-format=json-render-diagnostics > "$evidence/build.jsonl"
test_bin=$(jq -ser '
  [.[] | select(.reason == "compiler-artifact" and .target.name == "coverage_operator_inputs"
    and (.target.kind | index("test") != null) and .executable != null) | .executable]
  | if length == 1 then .[0] else error("expected one exact coverage operator test binary") end
' "$evidence/build.jsonl")
binary_dir=$(dirname "$(dirname "$test_bin")")
test "$binary_dir" = "$target_debug"
test "$(realpath -e -- "$test_bin")" = "$test_bin"
operator="$binary_dir/ssx-coverage-replay"
parser="$binary_dir/ssx-atom-parser"
verifier="$binary_dir/ssx-coverage-evidence"
test -x "$operator" && test -x "$parser" && test -x "$verifier"
for product in "$operator" "$verifier"; do
  jq -se --arg path "$product" --arg name "${product##*/}" '
    [.[] | select(.reason == "compiler-artifact" and .target.name == $name
      and (.target.kind | index("bin") != null) and .profile.test == false
      and .executable == $path)] | length == 1
  ' "$evidence/build.jsonl" > /dev/null
done
sha256sum "$test_bin" "$operator" "$parser" "$verifier" > "$evidence/binary-pins.txt"
jq -se --arg source "$GITHUB_SHA" --arg path "$verifier" \
  --arg sha256 "$(sha256sum "$verifier" | cut -d ' ' -f 1)" \
  --argjson bytes "$(stat -c '%s' "$verifier")" '
  [.[] | select(.reason == "compiler-artifact" and .target.name == "ssx-coverage-evidence"
    and (.target.kind | index("bin") != null) and .profile.test == false and .executable == $path)]
  | if length == 1 and (.[0].profile | has("debuginfo"))
      and (.[0].profile.debuginfo == 0 or .[0].profile.debuginfo == null)
      and .[0].profile.opt_level == "1" and .[0].profile.debug_assertions == true
      and $bytes > 0 and $bytes <= 268435456
    then {source_revision:$source, executable:$path, executable_sha256:$sha256,
      executable_bytes:$bytes, profile:.[0].profile}
    else error("expected one optimized, stripped O08 verifier image with assertions within its custody size limit")
    end
' "$evidence/build.jsonl" > "$evidence/O08-verifier-image.json"
mkdir -m 700 "$test_root/tmp" "$test_root/retained" "$test_root/empty-accounting"
progress_harness_log="$evidence/frozen-grading-progress-harness.log"
TMPDIR="$test_root/tmp" cargo test --config "$ssx_infra_profile" --locked --offline \
  -p ssx-infra --test frozen_grading_progress_harness -- --test-threads=1 \
  2>&1 | tee "$progress_harness_log"
test "$(grep -Fxc 'test progress_journal_child_writer ... ok' "$progress_harness_log")" = 1
test "$(grep -Fxc 'test synced_progress_survives_writer_process_exit ... ok' "$progress_harness_log")" = 1
test "$(grep -Ec '^test result: ok[.] 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in [0-9]+([.][0-9]+)?s$' "$progress_harness_log")" = 1
zero_case=linux::acquisition::accounting::tests::sealed_zero_dispatch_distinguishes_empty_from_missing_private_payload
SSX_O08_EMPTY_ARCHIVE="$test_root/empty-accounting" SSX_O08_TEST_OPERATOR="$operator" \
  cargo test --config "$ssx_infra_profile" --locked --offline -p ssx-infra --bin ssx-coverage-evidence "$zero_case" -- --exact --ignored \
  2>&1 | tee "$evidence/O08-sealed-zero.log"
test "$(grep -Fxc "test $zero_case ... ok" "$evidence/O08-sealed-zero.log")" = 1
retained_publication_case=custody::tests::exact_retained_publication_does_not_need_a_staging_file
TMPDIR="$test_root/tmp" \
  cargo test --config "$ssx_infra_profile" --locked --offline -p ssx-infra --bin ssx-coverage-evidence "$retained_publication_case" -- --exact \
  2>&1 | tee "$evidence/O08-retained-publication.log"
test "$(grep -Fxc "test $retained_publication_case ... ok" "$evidence/O08-retained-publication.log")" = 1
# This build observation is produced outside the issuing and verifying CLI.
# The custodian pins its exact bytes when preparing each isolated fixture reservation.
(
  umask 077
  jq -n --arg revision "$GITHUB_SHA" \
    --arg binary "$(sha256sum "$operator" | cut -d ' ' -f 1)" \
    --argjson bytes "$(stat -c '%s' "$operator")" \
    --arg rustc "$(rustc --version)" --arg cargo "$(cargo --version)" \
    --arg target "$(rustc -vV | sed -n 's/^host: //p')" \
    --arg lock "$(sha256sum Cargo.lock | cut -d ' ' -f 1)" \
    '{schema:"slopsearx-o08-locked-build/1",source_revision:$revision,binary_sha256:$binary,
      binary_bytes:$bytes,binary_target:"ssx-coverage-replay",rustc:$rustc,cargo:$cargo,target:$target,lockfile_sha256:$lock,locked:true}' \
    > "$test_root/o08-locked-build.json"
)

printf '%s\n' '127.0.0.1 localhost api.github.com export.arxiv.org api.openalex.org en.wikipedia.org candidate.example api.typesafe.ai' > "$test_root/hosts"
host_netns=$(/usr/bin/readlink /proc/self/ns/net)
uid=$(/usr/bin/id -u)
gid=$(/usr/bin/id -g)
node=$(command -v node)
test -x "$node"
# The runtime job already installs the guarded bwrap setup used by O04.
# The Cargo binaries remain under the read-only root. The fixture tree is the
# only writable bind here and supplies the negative executable-mount control.
# Root changes only the disposable network before dropping all capabilities.
run_protected_fixtures() {
  local limit=$1
  shift
  timeout --kill-after=10s "$limit" sudo -n /usr/bin/unshare --net -- /bin/bash -ceu '
  host_netns=$1
  uid=$2
  gid=$3
  shift 3
  test "$host_netns" != "$(/usr/bin/readlink /proc/self/ns/net)"
  /usr/sbin/ip link set lo up
  /usr/sbin/sysctl -qw net.ipv4.ip_unprivileged_port_start=443
  exec /usr/bin/setpriv --reuid "$uid" --regid "$gid" --clear-groups     --bounding-set=-all --inh-caps=-all --ambient-caps=-all -- /usr/bin/bwrap "$@"
' bash "$host_netns" "$uid" "$gid"   --unshare-user --unshare-pid --disable-userns --cap-drop ALL --clearenv   --new-session --die-with-parent --ro-bind / /   --proc /proc --dev /dev --bind "$test_root" "$test_root"   --ro-bind "$test_root/hosts" /etc/hosts --chdir "$PWD"   --setenv PATH /usr/bin:/bin   --setenv TMPDIR "$test_root/tmp"   --setenv SLOPSEARX_TEST_TEMP_ROOT "$test_root/tmp"   --setenv SSX_O07_EVIDENCE "$test_root/retained" --setenv SSX_O08_LOCKED_BUILD "$test_root/o08-locked-build.json"   --setenv SSX_O07_HOST_NETNS "$host_netns"   --setenv SSX_O07_RUNNER_UID "$uid"   --setenv SSX_O07_NODE "$node" --   /bin/bash -ceu '
  test_bin=$1
  refusal_count=$2
  shift 2
  for ((i=0; i<refusal_count; i++)); do
    "$test_bin" --exact "$1" --test-threads=1 --show-output
    shift
  done
  for name in "$@"; do
    "$test_bin" --exact "$name" --ignored --test-threads=1 --show-output
  done
' bash "$test_bin" "$@"
}

fixture_status=0
run_protected_fixtures 25m "${#refusal_cases[@]}" "${refusal_cases[@]}" "$test_name" "${live_cases[@]}" "${composed_cases[@]}" "positive::grader_host::shipped_grader_uses_one_shot_synthetic_host_with_terminal_controls" |
  tee "$evidence/test.log" || fixture_status=$?

# Keep the existing profile suite's cumulative budget and independently bound
# the new signed-controller grading case.
frozen_grader_test=positive::shipped_frozen_stage_closes_blinded_grades_with_synthetic_peers
frozen_grader_status=0
run_protected_fixtures 15m 0 "$frozen_grader_test" |
  tee "$evidence/frozen-grader-test.log" || frozen_grader_status=$?
grader_proof="$test_root/retained/O08-synthetic-grader.json"
if test -s "$grader_proof"; then
  cp "$grader_proof" "$evidence/"
fi
# Keep the completed O08 proof even if a later fixture case fails.
if test "$(grep -Fxc "test $test_name ... ok" "$evidence/test.log")" = 1; then
  o08="$test_root/retained/O08-selector-evidence"
  jq -e --arg source "$GITHUB_SHA" \
    --arg operator "$(sha256sum "$operator" | cut -d ' ' -f 1)" \
    --arg verifier "$(sha256sum "$verifier" | cut -d ' ' -f 1)" '
    .schema == "slopsearx-o08-selector-proof/1" and .source_revision == $source
    and .binary_sha256 == $operator and .verifier_sha256 == $verifier
    and .image_custody == "verified-running-image-on-read-only-mount"
    and .writable_operator_mount_refused == true and .substituted_operator_digest_refused == true
    and .accepted == true and .rejected == true and .inconclusive == true and .corrupt_pin_refused == true
    and .substituted_output_refused_after_rehash == true and .private_network_verified == true
    and .symlink_reservation_refused == true and .overlong_observation_refused == true
    and .git_config_refusals == {
      "promisor":true,"partial-clone":true,"partial-filter":true,"include":true,"external-filter":true,
      "active-worktree-config":true,"enabled-sparse-setting":true,"unknown-inert-setting":true,
      "missing-inert-setting":true,"duplicate-inert-setting":true,"symlink-worktree-config":true,"foreign-gitdir":true
    }
    and (.inactive_worktree_config_present | type) == "boolean"
    and (.forbidden_reservation_mode.result == "rejected"
      or .forbidden_reservation_mode.result == "setup_inconclusive")
    and .wire_before_sha256 == .wire_after_sha256
    and .issuer_authenticated == false and .production_authority == false
  ' "$o08/summary.json" > /dev/null
  cp -R "$o08" "$evidence/"
fi
for file in O08-evaluation-cases.json O08-synthetic-finalization.json O08-evaluation-case-files O08-native-profile2 O08-frozen-settlement O08-frozen-grading; do
  if test -e "$test_root/retained/$file"; then
    cp -R "$test_root/retained/$file" "$evidence/"
  fi
done
if (( fixture_status )); then
  exit "$fixture_status"
fi
if (( frozen_grader_status )); then
  exit "$frozen_grader_status"
fi
test "$(grep -Fxc "test $frozen_grader_test ... ok" "$evidence/frozen-grader-test.log")" = 1
for name in "${refusal_cases[@]}"; do
  test "$(grep -Fxc "test $name ... ok" "$evidence/test.log")" = 1
done
test "$(grep -Fxc "test $test_name ... ok" "$evidence/test.log")" = 1
jq -e --arg source "$GITHUB_SHA" '
  .schema == "slopsearx-o08-frozen-settlement-proof/1" and .status == "passed"
  and .source_revision == $source and .one_shot_replay_refused == true
  and .substituted_request_refused == true and .unknown_wire_refused == true
  and .reordered_wire_refused == true and .missing_terminal_refused == true
  and .wire_before_sha256 == .wire_after_sha256
  and .request_count > 0 and .authority_created == false and .production_authority == false
' "$evidence/O08-frozen-settlement/proof.json" > /dev/null
for phase in reference answer; do
  jq -e '
    .schema == "slopsearx-o08-frozen-grader-result/1"
    and .accounting.synthetic_dispatched > 1
    and .accounting.synthetic_dispatched == .accounting.synthetic_settled
    and (.accounting.synthetic_dispatched + .accounting.no_call) == .accounting.packets_prepared
    and .accounting.external_provider_calls == 0
  ' "$evidence/O08-frozen-grading/$phase-batch.json" > /dev/null
done
for name in "${live_cases[@]}" "${composed_cases[@]}"; do
  test "$(grep -Fxc "test $name ... ok" "$evidence/test.log")" = 1
done
for profile in 1 2; do
  jq -e --arg source "$GITHUB_SHA" --argjson profile "$profile" '
    .profile == $profile and .case == "complete" and .status == "awaiting-independent-verification"
    and .source_revision == $source and .invoked == 13 and .requests > 0
    and .non_loopback_ipv4_denied and .non_loopback_ipv6_denied and (.production_authority | not)
  ' "$test_root/retained/live-profile-$profile-complete/proof.json" > /dev/null
done
jq -e '.status == "inconclusive" and .invoked == 9' "$test_root/retained/live-profile-1-ordinary-failure/proof.json" > /dev/null
jq -e '.status == "inconclusive" and .invoked == 13' "$test_root/retained/live-profile-2-ordinary-failure/proof.json" > /dev/null
jq -e '.status == "inconclusive" and .invoked == 1' "$test_root/retained/live-profile-2-terminal-failure/proof.json" > /dev/null
for case in live-profile-1-permit-refusal live-profile-2-lease-refusal live-profile-2-clock-refusal; do
  jq -e '.dispatches == 0 and (.admission_created | not) and (.pipeline_created | not)'     "$test_root/retained/$case/denial.json" > /dev/null
done
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
jq -e --arg source "$GITHUB_SHA"   --arg test_binary "$(sha256sum "$test_bin" | cut -d ' ' -f 1)"   --arg operator "$(sha256sum "$operator" | cut -d ' ' -f 1)"   '.status == "passed" and .source_revision == $source
   and .test_sha256 == $test_binary and .operator_sha256 == $operator
   and .provenance == "loopback-fixtures"
   and .non_loopback_ipv4_denied and .non_loopback_ipv6_denied
   and (.production_authority | not) and (.quality_credit | not)
   and .acquisition > 0 and .capture > 1 and .selector > 0 and .answer == 18'   "$test_root/retained/summary.json" > /dev/null
# The witness was independently compiled from archived exact #1465 pools
# using the pinned historical Python compilers. Qualification itself runs
# the shipped Rust derivation and compares every ordered row.
witness=crates/ssx-infra/tests/coverage_operator_positive/selector-oracle-witness.json
printf '%s  %s\n' d55e610417c63efc52891a52bb6220ff68e2e4c4c1711db1c7fee210383d315f "$witness" | sha256sum --check
for label in frozen composed-live-profile-1 composed-live-profile-2 composed-saved-development; do
  case "$label" in
    frozen) retained="$test_root/retained"; mode=frozen-pool/1 ;;
    composed-saved-development) retained="$test_root/retained/$label"; mode=saved-corpus/1 ;;
    *) retained="$test_root/retained/$label"; mode=live-acquisition/1 ;;
  esac
  jq -e --arg source "$GITHUB_SHA" --arg label "$label" --arg mode "$mode" --slurpfile witness "$witness" '
    .source_revision == $source and .pool_input_mode == $mode
    and .status == "derived-awaiting-independent-admission" and .selector_dispatches == 0
    and (.authority_created | not) and (.quality_credit | not)
    and ($witness[0].operations | length) == 39
    and .operation_input_map.operations == ($witness[0].operations |
      map(select($label != "composed-live-profile-1" or .operation_id != "navigation-03-w0")))
  ' "$retained/selector-derivation.json" >/dev/null
done
cp "$test_root"/retained/*.json "$test_root/retained/wire.jsonl" "$evidence/"
cp -R "$test_root/retained/receipts" "$evidence/receipts"
for case in complete o08-known-failure o08-unresolved; do
  case "$case" in
    complete) outcome=accepted ;;
    o08-known-failure) outcome=failure ;;
    o08-unresolved) outcome=outcome_unknown ;;
  esac
  jq -e --arg source "$GITHUB_SHA" --arg outcome "$outcome" '
    .schema == "slopsearx-o08-native-acquisition-verification/1"
    and .runtime.source.git_commit == $source
    and .runtime.outcome == $outcome and .qualification.outcome == $outcome
    and .qualification.decision_timestamp_unix_ms >= .settled_unix_ms
    and .settled_unix_ms >= .runtime.clock.finished_unix_ms
    and .issuer_authenticated == true and .production_authority == false
    and .runtime.accounting.requests_reserved == 53
    and .runtime.accounting.requests_reserved == (.runtime.accounting.requests_dispatched + .runtime.accounting.requests_released)
    and .runtime.accounting.requests_dispatched == (.runtime.accounting.requests_settled + .runtime.accounting.requests_unresolved)
    and (if $outcome == "outcome_unknown" then .runtime.accounting.actual_cost.status == "unknown"
      and .runtime.accounting.requests_unresolved > 0 else .runtime.accounting.actual_cost == {"status":"known","microusd":0}
      and .runtime.accounting.requests_unresolved == 0 end)
  ' "$test_root/retained/live-profile-1-$case/O08-acquisition/verification.json" > /dev/null
  jq -e --arg outcome "$outcome" '
    .invalid_signature_refused == true and .expired_reservation_refused == true
    and .unenforceable_cap_refused == true and .substituted_permit_refused == true
    and .single_use_refusal == true and .same_stage_new_reservation_refused == true
    and .missing_archive_refused == true and .resigned_substituted_peer_request_refused == true
    and (if $outcome == "accepted" then .rehashed_native_request_refused == true
      and .normalized_equivalent_raw_target_refused == true
      and .empty_trace_with_dispatch_refused == true and .missing_trace_refused == true else true end)
    and (.permission_readback | .requested == 2432
      and (if .result == "rejected" then .path_mode == .requested and .fd_mode == .requested
        else .result == "setup_inconclusive" end))
  ' "$test_root/retained/live-profile-1-$case/O08-acquisition/controls.json" > /dev/null
done
cp -R "$test_root"/retained/live-profile-* "$evidence/"
for label in composed-live-profile-1 composed-live-profile-2 composed-saved-development; do
  jq -e --arg source "$GITHUB_SHA" --arg operator "$(sha256sum "$operator" | cut -d ' ' -f 1)" --arg label "$label" '
    .status == "passed" and .source_revision == $source and .operator_sha256 == $operator
    and .operation_count == 13 and .selector > 0 and .answer == 18
    and .non_loopback_ipv4_denied and .non_loopback_ipv6_denied
    and (.production_authority | not) and (.quality_credit | not)
    and (if $label == "composed-saved-development" then
      .pool_input_mode == "saved-corpus/1" and .acquisition == 0 and .capture == 0
    else .pool_input_mode == "live-acquisition/1" and .acquisition > 0 and .capture > 1 end)
  ' "$test_root/retained/$label/summary.json" > /dev/null
  cp -R "$test_root/retained/$label" "$evidence/"
done

# The archive fixture and comparison use the existing Python oracle. The
# shipped importer runs as a child with no PATH entries and no network routes.
oracle_python=$(command -v python3.12)
"$oracle_python" -c 'import sys; assert sys.version_info[:2] == (3, 12)'
"$oracle_python" -m venv "$test_root/oracle-bootstrap"
"$test_root/oracle-bootstrap/bin/python" -m pip install "uv==0.11.18"
UV_CACHE_DIR="$test_root/uv-cache" \
  UV_PROJECT_ENVIRONMENT="$test_root/oracle" \
  UV_PYTHON_DOWNLOADS=never \
  "$test_root/oracle-bootstrap/bin/uv" sync --locked --extra dev --no-install-project --python "$oracle_python"
"$test_root/oracle/bin/python" -c 'import sys; assert sys.version_info[:2] == (3, 12)'
saved_case=tests.test_coverage_study_core.SavedDevelopmentDifferentialTests.test_native_import_matches_historical_saved_development_contract
timeout --kill-after=10s 2m sudo -n /usr/bin/unshare --net -- /bin/bash -ceu '
  host_netns=$1
  uid=$2
  gid=$3
  shift 3
  test "$host_netns" != "$(/usr/bin/readlink /proc/self/ns/net)"
  test -z "$(/usr/sbin/ip -4 route show)"
  test -z "$(/usr/sbin/ip -6 route show)"
  exec /usr/bin/setpriv --reuid "$uid" --regid "$gid" --clear-groups \
    --bounding-set=-all --inh-caps=-all --ambient-caps=-all -- /usr/bin/bwrap "$@"
' bash "$host_netns" "$uid" "$gid" \
  --unshare-user --unshare-pid --disable-userns --cap-drop ALL --clearenv \
  --new-session --die-with-parent --ro-bind / / --proc /proc --dev /dev \
  --bind "$test_root" "$test_root" --chdir "$PWD" \
  --setenv PATH /usr/bin:/bin --setenv TMPDIR "$test_root/tmp" \
  --setenv PYTHONDONTWRITEBYTECODE 1 \
  --setenv SLOPSEARX_TEST_TEMP_ROOT "$test_root/tmp" \
  --setenv SSX_SAVED_DEVELOPMENT_BINARY "$(realpath "$operator")" -- \
  /bin/bash -ceu '
    python=$1
    "$python" -m unittest -v "$2"
    verifier=$3
    packets=$4
    root=$5
    python_oracle() {
      "$python" -c "
import hashlib
import sys
from pathlib import Path
from scripts import coverage_native_host_dispatch as oracle

def sha(raw):
    return hashlib.sha256(raw).hexdigest()

raw = Path(sys.argv[1]).read_bytes()
try:
    source = oracle._packet_output_schema(raw)
    projected = oracle._provider_output_schema(source)
except oracle.NativeHostError:
    raise SystemExit(22) from None
print(oracle._canonical({
    \"schema\": \"slopsearx-o08-provider-schema-preview/1\",
    \"profile\": \"structured-outputs-frozen-grader/1\",
    \"packet_sha256\": sha(raw),
    \"output_schema_sha256\": sha(oracle._canonical(source)),
    \"projected_schema_sha256\": sha(oracle._canonical(projected)),
    \"projected_schema\": projected,
}).decode())
" "$1"
    }
    preview() {
      /usr/bin/env -i "$verifier" preview-provider-schema --packet "$1" --packet-sha256 "$2"
    }
    for name in answer card source bounded-and-pruned; do
      packet="$packets/$name.json"
      test -s "$packet"
      digest=$(/usr/bin/sha256sum "$packet")
      python_oracle "$packet" > "$root/oracle-preview.json"
      preview "$packet" "${digest%% *}" > "$root/native-preview.json"
      /usr/bin/jq -S . "$root/oracle-preview.json" > "$root/oracle-preview.sorted.json"
      /usr/bin/jq -S . "$root/native-preview.json" > "$root/native-preview.sorted.json"
      /usr/bin/cmp "$root/oracle-preview.sorted.json" "$root/native-preview.sorted.json"
      /usr/bin/jq -c --arg name "$name" "{name:\$name,packet_sha256,projected_schema_sha256}" \
        "$root/native-preview.json" >> "$root/provider-schema-parity.jsonl"
    done
    for name in optional open external missing-ref oversized-enum oversized-map nested invalid-keyword-type; do
      packet="$packets/refused/$name.json"
      test -s "$packet"
      digest=$(/usr/bin/sha256sum "$packet")
      status=0
      python_oracle "$packet" > "$root/oracle-preview.json" || status=$?
      test "$status" -eq 22
      test ! -s "$root/oracle-preview.json"
      status=0
      preview "$packet" "${digest%% *}" > "$root/native-preview.json" 2> "$root/native-preview.err" || status=$?
      test "$status" -eq 1
      test ! -s "$root/native-preview.json"
      test -s "$root/native-preview.err"
      /usr/bin/jq -cn --arg name "$name" "{name:\$name,refused:true}" >> "$root/provider-schema-parity.jsonl"
    done
    bad_pin=$(printf "%064d" 0)
    status=0
    preview "$packets/answer.json" "$bad_pin" > "$root/native-preview.json" 2> "$root/native-preview.err" || status=$?
    test "$status" -eq 1
    test ! -s "$root/native-preview.json"
    /usr/bin/grep -Fq "digest mismatch" "$root/native-preview.err"
    echo "{\"invalid_pin\":true}" >> "$root/provider-schema-parity.jsonl"
    /usr/bin/jq -s . "$root/provider-schema-parity.jsonl" > "$root/provider-schema-parity.json"
    echo O08_PROVIDER_SCHEMA_PARITY_COMPLETE
  ' bash "$test_root/oracle/bin/python" "$saved_case" "$(realpath "$verifier")" \
  "$test_root/retained/O08-frozen-grading/projection-input" "$test_root" 2>&1 |
  tee "$evidence/saved-development-import.log"
test "$(grep -Fxc "${saved_case##*.} ($saved_case) ... ok" "$evidence/saved-development-import.log")" = 1
grep -Fx 'O08_PROVIDER_SCHEMA_PARITY_COMPLETE' "$evidence/saved-development-import.log"
cp "$test_root/provider-schema-parity.json" "$evidence/"
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"

# Use the same absolute Cargo target and toolchain as the operator build. The
# private Cargo home overlays the original path and borrows only its cached
# registry, so compiled dependency paths remain stable and credentials/config
# are excluded. The job's sources and Git metadata remain read-only.
cargo_home=$(realpath "${CARGO_HOME:-$HOME/.cargo}")
toolchain_bin=$(dirname "$(rustup which cargo)")
target_dir=$(realpath "$(dirname "$binary_dir")")
gate_root="$test_root/full-gate"
mkdir -m 700 "$gate_root"
mkdir -m 700 "$gate_root/home" "$gate_root/cargo" "$gate_root/cargo/registry" "$gate_root/tmp" "$gate_root/incremental"
cp "$ssx_infra_profile" "$gate_root/cargo/config.toml"
cp "$gate_root/cargo/config.toml" "$evidence/O07-full-cargo.toml"
test -d "$cargo_home/registry" && test -x "$toolchain_bin/rustc"
test -z "$(git --no-optional-locks status --porcelain=v1 --untracked-files=all)"
test "$target_dir" = "$PWD/target"
test "$(realpath -e -- "$target_debug")" = "$target_debug"
test ! -L "$target_debug/incremental"
mkdir -p "$target_debug/incremental"
shared_incremental_id=$(stat -c '%d:%i' "$target_debug/incremental")

record_gate_storage before_gate
gate_started=1
gate_status=0
timeout --kill-after=10s 25m sudo -n /usr/bin/unshare --net -- /bin/bash -ceu '
  host_netns=$1
  uid=$2
  gid=$3
  shift 3
  test "$host_netns" != "$(/usr/bin/readlink /proc/self/ns/net)"
  /usr/sbin/ip link set lo up
  exec /usr/bin/setpriv --reuid "$uid" --regid "$gid" --clear-groups \
    --bounding-set=-all --inh-caps=-all --ambient-caps=-all -- /usr/bin/bwrap "$@"
' bash "$host_netns" "$uid" "$gid" \
  --unshare-user --unshare-pid --disable-userns --cap-drop ALL --clearenv \
  --new-session --die-with-parent --ro-bind / / --proc /proc --dev /dev \
  --tmpfs /run --tmpfs /tmp --bind "$gate_root" "$gate_root" \
  --bind "$target_dir" "$target_dir" \
  --bind "$gate_root/incremental" "$target_debug/incremental" \
  --bind "$gate_root/cargo" "$cargo_home" \
  --ro-bind "$cargo_home/registry" "$cargo_home/registry" --chdir "$PWD" \
  --setenv PATH "$toolchain_bin:/usr/local/bin:/usr/bin:/bin" \
  --setenv HOME "$gate_root/home" --setenv GIT_OPTIONAL_LOCKS 0 \
  --setenv CARGO_HOME "$cargo_home" --setenv CARGO_TARGET_DIR "$target_dir" \
  --setenv CARGO_NET_OFFLINE true --setenv CARGO_BUILD_JOBS 4 \
  --setenv RUST_TEST_THREADS 4 --setenv TMPDIR "$gate_root/tmp" \
  --setenv SLOPSEARX_TEST_TEMP_ROOT "$gate_root/tmp" -- \
  /bin/bash -ceu '
    expected_source=$1
    host_netns=$2
    runner_uid=$3
    receipt=$4
    protected_evidence=$5
    test "$(id -u)" = "$runner_uid"
    test "$runner_uid" -ne 0
    test "$(readlink /proc/self/ns/net)" != "$host_netns"
    test "$(/usr/sbin/ip -o link show | cut -d: -f2 | tr -d " ")" = lo
    /usr/sbin/ip -4 route get 127.0.0.1 | grep -Eq " dev lo( |$)"
    if /usr/sbin/ip -4 route get 203.0.113.1 >/dev/null 2>&1 ||
       /usr/sbin/ip -6 route get 2001:db8::1 >/dev/null 2>&1; then
      echo "O07 offline gate found an off-loopback route" >&2
      exit 1
    fi
    test "$(grep -Ec "^Cap(Eff|Prm|Amb|Bnd):[[:space:]]+0+$" /proc/self/status)" = 4
    test "$(git rev-parse HEAD)" = "$expected_source"
    test -z "$(git status --porcelain=v1 --untracked-files=all)"
    output_dir=$(dirname "$receipt")
    test "$(stat -c "%d:%i" "$CARGO_TARGET_DIR/debug/incremental")" = "$(stat -c "%d:%i" "$output_dir/incremental")"
    cargo test --locked --offline -p ssx-infra --bin ssx-coverage-replay --no-run \
      --message-format=json-render-diagnostics > "$output_dir/test-build.jsonl"
    test_image=$(jq -ser '"'"'
      [.[] | select(.reason == "compiler-artifact" and .target.name == "ssx-coverage-replay"
        and (.target.kind | index("bin") != null) and .profile.test and .executable != null)]
      | if length == 1 then .[0] else error("expected one exact O07 test executable") end
    '"'"' "$output_dir/test-build.jsonl")
    jq -e '"'"'.profile.opt_level == "1" and .profile.debug_assertions == true'"'"'  \
      <<< "$test_image" > /dev/null
    test_executable=$(jq -er .executable <<< "$test_image")
    test -x "$test_executable"
    test_bytes=$(stat -c %s "$test_executable")
    test "$test_bytes" -gt 0
    test "$test_bytes" -le 268435456
    test_sha256=$(sha256sum "$test_executable" | cut -d " " -f 1)
    config_sha256=$(sha256sum "$CARGO_HOME/config.toml" | cut -d " " -f 1)
    jq -n --arg source "$expected_source" --arg path "$test_executable" \
      --arg executable_sha256 "$test_sha256" --arg cargo_config_sha256 "$config_sha256" \
      --argjson bytes "$test_bytes" --argjson artifact "$test_image" '"'"'
      {source_revision:$source, test_executable:$path, executable_sha256:$executable_sha256,
        executable_bytes:$bytes, cargo_config_sha256:$cargo_config_sha256, profile:$artifact.profile}
    '"'"' > "$output_dir/test-image.json"
    cargo xtask check O07 --output "$receipt"
    test "$(stat -c %s "$test_executable")" = "$test_bytes"
    test "$(sha256sum "$test_executable" | cut -d " " -f 1)" = "$test_sha256"
    jq -e --arg image "$(basename "$test_executable")" '"'"'
      [.commands[] | select(.program == "cargo" and .args[-2:] == ["--bin", "ssx-coverage-replay"])
        | (.exit_code == 0 and (.stderr | contains($image)))] == [true]
    '"'"' "$receipt" > /dev/null
    test "$(git rev-parse HEAD)" = "$expected_source"
    test -z "$(git status --porcelain=v1 --untracked-files=all)"
    o08_status=0
    cargo xtask check O08 --evaluation-only --evidence "$protected_evidence" --o07-receipt "$receipt" \
      --output "$output_dir/O08-evaluation.json" > "$output_dir/O08-evaluation.log" 2>&1 || o08_status=$?
    printf "%s\n" "$o08_status" > "$output_dir/O08-evaluation.exit"
    test "$(git rev-parse HEAD)" = "$expected_source"
    test -z "$(git status --porcelain=v1 --untracked-files=all)"
    test "$o08_status" = 0
  ' bash "$GITHUB_SHA" "$host_netns" "$uid" "$gate_root/O07.json" "$PWD/$evidence" \
  > "$evidence/O07-full.log" 2>&1 || gate_status=$?
gate_finished=1
test "$(stat -c '%d:%i' "$target_debug/incremental")" = "$shared_incremental_id"
printf '%s\n' "$gate_status" > "$evidence/O07-full.exit"
for file in test-build.jsonl test-image.json; do
  if test -s "$gate_root/$file"; then
    cp "$gate_root/$file" "$evidence/O07-full-$file"
  fi
done
if test -s "$gate_root/O07.json"; then
  cp "$gate_root/O07.json" "$evidence/O07.json"
  (cd "$evidence" && sha256sum O07.json > O07.json.sha256)
fi
for file in O08-evaluation.json O08-evaluation.log O08-evaluation.exit; do
  if test -s "$gate_root/$file"; then
    cp "$gate_root/$file" "$evidence/$file"
  fi
done
cat "$evidence/O07-full.log"
if test -s "$evidence/O08-evaluation.log"; then
  cat "$evidence/O08-evaluation.log"
fi
test "$gate_status" = 0
jq -e --arg source "$GITHUB_SHA" '
  .plan_id == "O08" and .source.head == $source and .status == "evaluation-passed"
  and .acceptance_complete == false
' "$evidence/O08-evaluation.json" >/dev/null
(cd "$evidence" && sha256sum O08-evaluation.json > O08-evaluation.json.sha256)
jq -e --arg source "$GITHUB_SHA" \
  --arg config "$(sha256sum "$evidence/O07-full-cargo.toml" | cut -d ' ' -f 1)" '
  .source_revision == $source and .cargo_config_sha256 == $config
  and (.executable_bytes > 0 and .executable_bytes <= 268435456)
  and .profile.test == true
  and (.profile | has("debuginfo"))
  and (.profile.debuginfo == 0 or .profile.debuginfo == null)
' "$evidence/O07-full-test-image.json" > /dev/null
jq -e --arg source "$GITHUB_SHA" '
  .plan_id == "O07" and .status == "passed"
  and .source.head == $source and .source.working_tree == ""
  and (.source.files | length) > 0
  and ([.commands[].O07_selected_test_target.target // empty] | sort) == [
    "bin:ssx-coverage-replay",
    "integration:coverage_acquisition_schedule",
    "integration:coverage_engine_replay",
    "integration:coverage_operator_checkout",
    "integration:coverage_operator_inputs",
    "integration:coverage_study_preflight",
    "integration:o07_migration_ledger"
  ]
' "$evidence/O07.json" > /dev/null
retire_gate_outputs
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
test -z "$(git --no-optional-locks status --porcelain=v1 --untracked-files=all)"
