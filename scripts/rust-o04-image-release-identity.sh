#!/usr/bin/env bash
set -euo pipefail

operation=${1:?Pass version, build, verify, or runtime}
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
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]]; then
  echo 'Expected a native release version in Cargo.toml' >&2
  exit 2
fi
for package in ssx-cli ssx-gateway ssx-healthcheck ssx-http ssx-infra ssx-mcp ssx-server ssx-worker; do
  if ! grep -Fxq 'version.workspace = true' "crates/$package/Cargo.toml"; then
    printf 'Expected %s to inherit the native workspace release version\n' "$package" >&2
    exit 2
  fi
done

verify_image() {
  local image=$1 revision=$2 labels
  labels=$(docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}} {{index .Config.Labels "org.opencontainers.image.version"}}' "$image")
  if [[ "$labels" != "$revision $version" ]]; then
    printf 'Image %s must carry release version %s and revision %s\n' "$image" "$version" "$revision" >&2
    return 1
  fi
}

runtime_version() (
  local service=$1 identity=$2 container observed
  case "$service" in server|worker|mcp) ;; *) exit 2 ;; esac
  if [[ ! "$identity" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    printf 'Expected an immutable image ID for the version command\n' >&2
    exit 2
  fi
  container=$(docker create --pull never --network none --read-only --cap-drop ALL \
    --security-opt no-new-privileges --entrypoint "/usr/local/bin/ssx-$service" "$identity" --version) || exit 1
  trap 'docker rm --force "$container" >/dev/null' EXIT
  observed=$(timeout 20s docker start --attach "$container") || exit 1
  test "$(docker container inspect --format '{{.State.Status}} {{.State.ExitCode}}' "$container")" = 'exited 0' || exit 1
  if [[ "$observed" != "ssx-$service $version" ]]; then
    printf 'Installed ssx-%s release version differs from the OCI release version\n' "$service" >&2
    exit 1
  fi
  printf '%s\n' "$observed"
)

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
  runtime)
    [[ $# == 2 ]] || exit 2
    runtime_version "$1" "$2"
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
    runtime_version "$service" "$(docker image inspect --format '{{.Id}}' "$image")"
    ;;
  *) exit 2 ;;
esac
