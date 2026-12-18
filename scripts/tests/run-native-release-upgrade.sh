#!/usr/bin/env bash
# Qualifies the real installer against the canonical and a private version-only archive.
set -euo pipefail
export LC_ALL=C

if [[ $# != 4 ]]; then
  echo 'usage: run-native-release-upgrade.sh WORKSPACE RUNNER_TEMP REVISION TARGET' >&2
  exit 2
fi
workspace=$1
runner_temp=$2
revision=$3
target=$4
case "$target" in
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|aarch64-apple-darwin) ;;
  *) echo 'unsupported archive upgrade target' >&2; exit 2 ;;
esac
[[ "$workspace" == /* && "$runner_temp" == /* && "$revision" =~ ^[a-f0-9]{40}$ ]]
workspace=$(cd "$workspace" && pwd -P)
runner_temp=$(cd "$runner_temp" && pwd -P)
[[ "$(git -C "$workspace" rev-parse HEAD)" == "$revision" ]]
git -C "$workspace" diff --quiet "$revision" --

scratch="$runner_temp/o04-native-archive-upgrade"
evidence="$runner_temp/o04-native-archive-evidence"
qualification="$evidence/upgrade-qualification"
phase=canonical-provenance
last_validated_runtime=none
rejected_upgrade=not-run
owns_scratch=false
cleanup() {
  local result=$? cleanup_result=0
  if ((result != 0)); then
    printf 'Archive upgrade qualification failed: target=%s phase=%s exit=%d last_runtime=%s rejected_upgrade=%s\n' \
      "$target" "$phase" "$result" "$last_validated_runtime" "$rejected_upgrade" >&2
  fi
  if [[ "$owns_scratch" == true ]]; then rm -rf -- "$scratch" || cleanup_result=$?; fi
  if ((result == 0)); then result=$cleanup_result; fi
  exit "$result"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
installer="$workspace/scripts/install-native-release.sh"
packager="$workspace/scripts/package-native-release.sh"
checksum=(sha256sum)
verify_flags=(--strict --check)
if [[ "$target" == aarch64-apple-darwin ]]; then
  checksum=(shasum -a 256)
  verify_flags=(--check)
fi
digest() { "${checksum[@]}" "$1" | awk '{print $1}'; }

version=$(cd "$workspace" && bash scripts/rust-o04-image-release-identity.sh version)
basename="slopsearx-$version-$target"
candidate="$evidence/$basename.tar.gz"
candidate_sha=$(digest "$candidate")
candidate_sbom_sha=$(digest "$candidate.cdx.json")
grep -Fx "$candidate_sha  $basename.tar.gz" "$candidate.sha256"
tar -xOzf "$candidate" "$basename/SHA256SUMS" | cmp - "$evidence/SHA256SUMS"
tar -xOzf "$candidate" "$basename/RELEASE-INFO" | cmp - "$evidence/RELEASE-INFO"

phase=prepare-fixture-source
mkdir -m 0700 "$scratch"
owns_scratch=true
mkdir "$qualification" "$scratch/source" "$scratch/archives" "$scratch/prior" "$scratch/candidate"
fixture_source="$scratch/source"
git -C "$fixture_source" init -q
git -C "$fixture_source" fetch --quiet --depth=1 --no-tags "$workspace" "$revision"
git -C "$fixture_source" -c advice.detachedHead=false checkout -q --detach FETCH_HEAD
[[ "$(git -C "$fixture_source" rev-parse HEAD)" == "$revision" ]]

node=$(command -v node)
[[ -x "$node" ]]
"$node" "$workspace/scripts/tests/native-release-fixture-version.mjs" "$fixture_source" "$version" \
  > "$qualification/fixture-versions.json"
fixture_version=$(jq -er '.fixture_version' "$qualification/fixture-versions.json")
[[ "$fixture_version" != "$version" ]]
printf 'Cargo.lock\nCargo.toml\ncrates/ssx-owned-budget/Cargo.toml\n' | cmp - <(git -C "$fixture_source" diff --name-only)
source_date=$(git -C "$workspace" show -s --format=%aI "$revision")
GIT_AUTHOR_DATE="$source_date" GIT_COMMITTER_DATE="$source_date" git -C "$fixture_source" \
  -c user.name='O04 archive fixture' -c user.email='archive-fixture@slopsearx.invalid' -c commit.gpgSign=false \
  commit -q --signoff -m 'test: derive an unpublished O04 archive version' -- Cargo.toml Cargo.lock crates/ssx-owned-budget/Cargo.toml
fixture_revision=$(git -C "$fixture_source" rev-parse HEAD)
fixture_tree=$(git -C "$fixture_source" rev-parse HEAD^{tree})
[[ "$(git -C "$fixture_source" rev-parse HEAD^)" == "$revision" ]]
[[ -z "$(git -C "$fixture_source" status --porcelain --untracked-files=all)" ]]
git -C "$fixture_source" diff --no-ext-diff --binary "$revision" "$fixture_revision" \
  > "$qualification/fixture-version-only.patch"

# The canonical export is already sealed. Reuse compiled dependencies, then
# verify that the canonical archive and SBOM retain their original digests.
phase=build-fixture-executables
export CARGO_TARGET_DIR="$runner_temp/o04-native-archive-target"
(
  cd "$fixture_source"
  cargo auditable build --locked --offline --release --target "$target" --message-format=json-render-diagnostics \
    -p ssx-cli -p ssx-server -p ssx-worker -p ssx-mcp -p ssx-gateway -p ssx-healthcheck -p ssx-infra \
    --bin ssx --bin ssx-server --bin ssx-worker --bin ssx-mcp --bin ssx-gateway --bin ssx-healthcheck \
    --bin ssx-html-parser --bin ssx-atom-parser
) > "$scratch/fixture-build.jsonl"
jq -es --arg root "$fixture_source/" --arg target "$CARGO_TARGET_DIR/$target/release/" --arg version "$fixture_version" '
  ["ssx","ssx-atom-parser","ssx-gateway","ssx-healthcheck","ssx-html-parser","ssx-mcp","ssx-server","ssx-worker"] as $names |
  [.[] | select(.reason=="compiler-artifact" and .target.kind==["bin"] and .executable!=null and
    (.target.name as $name | $names | index($name) != null))] as $executables |
  if (($executables | map(.target.name) | sort) == $names and all($executables[];
      .fresh == false and (.manifest_path | startswith($root)) and
      (.package_id | endswith("#"+$version) or endswith("@"+$version)) and
      .executable == ($target + .target.name)))
  then $executables | map({binary:.target.name,package:.package_id,manifest:.manifest_path,rebuilt:(.fresh|not)})
  else error("expected exactly eight rebuilt executables from the unpublished source fixture")
  end' "$scratch/fixture-build.jsonl" > "$qualification/fixture-compiler-evidence.json"
phase=assemble-fixture-archive
prior_basename="slopsearx-$fixture_version-$target"
prior_archive="$scratch/archives/$prior_basename.tar.gz"
"$packager" --source-root "$fixture_source" --binary-dir "$CARGO_TARGET_DIR/$target/release" \
  --output-dir "$scratch/archives" --version "$fixture_version" --revision "$fixture_revision" --target "$target"
prior_sha=$(digest "$prior_archive")
tar -xzf "$prior_archive" -C "$scratch/prior"
tar -xzf "$candidate" -C "$scratch/candidate"
prior_dir="$scratch/prior/$prior_basename"
candidate_dir="$scratch/candidate/$basename"
cp "$prior_dir/RELEASE-INFO" "$qualification/prior.RELEASE-INFO"
cp "$prior_dir/SHA256SUMS" "$qualification/prior.SHA256SUMS"

grep -Fx "source_revision=$revision" "$candidate_dir/RELEASE-INFO"
grep -Fx "source_revision=$fixture_revision" "$prior_dir/RELEASE-INFO"
for bin in ssx ssx-server ssx-worker ssx-mcp ssx-gateway; do
  if cmp -s "$prior_dir/bin/$bin" "$candidate_dir/bin/$bin"; then
    printf 'Release version change did not change the installed %s executable\n' "$bin" >&2
    exit 1
  fi
done

prefix="$scratch/managed"
marker="$prefix/.slopsearx-install"
managed_state="$prefix/operator-state"
external_state="$scratch/application-data/retained"
mkdir -m 0700 "$scratch/application-data"
printf '%s\n' 'unmanaged application state fixture' > "$external_state"
external_state_sha=$(digest "$external_state")
valkey="$runner_temp/o04-native-archive-fixture/valkey-server"
harness="$workspace/scripts/tests/native-release-runtime.mjs"

verify_managed_state() {
  [[ -d "$prefix" && ! -L "$prefix" && -d "$prefix/releases" && ! -L "$prefix/releases" ]] || return 1
  [[ -f "$marker" && ! -L "$marker" && -f "$managed_state" && ! -L "$managed_state" ]] || return 1
  [[ -f "$external_state" && ! -L "$external_state" ]] || return 1
  [[ "$(digest "$marker")" == "$marker_sha" && "$(digest "$managed_state")" == "$managed_state_sha" &&
     "$(digest "$external_state")" == "$external_state_sha" ]]
}

verify_active() {
  local expected_version=$1 manifest=$2 release_info=$3
  verify_managed_state
  [[ "$(readlink "$prefix/current")" == "releases/$expected_version" ]]
  (
    cd "$prefix/current"
    cmp -s SHA256SUMS "$manifest"
    cmp -s RELEASE-INFO "$release_info"
    "${checksum[@]}" "${verify_flags[@]}" SHA256SUMS >/dev/null
  )
}

verify_runtime() {
  local phase=$1 phase_version=$2 phase_revision=$3 archive=$4 archive_sha=$5 manifest=$6
  local work="$scratch/$phase" receipt="$qualification/$phase.runtime.json" binaries
  mkdir -m 0700 "$work"
  bash "$workspace/scripts/tests/run-native-release-smoke.sh" "$node" "$harness" \
    "$prefix/current" "$work" "$valkey" "$phase_revision" "$target" "$phase_version" "$archive" > "$receipt"
  binaries=$(jq -Rsc 'split("\n") | map(select(test("^[a-f0-9]{64}  bin/[a-z0-9-]+$")) |
    split("  bin/") | {key:.[1],value:.[0]}) | from_entries' "$manifest")
  jq -es --arg version "$phase_version" --arg revision "$phase_revision" --arg target "$target" \
    --arg sha "$archive_sha" --arg name "${archive##*/}" --argjson binaries "$binaries" '
    length == 1 and (.[0] |
      .status == "passed" and .version == $version and .source_revision == $revision and .target == $target and
      .archive == {name:$name,sha256:$sha} and .binaries == $binaries and
      ($binaries | keys) == ["ssx","ssx-atom-parser","ssx-gateway","ssx-healthcheck",
        "ssx-html-parser","ssx-mcp","ssx-server","ssx-worker"] and
      .release_versions == {binaries:{ssx:$version,"ssx-gateway":$version,"ssx-mcp":$version,
        "ssx-server":$version,"ssx-worker":$version},health:$version,discovery:$version,openapi:$version,
        gateway_initialize:$version})' "$receipt" >/dev/null
  last_validated_runtime=$phase
}

phase=prior-install
bash "$installer" install "$prefix" "$prior_dir"
[[ -f "$marker" && ! -L "$marker" ]]
printf '%s\n' slopsearx-native-install/1 | cmp -s - "$marker"
marker_sha=$(digest "$marker")
[[ ! -e "$managed_state" && ! -L "$managed_state" ]]
printf '%s\n' 'unmanaged prefix state fixture' > "$managed_state"
managed_state_sha=$(digest "$managed_state")
verify_active "$fixture_version" "$qualification/prior.SHA256SUMS" "$qualification/prior.RELEASE-INFO"
verify_runtime prior-install "$fixture_version" "$fixture_revision" "$prior_archive" "$prior_sha" "$qualification/prior.SHA256SUMS"

phase=rejected-upgrade
printf '\nfixture checksum corruption\n' >> "$candidate_dir/bin/ssx"
rejection=0
bash "$installer" install "$prefix" "$candidate_dir" > "$scratch/rejected-upgrade.log" 2>&1 || rejection=$?
[[ "$rejection" == 2 ]]
grep -Fx 'install-native-release: release checksum manifest does not match its files' "$scratch/rejected-upgrade.log"
verify_active "$fixture_version" "$qualification/prior.SHA256SUMS" "$qualification/prior.RELEASE-INFO"
[[ ! -e "$prefix/releases/$version" && ! -L "$prefix/releases/$version" && ! -e "$prefix/.install-lock" ]]
rejected_upgrade=passed
cp "$scratch/rejected-upgrade.log" "$qualification/rejected-upgrade.log"
rm -rf -- "$candidate_dir"
tar -xzf "$candidate" -C "$scratch/candidate"

phase=upgrade
bash "$installer" install "$prefix" "$candidate_dir"
verify_active "$version" "$evidence/SHA256SUMS" "$evidence/RELEASE-INFO"
verify_runtime upgrade "$version" "$revision" "$candidate" "$candidate_sha" "$evidence/SHA256SUMS"
phase=rollback
bash "$installer" activate "$prefix" "$fixture_version"
verify_active "$fixture_version" "$qualification/prior.SHA256SUMS" "$qualification/prior.RELEASE-INFO"
verify_runtime rollback "$fixture_version" "$fixture_revision" "$prior_archive" "$prior_sha" "$qualification/prior.SHA256SUMS"

phase=uninstall-inactive
bash "$installer" uninstall "$prefix" "$version"
[[ ! -e "$prefix/releases/$version" && ! -L "$prefix/releases/$version" ]]
verify_active "$fixture_version" "$qualification/prior.SHA256SUMS" "$qualification/prior.RELEASE-INFO"
phase=uninstall-active
bash "$installer" uninstall "$prefix" "$fixture_version"
verify_managed_state
[[ ! -e "$prefix/current" && ! -L "$prefix/current" ]]
remaining_releases=$(find "$prefix/releases" -mindepth 1 -maxdepth 1 -print)
[[ -z "$remaining_releases" ]]

phase=prefix-loss-control
mv -- "$prefix" "$scratch/hidden-managed-prefix"
if verify_managed_state; then
  echo 'Missing managed installation unexpectedly passed the preservation check.' >&2
  exit 1
fi
mv -- "$scratch/hidden-managed-prefix" "$prefix"
verify_managed_state

phase=seal-qualification-evidence
[[ "$(digest "$candidate")" == "$candidate_sha" && "$(digest "$candidate.cdx.json")" == "$candidate_sbom_sha" ]]
[[ "$(digest "$prior_archive")" == "$prior_sha" ]]
retained_fixture_archives=$(find "$qualification" -name '*.tar.gz' -print)
[[ -z "$retained_fixture_archives" ]]

jq -n --arg revision "$revision" --arg target "$target" --arg version "$version" \
  --arg candidate "$basename.tar.gz" --arg candidate_sha "$candidate_sha" --arg sbom_sha "$candidate_sbom_sha" \
  --arg previous "$prior_basename.tar.gz" --arg previous_sha "$prior_sha" --arg fixture "$fixture_revision" \
  --arg fixture_tree "$fixture_tree" --arg fixture_version "$fixture_version" \
  --arg fixture_patch_sha "$(digest "$qualification/fixture-version-only.patch")" \
  --arg fixture_compiler_sha "$(digest "$qualification/fixture-compiler-evidence.json")" \
  --arg rejected_log_sha "$(digest "$qualification/rejected-upgrade.log")" \
  --arg prior_runtime "$(digest "$qualification/prior-install.runtime.json")" \
  --arg upgrade_runtime "$(digest "$qualification/upgrade.runtime.json")" \
  --arg rollback_runtime "$(digest "$qualification/rollback.runtime.json")" \
  '{schema:1,status:"passed",source_revision:$revision,target:$target,
    candidate:{archive:$candidate,sha256:$candidate_sha,version:$version,sbom_sha256:$sbom_sha},
    prior_fixture:{archive:$previous,sha256:$previous_sha,version:$fixture_version,
      revision:$fixture,tree:$fixture_tree,patch_sha256:$fixture_patch_sha,
      compiler_evidence_sha256:$fixture_compiler_sha,distribution:"runner-local"},
    prior_install:{runtime_sha256:$prior_runtime},
    rejected_upgrade:{exit:2,log_sha256:$rejected_log_sha,active_version:$fixture_version,
      prior_binary_manifest:"preserved",candidate_installed:false},
    upgrade:{runtime_sha256:$upgrade_runtime,active_version:$version},
    rollback:{runtime_sha256:$rollback_runtime,active_version:$fixture_version},
    uninstall:{inactive_removed:true,active_removed:true,managed_prefix_preserved:true,ownership_marker_preserved:true,
      releases_directory_preserved:true,unmanaged_prefix_data_preserved:true,application_data_preserved:true,
      prefix_loss_negative_control:"passed"}}' \
  > "$qualification/upgrade-evidence.json"
