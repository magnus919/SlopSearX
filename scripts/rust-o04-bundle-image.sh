#!/usr/bin/env bash
set -euo pipefail

image=${1:?Pass the locally qualified image tag}
receipt=${2:?Pass the component qualification source receipt}
output=${3:?Pass a fresh output directory}
revision=$(git rev-parse HEAD)
identity=$(docker image inspect --format '{{.Id}}' "$image")
platform=$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")
version=$(bash scripts/rust-o04-image-release-identity.sh verify "$image" "$revision")
jq -e --arg source "$revision" --arg image "$identity" --arg platform "$platform" '
  .source_sha==$source and .image_id==$image and
  ("linux/"+.architecture)==$platform and (.image_id|test("^sha256:[a-f0-9]{64}$"))
' "$receipt" >/dev/null

mkdir "$output"
cp "$receipt" "$output/source.json"
docker save "$image" | gzip -1 > "$output/image.tar.gz"
digest=$(sha256sum "$output/image.tar.gz" | cut -d ' ' -f 1)
jq -n --arg source "$revision" --arg reference "$image" --arg image "$identity" \
  --arg platform "$platform" --arg digest "$digest" --arg version "$version" \
  '{source_sha:$source,reference:$reference,image_id:$image,version:$version,
    platform:$platform,archive_sha256:$digest}' > "$output/bundle.json"
