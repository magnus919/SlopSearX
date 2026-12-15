# Native operator checkout inspection

`ssx-coverage-replay verify-operator-inputs` checks the pinned operator config,
registered public inputs, and registered plan. The optional `--checkout PATH`
adds a read-only check that the explicitly supplied Unix source checkout is at
the registered source revision, has a clean tracked and untracked inventory,
and contains working bytes equal to both the bytes already read through the
config and the corresponding committed Git blobs. It also reports the
configured private roots as missing or verifies that existing roots are
owned, non-symlink directories with mode `0700`.

```sh
ssx-coverage-replay verify-operator-inputs \
  --config /operator/stage-config.json \
  --config-sha256 <registered-config-sha256> \
  --checkout /source/SlopSearX
```

The checkout path is explicit; the executable does not infer it from its build
location. The operator supplies a trusted, operator-managed checkout and keeps
it stable throughout inspection; the verifier checks its registered revision
and contents but does not establish repository origin or trust provenance. It
binds the three registered source materials (`coverage_source`,
`production_rerank_source`, and `dependency_lock`) to the checkout. When the
registered source closure is version 2, it also checks the exact 16-file source
pin inventory against both working files and committed blobs. For the
registered protocol version 4 with both development and confirmation set to
`frozen-pool/1`, it accepts only either complete allowlisted material triple:
the task-use v4 protocol, cohorts, and companion, or the input-corrected v4
protocol, cohorts, and companion. Those triples are checked against the same
digests as the Python gate and band-companion validators; components from the
two triples cannot be cross-mixed. Both fresh stage kinds are supported for
each complete triple. The verifier requires the version 2 source closure,
reconstructs the version 2 acquisition manifest, and selects the frozen
rerank source path. A `native_frozen_collection` config is
shape-checked and accepted only for that frozen mode; it is never launched or
treated as qualified dispatch. Mixed, saved-corpus, and other per-stage input
modes remain unsupported.

The separate `ssx-coverage-replay inspect-saved-origin COLLECTION CAPTURE`
command performs historical package-integrity inspection only. It embeds and
checks the exact public saved-development protocol and uses that protocol's
origin stage, source revision, and package SHA-256 with the existing no-follow
package-tree verifier. Its report explicitly denies target-stage eligibility,
authority, import, and quality credit, and reports zero current search/capture
calls. The protocol does not pin the origin acquisition-plan or historical
runner sidecars, so this command reports both as unverified and does not accept
caller-provided replacement pins. The earlier schema-fixed target registration
is retired. The later atomic-handoff target was invoked and terminated at
selector-map admission, and that target identity is retired. A still-later
float-compatible registration is only prospective, unadmitted, and uninvoked.
This command grants no fresh-stage eligibility to any of them. The private
origin package is not in the repository bundle, so the production command
refuses missing or substituted package trees. The synthetic positive unit
fixture exercises the same package inspection function with test-only pins; it
is not historical evidence. The origin-only traversal caps total entries
(files and directories, including empty directories, across both roots) at
8,192, directories at 1,024, nesting at 32 levels, each file at 64,000,000
bytes, and total bytes at 512 MiB. The per-file origin limit is stricter than
the offline-stage 64 MiB per-file limit; the 512 MiB aggregate limit matches.
The entry, directory, and depth ceilings bound traversal overhead and
recursion. They are safety limits,
not dimensions claimed by the historical protocol. The separate
`verify-saved-package` behavior is unchanged.

The native verifier's active source inventory, accepted frozen-v4 triples, and
acquisition policy are maintained together in the versioned
`operator_frozen_data.json` embedded into the executable. Rust integration
fixtures consume that same file. Historical migration parity was exercised by
the [test implementation at source commit
`7f6f97444e9875b1d43a2ffad282787ded39b785`](https://github.com/magnus919/SlopSearX/blob/7f6f97444e9875b1d43a2ffad282787ded39b785/tests/test_coverage_operator_runner.py)
with this command:

```sh
pytest -q tests/test_coverage_operator_runner.py -k 'registered_v4_frozen_pool_preflight or native_operator_data_matches_python_resolvers'
```

The preserved run record reports 2 tests and 8 subtests passed. The migration
test called the actual Python
companion contract digest and validator, per-stage input-mode resolver,
acquisition-profile resolver, and `OperatorStageRunner.preflight_from_file`
for both registered material sets and both stage kinds. It compared actual
protocol, cohort, and companion bytes with the recorded SHA-256 pins, checked
the resolved acquisition profile and 16-source closure, and used the existing
registered artifacts. Its checkout-source verification and source-bootstrap
checks were patched, and active-environment verification returned an empty
fixture; it did not qualify those checks, authority issuance, or live dispatch.
The temporary Python parity test is preserved in that source commit's history,
not in the frozen Python test file. Current O07 verification is Rust-only: a
golden digest binds the complete native data file, and the Rust regression
checks its resolver-source identities and actual registered artifact bytes.

Git also reads the checkout's common/local config and, for linked worktrees,
the per-worktree config. Before any repository-aware Git command, the verifier
parses those bounded config files from stdin with a scrubbed environment and
`--no-includes`; any `include` or `includeIf` directive is refused without
opening its target. Git `status` traverses the checkout to establish tracked and
non-ignored untracked state, and `ls-files` inspects the index inventory. Sparse
or incomplete checkouts and index entries marked `assume-unchanged` or
`skip-worktree` are unsupported because Git can hide working-tree changes in
those states. Git replacement objects and lazy fetching are disabled. The
verifier rejects partial clones, external clean/smudge/process filters, and
gitlinks before running `git status`; it disables hooks and fsmonitor and uses
only built-in Git subcommands. It does not execute source files, hooks, filters,
submodule helpers, providers, or operator actions. It creates no private roots
and reads no secret contents.

The output retains `status: "operator-inputs-inspected"` and adds a
`checkout_verification` object with the source revision, verified source
digests, private-root states, and the narrow scope
`registered-source-checkout-and-private-root-metadata-only`. It supports
read-only inspection of the registered fresh frozen-pool protocol for either
stage kind. This reports static input integrity. It does not mean
`OperatorStageRunner.preflight_from_file` passed, does not issue authority or a
trusted receipt, and does not check the Python environment, credentials,
confirmations, or live-provider readiness. Checkout verification fails closed
on non-Unix platforms where the current safe no-follow file handling and Git
environment are unavailable.
