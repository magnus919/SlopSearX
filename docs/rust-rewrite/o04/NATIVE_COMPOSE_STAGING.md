# Isolated native HTTP staging with Compose

Use a disposable Linux Docker host with Compose v2 and preloaded, qualified
server and Valkey images. Set `SSX_STAGING_SERVER_IMAGE` and
`SSX_STAGING_VALKEY_IMAGE` to their local references and verify the resolved
image IDs against the qualification receipt. The Compose project uses an
internal network, publishes no host ports, and stores Valkey data in its own
named volume.

Run from the repository root using a unique project name for each rehearsal.

```bash
staging=(docker compose --project-name ssx-staging-rehearsal \
  --env-file /dev/null -f compose.native-staging.yml)
"${staging[@]}" config --quiet
"${staging[@]}" up --detach --no-build --wait --wait-timeout 90
"${staging[@]}" exec -T valkey wget -q -O- http://server:8080/healthz
"${staging[@]}" exec -T valkey wget -q -O- http://server:8080/openapi.json
"${staging[@]}" logs --no-color server valkey
"${staging[@]}" down
```

The ordinary `down` command preserves the project volume. The hosted CI
qualification uses a fresh project, checks that a synthetic Valkey value
survives service recreation, and removes its disposable project resources,
including its volume, when it exits.

## Durable research worker

Preload the qualified native worker image and set `SSX_STAGING_WORKER_IMAGE`
to its local reference. Set `SSX_STAGING_RESEARCH_TENANTS` to a comma-separated
allowlist of disposable research tenants. The worker uses the same Valkey
service and internal network as HTTP.

```bash
staging_worker=( "${staging[@]}" -f compose.native-worker.yml )
"${staging_worker[@]}" config --quiet
"${staging_worker[@]}" up --detach --no-build --wait --wait-timeout 90
"${staging_worker[@]}" logs --no-color worker
"${staging_worker[@]}" down
```

The process emits `{"mode":"durable-research-worker","ready":true}` when it
has connected to Valkey and started its research pool. Hosted worker-image CI
starts only the worker and Valkey to qualify the worker's readiness and exit
status, then removes the disposable project and its volume.
