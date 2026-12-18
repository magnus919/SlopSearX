#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

inputs=${1:?Pass the directory of qualified image bundles}
evidence=${2:?Pass a fresh evidence directory}
mode=${3:-native}
test "$#" -eq 2 || test "$#" -eq 3
case "$mode" in native|fixture) ;; *) exit 2 ;; esac
source=$(git rev-parse HEAD)
version=$(bash scripts/rust-o04-image-release-identity.sh version)
tag="v${version//+/_}"
test "${#tag}" -le 122
registry_image=docker.io/library/registry@sha256:0048f150f897f13caeb4874e7a9c581792c6a7a101f60b024ddec7d81835cf89
oci_index=application/vnd.oci.image.index.v1+json
oci_manifest=application/vnd.oci.image.manifest.v1+json
docker_manifest=application/vnd.docker.distribution.manifest.v2+json
digest_pattern='^sha256:[0-9a-f]{64}$'

# Verify all six exact artifacts before creating the disposable registry or
# loading any image. In particular no stale local tag can satisfy load readback.
qualified=()
for service in server worker mcp; do
  for arch in amd64 arm64; do
    verified=$(python3 scripts/rust-o04-verify-image-bundle.py \
      "$inputs/$service/$arch" "$service" "$arch" "$source" "$version" "$mode")
    qualified+=("$verified")
  done
done
position=0

mkdir -- "$evidence"
registry_container=$(docker run --detach --rm --publish 127.0.0.1::5000 "$registry_image")
trap 'docker rm --force "$registry_container" >/dev/null 2>&1 || true' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
registry=$(docker port "$registry_container" 5000/tcp)
[[ "$registry" =~ ^127\.0\.0\.1:[0-9]+$ ]]
registry_request() {
  curl --noproxy 127.0.0.1 --fail --silent --show-error "$@"
}

registry_request --max-time 3 --retry 10 --retry-connrefused --retry-delay 1 \
  "http://$registry/v2/" >/dev/null

file_digest() {
  local sum
  sum=$(sha256sum "$1")
  printf 'sha256:%s\n' "${sum%% *}"
}

header_digest() {
  awk 'tolower($1) == "docker-content-digest:" { gsub(/\r/, "", $2); print $2 }' "$1"
}

for service in server worker mcp; do
  name="ssx-$service"
  repository="$registry/qualified/$name"
  api="http://$registry/v2/qualified/$name"
  for arch in amd64 arm64; do
    input="$inputs/$service/$arch"
    reference="$name:$source"
    read -r image bundle_digest <<< "${qualified[position]}"
    position=$((position + 1))
    if docker image inspect "$reference" >/dev/null 2>&1; then
      printf 'Expected a fresh image reference before load: %s\\n' "$reference" >&2
      exit 1
    fi
    docker load --input "$input/image.tar.gz"
    test "$(docker image inspect --format '{{.Id}} {{.Os}}/{{.Architecture}}' "$reference")" = "$image linux/$arch"
    test "$(bash scripts/rust-o04-image-release-identity.sh verify "$reference" "$source")" = "$version"

    child_tag="$tag-$arch"
    docker tag "$reference" "$repository:$child_tag"
    docker push "$repository:$child_tag"
    docker image rm "$reference" >/dev/null
    child="$evidence/$service-$arch.manifest.json"
    registry_request --max-time 20 -D "$child.headers" -o "$child" \
      -H "Accept: $oci_manifest, $docker_manifest" "$api/manifests/$child_tag"
    child_digest=$(header_digest "$child.headers")
    [[ "$child_digest" =~ $digest_pattern ]]
    test "$child_digest" = "$(file_digest "$child")"
    child_type=$(jq -er --arg image "$image" --arg oci "$oci_manifest" --arg docker "$docker_manifest" '
      select(.schemaVersion==2 and .config.digest==$image and (.layers|length)>0) |
      .mediaType | select(.==$oci or .==$docker)
    ' "$child")
    registry_request --max-time 20 -H "Accept: $child_type" \
      "$api/manifests/$child_digest" | cmp -s - "$child"

    config="$evidence/$service-$arch.config.json"
    registry_request --max-time 20 -o "$config" "$api/blobs/$image"
    test "$(file_digest "$config")" = "$image"
    jq -e --arg arch "$arch" --arg source "$source" --arg version "$version" '
      .os=="linux" and .architecture==$arch and
      .config.Labels["org.opencontainers.image.revision"]==$source and
      .config.Labels["org.opencontainers.image.version"]==$version
    ' "$config" >/dev/null

    size=$(wc -c < "$child" | awk '{print $1}')
    jq -n --arg digest "$child_digest" --arg media_type "$child_type" --argjson size "$size" --arg arch "$arch" \
      '{mediaType:$media_type,digest:$digest,size:$size,platform:{os:"linux",architecture:$arch}}' \
      > "$evidence/$service-$arch.descriptor.json"
    jq -n --arg image "$image" --arg digest "$child_digest" --arg archive "$bundle_digest" \
      '{image_id:$image,manifest_digest:$digest,bundle_digest:$archive}' > "$evidence/$service-$arch.identity.json"
  done

  index="$evidence/$service.index.json"
  jq -s --arg media_type "$oci_index" --arg source "$source" --arg version "$version" '
    {schemaVersion:2,mediaType:$media_type,manifests:.,annotations:{
      "org.opencontainers.image.revision":$source,
      "org.opencontainers.image.version":$version
    }}
  ' "$evidence/$service-amd64.descriptor.json" "$evidence/$service-arm64.descriptor.json" > "$index"
  registry_request --max-time 20 -X PUT -D "$index.headers" -o /dev/null \
    -H "Content-Type: $oci_index" --data-binary "@$index" "$api/manifests/$tag"
  index_digest=$(header_digest "$index.headers")
  [[ "$index_digest" =~ $digest_pattern ]]
  test "$index_digest" = "$(file_digest "$index")"
  for reference in "$tag" "$index_digest"; do
    registry_request --max-time 20 -H "Accept: $oci_index" \
      "$api/manifests/$reference" | cmp -s - "$index"
  done
  jq -s --arg digest "$index_digest" --arg service "$service" --arg tag "$tag" '
    {service:$service,tag:$tag,index_digest:$digest,platforms:{amd64:.[0],arm64:.[1]}}
  ' "$evidence/$service-amd64.identity.json" "$evidence/$service-arm64.identity.json" > "$evidence/$service.promotion.json"
done

jq -s --arg source "$source" --arg version "$version" --arg registry "$registry_image" --arg mode "$mode" '
  {source_revision:$source,version:$version,qualification_mode:$mode,registry_image:$registry,images:.}
' "$evidence/server.promotion.json" "$evidence/worker.promotion.json" "$evidence/mcp.promotion.json" > "$evidence/promotion.json"
