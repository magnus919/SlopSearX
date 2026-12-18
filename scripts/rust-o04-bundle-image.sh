#!/usr/bin/env bash
set -euo pipefail

image=${1:?Pass the locally qualified image tag}
receipt=${2:?Pass the component qualification source receipt}
output=${3:?Pass a fresh output directory}
mode="${4:-native}"
test "$#" -eq 3 || test "$#" -eq 4
case "$mode" in native|fixture) ;; *) exit 2 ;; esac
revision=$(git rev-parse HEAD)
service=${image%%:*}
case "$service" in ssx-server|ssx-worker|ssx-mcp) ;; *) exit 2 ;; esac
test "$image" = "$service:$revision"
identity=$(docker image inspect --format '{{.Id}}' "$image")
platform=$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")
version=$(bash scripts/rust-o04-image-release-identity.sh verify "$image" "$revision")
jq -e --arg source "$revision" --arg image "$identity" --arg platform "$platform" '
  .source_sha==$source and .image_id==$image and
  ("linux/"+.architecture)==$platform and (.image_id|test("^sha256:[a-f0-9]{64}$"))
' "$receipt" >/dev/null

observed=''
if [[ "$mode" == native ]]; then
  observed=$(bash scripts/rust-o04-image-release-identity.sh runtime "${service#ssx-}" "$identity")
fi

mkdir "$output"
cp "$receipt" "$output/source.json"
docker save "$image" | gzip -1 > "$output/image.tar.gz"
receipt_digest=$(sha256sum "$output/source.json" | cut -d ' ' -f 1)
digest=$(sha256sum "$output/image.tar.gz" | cut -d ' ' -f 1)
jq -n --arg source "$revision" --arg reference "$image" --arg image "$identity" \
  --arg platform "$platform" --arg digest "$digest" --arg version "$version" \
  --arg mode "$mode" --arg observed "$observed" --arg receipt "$receipt_digest" \
  '{source_sha:$source,reference:$reference,image_id:$image,version:$version,
    platform:$platform,archive_sha256:$digest,source_receipt_sha256:$receipt,
    qualification:{mode:$mode,version_output:$observed}}' > "$output/bundle.json"
