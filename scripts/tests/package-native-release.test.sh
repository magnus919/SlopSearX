#!/usr/bin/env bash
set -euo pipefail
export TZ=UTC LC_ALL=C

script=$(cd "$(dirname "$0")/.." && pwd -P)/package-native-release.sh
repo=$(cd "$(dirname "$script")/.." && pwd -P)
[[ -n "${SLOPSEARX_TEST_TEMP_ROOT:-}" ]] || { echo 'set SLOPSEARX_TEST_TEMP_ROOT to tank01 evidence storage' >&2; exit 2; }
[[ -d "$SLOPSEARX_TEST_TEMP_ROOT" && ! -L "$SLOPSEARX_TEST_TEMP_ROOT" ]]
test_root=$(mktemp -d "$SLOPSEARX_TEST_TEMP_ROOT/native-release-test.XXXXXXXX")
cleanup() { rm -rf -- "$test_root"; }
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

revision=$(git -C "$repo" rev-parse HEAD)
version=$(awk '$0 == "[workspace.package]" { active=1; next } /^\[/ { active=0 } active && /^version = / { gsub(/"/, "", $3); print $3; exit }' "$repo/Cargo.toml")
binaries='ssx ssx-atom-parser ssx-gateway ssx-healthcheck ssx-html-parser ssx-mcp ssx-server ssx-worker'
targets='x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin'

archive_tar=tar
checksum=(sha256sum)
file_mode=(stat -c '%a')
if [[ "$(uname -s)" == Darwin ]]; then
  archive_tar=gtar
  checksum=(shasum -a 256)
  file_mode=(stat -f '%Lp')
fi

write_executable_fixture() {
  local path=$1 target=$2
  case "$target" in
    x86_64-unknown-linux-gnu)
      printf '\177ELF\002\001\001\000\000\000\000\000\000\000\000\000\002\000\076\000fixture\n' > "$path" ;;
    aarch64-unknown-linux-gnu)
      printf '\177ELF\002\001\001\000\000\000\000\000\000\000\000\000\002\000\267\000fixture\n' > "$path" ;;
    aarch64-apple-darwin)
      printf '\317\372\355\376\014\000\000\001\000\000\000\000\002\000\000\000fixture\n' > "$path" ;;
  esac
  chmod 0600 "$path"
}

write_elf_relocatable_fixture() {
  local path=$1
  printf '\177ELF\002\001\001\000\000\000\000\000\000\000\000\000\001\000\076\000object\n' > "$path"
  chmod 0600 "$path"
}

invoke() {
  "$script" --source-root "$repo" --binary-dir "$1" --output-dir "$2" \
    --version "$version" --revision "$revision" --target "$3"
}

negative="$test_root/negative"
mkdir -p "$negative/input" "$negative/output"
for binary in $binaries; do write_executable_fixture "$negative/input/$binary" x86_64-unknown-linux-gnu; done
rm "$negative/input/ssx-worker"
if invoke "$negative/input" "$negative/output" x86_64-unknown-linux-gnu >"$negative/missing.out" 2>"$negative/missing.err"; then echo 'missing binary unexpectedly accepted' >&2; exit 1; fi
[[ ! -e "$negative/output/slopsearx-$version-x86_64-unknown-linux-gnu.tar.gz" ]]
printf 'outside\n' > "$negative/outside"
ln -s "$negative/outside" "$negative/input/ssx-worker"
if invoke "$negative/input" "$negative/output" x86_64-unknown-linux-gnu >"$negative/link.out" 2>"$negative/link.err"; then echo 'symlinked binary unexpectedly accepted' >&2; exit 1; fi
[[ ! -e "$negative/output/slopsearx-$version-x86_64-unknown-linux-gnu.tar.gz" ]]
rm "$negative/input/ssx-worker"
write_executable_fixture "$negative/input/ssx-worker" aarch64-unknown-linux-gnu
if invoke "$negative/input" "$negative/output" x86_64-unknown-linux-gnu >"$negative/arch.out" 2>"$negative/arch.err"; then echo 'wrong-architecture binary unexpectedly accepted' >&2; exit 1; fi
[[ ! -e "$negative/output/slopsearx-$version-x86_64-unknown-linux-gnu.tar.gz" ]]
rm "$negative/input/ssx-worker"
write_elf_relocatable_fixture "$negative/input/ssx-worker"
if invoke "$negative/input" "$negative/output" x86_64-unknown-linux-gnu >"$negative/object.out" 2>"$negative/object.err"; then echo 'ELF relocatable object unexpectedly accepted' >&2; exit 1; fi
[[ ! -e "$negative/output/slopsearx-$version-x86_64-unknown-linux-gnu.tar.gz" ]]

for binary in $binaries; do write_executable_fixture "$negative/input/$binary" aarch64-apple-darwin; done
printf '\317\372\355\376\007\000\000\001\000\000\000\000\002\000\000\000intel\n' > "$negative/input/ssx-worker"
if invoke "$negative/input" "$negative/output" aarch64-apple-darwin >"$negative/intel.out" 2>"$negative/intel.err"; then echo 'Intel Mach-O unexpectedly accepted' >&2; exit 1; fi
grep -Fq 'architecture does not match' "$negative/intel.err"
printf '\317\372\355\376\014\000\000\001\000\000\000\000\001\000\000\000object\n' > "$negative/input/ssx-worker"
if invoke "$negative/input" "$negative/output" aarch64-apple-darwin >"$negative/mach-object.out" 2>"$negative/mach-object.err"; then echo 'Mach-O object unexpectedly accepted' >&2; exit 1; fi
grep -Fq 'not Mach-O MH_EXECUTE' "$negative/mach-object.err"
[[ ! -e "$negative/output/slopsearx-$version-aarch64-apple-darwin.tar.gz" ]]

install_script="$repo/scripts/install-native-release.sh"
case "$(uname -s):$(uname -m)" in
  Linux:x86_64) install_target=x86_64-unknown-linux-gnu ;;
  Linux:aarch64) install_target=aarch64-unknown-linux-gnu ;;
  Darwin:arm64) install_target=aarch64-apple-darwin ;;
  *) echo 'native lifecycle tests require a supported host' >&2; exit 2 ;;
esac

write_install_fixture() {
  local release=$1 fixture_version=$2 binary
  mkdir -p "$release/bin"
  cp "$repo/LICENSE" "$release/LICENSE"
  printf 'format=slopsearx-native-release/1\nversion=%s\nsource_revision=%s\ntarget=%s\narchive_mtime_epoch=0\n' \
    "$fixture_version" "$revision" "$install_target" > "$release/RELEASE-INFO"
  for binary in $binaries; do
    printf '#!/bin/sh\nprintf "%%s\\\\n" %s\n' "$fixture_version" > "$release/bin/$binary"
    chmod 0755 "$release/bin/$binary"
  done
  (cd "$release" && "${checksum[@]}" LICENSE RELEASE-INFO bin/* > SHA256SUMS)
}

prefix="$test_root/managed install"
older="$test_root/older"
newer="$test_root/newer"
write_install_fixture "$older" 1.0.0
write_install_fixture "$newer" 1.1.0

interrupted="$test_root/interrupted first install"
mkdir "$interrupted"
"$install_script" install "$interrupted" "$older"
[[ "$("$interrupted/current/bin/ssx")" == 1.0.0 ]]

marked="$test_root/interrupted after ownership marker"
mkdir "$marked"
printf '%s\n' slopsearx-native-install/1 > "$marked/.slopsearx-install"
"$install_script" install "$marked" "$older"
[[ "$("$marked/current/bin/ssx")" == 1.0.0 ]]

"$install_script" install "$prefix" "$older"
[[ "$("$prefix/current/bin/ssx")" == 1.0.0 ]]
printf 'operator data\n' > "$prefix/operator-state"
"$install_script" install "$prefix" "$older"

collision="$test_root/same-version-different-bytes"
write_install_fixture "$collision" 1.0.0
printf '# Changed binary content\n' >> "$collision/bin/ssx"
(cd "$collision" && "${checksum[@]}" LICENSE RELEASE-INFO bin/* > SHA256SUMS)
if "$install_script" install "$prefix" "$collision" >"$test_root/install-rejected.log" 2>&1; then
  echo 'existing version unexpectedly replaced with different contents' >&2; exit 1
fi
grep -Fq 'already installed with different contents' "$test_root/install-rejected.log"
cmp "$older/bin/ssx" "$prefix/current/bin/ssx"

foreign="$test_root/foreign prefix"
mkdir "$foreign"
printf 'keep me\n' > "$foreign/unrelated"
if "$install_script" install "$foreign" "$newer" >"$test_root/install-rejected.log" 2>&1; then
  echo 'unmanaged prefix unexpectedly accepted' >&2; exit 1
fi
grep -Fq 'prefix is not a managed installation' "$test_root/install-rejected.log"
grep -Fxq 'keep me' "$foreign/unrelated"
[[ ! -e "$foreign/releases" ]]

mv "$newer/RELEASE-INFO" "$test_root/metadata"
ln -s "$test_root/metadata" "$newer/RELEASE-INFO"
if "$install_script" install "$prefix" "$newer" >"$test_root/install-rejected.log" 2>&1; then
  echo 'symlinked release metadata unexpectedly accepted' >&2; exit 1
fi
grep -Fq 'release metadata is missing or not a regular file' "$test_root/install-rejected.log"
rm "$newer/RELEASE-INFO"
mv "$test_root/metadata" "$newer/RELEASE-INFO"

printf 'tampered\n' >> "$newer/bin/ssx"
if "$install_script" install "$prefix" "$newer" >"$test_root/install-rejected.log" 2>&1; then
  echo 'corrupt upgrade unexpectedly accepted' >&2; exit 1
fi
grep -Fq 'release checksum manifest does not match' "$test_root/install-rejected.log"
[[ "$(readlink "$prefix/current")" == releases/1.0.0 && ! -e "$prefix/releases/1.1.0" ]]
rm -r -- "$newer"
write_install_fixture "$newer" 1.1.0
"$install_script" install "$prefix" "$newer"
[[ "$("$prefix/current/bin/ssx")" == 1.1.0 && -x "$prefix/releases/1.0.0/bin/ssx" ]]
"$install_script" activate "$prefix" 1.0.0
[[ "$("$prefix/current/bin/ssx")" == 1.0.0 ]]
mkdir "$prefix/.install-lock"
if "$install_script" uninstall "$prefix" 1.1.0 >"$test_root/install-rejected.log" 2>&1; then
  echo 'busy prefix unexpectedly mutated' >&2; exit 1
fi
rmdir "$prefix/.install-lock"
"$install_script" uninstall "$prefix" 1.1.0
[[ "$(readlink "$prefix/current")" == releases/1.0.0 && ! -e "$prefix/releases/1.1.0" ]]
"$install_script" uninstall "$prefix" 1.0.0
[[ ! -e "$prefix/current" && ! -L "$prefix/current" && ! -e "$prefix/releases/1.0.0" ]]
grep -Fxq 'operator data' "$prefix/operator-state"
printf 'native install, upgrade, rollback and uninstall fixtures passed\n'

if ! "$archive_tar" --version 2>&1 | head -n 1 | grep -q 'GNU tar'; then
  echo 'fail-closed fixture checks passed; archive reproducibility checks require GNU tar' >&2
  exit 77
fi

for target in $targets; do
  mkdir -p "$test_root/$target/input" "$test_root/$target/out-one" "$test_root/$target/out-two"
  for binary in $binaries; do write_executable_fixture "$test_root/$target/input/$binary" "$target"; done
  invoke "$test_root/$target/input" "$test_root/$target/out-one" "$target"
  invoke "$test_root/$target/input" "$test_root/$target/out-two" "$target"
  archive="slopsearx-$version-$target.tar.gz"
  cmp "$test_root/$target/out-one/$archive" "$test_root/$target/out-two/$archive"
  "$archive_tar" -tzf "$test_root/$target/out-one/$archive" > "$test_root/$target/members"
  LC_ALL=C sort -c "$test_root/$target/members"
  LC_ALL=C "$archive_tar" --numeric-owner --full-time -tvzf "$test_root/$target/out-one/$archive" > "$test_root/$target/listing"
  [[ "$(wc -l < "$test_root/$target/listing" | tr -d ' ')" == 13 ]]
  ! grep -Evq '0/0[[:space:]].*1970-01-01 00:00' "$test_root/$target/listing"
  mkdir "$test_root/$target/extracted"
  "$archive_tar" -xzf "$test_root/$target/out-one/$archive" -C "$test_root/$target/extracted"
  release="$test_root/$target/extracted/slopsearx-$version-$target"
  (cd "$release" && "${checksum[@]}" --check SHA256SUMS)
  for binary in $binaries; do [[ "$("${file_mode[@]}" "$release/bin/$binary")" == 755 ]]; done
  [[ "$("${file_mode[@]}" "$release/LICENSE")" == 644 ]]
  if invoke "$test_root/$target/input" "$test_root/$target/out-one" "$target" >"$test_root/$target/duplicate.out" 2>&1; then
    echo 'existing archive unexpectedly replaced' >&2
    exit 1
  fi
  cmp "$test_root/$target/out-one/$archive" "$test_root/$target/out-two/$archive"
  grep -F "target=$target" "$release/RELEASE-INFO" >/dev/null
  grep -F "source_revision=$revision" "$release/RELEASE-INFO" >/dev/null
  [[ -x "$release/bin/ssx-mcp" && -x "$release/bin/ssx-html-parser" ]]
done
printf 'package-native-release synthetic tests passed\n'
