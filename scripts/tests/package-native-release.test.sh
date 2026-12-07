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
