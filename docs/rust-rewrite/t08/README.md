# T08 native backend integration

T08 consumes the accepted native T08A client and accepted T02 HTTP boundary. Read the [rewrite case study](../CASE_STUDY.md), [CLI split](../CLI_AUTHORING_SPLIT.md), and issue #903. The executable gate is `cargo xtask check T08`.

The gate launches the unchanged production HTTP router, SearchService, production npm adapter and real private Valkey in a separate qualification process. A counted loopback provider supplies deterministic npm JSON. This is production-component integration, not foundation-only `ssx-server`, production startup, deployment or O04 distribution acceptance. The CLI imports no backend implementation.

The adapter recorder delegates every request unchanged. npm intentionally does not send page upstream. Adjacent values beyond u64 must reach the adapter exactly as numeric JSON lexemes and decimal text, produce distinct first misses, and each repeat must report cached=true without another adapter/upstream call. Raw adapter JSONL is authoritative for numeric lexemes; the generic serde_json receipt view is not a lossless numeric representation. No upstream pagination capability is invented.

The closed inventory has 17 IDs: all four commands in text/JSON forms, Unicode search, two distinct high pages with repeats, unavailable unknown scope/invalid page (neither dispatches), classified upstream HTTP/malformed-JSON failures and unavailable native server. Gate validation checks actual IDs, outputs/statuses, images, raw adapter requests, cache state and owned cleanup. It first accepts the real receipt, then rejects omission, duplication and image-identity counterfactuals. T08A retains the full original 531 source-bound compatibility receipts plus 30 separate native discovery shape cases. Its actual default and installed images both run that new owner; these counts remain separate.

## Native source build and installation

Required client source-install targets are x86-64 Linux, ARM64 Linux, and Apple Silicon macOS. Windows x86-64 is best effort. See [ADR 010](../../adr/010-support-apple-silicon-macos.md) and the [T08A installation guide](../t08a/README.md#build-and-source-installation) for the toolchain, C compiler, Perl, and make requirements (MSVC/nmake on Windows). Use the pinned Rust toolchain and registered persistent build/cache/TMP roots. `cargo install --debug --locked --path crates/ssx-cli --root "$SSX_INSTALL_ROOT"` installs `$SSX_INSTALL_ROOT/bin/ssx` (`ssx.exe` on Windows). The executable runs without an interpreter or a local backend. T08 runs native HTTP integration on both Linux architectures. T08A covers standalone installation and execution across the client targets.

For T08, set an absolute `SLOPSEARX_TEST_VALKEY_SERVER` and an owned short absolute `SLOPSEARX_TEST_TEMP_ROOT`. An optional `SLOPSEARX_TEST_VALKEY_SERVER_SHA256` must match when present. Run `cargo xtask check T08 --output "$CARGO_TARGET_DIR/rust-evidence/T08.json"`. It builds the normal `ssx-http` examples `t08_fixture` and `t08_cli` and runs the T08A standalone qualification. The integration driver then runs all 17 cases against the two executables qualified by T08A, the normal default build and the separate source install. Each executable must match the SHA-256 recorded by its standalone child receipt before integration. The integration driver also checks native library and dependency separation, retains fresh receipts for both cases, and verifies that the executables remain unchanged.

The explicit native driver is not an automatically discovered test, ignored test or nested Cargo runner. Ordinary workspace tests cannot accidentally invoke environment-dependent integration. Driver children run without Python/PyPy or inherited proxy/backend settings; startup/execution, IO and owned child/socket/listener retirement are bounded.

## Handoff to release engineering

Each real gate writes `O04-HANDOFF.json` below its unique `rust-evidence/t08-native-*` root and embeds that record in T08.json. It names the exact source, lock/toolchain/native host, default and installed CLI images, HTTP assembly/driver/Valkey images, source-install guide, both actual 17-case receipts, optional-client disposition and O04 boundary. Retain it with the actual gate report and raw outputs. O04/#921 owns release archives, signing/promotion, and production install/upgrade/uninstall. No production activation or provider calls are included.

The `adapter_calls_raw` string in each receipt preserves `adapter-calls.jsonl` byte for byte, including page numbers above the unsigned 64-bit range. The gate compares the two copies and checks the numeric lexemes with the lossless parser.

The root `ssx` remains an optional historical standalone stdlib Python wire script during migration. Its exact accepted source identity and lack of backend imports are audited; the native client/backend neither imports nor starts it. No new Python package is introduced and no Python runtime is required by this gate's executable paths.

The [current qualification and O04 handoff](QUALIFICATION.md#december-4-release-handoff)
identifies the tested source and executables, including the T08A receipts for the
same Linux executables used in the two native integration phases. See the
[compatibility ledger](../t08a/intentional-differences.json) for the reviewed
behavior differences. The [November 13 evidence manifest](HOSTED_EVIDENCE-2026-11-13.json)
records historical qualification, including the former Intel macOS target.

The integration exercises the existing production router, service, and adapter
boundary. Browser and renderer contracts are unchanged.
