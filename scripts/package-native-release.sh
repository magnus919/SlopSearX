#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage: package-native-release.sh --source-root DIR --binary-dir DIR --output-dir DIR \
  --version VERSION --revision GIT_SHA --target TARGET

Assemble one deterministic tar.gz archive for a supported native target:
  x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu, aarch64-apple-darwin.
This script does not build, sign, publish, or install binaries.
USAGE
}

fail() {
  printf 'package-native-release: %s\n' "$1" >&2
  exit 2
}

source_root=
binary_dir=
output_dir=
version=
revision=
target=
while (($#)); do
  case "$1" in
    --source-root|--binary-dir|--output-dir|--version|--revision|--target)
      (($# >= 2)) || { usage >&2; exit 2; }
      option=$1
      value=$2
      case "$option" in
        --source-root) source_root=$value ;;
        --binary-dir) binary_dir=$value ;;
        --output-dir) output_dir=$value ;;
        --version) version=$value ;;
        --revision) revision=$value ;;
        --target) target=$value ;;
      esac
      shift 2
      ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; fail "unknown argument: $1" ;;
  esac
done

[[ -n "$source_root" && -n "$binary_dir" && -n "$output_dir" && -n "$version" && -n "$revision" && -n "$target" ]] || {
  usage >&2
  fail "all options are required"
}
case "$target" in
  x86_64-unknown-linux-gnu) expected_machine=3e00 ;;
  aarch64-unknown-linux-gnu) expected_machine=b700 ;;
  aarch64-apple-darwin) expected_machine=0c000001 ;;
  *) fail "unsupported target: $target" ;;
esac
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]] || fail "invalid version: $version"
[[ "$revision" =~ ^[0-9a-f]{40}$ ]] || fail "revision must be a full lowercase 40-character Git commit id"

archive_tar=tar
checksum=(sha256sum)
if [[ "$(uname -s)" == Darwin ]]; then
  archive_tar=gtar
  checksum=(shasum -a 256)
fi
for command_name in git awk od tr cp chmod mktemp rm link "${checksum[0]}" gzip head mkdir cat; do
  command -v "$command_name" >/dev/null 2>&1 || fail "required command not found: $command_name"
done
[[ -d "$source_root" && ! -L "$source_root" ]] || fail "source root is missing or not a real directory"
[[ -d "$binary_dir" && ! -L "$binary_dir" ]] || fail "binary directory is missing or not a real directory"
[[ -d "$output_dir" && ! -L "$output_dir" ]] || fail "output directory must exist and be a real directory"
source_root=$(cd "$source_root" && pwd -P)
binary_dir=$(cd "$binary_dir" && pwd -P)
output_dir=$(cd "$output_dir" && pwd -P)

actual_revision=$(git -C "$source_root" rev-parse --verify 'HEAD^{commit}') || fail "source root is not a Git checkout with a commit"
[[ "$actual_revision" == "$revision" ]] || fail "revision does not match source root HEAD"
git -C "$source_root" diff --quiet "$revision" -- || fail "tracked source files differ from the declared revision"
actual_version=$(awk '
  $0 == "[workspace.package]" { in_workspace_package=1; next }
  /^\[/ { in_workspace_package=0 }
  in_workspace_package && /^version = / { gsub(/"/, "", $3); print $3; exit }
' "$source_root/Cargo.toml")
[[ "$actual_version" == "$version" ]] || fail "version does not match workspace package version"

binaries='ssx ssx-atom-parser ssx-gateway ssx-healthcheck ssx-html-parser ssx-mcp ssx-server ssx-worker'
for binary in $binaries; do
  input="$binary_dir/$binary"
  [[ -f "$input" && ! -L "$input" ]] || fail "required binary is missing or not a regular file: $input"
  if [[ "$target" == aarch64-apple-darwin ]]; then
    magic=$(od -An -N4 -tx1 "$input" | tr -d ' \n')
    [[ "$magic" == cffaedfe ]] || fail "binary is not a thin little-endian Mach-O 64 executable: $input"
    machine=$(od -An -j4 -N4 -tx1 "$input" | tr -d ' \n')
    file_type=$(od -An -j12 -N4 -tx1 "$input" | tr -d ' \n')
    [[ "$file_type" == 02000000 ]] || fail "binary is not Mach-O MH_EXECUTE: $input"
  else
    elf_id=$(od -An -N6 -tx1 "$input" | tr -d ' \n')
    [[ "$elf_id" == 7f454c460201 ]] || fail "binary is not a little-endian ELF64 executable: $input"
    elf_type=$(od -An -j16 -N2 -tx1 "$input" | tr -d ' \n')
    [[ "$elf_type" == 0200 || "$elf_type" == 0300 ]] || fail "binary is not ELF ET_EXEC or ET_DYN: $input"
    machine=$(od -An -j18 -N2 -tx1 "$input" | tr -d ' \n')
  fi
  [[ "$machine" == "$expected_machine" ]] || fail "binary architecture does not match target $target: $input"
done
license="$source_root/LICENSE"
[[ -f "$license" && ! -L "$license" ]] || fail "project LICENSE is missing or not a regular file"

# Use one archive implementation on both hosts to normalize ordering and headers.
command -v "$archive_tar" >/dev/null 2>&1 || fail "GNU tar is required ($archive_tar)"
tar_version=$("$archive_tar" --version 2>&1 | head -n 1)
[[ "$tar_version" == *"GNU tar"* ]] || fail "GNU tar is required for normalized archive creation"

umask 022
export TZ=UTC LC_ALL=C
archive_base="slopsearx-$version-$target"
archive="$output_dir/$archive_base.tar.gz"
[[ ! -e "$archive" && ! -L "$archive" ]] || fail "refusing to overwrite existing archive: $archive"
stage=$(mktemp -d "$output_dir/.$archive_base.stage.XXXXXXXX")
chmod 0755 "$stage"
tmp_archive=
cleanup() {
  rm -rf -- "$stage"
  if [[ -n "$tmp_archive" ]]; then rm -f -- "$tmp_archive"; fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

release_dir="$stage/$archive_base"
mkdir -p "$release_dir/bin"
chmod 0755 "$release_dir" "$release_dir/bin"
cp -- "$license" "$release_dir/LICENSE"
for binary in $binaries; do
  cp -- "$binary_dir/$binary" "$release_dir/bin/$binary"
  chmod 0755 "$release_dir/bin/$binary"
done
chmod 0644 "$release_dir/LICENSE"
cat > "$release_dir/RELEASE-INFO" <<INFO
format=slopsearx-native-release/1
version=$version
source_revision=$revision
target=$target
archive_mtime_epoch=0
INFO
chmod 0644 "$release_dir/RELEASE-INFO"
(
  cd "$release_dir"
  "${checksum[@]}" LICENSE RELEASE-INFO \
    bin/ssx bin/ssx-atom-parser bin/ssx-gateway bin/ssx-healthcheck \
    bin/ssx-html-parser bin/ssx-mcp bin/ssx-server bin/ssx-worker > SHA256SUMS
)
chmod 0644 "$release_dir/SHA256SUMS"

tmp_archive=$(mktemp "$stage/.archive.tar.gz.tmp.XXXXXXXX")
"$archive_tar" --sort=name --format=ustar --owner=0 --group=0 --numeric-owner \
  --mode='u+rwX,go+rX,go-w' --mtime='@0' -C "$stage" -cf - "$archive_base" \
  | gzip -n -9 > "$tmp_archive"
chmod 0644 "$tmp_archive"
# link uses the exact destination path and fails atomically if it already exists.
link "$tmp_archive" "$archive" || fail "archive already exists or cannot be created: $archive"
printf 'Created %s\n' "$archive"
