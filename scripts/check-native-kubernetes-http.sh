#!/usr/bin/env bash
set -euo pipefail

evidence=${1:?Pass a fresh evidence directory}
: "${RUNNER_TEMP:?Set a temporary directory on the disposable runner}"
: "${SSX_NATIVE_KUBE_VALKEY_IMAGE:?Load the qualified Valkey fixture image}"
test "${RUNNER_OS:-}" = Linux
server_image=$(docker image inspect --format '{{.Id}}' ssx-server:qualification)
valkey_image=$(docker image inspect --format '{{.Id}}' "$SSX_NATIVE_KUBE_VALKEY_IMAGE")
[[ "$SSX_NATIVE_KUBE_VALKEY_IMAGE" =~ ^(docker.io/)?valkey/valkey@sha256:[a-f0-9]{64}$ ]]
[[ "$server_image" =~ ^sha256:[a-f0-9]{64}$ && "$valkey_image" =~ ^sha256:[a-f0-9]{64}$ ]]
worker_image=
if [ -n "${SSX_NATIVE_KUBE_WORKER_IMAGE:-}" ]; then
  test "$SSX_NATIVE_KUBE_WORKER_IMAGE" = ssx-worker:qualification
  worker_image=$(docker image inspect --format '{{.Id}}' "$SSX_NATIVE_KUBE_WORKER_IMAGE")
  [[ "$worker_image" =~ ^sha256:[a-f0-9]{64}$ ]]
fi
mcp_image=
if [ -n "${SSX_NATIVE_KUBE_MCP_IMAGE:-}" ]; then
  test "$SSX_NATIVE_KUBE_MCP_IMAGE" = ssx-mcp:qualification
  mcp_image=$(docker image inspect --format '{{.Id}}' "$SSX_NATIVE_KUBE_MCP_IMAGE")
  [[ "$mcp_image" =~ ^sha256:[a-f0-9]{64}$ ]]
fi
mkdir "$evidence"
scratch=$(mktemp -d "$RUNNER_TEMP/ssx-native-http-kind.XXXXXXXX")
suffix=${scratch##*.}
cluster="ssx-native-http-$(printf '%s' "$suffix" | tr '[:upper:]' '[:lower:]')"
namespace=ssx-native-staging
valkey_tag="ssx-valkey:$cluster"
valkey_tag_created=false
kube=(kubectl --kubeconfig "$scratch/kubeconfig" --context "kind-$cluster" --request-timeout 60s)
namespaced=("${kube[@]}" --namespace "$namespace")
if ! existing=$(kind get clusters); then
  rmdir "$scratch"
  exit 1
fi
if grep -Fxq "$cluster" <<< "$existing"; then
  rmdir "$scratch"
  exit 1
fi

cleanup() {
  local result=$?
  trap - EXIT
  if [ "$result" -ne 0 ]; then
    "${namespaced[@]}" get deployment,pod,service,endpointslice > "$evidence/failure-state.txt" 2>&1 || true
  fi
  KUBECONFIG="$scratch/kubeconfig" kind delete cluster --name "$cluster" > "$evidence/cleanup.log" 2>&1 || result=1
  local remaining
  if ! remaining=$(kind get clusters) || grep -Fxq "$cluster" <<< "$remaining"; then result=1; fi
  rm -f "$scratch/kubeconfig"
  if "$valkey_tag_created"; then docker image rm "$valkey_tag" >/dev/null || result=1; fi
  rmdir "$scratch" || result=1
  if [ "$result" -eq 0 ]; then printf 'absent\n' > "$evidence/cluster-after-cleanup.txt"; fi
  exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

cluster_args=(--name "$cluster" --kubeconfig "$scratch/kubeconfig" --wait 120s)
if [ -n "${SSX_NATIVE_KUBE_NODE_IMAGE:-}" ]; then
  cluster_args+=(--image "$SSX_NATIVE_KUBE_NODE_IMAGE")
fi
kind create cluster "${cluster_args[@]}"
# Docker save/load preserves the tag used by the Pod for its local image lookup.
# Bind that tag to the verified digest and check the imported config ID in CRI.
if docker image inspect "$valkey_tag" >/dev/null 2>&1; then exit 1; fi
docker image tag "$SSX_NATIVE_KUBE_VALKEY_IMAGE" "$valkey_tag"
valkey_tag_created=true
test "$(docker image inspect --format '{{.Id}}' "$valkey_tag")" = "$valkey_image"
kind load docker-image --name "$cluster" ssx-server:qualification "$valkey_tag"
docker exec "$cluster-control-plane" crictl inspecti --output=json "$valkey_tag" \
  > "$evidence/valkey-node-image.json"
jq -e --arg image "$valkey_image" '.status.id == $image' "$evidence/valkey-node-image.json" >/dev/null
"${kube[@]}" create namespace "$namespace"
"${namespaced[@]}" run valkey --image="$valkey_tag" --image-pull-policy=Never \
  --restart=Never --port=6379 --command -- valkey-server --save '' --appendonly no
"${namespaced[@]}" expose pod valkey --port=6379
"${namespaced[@]}" wait --for=condition=Ready pod/valkey --timeout=90s
for attempt in $(seq 1 30); do
  if "${namespaced[@]}" exec valkey -- valkey-cli ping | grep -qx PONG; then break; fi
  sleep 1
done
"${namespaced[@]}" exec valkey -- valkey-cli ping | grep -qx PONG
"${namespaced[@]}" create secret generic slopsearx-native-staging-valkey --from-literal=url=redis://valkey:6379/0

manifests=k8s/native-http-staging
"${kube[@]}" kustomize "$manifests" > "$evidence/rendered.yaml"
"${namespaced[@]}" apply --dry-run=server -k "$manifests" > "$evidence/server-dry-run.log"
"${namespaced[@]}" apply -k "$manifests"
"${namespaced[@]}" rollout status deployment/slopsearx-native-http --timeout=90s
"${namespaced[@]}" get deployment slopsearx-native-http -o json > "$evidence/deployment.json"
"${namespaced[@]}" get endpointslice -l kubernetes.io/service-name=slopsearx-native-http -o json \
  > "$evidence/endpoints.json"
jq -e '[.items[].endpoints[]|select(.conditions.ready==true)] | length==1' "$evidence/endpoints.json" >/dev/null
"${namespaced[@]}" run http-probe --image="$valkey_tag" --image-pull-policy=Never \
  --restart=Never --attach --pod-running-timeout=60s --command -- /bin/sh -ec '
    base=http://slopsearx-native-http:8080
    test "$(wget -q -T 10 -O- "$base/healthz")" = OK
    wget -q -T 10 -O- "$base/openapi.json"
  ' > "$evidence/openapi.json"
jq -e '.info.title=="SlopSearX native HTTP API" and (.paths|has("/search"))' "$evidence/openapi.json" >/dev/null
jq -n --arg source "$(git rev-parse HEAD)" --arg cluster "$cluster" \
  --arg server "$server_image" --arg valkey "$valkey_image" --arg valkey_tag "$valkey_tag" \
  '{source_sha:$source,cluster:$cluster,server_image:$server,valkey_image:$valkey,valkey_import_tag:$valkey_tag,
    server_side_dry_run:true,ready_service_endpoints:1,service_http_status:200}' > "$evidence/source.json"

if [ -n "$worker_image" ]; then
  kind load docker-image --name "$cluster" "$SSX_NATIVE_KUBE_WORKER_IMAGE"
  docker exec "$cluster-control-plane" crictl inspecti --output=json "$SSX_NATIVE_KUBE_WORKER_IMAGE" \
    > "$evidence/worker-node-image.json"
  jq -e --arg image "$worker_image" '.status.id == $image' "$evidence/worker-node-image.json" >/dev/null

  worker_manifests=k8s/native-worker-staging
  worker_name=slopsearx-native-worker
  "${namespaced[@]}" apply --dry-run=server -k "$worker_manifests" > "$evidence/worker-server-dry-run.log"
  "${namespaced[@]}" apply -k "$worker_manifests"
  "${namespaced[@]}" rollout status "deployment/$worker_name" --timeout=90s
  "${namespaced[@]}" get "deployment/$worker_name" -o json > "$evidence/worker-deployment.json"
  worker_pod=$("${namespaced[@]}" get pod -l "app.kubernetes.io/name=$worker_name" -o json |
    jq -er '[.items[]|select(.metadata.deletionTimestamp==null)] |
      select(length==1 and .[0].status.containerStatuses[0].restartCount==0) | .[0].metadata.name')
  worker_probe=(/usr/local/bin/ssx-worker check-readiness --address 127.0.0.1:8081)
  "${namespaced[@]}" exec "$worker_pod" -- "${worker_probe[@]}"

  # Signal only this disposable worker. Its replacement must pass the native probe.
  "${namespaced[@]}" exec "$worker_pod" -- /bin/sh -ec 'kill -TERM 1'
  "${namespaced[@]}" wait --for='jsonpath={.status.containerStatuses[0].restartCount}=1' \
    "pod/$worker_pod" --timeout=90s
  "${namespaced[@]}" wait --for=condition=Ready "pod/$worker_pod" --timeout=90s
  "${namespaced[@]}" exec "$worker_pod" -- "${worker_probe[@]}"
  "${namespaced[@]}" get "pod/$worker_pod" -o json > "$evidence/worker-pod-after-sigterm.json"
  jq -e '
    .status.containerStatuses[0] |
    .restartCount==1 and .ready==true and
    .lastState.terminated.exitCode==0 and .state.running!=null
  ' "$evidence/worker-pod-after-sigterm.json" >/dev/null
  jq -n --arg source "$(git rev-parse HEAD)" --arg worker "$worker_image" \
    '{source_sha:$source,worker_image:$worker,ready_before_and_after_sigterm:true,sigterm_exit:0}' \
    > "$evidence/worker-source.json"
fi

if [ -n "$mcp_image" ]; then
  kind load docker-image --name "$cluster" "$SSX_NATIVE_KUBE_MCP_IMAGE"
  docker exec "$cluster-control-plane" crictl inspecti --output=json "$SSX_NATIVE_KUBE_MCP_IMAGE" \
    > "$evidence/mcp-node-image.json"
  jq -e --arg image "$mcp_image" '.status.id == $image' "$evidence/mcp-node-image.json" >/dev/null

  mcp_manifests=k8s/native-mcp-staging
  mcp_name=slopsearx-native-mcp
  "${namespaced[@]}" apply --dry-run=server -k "$mcp_manifests" > "$evidence/mcp-server-dry-run.log"
  "${namespaced[@]}" apply -k "$mcp_manifests"
  "${namespaced[@]}" rollout status "deployment/$mcp_name" --timeout=90s
  "${namespaced[@]}" get "deployment/$mcp_name" -o json > "$evidence/mcp-deployment.json"
  mcp_pod=$("${namespaced[@]}" get pod -l "app.kubernetes.io/name=$mcp_name" -o json |
    jq -er '[.items[]|select(.metadata.deletionTimestamp==null)] |
      select(length==1 and .[0].status.containerStatuses[0].restartCount==0) | .[0].metadata.name')

  mcp_request() {
    timeout 10s "${namespaced[@]}" exec "$mcp_pod" -- /bin/bash -ec '
      exec 3<>/dev/tcp/127.0.0.1/8000
      printf "GET %s HTTP/1.1\r\nHost: 127.0.0.1:8000\r\nConnection: close\r\n\r\n" "$1" >&3
      cat <&3
    ' request "$1"
  }

  mcp_request /mcp > "$evidence/mcp-anonymous.http"
  grep -Eq '^HTTP/1\.1 401 ' "$evidence/mcp-anonymous.http"
  mcp_request /.well-known/oauth-protected-resource/mcp > "$evidence/mcp-metadata.http"
  grep -Eq '^HTTP/1\.1 200 ' "$evidence/mcp-metadata.http"
  awk 'body {print} /^\r$/ {body=1}' "$evidence/mcp-metadata.http" |
    jq -e '
      .resource == "http://127.0.0.1:8000/mcp" and
      .authorization_servers == ["http://127.0.0.1:8000/"] and
      .bearer_methods_supported == ["header"]
    ' > "$evidence/mcp-metadata-verified.json"

  "${namespaced[@]}" exec "$mcp_pod" -- /bin/sh -ec 'kill -TERM 1'
  "${namespaced[@]}" wait --for='jsonpath={.status.containerStatuses[0].restartCount}=1' \
    "pod/$mcp_pod" --timeout=90s
  "${namespaced[@]}" wait --for=condition=Ready "pod/$mcp_pod" --timeout=90s
  mcp_request /mcp > "$evidence/mcp-after-sigterm.http"
  grep -Eq '^HTTP/1\.1 401 ' "$evidence/mcp-after-sigterm.http"
  "${namespaced[@]}" get "pod/$mcp_pod" -o json > "$evidence/mcp-pod-after-sigterm.json"
  jq -e '.status.containerStatuses[0] |
    .restartCount==1 and .ready==true and
    .lastState.terminated.exitCode==0 and .state.running!=null
  ' "$evidence/mcp-pod-after-sigterm.json" >/dev/null
  jq -n --arg source "$(git rev-parse HEAD)" --arg mcp "$mcp_image" \
    '{source_sha:$source,mcp_image:$mcp,anonymous_http_status:401,resource_metadata_verified:true,
      ready_before_and_after_sigterm:true,sigterm_exit:0}' > "$evidence/mcp-source.json"
fi
