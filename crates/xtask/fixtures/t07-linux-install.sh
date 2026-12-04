#!/usr/bin/env bash
# Qualify the Linux source install against the existing native MCP fixture.
set -euo pipefail

scratch=${RUNNER_TEMP:-${TMPDIR:-}}
: "${scratch:?Set TMPDIR to a disposable fixture directory}"
scratch=$(cd -- "$scratch" && pwd -P)
target_dir=${CARGO_TARGET_DIR:-target}
install_root=$(mktemp -d "$scratch/ssx-t07-install.XXXXXXXX")
trap 'rm -rf -- "$install_root"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

install=(cargo install --locked --debug --path crates/ssx-gateway
  --root "$install_root" --target-dir "$target_dir")
printf 'install_command:'
printf ' %q' "${install[@]}"
printf '\n'
"${install[@]}"
binary="$install_root/bin/ssx-gateway"
test -f "$binary"
test -x "$binary"
test ! -L "$binary"
before=$(sha256sum "$binary")
SSX_TEST_GATEWAY_BINARY="$binary" cargo test --locked --target-dir "$target_dir" \
  -p ssx-gateway --test unix_instances -- \
  --exact installed_gateway_instances_keep_sessions_tools_and_credentials_isolated
after=$(sha256sum "$binary")
test "$before" = "$after"
printf 'installed_gateway_sha256=%s\n' "${before%% *}"
rm -rf -- "$install_root"
test ! -e "$install_root"
trap - EXIT
printf 'install_root_retired=true\n'
