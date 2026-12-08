#!/usr/bin/env bash
set -euo pipefail

operation=${1:?Pass version, build, or verify}
shift
version=$(awk '
  /^\[/ { workspace = ($0 == "[workspace.package]") }
  workspace && /^version = "[^"]+"$/ {
    value = $0
    sub(/^version = "/, "", value)
    sub(/"$/, "", value)
    print value
  }
' Cargo.toml)
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]] ||
   ! grep -Fxq 'version.workspace = true' crates/ssx-cli/Cargo.toml; then
  echo 'Expected a native release version inherited by ssx from Cargo.toml' >&2
  exit 2
fi

verify_image() {
  local image=$1 revision=$2 labels
  labels=$(docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}} {{index .Config.Labels "org.opencontainers.image.version"}}' "$image")
  if [[ "$labels" != "$revision $version" ]]; then
    printf 'Image %s must carry release version %s and revision %s\n' "$image" "$version" "$revision" >&2
    return 1
  fi
}

case "$operation" in
  version)
    [[ $# == 0 ]]
    printf '%s\n' "$version"
    ;;
  verify)
    [[ $# == 2 ]]
    verify_image "$1" "$2"
    printf '%s\n' "$version"
    ;;
  build)
    [[ $# == 2 ]]
    service=$1
    revision=$2
    case "$service" in server|worker|mcp) ;; *) exit 2 ;; esac
    test "$(git rev-parse HEAD)" = "$revision"
    image="ssx-$service:$revision"
    docker build --pull --file "crates/ssx-$service/Dockerfile" \
      --tag "$image" \
      --label "org.opencontainers.image.revision=$revision" \
      --label "org.opencontainers.image.version=$version" .
    verify_image "$image" "$revision"
    ;;
  *) exit 2 ;;
esac
