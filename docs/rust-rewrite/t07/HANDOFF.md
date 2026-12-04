# T07 native gateway handoff

The remote MCP client is the `ssx-gateway` executable. Operators can follow
the [source install and client migration instructions](../../MCP_SERVER.md#44-remote-gateway-agent-host-cli)
and reuse the existing remote URL, static token or OAuth settings. O04 owns
signed releases, package distribution, and production installation paths.

## Qualification and parity

| Contract | Evidence |
| --- | --- |
| Tools, resources, resource templates, prompts and error envelopes | `cargo xtask check T07` compares direct requests against the raw stdio forwarder used by the executable. It keeps structured error results and protocol errors separate. |
| Startup, cancellation, shutdown and session isolation | T07 exercises startup and cancellation through the raw forwarding path. Foundation runs the fresh-process tests in `unix_stdio.rs`, `unix_instances.rs` and `unix_oauth.rs`. |
| Linux source installation | On x86-64 and arm64, T07 runs `cargo install --locked --debug --path crates/ssx-gateway` with a fresh install root and the existing Cargo target. The session isolation test launches the installed executable with an empty inherited environment and empty `PATH`, supplies only the fixture URL and client credential, and verifies two real MCP sessions. The receipt records the installed binary's SHA-256 and disposable install root cleanup. |
| Apple Silicon source installation and HTTPS | The [installed gateway workflow](../../../.github/workflows/rust-gateway-tls.yml) installs the exact `ssx-gateway` candidate, runs a real MCP session using the default public trust roots, and retains the receipt and binary. |

Use the same tested source revision for the Linux and Apple Silicon receipts.
The Apple Silicon artifact includes the installed binary. The Linux receipt
includes its digest, the install command, and the fixture results.

## Compatibility decisions

- MCP server hosting stays on the server executable. The native gateway
  accepts the remote client settings and operates as a stdio-to-HTTP proxy.
- Startup errors sent to stderr omit upstream diagnostics and credentials.
  Stdout carries MCP protocol messages.
- Supported targets are x86-64 Linux, arm64 Linux, and Apple Silicon macOS.
  Windows work remains advisory. The
  [platform decision](../../adr/010-support-apple-silicon-macos.md) records
  public HTTPS qualification and the optional private CA investigations.
