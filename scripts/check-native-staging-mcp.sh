#!/usr/bin/env bash
set -euo pipefail

evidence=${1:?Pass an evidence directory}
: "${RUNNER_TEMP:?Use the disposable runner temporary directory}"
: "${SSX_STAGING_MCP_IMAGE:?Set the preloaded native MCP image}"
: "${SSX_STAGING_VALKEY_IMAGE:?Set the preloaded Valkey image}"
: "${SSX_STAGING_MCP_ISSUER_URL:?Set the disposable root issuer URL}"
mkdir -p "$evidence"

scratch=$(mktemp -d "$RUNNER_TEMP/ssx-mcp-compose.XXXXXXXX")
suffix=${scratch##*.}
project="ssx-mcp-staging-$(printf '%s' "$suffix" | tr '[:upper:]' '[:lower:]')"
network="${project}_staging"
compose=(docker compose --project-name "$project" --env-file /dev/null
  -f compose.native-staging.yml -f compose.native-mcp.yml)
label="label=com.docker.compose.project=$project"
project_empty() {
  local containers networks volumes
  containers=$(docker ps -aq --filter "$label") || return
  networks=$(docker network ls -q --filter "$label") || return
  volumes=$(docker volume ls -q --filter "$label") || return
  test -z "$containers$networks$volumes"
}
cleanup() {
  local result=$?
  trap - EXIT
  if [ "$result" -ne 0 ]; then
    "${compose[@]}" logs --no-color > "$evidence/mcp-compose-failure.log" 2>&1 || true
  fi
  "${compose[@]}" down --volumes --remove-orphans > "$evidence/mcp-compose-cleanup.log" 2>&1 || result=1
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
mcp_image=$(docker image inspect --format '{{.Id}}' "$SSX_STAGING_MCP_IMAGE")
valkey_image=$(docker image inspect --format '{{.Id}}' "$SSX_STAGING_VALKEY_IMAGE")
"${compose[@]}" config --format json > "$evidence/mcp-compose.json"
jq -e --arg mcp "$SSX_STAGING_MCP_IMAGE" --arg valkey "$SSX_STAGING_VALKEY_IMAGE" '
  .services.mcp.image == $mcp and .services.valkey.image == $valkey and
  .services.mcp.pull_policy == "never" and .services.mcp.environment.MCP_HOST == "127.0.0.1" and
  .services.mcp.environment.VALKEY_URL == .services.server.environment.VALKEY_URL and
  .services.mcp.depends_on.valkey.condition == "service_healthy" and
  .networks.staging.internal == true and ((.services.mcp.ports // []) | length == 0)
' "$evidence/mcp-compose.json" >/dev/null

"${compose[@]}" up --detach --no-build --wait --wait-timeout 90 mcp
mcp=$("${compose[@]}" ps -q mcp)
valkey=$("${compose[@]}" ps -q valkey)
test -z "$("${compose[@]}" ps -q server)"
test "$(docker network inspect --format '{{.Internal}}' "$network")" = true
docker inspect "$mcp" "$valkey" | jq -e --arg mcp "$mcp_image" --arg valkey "$valkey_image" --arg network "$network" '
  length == 2 and .[0].Image == $mcp and .[1].Image == $valkey and
  .[0].Config.User == "65532:65532" and .[0].HostConfig.ReadonlyRootfs and
  .[1].State.Health.Status == "healthy" and
  all(.[]; (.NetworkSettings.Networks | keys) == [$network] and
    ((.HostConfig.PortBindings // {}) | length == 0))
' >/dev/null

ready='{"address":"127.0.0.1:8000"}'
for attempt in $(seq 1 50); do
  docker logs "$mcp" > "$evidence/mcp-compose-startup.log" 2>&1
  if grep -Fxq "$ready" "$evidence/mcp-compose-startup.log"; then break; fi
  test "$(docker inspect --format '{{.State.Running}}' "$mcp")" = true
  sleep 0.2
done
grep -Fxq "$ready" "$evidence/mcp-compose-startup.log"

request_loopback() {
  timeout 10s docker exec "$mcp" /bin/bash -ec '
    exec 3<>/dev/tcp/127.0.0.1/8000
    printf "GET %s HTTP/1.1\r\nHost: 127.0.0.1:8000\r\nConnection: close\r\n\r\n" "$1" >&3
    cat <&3
  ' request "$1"
}
request_loopback /mcp > "$evidence/mcp-anonymous.http"
grep -Eq '^HTTP/1\.1 401 ' "$evidence/mcp-anonymous.http"
request_loopback /.well-known/oauth-protected-resource/mcp > "$evidence/mcp-metadata.http"
grep -Eq '^HTTP/1\.1 200 ' "$evidence/mcp-metadata.http"
awk 'body {print} /^\r$/ {body=1}' "$evidence/mcp-metadata.http" |
  jq -e --arg issuer "$SSX_STAGING_MCP_ISSUER_URL" '
    .resource == (($issuer | rtrimstr("/")) + "/mcp") and
    .authorization_servers == [$issuer] and .bearer_methods_supported == ["header"]
  ' > "$evidence/mcp-metadata-verified.json"

"${compose[@]}" stop --timeout 30 mcp
test "$(docker inspect --format '{{.State.ExitCode}}' "$mcp")" = 0
docker logs "$mcp" > "$evidence/mcp-compose-shutdown.log" 2>&1
jq -n --arg source "$revision" --arg project "$project" \
  --arg mcp_image "$mcp_image" --arg valkey_image "$valkey_image" \
  '{source_sha:$source,project:$project,mcp_image:$mcp_image,valkey_image:$valkey_image,
    listener:"127.0.0.1:8000",internal_network:true,published_ports:0,
    anonymous_http_status:401,resource_metadata:"verified",sigterm_exit:0}' > "$evidence/mcp-compose-source.json"
