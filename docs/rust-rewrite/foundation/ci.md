# Rust foundation build and smoke

F03 adds an additive Rust workflow. The existing Python checks and service
remain enabled; this workflow validates the new workspace while it is still a
foundation skeleton. Its green result does not establish search, MCP, workflow,
portal, adapter or production readiness.

## Toolchain and support boundary

The repository pins stable Rust 1.99.0 in `rust-toolchain.toml`. Cargo must use
the committed `Cargo.lock`; CI uses `--locked` for builds, tests, Clippy, lane
evidence and dependency policy. Linux x86_64 and aarch64 hosted runners execute
the foundation checks on their native architecture. This is the F03 foundation
matrix, not the shipping artifact qualification promised by O04. Native client
release support for macOS and Windows also remains pending O04 evidence.

`cargo-deny` is installed at 0.20.2. `deny.toml` denies known vulnerabilities,
yanked releases, unmaintained direct workspace dependencies, unapproved
licenses, registry wildcard requirements, and unknown registry or Git sources.
Local path dependencies are allowed because the foundation crates are
`publish = false` members of one workspace; registry wildcard requirements
remain denied. Duplicate versions are warnings while the early dependency
graph is being stabilized. Any new license or source exception must be explicit
in `deny.toml` and reviewed with the dependency change.

## Developer commands

From the repository root, run:

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --workspace
cargo build --locked -p ssx-server --example foundation_readiness
cargo xtask check F03 --output target/rust-evidence/F03.json
sh scripts/rust-foundation-smoke.sh
```

The lane command writes machine-readable, source-bound evidence and exits
nonzero when the F03 case set is incomplete or a required case fails. Workspace
tests are run separately so `xtask`'s own tests are included. The smoke audits
`target/debug/ssx-server` for Python bridge dependencies. It starts the separate
`target/debug/examples/foundation_readiness` fixture on loopback with an
ephemeral port, requires its startup line to identify `mode: foundation`, and
checks the exact HTTP 200 readiness body from `GET /healthz`.

The fixture gets a PATH containing only Python-command tripwires. Calling
`python` or `python3` records a marker and fails the smoke. The executable audit
scans the lockfile for common CPython bridge crates and inspects the packaged
server's dynamic libraries and imported symbols with platform-native tools.
Set `SSX_SERVER_BIN` and `SSX_FOUNDATION_BIN` to use target-specific builds.
The packaged server's native search and shutdown behavior have their own
real-process coverage in the O04 suite.

## CI ownership

`.github/workflows/rust.yml` owns the additive Rust matrix and supply-chain
check. It does not edit or disable Python gates. On both Linux architectures,
the core job runs F03, which owns formatting, Clippy, the workspace tests that
exclude `xtask`, and the native server readiness check. The prerequisites job
uses the same workspace features and selects only the `xtask` test binary.
The Foundation summary requires both jobs and validates the F03 command
results against the run revision and architecture. The supply-chain job checks
the complete workspace against the pinned cargo-deny version. Future Rust issues should
extend this workflow with their explicit evidence gates; removing Python gates
belongs to the separately planned cutover work after replacement suites are
accepted.
