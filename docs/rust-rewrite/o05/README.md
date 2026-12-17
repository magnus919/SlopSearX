# O05 native test replacement

[Issue #934](https://github.com/magnus919/SlopSearX/issues/934) owns behavioral
successors for the backend-coupled Python tests and the isolation of any
remaining optional Python wire client. The first gate uses the accepted test
inventory at `80a39718041c9a47b722ca626af3f10fbd53e8da` and runs one exact
native replacement. Its overall result is incomplete. Neither the scoped
execution nor the remaining test counts qualify release or repository-wide
Python retirement.

## Evidence and ownership

| Input | Treatment in the O05 receipt |
| --- | --- |
| F01 Python source dispositions and contract inventory | Check the accepted F01 source inventory. Compare the live Python test paths and changed bytes with the reviewed Git baseline. Report unreviewed additions, removals and changes even when the number of paths agrees. Record index and working-tree deletions separately, including staged deletions whose file returns untracked. Identify each module and retain its F01 regression references and existing successor evidence. |
| A06 cross-surface source discovery | Retain exact source test identities and function hashes. Unreviewed rows remain open. Coverage and evaluation cases keep their existing O07 and O08 handoffs. |
| W00 workflow discovery | Bind the exact original row for the recent saved-search test and record the executed W10 case as its successor. Other cases in the same Python module remain open. |
| Optional and legacy wire clients | Preserve the source-bound standalone `ssx` script in its existing manual-only client job. The independent Python Playwright theme test still runs in required legacy CI. Its native evidence transition remains open. Neither Python client is invoked by O05. |

F01, A06 and W00 are the source ledgers. O05 consumes them and adds receipts
for executed successors. A reference to a native gate or another task
preserves ownership and does not record an executed replacement. Signed
source changes to the reviewed inventory require reconciliation before the
next O05 run. This stage changes no shared CI workflow or frozen fixture.

The retained-pairs and saved-development differentials add tests to
`tests/test_coverage_study_core.py`. The selector-map fixture keeps attempted
and unattempted source counts distinct in
`tests/test_coverage_selector_map_saved_authority.py`. O05 records both
reviewed live source transitions against the original baseline. The index must
contain the exact reviewed stage-zero blob and the working-tree file must
match its SHA-256,
byte count and regular 0644 mode. O05 verifies the required successor even
when both copies match the historical baseline and Git reports no change. The
inventory still shows both accepted paths in `changed` and records their
transitions in `reviewed_successors`.
The differentials add evidence for #940. The 23 historical A06 coverage
handoffs retain their current reconciliation status.

The W00 case originally hid sixty retained definitions with a newly
restricted engine and still found the permitted older definition. The W10
successor creates valid retained definitions under the prior policy, opens a
real TLS reader using the same engine catalog with the sensitive grant
revoked, and checks that the older authorized row stays visible. Revoked
detail responses match the missing-object response. The read leaves the
stored definitions and ordering unchanged.

## Running the first stage

Use the pinned Rust toolchain, disposable Valkey, and
[registered build and temp roots](../../RUST_BUILD_FOOTPRINT.md). Provide an explicit
tool PATH without Python or PyPy, with the Rust build tools and Git needed
by the host. The selected W10 protocol case uses TLS and Valkey without
launching a browser. The full W10 gate still uses the lock-matched browser
client described in the [W10 handoff](../w10/README.md).

```sh
: "${SLOPSEARX_BUILD_RUN:?Set the registered absolute build root}"
export CARGO_TARGET_DIR="$SLOPSEARX_BUILD_RUN/target"
cargo test --locked -p xtask o05::tests::
cargo xtask check O05 --output "$SLOPSEARX_BUILD_RUN/O05.json"
```

A successful scoped execution produces `o05-executed-native-replacement`,
including the exact case and SHA-256 identities of the native server and test
executables. O05 revalidates the Python test inventory, source identities and
the shared source snapshot after execution before publishing that receipt.
The check returns a nonzero exit while the closure-blocking
items in `o05-coverage-reconciliation` remain. A missing Valkey prerequisite,
changed source inventory, detected interpreter, build failure or missing test
completion produces its own failure and no successful replacement receipt.

Continue with reviewed source-to-native mappings and additional real
replacements, including the remaining Python Playwright theme controls.
Legacy reference jobs and their existing coverage policies remain available
during migration. O09 owns switching required gates. G08 owns the later
repository-wide cleanup.
