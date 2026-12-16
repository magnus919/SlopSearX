# W10 authenticated saved-search console

This first slice of [#916](https://github.com/magnus919/SlopSearX/issues/916)
mounts the existing T09 login, callback, tenant switch and sign-out routes
alongside a bounded current-tenant saved-search index and detail page. The
forms pause and resume a real saved definition. This slice leaves #916 open.
The combined workflow list and cursor, expanded evidence views, research
and dossier coverage, saved-event acknowledgement and staged composition
remain part of W10.

## Offline qualification

Install the lock-matched `crates/ssx-http/tests/t03-browser` browser client in
the task build area. Set `SLOPSEARX_W10_PLAYWRIGHT_MODULE` to that installation's
absolute `playwright-core/index.mjs` path and make the matching Chromium binary
available to Playwright. Run `cargo xtask check W10 --output <receipt.json>`.
The check fails if the browser client or a named test is absent. The W10 test-only feature leaves the default T09 case inventory intact. The protocol and browser cases use the real T09 TLS and OIDC boundary against a local identity fixture,
a disposable Valkey and deterministic retained saved definitions. The protected
browser run navigates the saved form by keyboard at 320 CSS px. The protocol
run also checks public HTML and machine route cookie equivalence, revision
conflicts, duplicate submission, uniform object denials and expiry mid-form.
A discarded completion reply exercises a committed Valkey transition that
returns a temporary service error. The pending admission blocks immediate
resubmission, and the durable receipt reconciles a later retry.
An installed-process case verifies opt-in, the configured Host and direct TLS.

## Listener and authority

The optional `ssx-server --workflow-console --listen <socket>` mode serves a
separate direct HTTPS origin. Existing public search invocations have their own
listener. Loading the console requires `SLOPSEARX_WORKFLOW_PORTAL_ENABLED`, the
T09 OIDC and membership settings, `VALKEY_URL`, and readable PEM files named by
`SLOPSEARX_PORTAL_TLS_CERT_FILE` and `SLOPSEARX_PORTAL_TLS_KEY_FILE`.
`SLOPSEARX_WORKFLOW_PORTAL_ACTIONS` can enable `workflow.saved.control`.
`MCP_NATIVE_ENGINES`, `MCP_GRANT_SAVED_SEARCHES`,
`MCP_GRANT_SAVED_SEARCH_EVENTS` and the existing sensitive-engine policy inputs
must match the native workflow authority. The saved listener projects those
settings without instantiating or dispatching search adapters. The mode does
not authorize production activation.

The protected transport resolves current tenant membership and grants and
owns CSRF and browser admission. The saved service reapplies current retained
engine policy. Valkey checks the exact saved definition revision and atomically
records the semantic completion with the definition update and enabled pause
event. The additive operation record retains only a request digest for the
remaining saved definition retention. The test removes only its disposable
transport admission key to prove a late retry cannot repeat the write. Resume
preserves the shared schedule and baseline-reset semantics and produces no
pause event. Unknown, expired and foreign objects share the denial response.
