#!/usr/bin/env bash
# Run on a protected Linux Foundation runner after its exact O04 receipt.
set -Eeuo pipefail
umask 077

if [[ $# -ne 3 ]]; then
  echo "usage: $0 O04_REPORT RUNTIME_WORKSPACE_JSONL NEW_EVIDENCE_DIR" >&2
  exit 2
fi

o04=$(realpath -e -- "$1")
build=$(realpath -e -- "$2")
output=$(realpath -m -- "$3")
repo=$(git rev-parse --show-toplevel)
cd "$repo"
[[ "$output" == "$repo"/target/rust-evidence/* ]]
test "$(id -u)" -ne 0
test "$(uname -s)" = Linux
: "$RUNNER_TEMP" "$RUNNER_ARCH" "$GITHUB_SHA" "$GITHUB_RUN_ID" "$GITHUB_RUN_ATTEMPT"
: "$SLOPSEARX_TEST_VALKEY_SERVER" "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256"
[[ "$GITHUB_RUN_ID" =~ ^[0-9]+$ && "$GITHUB_RUN_ATTEMPT" =~ ^[0-9]+$ ]]
[[ "$GITHUB_SHA" =~ ^[0-9a-f]{40}$ && "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" =~ ^[0-9a-f]{64}$ ]]
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
test -z "$(git status --porcelain=v1 --untracked-files=all)"
tree=$(git rev-parse HEAD^{tree})
case "$RUNNER_ARCH" in
  X64) architecture=x86_64 ;;
  ARM64) architecture=aarch64 ;;
  *) echo "unsupported G02 runner architecture" >&2; exit 2 ;;
esac
test "$(uname -m)" = "$architecture"
target="$architecture-unknown-linux-gnu"

sha256() {
  sha256sum -- "$1" | cut -d ' ' -f 1
}
executable_identity() {
  local file=$1 digest=$2 before after
  [[ -f "$file" && -x "$file" && -O "$file" && ! -L "$file" ]] || return 1
  test "$(realpath -e -- "$file")" = "$file" || return 1
  before=$(stat -c '%d:%i:%s' -- "$file") || return 1
  test "$(sha256 "$file")" = "$digest" || return 1
  after=$(stat -c '%d:%i:%s' -- "$file") || return 1
  test "$before" = "$after" || return 1
  printf '%s\n' "$after"
}
o04_digest=$(sha256 "$o04")
build_digest=$(sha256 "$build")
images="$(dirname -- "$build")/compiler-images.json"
image_inventory_digest=$(sha256 "$images")
pinned=$(jq -sce --arg source "$GITHUB_SHA" --arg tree "$tree" --arg arch "$RUNNER_ARCH" \
  --arg target "$target" --arg run "$GITHUB_RUN_ID" --arg attempt "$GITHUB_RUN_ATTEMPT" '
  select(length == 1) | .[0]
  | select(.plan_id == "O04" and .status == "passed" and .source.head == $source)
  | [.commands[] | select(.role == "o04-protected-runtime")] | select(length == 1)
  | .[0]
  | select(.source == $source and .tree == $tree and .partition.partition == "runtime"
    and .partition.source_revision == $source and .partition.runner_arch == $arch
    and .partition.target == $target and .partition.run_id == $run and .partition.run_attempt == $attempt)
  | {worker: .worker.binary_sha256, mcp: .mcp.binary_sha256, valkey: .valkey_sha256}
  | select(all(.[]; type == "string" and test("^[0-9a-f]{64}$")))' "$o04")
worker_digest=$(jq -r .worker <<< "$pinned")
mcp_digest=$(jq -r .mcp <<< "$pinned")
valkey_digest=$(jq -r .valkey <<< "$pinned")
test "$valkey_digest" = "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256"

test_bin=$(jq -ser --arg manifest "$repo/crates/ssx-mcp/Cargo.toml" '
  select(.[-1].reason == "build-finished" and .[-1].success == true)
  | [.[] | select(.manifest_path == $manifest) | select(.reason == "compiler-artifact" and .target.name == "g02_recovery"
      and (.target.kind | index("test") != null) and .executable != null) | .executable]
  | if length == 1 then .[0] else error("expected exactly one G02 integration executable") end
' "$build")
[[ "$test_bin" =~ ^"$repo"/target/debug/deps/g02_recovery-[a-f0-9]+$ ]]
harness_witness=$(jq -ce --arg path "$test_bin" '
  [.[] | select(.artifact.executable == $path and .artifact.target.name == "g02_recovery"
    and (.artifact.target.kind | index("test") != null))]
  | select(length == 1) | .[0]
  | select((.sha256 | type == "string" and test("^[0-9a-f]{64}$"))
    and (.bytes | type == "number" and . > 0 and floor == .))
  | {sha256, bytes}
' "$images")
test_digest=$(jq -r .sha256 <<< "$harness_witness")
test_identity=$(executable_identity "$test_bin" "$test_digest")
test "${test_identity##*:}" = "$(jq -r .bytes <<< "$harness_witness")"
worker="$repo/target/debug/ssx-worker"
mcp="$repo/target/debug/ssx-mcp"
valkey=$(realpath -e -- "$SLOPSEARX_TEST_VALKEY_SERVER")
worker_identity=$(executable_identity "$worker" "$worker_digest")
mcp_identity=$(executable_identity "$mcp" "$mcp_digest")
valkey_identity=$(executable_identity "$valkey" "$valkey_digest")
# The default Linux TLS verifier needs the platform trust bundle during client startup.
ca_bundle=/etc/ssl/certs/ca-certificates.crt
if [[ ! -f "$ca_bundle" || ! -r "$ca_bundle" || ! -s "$ca_bundle" || -L "$ca_bundle" ]] ||
   [[ "$(realpath -e -- "$ca_bundle")" != "$ca_bundle" ]]; then
  echo "G02 requires the canonical platform CA bundle" >&2
  exit 1
fi
ca_digest=$(sha256 "$ca_bundle")
[[ "$ca_digest" =~ ^[0-9a-f]{64}$ ]]
printf 'G02 platform CA bundle SHA-256 %s\n' "$ca_digest"
verify_inputs() {
  test "$(sha256 "$ca_bundle")" = "$ca_digest" &&
    test "$(executable_identity "$worker" "$worker_digest")" = "$worker_identity" &&
    test "$(executable_identity "$mcp" "$mcp_digest")" = "$mcp_identity" &&
    test "$(executable_identity "$valkey" "$valkey_digest")" = "$valkey_identity" &&
    test "$(executable_identity "$test_bin" "$test_digest")" = "$test_identity"
}

private=$(mktemp -d "$(realpath -e -- "$RUNNER_TEMP")/ssx-g02.XXXXXXXX")
sample_disk() {
  printf 'G02 storage %s execution (KiB)\n' "$1"
  df -Pk -- "$repo/target" "$private/work" || return 1
  du -sk -- "$private/work"
}
cleanup() {
  local status=$?
  if [[ -d "$private/work" ]]; then
    sample_disk after || { (( status )) || status=1; }
  fi
  rm -rf -- "$private" || { (( status )) || status=1; }
  exit "$status"
}
trap cleanup EXIT
mkdir -m 0700 -- "$output" "$private/work"
sample_disk before

run_case() {
  local name=$1 proof=$2 log="$output/$1.log" remaining status=0
  # Bind only the four prebuilt files into /fixture, with no writable
  # directory or sibling build outputs from the host checkout exposed.
  verify_inputs
  /usr/bin/env -i PATH=/usr/bin:/bin \
    /usr/bin/timeout --kill-after=3s 100s \
    /usr/bin/bwrap --unshare-user --unshare-net --unshare-pid --unshare-ipc \
      --disable-userns --cap-drop ALL --new-session --die-with-parent \
      --ro-bind /usr /usr --ro-bind /bin /bin --ro-bind /lib /lib --ro-bind-try /lib64 /lib64 \
      --ro-bind /etc/ld.so.cache /etc/ld.so.cache --ro-bind /etc/passwd /etc/passwd \
      --ro-bind "$ca_bundle" "$ca_bundle" \
      --proc /proc --dev /dev --dir /fixture \
      --ro-bind "$worker" /fixture/ssx-worker --ro-bind "$mcp" /fixture/ssx-mcp \
      --ro-bind "$valkey" /fixture/valkey-server --ro-bind "$test_bin" /fixture/g02-recovery \
      --bind "$private/work" /tmp --chdir /tmp \
      --setenv PATH /usr/bin:/bin --setenv HOME /tmp --setenv TMPDIR /tmp \
      --setenv SLOPSEARX_TEST_TEMP_ROOT /tmp \
      --setenv SLOPSEARX_TEST_VALKEY_SERVER /fixture/valkey-server \
      --setenv SLOPSEARX_G02_WORKER /fixture/ssx-worker \
      --setenv SLOPSEARX_G02_MCP /fixture/ssx-mcp \
      -- /bin/bash -c '
        if ! printf "%s  /etc/ssl/certs/ca-certificates.crt\n" "$1" | /usr/bin/sha256sum --check --status; then
          echo "G02 private platform CA bundle is unreadable or changed" >&2
          exit 1
        fi
        exec /fixture/g02-recovery --ignored --exact "$2" --test-threads=1 --show-output
      ' g02 "$ca_digest" "$name" \
      2>&1 | tee "$log" || status=$?
  verify_inputs || return 1
  if (( status != 0 )); then return "$status"; fi
  test "$(grep -Fxc "test $name ... ok" "$log")" = 1
  test "$(grep -Fxc "running 1 test" "$log")" = 1
  test "$(grep -Ec '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log")" = 1
  test "$(grep -Fxc "$proof" "$log")" = 1
  remaining=$(find "$private/work" -mindepth 1 -print -quit)
  test -z "$remaining"
}
worker_case=packaged_research_worker_recovers_charged_attempts
mcp_case=packaged_mcp_scheduler_deduplicates_committed_lost_reply
run_case "$worker_case" 'G02_RESEARCH_RECOVERY_OK exhausted_attempts=1 retry_attempts=2 accepted_requests=3 snapshots=1 stale_owner=denied'
run_case "$mcp_case" 'G02_SCHEDULER_RECOVERY_OK lost_commit_reply=1 preserved_reports=1 preserved_events=1 fresh_schedule=passed accepted_requests=2 wire_reread=passed'

test "$(sha256 "$o04")" = "$o04_digest"
test "$(sha256 "$build")" = "$build_digest"
test "$(sha256 "$images")" = "$image_inventory_digest"
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
test -z "$(git status --porcelain=v1 --untracked-files=all)"
jq -n --arg revision "$GITHUB_SHA" --arg tree "$tree" --arg run "$GITHUB_RUN_ID" \
  --arg attempt "$GITHUB_RUN_ATTEMPT" --arg target "$target" \
  --arg o04 "$o04_digest" --arg build "$build_digest" --arg harness "$test_digest" --arg inventory "$image_inventory_digest" \
  --argjson binaries "$pinned" --arg platform_ca "$ca_digest" \
  --arg worker "$worker_case" --arg worker_log "$(sha256 "$output/$worker_case.log")" \
  --arg mcp "$mcp_case" --arg mcp_log "$(sha256 "$output/$mcp_case.log")" '
  {schema:"slopsearx-g02-packaged-recovery/1", status:"passed", scope:"packaged-recovery-only",
   revision:$revision, tree:$tree, run:$run, attempt:$attempt, target:$target,
   o04_sha256:$o04, harness_build_sha256:$build, compiler_images_sha256:$inventory, harness_sha256:$harness,
   binaries:$binaries, platform_ca_sha256:$platform_ca,
   cases:[{name:$worker, log_sha256:$worker_log}, {name:$mcp, log_sha256:$mcp_log}]}
' > "$output/recovery.json"
