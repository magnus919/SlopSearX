# Native selector evidence

`ssx-coverage-evidence` is the Linux observer and replay verifier for the read-only O07 operation `ssx-coverage-replay derive-registered-selector`. It consumes the existing registered config and retained selector input. O07 checks the applicable collection, live-acquisition or saved-corpus lineage and the exact late registration. The hosted receipt qualification uses the frozen collection fixture.

## Issue and verify

Use a trusted Linux mount namespace with genuine procfs. Run both commands under verified OS egress denial for offline qualification. Use an independently trusted build of the replay operator and retain its actual locked Cargo build record. The build custodian must protect the executable and its storage from concurrent modification. Supply its canonical path under kernel-enforced read-only mounts for the executable and every ancestor. The executable mount must permit execution. Its ownership and mode must meet the executable custody checks.

```bash
cargo build --locked -p ssx-infra --bin ssx-coverage-evidence --bin ssx-coverage-replay

ssx-coverage-evidence issue \
  --reservation /private/evidence/reservation.json \
  --reservation-sha256 "$independent_reservation_sha256" \
  --bundle /private/evidence/new-bundle

ssx-coverage-evidence verify \
  --reservation /private/evidence/reservation.json \
  --reservation-sha256 "$independent_reservation_sha256" \
  --bundle /private/evidence/new-bundle \
  --observation-sha256 "$independent_observation_sha256"
```

The reservation and the build record are private, owner-controlled regular files with mode `0600`. Supply canonical absolute paths and an existing mode-`0700` parent for the new bundle outside the checkout. The checkout must be a clean Git repository with its own `.git` directory. Source measurement disables Git transports and refuses partial clone or promisor settings, external filters, includes, Git metadata indirection and active worktree configuration. It permits a regular inactive sparse-checkout configuration only when each of the three disabled settings occurs exactly once. It measures both tracked objects and physical source bytes and checks them against the reserved revision. Current limits are 20,000 paths, 64 MiB per source file, 768 MiB of tracked source, 256 MiB for the ELF image, 2 MiB for process stdout, and 45 seconds for the fixed invocation. Git metadata commands have a 15-second limit and the streamed object batch has a separate 120-second limit. Retained inputs also remain subject to O07's own bounds.

A `slopsearx-o08-selector-reservation/1` object specifies the `plan_id`, `run_id`, issuer, `reservation_id`, zero request and microdollar caps, absolute wall deadline in Unix milliseconds, `operation` of `derive-registered-selector`, `source_revision`, `checkout`, `executable`, and exact `config`, `retained_input` and `locked_build` pins. Each pin contains a path and its raw-byte SHA-256. The locked build record supplies `schema: slopsearx-o08-locked-build/1`, the source revision, `binary_target: ssx-coverage-replay`, binary SHA-256 and bytes, Rust and Cargo versions, host target, lockfile SHA-256 and `locked: true`. Retain the independent build record and the build's native artifact diagnostics.

Each reservation declares a comparison of `{"status":"pinned","output_sha256":"…"}` or `{"status":"unavailable"}`. The expected output pin comes from independent evidence. A successful derivation with matching independent output is accepted. A comparison mismatch is rejected. An unavailable comparison produces an inconclusive result. The command can successfully seal and verify all three classifications. Inspect the outcome field to interpret the result. Invocation failure, invalid custody or an unusable clock leaves an unsealed attempt and exits unsuccessfully.

Issue writes the system wall/monotonic observation, exact selector stdout, O03 1.0.0 source, runtime and qualification receipts, and a manifest published last. Preserve the observation digest through independent custody. A digest read from the bundle being verified cannot supply that trust. The verifier remeasures source, image and inputs, checks the external observation pin and every retained receipt, and runs the fixed operation again. It compares the complete stdout byte for byte, including operation order. Recomputed local hashes cannot substitute other output. The replay measures current execution and checks the original separately pinned observation. The replay cannot recover the original process clock from the bundle.

The tool verifies independently pinned reservation bytes. Issuer authentication and production permission issuance remain separate. The tool opens the executable and its ancestors without following symlinks, checks the exact pinned image bytes, and rechecks the named path and descriptor before ordinary path execution. It opens the running child's executable through the child's pinned procfs directory, checks the parent relationship and the executable's mount, inode and metadata, and hashes the running image before accepting the result. It refuses unusable mounts, a mismatched running image or unavailable procfs evidence. It executes the fixed subcommand with a scrubbed environment and no alternate launch mechanism. The known-zero request and cost facts apply exclusively to this read-only operation and its verified replay. Prior events in the retained source material carry their original accounting, including unknown outcomes.

## Qualification scope

The existing Foundation runtime x64 O07 step compares the synthetic frozen fixture with historical selector oracle rows and separately bound registration inputs. It retains the actual Cargo build receipt, all three outcomes and corrupt-bundle controls, and requires the rehashed output substitution to fail actual replay. It also requires refusal before execution for a writable image mount and a substituted locked image digest. The isolated job also records unchanged synthetic peer traffic during the observer and verifier and preserves permission setup outcomes. A special mode stripped by the environment is reported as `setup_inconclusive`.

Full #941 remains open, including the integrated `cargo xtask check O08`, production authority and settlement, actual dispatch and unknown outcomes, cost and request accounting, grading, material lock, and final verification and Python retirement.
