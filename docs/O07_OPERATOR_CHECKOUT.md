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

The native verifier's active source inventory, accepted frozen-v4 triples, and
acquisition policy are maintained together in the versioned
`operator_frozen_data.json` embedded into the executable. Rust integration
fixtures consume that same file. A migration-only test in
`tests/test_coverage_operator_runner.py` calls the existing Python stage,
companion, input-mode, and acquisition-profile resolvers against both
registered frozen-v4 material sets and both stage kinds, then verifies the
source-closure inventory produced by Python. This parity test runs in the
Python test lane; the O07 executable and its tests do not require Python.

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
