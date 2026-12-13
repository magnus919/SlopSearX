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
location. The check reads only the three registered source materials
(`coverage_source`, `production_rerank_source`, and `dependency_lock`) from the
checkout. Git replacement objects and lazy fetching are disabled. The verifier
rejects partial clones, external clean/smudge/process filters, and gitlinks
before running `git status`; it disables hooks and fsmonitor and uses only
built-in Git subcommands. It does not execute source files, hooks, filters,
submodule helpers, providers, or operator actions. It creates no private roots
and reads no secret contents.

The output retains `status: "operator-inputs-inspected"` and adds a
`checkout_verification` object with the source revision, source digests,
private-root states, and the narrow scope `registered-source-checkout-and-private-root-metadata-only`.
This reports static input integrity. It does not mean
`OperatorStageRunner.preflight_from_file` passed, does not issue authority or a
trusted receipt, and does not check the Python environment, credentials,
confirmations, or live-provider readiness. Checkout verification fails closed
on non-Unix platforms where the current safe no-follow file handling and Git
environment are unavailable.
