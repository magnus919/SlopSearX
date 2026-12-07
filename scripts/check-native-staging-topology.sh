#!/usr/bin/env bash
set -euo pipefail

evidence=${1:?Pass a fresh evidence directory}
: "${RUNNER_TEMP:?Set a temporary directory on the disposable Linux host}"
: "${SSX_STAGING_MCP_ISSUER_URL:?Set the disposable root issuer URL}"
mkdir "$evidence"

scratch=$(mktemp -d "$RUNNER_TEMP/ssx-native-topology.XXXXXXXX")
suffix=${scratch##*.}
project="ssx-native-topology-$(printf '%s' "$suffix" | tr '[:upper:]' '[:lower:]')"
network=${project}_staging
label="label=com.docker.compose.project=$project"
compose=(docker compose --project-name "$project" --env-file /dev/null
  -f compose.native-staging.yml -f compose.native-worker.yml -f compose.native-mcp.yml)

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
    "${compose[@]}" logs --no-color > "$evidence/failure.log" 2>&1 || true
  fi
  "${compose[@]}" down --volumes --remove-orphans > "$evidence/cleanup.log" 2>&1 || result=1
  project_empty || result=1
  rm -f "$scratch/expected-images.jsonl" || result=1
  rmdir "$scratch" || result=1
  if [ "$result" -eq 0 ]; then
    printf 'empty\n' > "$evidence/project-after-cleanup.txt"
  fi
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
"${compose[@]}" config --format json > "$evidence/compose.json"
jq -e '
  (.services | keys == ["mcp", "server", "valkey", "worker"]) and
  .networks.staging.internal and
  all(.services[]; .pull_policy=="never" and
    ((.ports // []) | length == 0) and (.networks | keys == ["staging"])) and
  all(.services.mcp, .services.server, .services.worker;
    .depends_on.valkey.condition=="service_healthy" and .read_only and
    .environment.VALKEY_URL=="redis://valkey:6379/0") and
  .services.mcp.environment.MCP_HOST=="127.0.0.1"
' "$evidence/compose.json" >/dev/null

images=$(jq -c '.services | map_values(.image)' "$evidence/compose.json")
for service in mcp server valkey worker; do
  reference=$(jq -er --arg service "$service" '.[$service]' <<< "$images")
  image=$(docker image inspect --format '{{.Id}}' "$reference")
  jq -n --arg service "$service" --arg image "$image" \
    '{key:$service,value:$image}' >> "$scratch/expected-images.jsonl"
done

"${compose[@]}" up --detach --no-build --wait --wait-timeout 90
test "$(docker network inspect --format '{{.Internal}}' "$network")" = true
containers=()
for service in mcp server valkey worker; do
  containers+=("$("${compose[@]}" ps -q "$service")")
done
docker inspect "${containers[@]}" | jq -e --arg network "$network" \
  --slurpfile expected "$scratch/expected-images.jsonl" '
    def service: .Config.Labels["com.docker.compose.service"];
    (map(service) | sort) == ["mcp", "server", "valkey", "worker"] and
    all(.[]; service as $service |
      .Image==($expected | from_entries | .[$service]) and .State.Running and
      (.NetworkSettings.Networks | keys)==[$network] and
      ((.HostConfig.PortBindings // {}) | length)==0 and
      (if $service=="valkey" then .State.Health.Status=="healthy"
       else .Config.User=="65532:65532" and .HostConfig.ReadonlyRootfs end))
  ' >/dev/null
test "$("${compose[@]}" exec -T valkey wget -q -O- -T 10 http://server:8080/healthz)" = OK
"${compose[@]}" exec -T valkey wget -q -O- -T 10 http://server:8080/openapi.json |
  jq -e '.info.title=="SlopSearX native HTTP API" and (.paths | has("/search"))' \
    > "$evidence/http-contract.json"

await_log() {
  local service=$1 witness=$2
  for attempt in $(seq 1 50); do
    "${compose[@]}" logs --no-color --no-log-prefix "$service" > "$evidence/$service-startup.log" 2>&1
    if grep -Fxq "$witness" "$evidence/$service-startup.log"; then return 0; fi
    sleep 0.2
  done
  return 1
}

await_log worker '{"mode":"durable-research-worker","ready":true}'
await_log mcp '{"address":"127.0.0.1:8000"}'
timeout 10s "${compose[@]}" exec -T mcp /bin/bash -ec '
  exec 3<>/dev/tcp/127.0.0.1/8000
  printf "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1:8000\r\nConnection: close\r\n\r\n" >&3
  cat <&3
' > "$evidence/mcp-anonymous.http"
grep -Eq '^HTTP/1\.1 401 ' "$evidence/mcp-anonymous.http"

"${compose[@]}" stop --timeout 30 mcp server worker
docker inspect "${containers[@]}" | jq -e '
  all(.[] | select(.Config.Labels["com.docker.compose.service"]!="valkey");
    .State.Running==false and .State.ExitCode==0)
' > "$evidence/graceful-shutdown.json"
jq -n --arg revision "$revision" --arg project "$project" \
  --slurpfile images "$scratch/expected-images.jsonl" \
  '{source_sha:$revision,project:$project,images:($images|from_entries),shared_valkey:true,http_health_status:200,
    worker_ready:true,mcp_anonymous_status:401,graceful_shutdown:true}' > "$evidence/source.json"
