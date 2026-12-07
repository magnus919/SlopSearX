#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage: package-native-release.sh --source-root DIR --binary-dir DIR --output-dir DIR \
  --version VERSION --revision GIT_SHA --target x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu

Assemble already-built Linux release binaries into one deterministic tar.gz archive.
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
[[ "$target" == x86_64-unknown-linux-gnu || "$target" == aarch64-unknown-linux-gnu ]] || fail "unsupported target: $target"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]] || fail "invalid version: $version"
[[ "$revision" =~ ^[0-9a-f]{40}$ ]] || fail "revision must be a full lowercase 40-character Git commit id"

for command_name in git awk od tr cp chmod mktemp rm ln sha256sum tar gzip head mkdir cat; do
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
  elf_id=$(od -An -N6 -tx1 "$input" | tr -d ' \n')
  elf_type=$(od -An -j16 -N2 -tx1 "$input" | tr -d ' \n')
  machine=$(od -An -j18 -N2 -tx1 "$input" | tr -d ' \n')
  [[ "$elf_id" == 7f454c460201 ]] || fail "binary is not a little-endian ELF64 executable: $input"
  [[ "$elf_type" == 0200 || "$elf_type" == 0300 ]] || fail "binary is not ELF ET_EXEC or ET_DYN: $input"
  if [[ "$target" == x86_64-unknown-linux-gnu ]]; then
    [[ "$machine" == 3e00 ]] || fail "binary architecture does not match target $target: $input"
  else
    [[ "$machine" == b700 ]] || fail "binary architecture does not match target $target: $input"
  fi
done
license="$source_root/LICENSE"
[[ -f "$license" && ! -L "$license" ]] || fail "project LICENSE is missing or not a regular file"

# This packer is intended for Linux release runners; GNU tar supplies explicit
# lexical ordering and normalized owner/time fields unavailable in BSD tar.
tar_version=$(tar --version 2>&1 | head -n 1)
[[ "$tar_version" == *"GNU tar"* ]] || fail "GNU tar is required for normalized Linux archive creation"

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
  sha256sum LICENSE RELEASE-INFO \
    bin/ssx bin/ssx-atom-parser bin/ssx-gateway bin/ssx-healthcheck \
    bin/ssx-html-parser bin/ssx-mcp bin/ssx-server bin/ssx-worker > SHA256SUMS
)
chmod 0644 "$release_dir/SHA256SUMS"

tmp_archive=$(mktemp "$stage/.archive.tar.gz.tmp.XXXXXXXX")
tar --sort=name --format=ustar --owner=0 --group=0 --numeric-owner \
  --mode='u+rwX,go+rX,go-w' --mtime='@0' -C "$stage" -cf - "$archive_base" \
  | gzip -n -9 > "$tmp_archive"
chmod 0644 "$tmp_archive"
# Hard-link creation with -T is atomic and will not replace an existing destination.
ln -T -- "$tmp_archive" "$archive" || fail "archive already exists or cannot be created: $archive"
printf 'Created %s\n' "$archive"
