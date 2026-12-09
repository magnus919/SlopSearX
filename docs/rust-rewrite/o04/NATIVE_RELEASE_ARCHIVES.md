# Native release archive provenance

The **O04 native release archives** workflow builds and smoke-tests native
archives on Linux x86-64, Linux ARM64, and Apple Silicon. Each qualification
artifact includes the tarball, its digest, and a receipt for installing,
reinstalling, and removing that exact release.

Each archive also carries a CycloneDX SBOM sidecar and a receipt that binds the
archive and SBOM digests to the source revision and target. Cargo Auditable
records Rust runtime dependencies in the shipped executables. Syft reads the
embedded metadata after installation and requires crate evidence from all
eight binaries. The dependency inventory covers embedded Rust crate metadata.
The platform evidence records dynamically linked system libraries.

For an approved provenance rehearsal, dispatch that workflow on canonical
`main` with `attest` enabled. After all three archive jobs pass, the provenance
job takes the tarballs and SBOMs from that same run. It checks the version,
target, source revision, and both digests against the archive metadata and
SBOM receipt before requesting a GitHub Actions Sigstore attestation. The
same bundle covers all three archives and their three SBOMs. The workflow
retains the bundle, digest bindings, and verification result for each file.

Download an archive, its matching SBOM, and the provenance bundle from the
same workflow run. Verify both files against the approved revision and use the
SBOM receipt to confirm they are the expected pair.

```sh
for subject in "$archive" "$archive.cdx.json"; do
  gh attestation verify "$subject" --repo magnus919/SlopSearX \
    --bundle provenance.sigstore.json \
    --signer-workflow magnus919/SlopSearX/.github/workflows/rust-o04-release-archive.yml \
    --source-ref refs/heads/main --source-digest "$approved_revision" \
    --deny-self-hosted-runners
done
```

This workflow retains qualification artifacts in GitHub Actions. Publishing a
distribution release uses a separate authorized promotion step.

## Install, upgrade, and remove a native release

Verify the archive and its SBOM against the approved bundle before you
extract the release. Use the installer from the corresponding SlopSearX
source revision and choose a dedicated prefix under your home directory.
The installer verifies all packaged files and activates the version it
installs. Add the active binary directory to your shell's PATH.

```sh
mkdir -p "$HOME/.local"
prefix="$HOME/.local/slopsearx"
./scripts/install-native-release.sh install "$prefix" "$release_directory"
export PATH="$prefix/current/bin:$PATH"
ssx --help
```

To upgrade, verify and extract the newer archive, then run the same
install command with the new release directory. The previous version
stays available. Activate it by version if you need to roll back.

```sh
./scripts/install-native-release.sh activate "$prefix" "$previous_version"
```

Remove an installed version using the same prefix and the version you want
to remove. Removing the active version also removes its active link. Remove
the PATH entry when you finish using the installation. Application
configuration and data live outside the managed release directories.

```sh
./scripts/install-native-release.sh uninstall "$prefix" "$installed_version"
```

The native server, worker, and MCP staging images use the same workspace
version as the archives. Their OCI configuration labels retain the source
revision and version. The component workflows verify both labels before
exporting an image bundle and record the version alongside the image ID,
platform, and archive digest in `bundle.json`.

The **O04 native image digest promotion rehearsal** accepts three successful
component workflow run IDs from canonical `main`, with staging export
enabled and all three runs at the same commit. It loads their verified image
bundles into a disposable runner-local registry. It checks each registry
manifest against the qualified image config, then assembles and reads back a
versioned OCI index for each service. The evidence records the index, child
manifest, image config, and staging archive digests. Production publication
requires its own approval and repository destination.
