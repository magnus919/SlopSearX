# Portal mutation and observation recovery rehearsal

This [G04 slice](https://github.com/magnus919/SlopSearX/issues/939) exercises
the final three F01 Valkey rows with synthetic records in a disposable,
socket-only Valkey 8.1.10. The hosted x64 Foundation runtime job uses a
loopback-only network namespace and a read-only source mount. Only its
registered test directory is writable. The fixture uses no external provider
or runtime endpoint.

| F01 row | Evidence after restore | Qualification boundary |
| --- | --- | --- |
| `state.portal_mutation` (W10) | Native research cancellation, saved-event acknowledgement and staged composition replay through the same service methods used by the protected routes. The saved acknowledgement also exercises the generic admission guard. One completed claim replays. An unsettled claim, a wrong finishing claim, a different command and foreign tenant fail without writes. The saved position matches the single retained event. The staged alias points to the single composed job. The interrupted research reservation still carries its original charge and unresolved attempt. | The test uses a synthetic trusted authorization context. The browser, TLS, CSRF, IdP and worker execution are outside this fixture. Legacy pending and completed claims remain in the original namespace. Native receipt equivalence, mixed writers, retry and pause/resume are outside this rehearsal. |
| `state.query_audit` (O01) | The restored audit stream retains original entries, IDs and absolute deadlines. Native telemetry writes redacted records. A private Unix relay forwards one transaction and withholds its reply. The writer reports unsuccessful delivery. The relay observes one connection, one transaction and one corresponding stored stream row. A separate control detects two connections and commits. | The unknown observation marker is a test record. The production telemetry writer has no durable delivery acknowledgement. |
| `state.engine_stats` (O01) | The legacy and native daily hashes retain exact counters and deadlines. A caller-cancelled fixture dispatch and a cache hit add no observations. A separate control rejects substitution of that dispatch for an observed adapter error. A never-observed engine has no hash. | No historical engine status is inferred from missing counters. |

The admission checks use the W10 policy and fixture shapes for each workflow,
including the research `web` intent with an explicit Wikipedia engine. The
three workflow checks and the telemetry checks complete independently before
the combined case decides whether to proceed with backup and recovery.

The rehearsal records a legacy owner, a native owner and a held recovery
generation. It rejects an extra key and a changed absolute deadline before
changing ownership. It checkpoints and restarts the private store, then
restores on a separate socket. The old checkpoint cannot acquire the held
generation. Two independent connections compete for the restored store and
only the stored winner proceeds. The held and restored inventories have
identical key, DUMP and PEXPIRETIME tuples. Research cancellation,
acknowledgement and denials preserve that full inventory during replay.
A successful staged composition replay can refresh two derived research
indexes. The recent index keeps the same DUMP bytes and renews its
24-hour deadline within the bracketed Valkey TIME observations. The ready
index keeps the same members, unrelated scores and persistent lifetime.
Only the composed job's score may advance, within the same time bracket.
All other keys, values and deadlines remain identical. Negative controls
reject a changed unrelated score or durable deadline.

The native evidence contains the exact synthetic legacy mutation bytes,
old observation fields and digest-bound rollback image for a separate
original-reader comparison. The pinned Python mutation guard can classify
the original pending and completed claims via a read-only adapter. If their
original deadlines have elapsed by readback, the check verifies absence in
the exact restore and exercises the source reader on archived bytes in a
separate disposable store. The original O01 modules are writers. A separate isolated check can
compare their emitted synthetic fields and counters against the recovered
records. The native receipt reports that the Python checks have not run in
that process. Any separate check must retain its image, adapter and exact
source digests, and can be withdrawn with the legacy runtime under
[G08 #946](https://github.com/magnus919/SlopSearX/issues/946).

## Evidence entry points

Set `SLOPSEARX_TEST_VALKEY_SERVER` to the absolute path of a pinned Valkey
8.1.10 binary and `SLOPSEARX_TEST_VALKEY_SERVER_SHA256` to its digest. Set
`SLOPSEARX_TEST_TEMP_ROOT` and `TMPDIR` to the same owned short path and run
inside an egress-denied environment.

```sh
cargo test --locked -p ssx-infra --test g04_final_state \
  g04_final_state_handoff -- --include-ignored --show-output --test-threads=1
cargo xtask check G04 --output "$SLOPSEARX_TEST_TEMP_ROOT/G04.json"
```

The x64 Foundation runtime job retains `G04-final-state.json` with the
commit, test binary and Valkey digests and the isolated fixture outcome.
The G04 gate separately verifies and revalidates its source inputs and
publishes measured partial evidence only after all scoped rehearsals pass.
Its namespace receipt accounts for 31 Valkey rows at fixture scope and two
separately owned authority rows. Overall G04 remains incomplete. A release
still requires actual owner fencing, a controlled admission drain, approved
reconciliation of pending and charged operations, an exact cutover rollback
image, and deployment-specific recoverability. A pending outer browser
claim can continue to deny a replay even if an internal acknowledgement
committed. The preserved receipts do not determine the disposition of that
state on behalf of the operator.
