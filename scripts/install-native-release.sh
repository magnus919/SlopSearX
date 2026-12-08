#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C
umask 022

usage() {
  cat <<'USAGE'
Usage:
  install-native-release.sh install PREFIX VERIFIED_RELEASE_DIRECTORY
  install-native-release.sh activate PREFIX VERSION
  install-native-release.sh uninstall PREFIX VERSION

PREFIX is a dedicated absolute directory. Add PREFIX/current/bin to PATH.
Verify the release archive's provenance before extraction and installation.
USAGE
}

fail() {
  printf 'install-native-release: %s\n' "$1" >&2
  exit 2
}

if [[ $# == 1 && ( "$1" == --help || "$1" == -h ) ]]; then usage; exit 0; fi
[[ $# == 3 ]] || { usage >&2; exit 2; }
operation=$1
prefix=${2%/}
input=$3
case "$operation" in install|activate|uninstall) ;; *) fail 'unknown operation' ;; esac
[[ "$prefix" == /* && "$prefix" != / && ! -L "$prefix" ]] || fail 'prefix must be a dedicated absolute directory'
case "$(uname -s):$(uname -m)" in
  Linux:x86_64) target=x86_64-unknown-linux-gnu ;;
  Linux:aarch64) target=aarch64-unknown-linux-gnu ;;
  Darwin:arm64) target=aarch64-apple-darwin ;;
  *) fail 'unsupported release host' ;;
esac
checksum=(sha256sum)
replace_link=(-fT)
if [[ "$target" == aarch64-apple-darwin ]]; then
  checksum=(shasum -a 256)
  replace_link=(-fh)
fi
binaries=(ssx ssx-atom-parser ssx-gateway ssx-healthcheck ssx-html-parser ssx-mcp ssx-server ssx-worker)
files=(LICENSE RELEASE-INFO)
for name in "${binaries[@]}"; do files+=("bin/$name"); done

valid_version() {
  [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]]
}

verify_release() (
  local directory=$1 version=$2 path
  [[ -d "$directory" && ! -L "$directory" && -d "$directory/bin" && ! -L "$directory/bin" ]] || fail 'invalid release directories'
  cd "$directory"
  shopt -s nullglob dotglob
  local root_entries=(*) bin_entries=(bin/*)
  [[ ${#root_entries[@]} == 4 && ${#bin_entries[@]} == ${#binaries[@]} ]] || fail 'unexpected release contents'
  for path in "${files[@]}" SHA256SUMS; do
    [[ -f "$path" && ! -L "$path" ]] || fail "invalid release file: $path"
  done
  for path in "${binaries[@]}"; do
    [[ -x "bin/$path" ]] || fail "binary is not executable: $path"
  done
  [[ "$(sed -n 's/^format=//p' RELEASE-INFO)" == slopsearx-native-release/1 &&
     "$(sed -n 's/^version=//p' RELEASE-INFO)" == "$version" &&
     "$(sed -n 's/^target=//p' RELEASE-INFO)" == "$target" ]] || fail 'release identity does not match this host and version'
  [[ "$(sed -n 's/^source_revision=//p' RELEASE-INFO)" =~ ^[0-9a-f]{40}$ ]] || fail 'invalid source revision'
  "${checksum[@]}" "${files[@]}" | cmp -s - SHA256SUMS || fail 'release checksum manifest does not match its files'
)

if [[ "$operation" == install ]]; then
  [[ -f "$input/RELEASE-INFO" && ! -L "$input/RELEASE-INFO" ]] || fail "release metadata is missing or not a regular file"
  version=$(sed -n 's/^version=//p' "$input/RELEASE-INFO")
  valid_version "$version" || fail 'invalid release version'
  verify_release "$input" "$version"
  input=$(cd "$input" && pwd -P)
else
  version=$input
  valid_version "$version" || fail 'invalid release version'
fi

if [[ ! -e "$prefix" ]]; then
  [[ "$operation" == install ]] || fail 'installation prefix does not exist'
  mkdir -m 0755 -- "$prefix"
fi
[[ -d "$prefix" && ! -L "$prefix" ]] || fail 'prefix is not a managed installation'
prefix=$(cd "$prefix" && pwd -P)
lock="$prefix/.install-lock"
mkdir -- "$lock" || fail 'another installation operation holds the prefix lock'
scratch=
cleanup() {
  if [[ -n "$scratch" ]]; then rm -rf -- "$scratch"; fi
  rm -f -- "$lock/marker"
  rmdir -- "$lock"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

marker="$prefix/.slopsearx-install"
if [[ ! -e "$marker" && ! -L "$marker" ]]; then
  [[ "$operation" == install ]] || fail 'prefix is not a managed installation'
  shopt -s nullglob dotglob
  entries=("$prefix"/*)
  shopt -u nullglob dotglob
  [[ ${#entries[@]} == 1 && "${entries[0]}" == "$lock" ]] || fail 'prefix is not a managed installation'
  printf '%s\n' slopsearx-native-install/1 > "$lock/marker"
  mv -- "$lock/marker" "$marker"
fi
[[ -f "$marker" && ! -L "$marker" && "$(cat "$marker")" == slopsearx-native-install/1 ]] || fail 'prefix is not a managed installation'
if [[ "$operation" == install && ! -e "$prefix/releases" && ! -L "$prefix/releases" &&
      ! -e "$prefix/current" && ! -L "$prefix/current" ]]; then
  mkdir -m 0755 -- "$prefix/releases"
fi
[[ -d "$prefix/releases" && ! -L "$prefix/releases" ]] || fail 'prefix is not a managed installation'
scratch=$(mktemp -d "$prefix/.install.XXXXXXXX")

active=
if [[ -L "$prefix/current" ]]; then
  active=$(readlink "$prefix/current")
  [[ "$active" == releases/* ]] && valid_version "${active#releases/}" || fail 'invalid active release pointer'
elif [[ -e "$prefix/current" ]]; then
  fail 'active release path is not a symlink'
fi

relative="releases/$version"
release="$prefix/$relative"
if [[ "$operation" == install ]]; then
  if [[ -e "$release" || -L "$release" ]]; then
    verify_release "$release" "$version"
    cmp -s "$input/SHA256SUMS" "$release/SHA256SUMS" || fail 'that version is already installed with different contents'
  else
    mkdir -m 0755 "$scratch/release" "$scratch/release/bin"
    for path in "${files[@]}" SHA256SUMS; do
      cp -- "$input/$path" "$scratch/release/$path"
    done
    verify_release "$scratch/release" "$version"
    mv -- "$scratch/release" "$release"
  fi
else
  verify_release "$release" "$version"
fi

if [[ "$operation" == uninstall ]]; then
  if [[ "$active" == "$relative" ]]; then rm -- "$prefix/current"; fi
  mv -- "$release" "$scratch/retired"
  printf 'Removed %s from %s\n' "$version" "$prefix"
else
  ln -s "$relative" "$scratch/current"
  mv "${replace_link[@]}" -- "$scratch/current" "$prefix/current"
  printf 'Active SlopSearX version %s at %s/current/bin\n' "$version" "$prefix"
fi
