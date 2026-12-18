#!/bin/sh
# Run with the image's ordinary non-root UID in the existing isolated container.
set -eu
export LC_ALL=C
case "${1:-}" in
  ssx-server|ssx-mcp|ssx-worker) service=$1 ;;
  *) exit 2 ;;
esac
if [ "$#" != 2 ] || ! printf '%s\n' "$2" | grep -Eq '^[0-9a-f]{64}$'; then
  printf '%s\n' 'Missing or malformed service SHA-256 in the installed image manifest' >&2
  exit 2
fi
[ "$(id -u)" = 65532 ]
expected="/usr/local/bin/$service"
[ "$(readlink /proc/1/exe)" = "$expected" ]
executable=$(sha256sum /proc/1/exe)
[ "$executable" = "$2  /proc/1/exe" ]
# Abstract addresses vary with ASLR. Retain mapped filenames instead.
mapped=$(awk '$6 ~ /^\// {print $6}' /proc/1/maps)
[ -n "$mapped" ]
printf '%s\n' "$mapped" | grep -Fxq "$expected"
processes=$(
  for status in /proc/[0-9]*/status; do
    if IFS= read -r line 2>/dev/null < "$status"; then
      name=${line#Name:}
      printf '%s\n' "$name" | sed 's/^[[:space:]]*//'
    elif [ -d "${status%/status}" ]; then
      exit 1
    fi
  done
)
printf '%s\n' "$processes" | grep -Fxq "$service"
if printf '%s\n' "$mapped" "$processes" | grep -Ei '(^|/)(python|pypy)([0-9]+(\.[0-9]+)*)?d?$|(^|/)libpython'; then
  printf '%s\n' 'Python executable or mapped library found in the native runtime' >&2
  exit 1
fi
printf 'pid_1=%s\nuid=%s\n' "$expected" "$(id -u)"
printf '%s\n' "$executable"
printf '%s\n' "$processes" | sort -u | sed 's/^/process=/'
printf '%s\n' "$mapped" | sort -u | sed 's/^/mapped=/'
