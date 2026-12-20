# G02 packaged recovery

This qualification covers two integrated recovery scenarios from [#937](https://github.com/magnus919/SlopSearX/issues/937).

- The native research worker starts two jobs with different attempt budgets. Each spends one attempt and reaches the private upstream while its response is held. A second real worker is already running when the original worker is killed. The test observes the original leases, waits for normal expiry and verifies that the exhausted job fails with a budget reason and no further request. The retry-eligible job obtains a distinct lease, preserves the interrupted attempt identity and charge, consumes exactly one further attempt, and retains exactly one matching evidence snapshot. Both stale lease tokens are refused and the resulting records remain intact.
- The packaged MCP scheduler commits a due definition against private Valkey. The fixture verifies the held claim against the persisted definition after Valkey’s fractional timestamp normalization. A test relay matches the exact saved publication script, report key, claim bytes, and live lease, forwards the real command, and reads its successful response. The relay closes the connection without forwarding that response. After the first process is killed and a replacement starts, the replacement processes a separate due definition. The original run and slot retain their matching report, baseline, and single event. The test also reads that report through the replacement's authenticated MCP transport. The private upstream sees exactly one request for each definition.

## Protected runner

Use the existing Linux Foundation runtime partition. Its locked workspace all-targets build already produces the dedicated g02_recovery test executable. Run the script after the same-attempt O04 protected receipt is produced and while its corresponding executable bytes remain available.

~~~bash
scripts/rust-g02-packaged-recovery.sh \
  target/rust-evidence/O04.json \
  target/rust-evidence/partitions/runtime/workspace.jsonl \
  target/rust-evidence/partitions/runtime/G02-packaged-recovery
~~~

The script checks the source revision, tree, architecture, run and attempt against O04. It locates the exact test executable in the existing compiler records, verifies its hash and size against the compiler image inventory, and compares the three executable digests to O04. It runs each required selector in an isolated PID and network namespace, with individual read-only binds for the four executable files. The child uses fixture paths and cannot traverse the host build directory. The Rust harness checks loopback reachability, absence of an external network interface or default route, dropped capabilities, and immediate IPv4 and IPv6 egress denial before starting Valkey or any fixture process. It rejects missing or redirected adapter configuration. Child commands have an explicit environment. The namespace includes a single read-only system CA bundle at its standard Linux path so the shipped TLS verifier can initialize. Each namespace checks the bundle digest before running its selector. The script logs the digest as a platform input and includes it in a successful receipt.

The script writes each raw log, checks its exit and exact scenario marker, rechecks each executable’s file identity and digest around both launches, then checks the input receipt digests, and writes a positive receipt only after both cases pass. Failed logs can be archived by a protected workflow after the script exits. The wrapper reports filesystem availability and private scratch usage before execution and on exit, then removes the private work directory. Ordinary Cargo test runs skip these two cases. The protected runner explicitly selects them and requires one completed pass and the exact proof line for each case. The runtime guard rejects direct execution outside the isolated Linux fixture.

## Remaining G02 acceptance

The packaged recovery receipt qualifies the two cases above. The x64 Foundation runtime step runs this focused qualification after O04. Exact-head hosted execution is still required. G02 also requires a cross-surface denial and redaction matrix, additional crash and cancellation outcomes, and measured RSS, descriptor, ownership, and admission fairness evidence for retained responses and the F08 transport boundary.
