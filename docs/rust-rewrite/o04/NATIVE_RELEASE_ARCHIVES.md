# Native release archive provenance

The **O04 native release archives** workflow builds and smoke-tests native
archives on Linux x86-64, Linux ARM64, and Apple Silicon. Each qualification
artifact includes the tarball, its digest, and receipts for installing,
reinstalling, running, and removing that exact release.

The runtime smoke uses the managed `current/bin` installation on all three
targets. It runs the installed CLI against the installed HTTP server, checks
the release version returned by health, discovery, OpenAPI, and the gateway's
MCP initialize request, and retrieves private fixture results through the
installed HTML and Atom parsers. It probes the server and
worker, checks that the installed MCP service denies anonymous access, and
observes one initialize request from the installed gateway reaching that MCP
denial. The server, worker, MCP service, and disposable Valkey exit cleanly
after SIGTERM. The test uses only the owned fixtures and a pinned Valkey build.
The harness requires kernel-level denial of non-loopback IPv4 and IPv6
connections before it starts any fixture or adapter process. Linux uses a
private network namespace with an unprivileged child. Apple Silicon uses
Seatbelt. A missing isolation prerequisite fails qualification.
Qualification checks the child PID that owns every service listener before
probing it. The installed healthcheck has a fixed loopback address on port
8080, so the smoke requires an exclusive bind there.

Pull requests and pushes affecting packaging, build manifests, or archive
test code trigger this qualification selectively. Before promoting any
distribution candidate, run the archive workflow on canonical `main` and
verify that its source revision is exactly the candidate SHA. An earlier
successful run cannot qualify binaries built from a later source revision.

The native release version comes from `[workspace.package].version`
in `Cargo.toml`. The archive workflow checks that every packaged crate and
the HTTP API inherit that exact version. The installed `ssx`,
`ssx-server`, `ssx-worker`, `ssx-mcp`, and `ssx-gateway` each support
`--version` before loading runtime configuration. Qualification compares
all five outputs and the HTTP and MCP release fields to the managed
`RELEASE-INFO`. The fixed healthcheck and private parser helpers keep
their existing invocation contracts. The MCP wire protocol version is
independent of the release version.

The Python package still uses Release Please and the version recorded in
`.release-please-manifest.json`. The native archive workflow uses its own
Cargo version and does not publish either package.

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
SBOM receipt. It also requires the managed-install runtime receipt and matches
the digest of each exercised binary against the manifest held inside the
archive. It requests a GitHub Actions Sigstore attestation only after those
checks pass. The same bundle covers all three archives and their three SBOMs. The workflow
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

On each supported target, the hosted workflow also builds a private prerelease
from the same source with a version-only Cargo delta. It gives
`ssx-owned-budget` its original explicit version in that fixture to satisfy
libxml's exact dependency and preserve the corresponding lock row. It uses
the two real archives on one dedicated prefix and runs private fixture
journeys after the older install, upgrade, and rollback. It checks the installed
versions and all eight binary digests at each transition, rejects an older
install's attempted upgrade after corrupting the extracted candidate, and
verifies both uninstall paths preserve the managed prefix, its ownership
marker, and data inside and outside the prefix. A control confirms that
losing the whole prefix fails the preservation check.

The `upgrade-qualification` receipt records both archive digests, the exact
version delta, rejection, and runtime evidence. The prerelease archive stays
on the runner. Promotion consumes the canonical archive and SBOM. This
qualifies two compiled release identities built from the same code. Upgrade
compatibility for schema or application changes requires its own qualification.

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
enabled and all three runs at the same commit. Before loading the six
bundles, the rehearsal verifies their source and archive digests, version
witnesses, tags, platforms, and image configs. It checks both Docker and OCI
archive selectors when both are present. It then loads the images into a
disposable runner-local registry, checks each registry manifest against the
qualified image config, and reads back each versioned OCI index by tag and
digest. Evidence records the index, child manifest, image config, and staging
archive digests.

Pull requests exercise the preflight and registry readback with synthetic
images. Their fixture evidence cannot qualify a native component bundle.
Production publication requires its own approval and repository destination.
