#!/usr/bin/env bash
# Run interim O05 qualification inside the existing Linux CI isolation boundary.
set -euo pipefail
: "${RUNNER_TEMP:?runner-owned temporary storage required}"
: "${GITHUB_SHA:?exact source revision required}"
: "${SLOPSEARX_TEST_VALKEY_SERVER:?pinned disposable Valkey required}"
: "${SLOPSEARX_TEST_VALKEY_SERVER_SHA256:?Valkey compiler identity required}"
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
test -z "$(git status --porcelain)"
test "$(git hash-object -- scripts/tests/run-o05-http.sh)" = "$(git rev-parse "$GITHUB_SHA:scripts/tests/run-o05-http.sh")"
test -f "$SLOPSEARX_TEST_VALKEY_SERVER"
test ! -L "$SLOPSEARX_TEST_VALKEY_SERVER"
printf '%s  %s\n' "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" "$SLOPSEARX_TEST_VALKEY_SERVER" |
    sha256sum --check

run="$(mktemp -d "$RUNNER_TEMP/ssx-o05.XXXXXX")"
cleanup() { rm -rf -- "$run"; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -m 0700 "$run/bin" "$run/work" "$run/home"
mkdir -m 0700 "$run/work/default-config"
# Bubblewrap cannot create a missing mount point on the read-only host /etc.
etc_mounts=(--tmpfs /etc)
shopt -s nullglob dotglob
for entry in /etc/*; do
    [[ "$entry" != /etc/slopsearx ]] || continue
    if [[ -L "$entry" ]]; then
        etc_mounts+=(--symlink "$(readlink -- "$entry")" "$entry")
    else
        etc_mounts+=(--ro-bind "$entry" "$entry")
    fi
done
shopt -u nullglob dotglob
etc_mounts+=(--bind "$run/work/default-config" /etc/slopsearx --remount-ro /etc)
for tool in cargo rustc rustdoc rustup cc c++ clang clang++ gcc g++ ld ar ranlib as nm     cmake make ninja patch pkg-config git sh bash awk sed grep cat cut sort head tail     sha256sum readlink cmp cp mv rm mkdir mktemp rmdir ln uname dirname basename     env find xargs perl tar gzip xz valkey-server; do
    if executable="$(type -P "$tool")"; then
        test -x "$executable"
        ln -s -- "$executable" "$run/bin/$tool"
    fi
done
for tool in cargo rustc rustdoc cc git sh make cmake; do
    test -x "$run/bin/$tool"
done
# The standard runtime lane has already built the locked workspace. Populate
# any remaining registry archives before starting the offline child.
cargo fetch --locked --target x86_64-unknown-linux-gnu
cargo_home="$(realpath "${CARGO_HOME:-$HOME/.cargo}")"
rustup_home="$(realpath "${RUSTUP_HOME:-$HOME/.rustup}")"
test ! -e "$cargo_home/credentials"
test ! -e "$cargo_home/credentials.toml"
target_dir="${CARGO_TARGET_DIR:-target}"
target="$(realpath -- "$target_dir")"
test -d "$target"
evidence="$target_dir/rust-evidence/O05.json"
test ! -e "$evidence"
status=0
/usr/bin/bwrap --unshare-user --unshare-net --unshare-pid --disable-userns     --cap-drop ALL --new-session --die-with-parent --ro-bind / /     --proc /proc --dev /dev --bind "$run" /tmp     --bind "$cargo_home" "$cargo_home" --bind "$target" "$target" --chdir "$PWD"     --clearenv --setenv HOME /tmp/home --setenv LANG C.UTF-8 \
    "${etc_mounts[@]}" \
    --setenv PATH /tmp/bin --setenv CARGO_HOME "$cargo_home" \
    --setenv RUSTUP_HOME "$rustup_home" \
    --setenv CARGO_NET_OFFLINE true --setenv CARGO_BUILD_JOBS 2 \
    --setenv CARGO_TARGET_DIR "$target" \
    --setenv TMPDIR /tmp/work --setenv TMP /tmp/work --setenv TEMP /tmp/work \
    --setenv SLOPSEARX_TEST_TEMP_ROOT /tmp/work \
    --setenv SSX_O05_CONFIG_DEFAULT_DIR /tmp/work/default-config \
    --setenv SLOPSEARX_TEST_VALKEY_SERVER "$SLOPSEARX_TEST_VALKEY_SERVER" \
    --setenv SLOPSEARX_TEST_VALKEY_SERVER_SHA256 "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" -- \
    /tmp/bin/cargo xtask check O05 --output "$evidence" >/dev/null || status=$?
if [[ "$status" != 1 || ! -f "$evidence" ]]; then
    printf '%s\n' "O05 did not produce its expected scoped incomplete receipt (exit $status)" >&2
    exit 1
fi
assignment=docs/rust-rewrite/o05/http-successors.json
map_blob="$(git rev-parse "$GITHUB_SHA:$assignment")"
map_sha="$(sha256sum "$assignment" | cut -d ' ' -f 1)"
if ! jq -e --arg sha "$GITHUB_SHA" --arg map_blob "$map_blob" --arg map_sha "$map_sha" '
  .plan_id == "O05" and .source.head == $sha and .status == "failed"
  and .error == "O05 remains incomplete. The scoped native replacement passed and unresolved rows remain."
  and ([.commands[] | select(.role == "o05-python-free-path")] | length) == 1
  and ([.commands[] | select(.role == "o05-executed-native-replacement")] | length) == 1
  and ([.commands[] | select(.role == "o05-executed-native-config")] | length) == 1
  and ([.commands[] | select(.role == "o05-executed-native-http-replacements"
    and .assignment_map.git_blob == $map_blob and .assignment_map.sha256 == $map_sha
    and .assignment_map.index_stage == 0
    and .case_scope.source_case_count == 162 and (.case_scope.completed | length) == 162
    and (.case_scope.deferred | length) == 0
    and ([.tail_proof.records[]] | length) == 8)] | length) == 1
' "$evidence" >/dev/null; then
    jq -c '{status,error, failed_commands:[.commands[] | select(.program and .exit_code != 0) | {program,args,exit_code}][-5:]}' "$evidence" >&2
    exit 1
fi
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
test -z "$(git status --porcelain)"
test "$(git hash-object -- scripts/tests/run-o05-http.sh)" = "$(git rev-parse "$GITHUB_SHA:scripts/tests/run-o05-http.sh")"
printf '%s\n' "O05 ran 162 exact HTTP successors, the configuration test, and the retained saved-search test; overall O05 remains incomplete."
