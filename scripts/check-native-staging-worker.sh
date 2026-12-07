#!/usr/bin/env bash
set -euo pipefail

evidence=${1:?Pass an evidence directory}
: "${RUNNER_TEMP:?Use the disposable runner temporary directory}"
: "${SSX_STAGING_WORKER_IMAGE:?Set the preloaded native worker image}"
: "${SSX_STAGING_VALKEY_IMAGE:?Set the preloaded Valkey image}"
: "${SSX_STAGING_RESEARCH_TENANTS:?Set the disposable research tenant allowlist}"
mkdir -p "$evidence"

scratch=$(mktemp -d "$RUNNER_TEMP/ssx-worker-compose.XXXXXXXX")
suffix=${scratch##*.}
project="ssx-worker-staging-$(printf '%s' "$suffix" | tr '[:upper:]' '[:lower:]')"
network="${project}_staging"
compose=(docker compose --project-name "$project" --env-file /dev/null
  -f compose.native-staging.yml -f compose.native-worker.yml)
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
    "${compose[@]}" logs --no-color > "$evidence/worker-compose-failure.log" 2>&1 || true
  fi
  "${compose[@]}" down --volumes --remove-orphans > "$evidence/worker-compose-cleanup.log" 2>&1 || result=1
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
worker_image=$(docker image inspect --format '{{.Id}}' "$SSX_STAGING_WORKER_IMAGE")
valkey_image=$(docker image inspect --format '{{.Id}}' "$SSX_STAGING_VALKEY_IMAGE")
"${compose[@]}" config --format json > "$evidence/worker-compose.json"
jq -e --arg worker "$SSX_STAGING_WORKER_IMAGE" --arg valkey "$SSX_STAGING_VALKEY_IMAGE" '
  .services.worker.image == $worker and .services.valkey.image == $valkey and
  .services.worker.command == ["research"] and .services.worker.pull_policy == "never" and
  .services.worker.environment.VALKEY_URL == .services.server.environment.VALKEY_URL and
  .services.worker.depends_on.valkey.condition == "service_healthy" and
  .networks.staging.internal == true and
  ((.services.worker.ports // []) | length == 0)
' "$evidence/worker-compose.json" >/dev/null

"${compose[@]}" up --detach --no-build --wait --wait-timeout 90 worker
worker=$("${compose[@]}" ps -q worker)
valkey=$("${compose[@]}" ps -q valkey)
test -z "$("${compose[@]}" ps -q server)"
test "$(docker network inspect --format '{{.Internal}}' "$network")" = true
docker inspect "$worker" "$valkey" | jq -e --arg worker "$worker_image" --arg valkey "$valkey_image" --arg network "$network" '
  length == 2 and .[0].Image == $worker and .[1].Image == $valkey and
  .[0].Config.User == "65532:65532" and .[0].HostConfig.ReadonlyRootfs and
  .[1].State.Health.Status == "healthy" and
  all(.[]; (.NetworkSettings.Networks | keys) == [$network] and
    ((.HostConfig.PortBindings // {}) | length == 0))
' >/dev/null

ready='{"mode":"durable-research-worker","ready":true}'
for attempt in $(seq 1 50); do
  docker logs "$worker" > "$evidence/worker-compose-startup.log" 2>&1
  if grep -Fxq "$ready" "$evidence/worker-compose-startup.log"; then break; fi
  test "$(docker inspect --format '{{.State.Running}}' "$worker")" = true
  sleep 0.2
done
grep -Fxq "$ready" "$evidence/worker-compose-startup.log"
"${compose[@]}" stop --timeout 30 worker
test "$(docker inspect --format '{{.State.ExitCode}}' "$worker")" = 0
docker logs "$worker" > "$evidence/worker-compose-shutdown.log" 2>&1

jq -n --arg source "$revision" --arg project "$project" \
  --arg worker_image "$worker_image" --arg valkey_image "$valkey_image" \
  '{source_sha:$source,project:$project,worker_image:$worker_image,valkey_image:$valkey_image,
    internal_network:true,published_ports:0,worker_ready:true,worker_sigterm_exit:0}' > "$evidence/worker-compose-source.json"
