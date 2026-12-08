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
