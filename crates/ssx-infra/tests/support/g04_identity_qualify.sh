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
    exec "$2" --exact "$3" --ignored --show-output --test-threads=1
  ' bash "$host_net" "$test_bin" "$test_name" "$runner_uid" | tee "$evidence/G04-$suffix.log"
test "$(grep -Fxc "test $test_name ... ok" "$evidence/G04-$suffix.log")" = 1
test "$(grep -c '^G04_PRIVATE_NETWORK net:' "$evidence/G04-$suffix.log")" = 1
test "$(grep -c "^$marker " "$evidence/G04-$suffix.log")" = 1
sed -n "s/^$marker //p" "$evidence/G04-$suffix.log" | jq -e \
  --arg schema "$schema" --arg scope "$scope" --arg source "$GITHUB_SHA" --arg test_sha256 "$(sha256sum "$test_bin" | cut -d ' ' -f 1)" \
  --arg valkey_sha256 "$SLOPSEARX_TEST_VALKEY_SERVER_SHA256" '
    select(.schema == $schema
      and .external_provider_calls == 0 and .production_fencing_tested == false
      and .legacy_reader_executed == false)
    | {source:$source,test_sha256:$test_sha256,valkey_sha256:$valkey_sha256,
       network_namespace:"loopback-interface-only",scope:$scope,result:.}
  ' > "$evidence/G04-$suffix.json"
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
test -z "$(find "$test_root" -mindepth 1 -maxdepth 1 -print -quit)"
