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
location. Source bytes are read and hashed only for the three registered
materials (`coverage_source`, `production_rerank_source`, and
`dependency_lock`). Git also reads the checkout's common/local config and, for
linked worktrees, the per-worktree config. Before any repository-aware Git
command, the verifier parses those bounded config files from stdin with a
scrubbed environment and `--no-includes`; any `include` or `includeIf` directive
is refused without opening its target. Git `status` traverses the checkout to
establish tracked and non-ignored untracked state, and `ls-files` inspects the
index inventory. Use a trusted, operator-managed checkout that remains stable
throughout inspection; do not modify it concurrently. Sparse or incomplete
checkouts and index entries marked `assume-unchanged` or `skip-worktree` are
unsupported because Git can hide working-tree changes in those states. Git
replacement objects and lazy fetching are disabled. The verifier rejects
partial clones, external clean/smudge/process filters, and gitlinks; it disables
hooks and fsmonitor and uses only built-in Git subcommands. It does not execute
source files, hooks, filters, submodule helpers, providers, or operator actions.
It creates no private roots and reads no secret contents.

The output retains `status: "operator-inputs-inspected"` and adds a
`checkout_verification` object with the source revision, source digests,
private-root states, and the narrow scope `registered-source-checkout-and-private-root-metadata-only`.
This reports static input integrity. It does not mean
`OperatorStageRunner.preflight_from_file` passed, does not issue authority or a
trusted receipt, and does not check the Python environment, credentials,
confirmations, or live-provider readiness. Checkout verification fails closed
on non-Unix platforms where the current safe no-follow file handling and Git
environment are unavailable.
