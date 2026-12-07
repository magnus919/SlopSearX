#!/usr/bin/env bash
set -euo pipefail

evidence=${1:?Pass an evidence directory}
: "${RUNNER_TEMP:?Use the disposable runner temporary directory}"
: "${SSX_STAGING_SERVER_IMAGE:?Set the preloaded native server image}"
: "${SSX_STAGING_VALKEY_IMAGE:?Set the preloaded Valkey image}"
mkdir -p "$evidence"

scratch=$(mktemp -d "$RUNNER_TEMP/ssx-compose.XXXXXXXX")
suffix=$(basename "$scratch" | cut -d . -f 2 | tr '[:upper:]' '[:lower:]')
project="ssx-staging-$suffix"
network="${project}_staging"
compose=(docker compose --project-name "$project" --env-file /dev/null -f compose.native-staging.yml)
label="label=com.docker.compose.project=$project"
containers() { docker ps -aq --filter "$label"; }
networks() { docker network ls -q --filter "$label"; }
volumes() { docker volume ls -q --filter "$label"; }
project_empty() {
  local container_ids network_ids volume_ids
  container_ids=$(containers) || return
  network_ids=$(networks) || return
  volume_ids=$(volumes) || return
  test -z "$container_ids$network_ids$volume_ids"
}
cleanup() {
  local result=$?
  trap - EXIT
  if [ "$result" -ne 0 ]; then
    "${compose[@]}" logs --no-color > "$evidence/compose-failure.log" 2>&1 || true
  fi
  "${compose[@]}" down --volumes --remove-orphans > "$evidence/compose-cleanup.log" 2>&1 || result=1
  project_empty || result=1
  rmdir "$scratch" || result=1
  exit "$result"
}
if ! project_empty; then
  rmdir "$scratch"
  printf 'Disposable Compose project already exists or cannot be inspected: %s\n' "$project" >&2
  exit 1
fi
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

revision=$(git rev-parse HEAD)
server_image=$(docker image inspect --format '{{.Id}}' "$SSX_STAGING_SERVER_IMAGE")
valkey_image=$(docker image inspect --format '{{.Id}}' "$SSX_STAGING_VALKEY_IMAGE")
"${compose[@]}" config --format json > "$evidence/compose.json"
jq -e --arg server "$SSX_STAGING_SERVER_IMAGE" --arg valkey "$SSX_STAGING_VALKEY_IMAGE" '
  (.services | keys == ["server", "valkey"]) and
  .services.server.image == $server and .services.valkey.image == $valkey and
  .services.server.depends_on.valkey.condition == "service_healthy" and
  .networks.staging.internal == true and
  all(.services[]; ((.ports // []) | length == 0) and .pull_policy == "never")
' "$evidence/compose.json" >/dev/null

"${compose[@]}" up --detach --no-build --wait --wait-timeout 90
server=$("${compose[@]}" ps -q server)
valkey=$("${compose[@]}" ps -q valkey)
test "$(docker network inspect --format '{{.Internal}}' "$network")" = true
docker inspect "$server" "$valkey" | jq -e --arg network "$network" --arg server "$server_image" --arg valkey "$valkey_image" '
  length == 2 and .[0].Image == $server and .[1].Image == $valkey and
  .[0].Config.User == "65532:65532" and .[0].HostConfig.ReadonlyRootfs and
  all(.[]; (.NetworkSettings.Networks | keys) == [$network] and
    ((.HostConfig.PortBindings // {}) | length == 0) and .State.Health.Status == "healthy")
' >/dev/null

probe_server() {
  test "$("${compose[@]}" exec -T valkey wget -q -O- -T 10 http://server:8080/healthz)" = OK
  "${compose[@]}" exec -T valkey wget -q -O- -T 10 http://server:8080/openapi.json |
    jq -e '.info.title=="SlopSearX native HTTP API" and (.paths | has("/search"))' >/dev/null
}
probe_server

key="ssx:compose-qualification:$project"
"${compose[@]}" exec -T valkey valkey-cli SET "$key" "$revision" | grep -qx OK
"${compose[@]}" stop --timeout 30 server
test "$(docker inspect --format '{{.State.ExitCode}}' "$server")" = 0
"${compose[@]}" stop --timeout 30 valkey
"${compose[@]}" rm -f valkey
"${compose[@]}" up --detach --no-build --wait --wait-timeout 90
test "$("${compose[@]}" ps -q valkey)" != "$valkey"
test "$("${compose[@]}" exec -T valkey valkey-cli GET "$key")" = "$revision"
probe_server

jq -n --arg source "$revision" --arg project "$project" \
  --arg server_image "$server_image" --arg valkey_image "$valkey_image" \
  '{source_sha:$source,project:$project,server_image:$server_image,valkey_image:$valkey_image,
    internal_network:true,published_ports:0,peer_health:"200",native_contract:"passed",
    valkey_recreated:true,retained_value:true,server_sigterm_exit:0}' > "$evidence/compose-source.json"
