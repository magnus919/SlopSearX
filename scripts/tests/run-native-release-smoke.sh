#!/usr/bin/env bash
# Qualification only. Every process that can dispatch an adapter inherits
# kernel-enforced loopback networking before the harness can launch it.
set -euo pipefail

if [[ $# != 9 ]]; then
  echo 'usage: run-native-release-smoke.sh NODE HARNESS INSTALL SCRATCH VALKEY REVISION TARGET VERSION ARCHIVE' >&2
  exit 2
fi
for path in "$1" "$2" "$3" "$4" "$5" "$9"; do
  [[ "$path" == /* ]] || { echo 'archive smoke paths must be absolute' >&2; exit 2; }
done
uid=$(/usr/bin/id -u)
gid=$(/usr/bin/id -g)
[[ "$uid" != 0 ]] || { echo 'archive smoke requires an unprivileged runner' >&2; exit 2; }

case "$(/usr/bin/uname -s)" in
  Linux)
    netns=$(/usr/bin/readlink /proc/self/ns/net)
    # Trusted fixed system commands enter an owned namespace and configure lo.
    # Candidate code starts only after credentials and capabilities are dropped.
    exec /usr/bin/sudo -n /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin \
      /usr/bin/unshare --net --pid --fork --kill-child --mount-proc -- /bin/bash --noprofile --norc -ceu '
        host_netns=$1
        uid=$2
        gid=$3
        shift 3
        test "$host_netns" != "$(/usr/bin/readlink /proc/self/ns/net)"
        /usr/sbin/ip link set dev lo up
        exec /usr/bin/setpriv --reuid "$uid" --regid "$gid" --clear-groups \
          --bounding-set=-all --inh-caps=-all --ambient-caps=-all --no-new-privs -- \
          /usr/bin/env -i PATH=/usr/bin:/bin LC_ALL=C \
          SSX_ARCHIVE_RUNNER_UID="$uid" SSX_ARCHIVE_HOST_NETNS="$host_netns" "$@"
      ' ssx-archive-netns "$netns" "$uid" "$gid" "$@"
    ;;
  Darwin)
    profile='(version 1)
      (allow default)
      (deny network*)
      (allow network-inbound (local ip "localhost:*"))
      (allow network-outbound (remote ip "localhost:*"))
      (allow network-bind (local ip "localhost:*"))'
    exec /usr/bin/env -i PATH=/usr/bin:/bin LC_ALL=C SSX_ARCHIVE_RUNNER_UID="$uid" \
      /usr/bin/sandbox-exec -p "$profile" "$@"
    ;;
  *)
    echo 'archive smoke requires Linux network namespaces or macOS Seatbelt' >&2
    exit 2
    ;;
esac
