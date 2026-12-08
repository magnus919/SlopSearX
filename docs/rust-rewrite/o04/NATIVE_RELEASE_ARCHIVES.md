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
