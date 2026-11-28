## Summary

Brief description of the change.

## Related Issues

Closes #N

<!-- If coordinating parallel work, list the owner, shared paths or contracts,
required predecessor PRs, and the baseline used for validation. -->

## Type of Change

- [ ] Bug fix
- [ ] New feature
- [ ] Documentation
- [ ] CI / Infrastructure
- [ ] Refactor

## Checklist

- [ ] Code follows project conventions (one file per engine, `@register_engine`)
- [ ] Tests added for new behavior
- [ ] Tests pass (`pytest`)
- [ ] Lint passes (`ruff check .`)
- [ ] Commits are signed (`git commit -s`)
- [ ] Commits use Conventional Commits (`feat:`, `fix:`, etc.)
- [ ] Documentation updated (README, spec, or AGENTS.md)
- [ ] If adding an engine: one file, zero orchestrator changes
- [ ] I reviewed portal impact for shared/backend changes (or this change is unrelated)
- [ ] If the portal contract changed, I updated its tests and documentation
- [ ] Portal contract/browser validation is included or explained below

## Test Results

```
$ pytest -v
...
```

## Additional Notes

<!-- AI-assisted contributions: disclose the tool used here and confirm you reviewed the output. -->
