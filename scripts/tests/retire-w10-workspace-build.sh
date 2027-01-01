#!/usr/bin/env bash
# Retire the completed explicit-target build before the research runtime checks.
# Keep the follow-up measurement after W10.
set -euo pipefail
umask 077

fail() {
  printf 'W10 workspace storage: %s\n' "$*" >&2
  exit 1
}

owned_dir() {
  [[ -d "$1" && ! -L "$1" && -O "$1" && $(realpath -e -- "$1") == "$1" ]] \
    || fail "directory is not canonical and runner-owned"
}

sample() {
  local phase="$1" allocated="$2" available output
  available=$(df -Pk -- "$target" | awk 'NR == 2 { print $4 }')
  [[ "$available" =~ ^[0-9]+$ ]] || fail "filesystem sample unavailable"
  output="$evidence/w10-workspace-disk-$phase.tsv"
  (
    set -o noclobber
    printf 'phase\tavailable_kib\texplicit_tree_allocated_kib\n%s\t%s\t%s\n' \
      "$phase" "$available" "$allocated" > "$output"
  )
  printf 'W10 workspace storage: %s, available %s KiB, explicit tree allocation %s KiB\n' \
    "$phase" "$available" "$allocated"
}

has_no_mounts() {
  findmnt --kernel --list --json --output TARGET | jq -e --arg path "$triple" '
    .filesystems | type == "array" and any(.[]; .target == "/") and all(.[];
      .target | type == "string" and (. != $path and (startswith($path + "/") | not)))
  ' > /dev/null || fail "explicit target tree mount status is unsafe or unknown"
}

[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted \
  && "${RUNNER_OS:-}" == Linux && "${RUNNER_ARCH:-}" == X64 \
  && "$(uname -s)" == Linux && "$(uname -m)" == x86_64 && "$EUID" != 0 ]] \
  || fail "requires the hosted x64 Linux runtime job"

workspace=$(pwd -P)
checkout_status=$(git status --porcelain)
[[ "$workspace" == "${GITHUB_WORKSPACE:?}" && "$(git rev-parse --show-toplevel)" == "$workspace" \
  && "$(git rev-parse HEAD)" == "${GITHUB_SHA:?}" && -z "$checkout_status" ]] \
  || fail "checkout identity or source status differs"

target="$workspace/target"
triple="$target/x86_64-unknown-linux-gnu"
evidence="$target/rust-evidence/partitions/runtime"
for directory in "$target" "$target/debug" "$evidence"; do
  owned_dir "$directory"
done

case "${1:-}" in
  retire) ;;
  after-w10)
    [[ ! -e "$triple" && ! -L "$triple" ]] || fail "explicit target tree reappeared"
    sample after-w10 0
    exit 0
    ;;
  *) fail "expected retire or after-w10" ;;
esac

owned_dir "$triple"
identity=$(stat -c '%d:%i' -- "$triple")
[[ "${identity%%:*}" == "$(stat -c %d -- "$target")" ]] \
  || fail "explicit target tree is on another filesystem"
has_no_mounts
foreign_entry=$(find "$triple" -xdev ! -uid "$EUID" -print -quit)
[[ -z "$foreign_entry" ]] \
  || fail "explicit target tree contains foreign-owned entries"

jq -e --arg head "$GITHUB_SHA" --arg run "${GITHUB_RUN_ID:?}" --arg attempt "${GITHUB_RUN_ATTEMPT:?}" '
  .partition == "runtime" and .target == "x86_64-unknown-linux-gnu" and .runner_arch == "X64"
  and .source_revision == $head and .run_id == $run and .run_attempt == $attempt
' "$evidence/identity.json" > /dev/null || fail "runtime compiler evidence identity differs"
jq -e --arg host "$target/debug/" '
  type == "array" and length > 0 and all(.[]; .artifact.executable |
    startswith($host) and (split("/") | all(.[]; . != ".." and . != ".")))
' "$evidence/compiler-images.json" > /dev/null || fail "compiler executable evidence leaves the host tree"
if grep -qF -- "$triple" "$evidence/workspace.jsonl" "$evidence/compiler-images.json"; then
  fail "retained compiler proof references the explicit target tree"
elif [[ "$?" != 1 ]]; then
  fail "could not read retained compiler proof"
fi

allocated=$(du -skx -- "$triple" | cut -f 1)
[[ "$allocated" =~ ^[0-9]+$ && "$allocated" -gt 0 ]] || fail "tree allocation unavailable"
sample before "$allocated"

# Any matches, warnings or inability to inspect the tree prevent retirement.
lsof_status=0
open_files=$(sudo -n timeout --kill-after=5s 75s /usr/bin/lsof +D "$triple" 2>&1) || lsof_status=$?
[[ "$lsof_status" == 1 && -z "$open_files" ]] || fail "explicit target tree is in use or cannot be audited (lsof status $lsof_status)"
has_no_mounts
owned_dir "$triple"
[[ "$(stat -c '%d:%i' -- "$triple")" == "$identity" ]] || fail "explicit target tree identity changed"
rm -rf --one-file-system -- "$triple"
[[ ! -e "$triple" && ! -L "$triple" ]] || fail "explicit target tree still exists"
sample retired 0
