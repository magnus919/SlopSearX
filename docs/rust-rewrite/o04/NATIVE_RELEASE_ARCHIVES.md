# Native release archive provenance

The **O04 native release archives** workflow builds and smoke-tests native
archives on Linux x86-64, Linux ARM64, and Apple Silicon. Each qualification
artifact includes the tarball, its digest, and the installed-binary evidence.

Each archive also carries a CycloneDX SBOM sidecar and a receipt that binds the
archive and SBOM digests to the source revision and target. Cargo Auditable
records Rust runtime dependencies in the shipped executables. Syft reads the
embedded metadata after installation and requires crate evidence from all
eight binaries. The dependency inventory covers embedded Rust crate metadata.
The platform evidence records dynamically linked system libraries.

For an approved provenance rehearsal, dispatch that workflow on canonical
`main` with `attest` enabled. After all three archive jobs pass, the provenance
job takes the tarballs from that same run. It checks version, target, source
revision, and archive digest before requesting a GitHub Actions Sigstore
attestation. The job verifies the resulting bundle against each archive and
retains the bundle and per-archive verification results.

Download an archive and the matching provenance bundle from the same workflow
run. Verify the digest, workflow identity, and source revision before using
the archive:

```sh
gh attestation verify "$archive" --repo magnus919/SlopSearX \
  --bundle provenance.sigstore.json \
  --signer-workflow magnus919/SlopSearX/.github/workflows/rust-o04-release-archive.yml \
  --source-ref refs/heads/main --source-digest "$approved_revision" \
  --deny-self-hosted-runners
```

This workflow retains qualification artifacts in GitHub Actions. Publishing a
distribution release uses a separate authorized promotion step.
