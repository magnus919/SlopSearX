# OAuth and browser authority handoff rehearsal

This G04 slice rehearses the [T04 drain/reissue contract](../t04/README.md)
and the [T09 drain/relogin decision](../architecture/state-compatibility.md#t09-browser-authority-exception-cutover-remains-g04g07-gated).
It uses synthetic identities on socket-only Valkey 8.1.10 inside an
egress-denied test environment. The test starts and reaps its own Valkey
processes. It accepts no endpoint, live credentials, provider traffic, or
production state.

| F01 rows | Private fixture disposition | Observed behavior |
| --- | --- | --- |
| OAuth client, code, access, refresh | Exclusive drain and fresh registration | The native fixture writes source-shaped synthetic values under all four original key families. The native store denies those identifiers and tests one successful code redemption under competition, refresh replay denial, code expiry, and linked revocation. |
| Browser OIDC transaction and session | Exclusive drain and fresh session | The fixture runs the exact original transaction claim Lua and checks native consume, replay, expiry, and membership revision revocation. The rollback store contains neither retired generation's records and admits a fresh legacy-shaped fixture session. |
| Browser rate limits | Controlled expiry | The exact original rate Lua and native browser storage primitive each allow and then deny a synthetic request, with finite absolute Valkey deadlines. The fixture waits for each retired runtime's counter to expire before admitting the other runtime. |
| Browser audit | Preserve | A source-shaped audit event and the native browser authority append to separate streams. The streams retain their exact dump bytes, entry IDs and absolute deadlines through the tested drain and restoration. Two opaque synthetic outcome records also remain byte-identical. |

The G04 command and hosted job require no interpreter. They export synthetic
legacy and fresh fixture bytes, deadlines, digests, and the digest-bound
rollback image for an independent original-reader check. That check runs in
a separate registered offline evidence run against the pinned original
Python storage and portal sources. The historical reader evaluates live
synthetic records at their recorded observation time. The private rollback
restore verifies retired handles against the actual post-drain image.
The native receipt states whether the original Python reader ran. Keep any
separate reader result with its exact input, adapter and source identities.
The adapter is outside the source tree, outside O05's backend tests, and
withdrawn with the original readers under [G08 #946](https://github.com/magnus919/SlopSearX/issues/946).
A full OAuth exchange and a full OIDC login through an IdP are outside this
fixture's scope.

The fixture records the legacy owner, a held generation, a completed drain,
the native owner, a second hold and completed drain, and the resumed legacy
owner. A Valkey compare-and-set makes two independently running controller
processes compete for one fixture promotion. The controllers wait at a common
start barrier. The hold survives a Valkey restart, and the stopped fixture
writer cannot seed another identity. The atomic drain compares every retained
and retiring key against the observed bytes and absolute deadline. It refuses
an unexpected key, a changed deadline, an owner mismatch or a persistent
credential before deleting anything. Only the exact enumerated fixture
credential keys can retire.

Rollback requires the post-drain generation. The test restores the pre-drain
image on a separate socket, confirms it still contains old credential records,
and refuses to promote it. It then restores the post-drain image, verifies
the same inventory digest and original audit deadlines, resumes the legacy
fixture once, and checks that the retired handles still fail. Fresh OAuth
registration and browser session issuance are fixture operations. Keep the
pre-drain backup restricted. Re-enabling its credentials could undo a
revocation. Production rollout still requires separate evidence that all
old issuers, replicas and workers stopped, reconciliation of pending and
completed workflow commands, approved reauthorization and relogin, and
exact rollback-image qualification. The fixture ownership marker is not
wired into either production server.

## Evidence entry points

Set `SLOPSEARX_TEST_VALKEY_SERVER` to a pinned absolute Valkey executable and
`SLOPSEARX_TEST_VALKEY_SERVER_SHA256` to its verified digest. Set
`SLOPSEARX_TEST_TEMP_ROOT` and `TMPDIR` to the same owned short path. Run
the following inside the approved egress-denied environment.

```sh
cargo test --locked -p ssx-infra --test g04_identity \
  g04_identity_handoff_restart_and_rollback -- --include-ignored --show-output --test-threads=1
cargo xtask check G04 --output "$SLOPSEARX_TEST_TEMP_ROOT/G04.json"
```

The existing x64 Foundation runtime job runs the scoped scenario inside its
bubblewrap sandbox and retains `G04-identity.json` with the exact source,
test executable and Valkey identities. The hosted case
checks a separate network namespace with only the loopback interface and
no effective capabilities. It qualifies the identity slice.

The scoped test emits `G04_IDENTITY` with synthetic fixture input only. It reports
monotonic backup and restore durations, checkpoint and restored inventory
digests, and absolute Valkey deadlines. The G04 gate verifies the original
inputs and fixture digests before and after execution. It publishes scoped
evidence only when all required rehearsal families complete. The overall
receipt remains incomplete and exits nonzero. It leaves browser mutation
idempotency, query audit and engine statistics open. The portal membership
directory and gateway OAuth client file remain with their non-Valkey owners.
