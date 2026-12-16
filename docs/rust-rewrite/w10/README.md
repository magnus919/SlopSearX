# W10 authenticated workflow console

The protected console in [#916](https://github.com/magnus919/SlopSearX/issues/916)
uses existing T09 login, tenant selection and sign-out. The current workspace
can browse retained research jobs, dependency dossiers, saved searches and
staged searches in one index. Pages sort newest first by the stored creation
or acceptance time, then by identifier and workflow kind, and a signed cursor
continues within the current workspace. The read scans at most 1,000 discovery
hints per family and checks authoritative records. The existing write-side
retention limits apply. Console session-key rotation invalidates older index
links. Cursor timestamps keep the retained record’s exact precision. Research
and dossier visibility follows the authoritative Valkey record lifetime,
including renewals by the workflow owner.

Detail pages show captured evidence under current workflow, intent and engine
policy. Research, dossier and staged views also check the configured
credentials for their captured scope. Evidence URLs and retained text render
as text. Detail pages distinguish snapshots the store marks expired from
snapshots it can no longer find.
Research details keep captured evidence from earlier attempts visible during
and after a retry. They reuse a snapshot within the page when multiple
attempts reference it. The page reads at most 20 distinct research snapshots
and shows up to five result excerpts from each.
Composed workflows require their retained source to pass the native read-only
source check before disclosure.
The saved-search forms pause and resume a retained definition. A separate
form acknowledges events through the last item on the displayed inbox page.
Research forms let authorized workspace members cancel outstanding work or
queue failed and empty searches for retry. A staged search can start
a research job from its selected retained snapshot. The staged form takes a
bounded question and one of the four native research strategies.

## Offline qualification

Install the lock-matched `crates/ssx-http/tests/t03-browser` browser client in
the task build area. Set `SLOPSEARX_W10_PLAYWRIGHT_MODULE` to that installation's
absolute `playwright-core/index.mjs` path and make the matching Chromium binary
available to Playwright. Run `cargo xtask check W10 --output <receipt.json>`.
The check fails if the browser client or a named test is absent. The W10 test-only feature leaves the default T09 case inventory intact. The protocol and browser cases use the real T09 TLS and OIDC boundary against a local identity fixture,
a disposable Valkey and deterministic retained records. Chromium keyboard
journeys at 320 CSS px exercise the saved form, combined index, pagination
and each workflow detail view. The tests also exercise fractional timestamp
ties, renewed and expired jobs, records beyond the former discovery windows,
tenant-bound cursors, and escaped evidence from a real retained snapshot.
The read-only inbox journey reads three pages and checks that the event stream
and acknowledged position stay unchanged. A keyboard journey submits the
acknowledgement form at 320 CSS px. The protocol checks current workspace and
CSRF, stale definition revisions, concurrent submissions, and recovery after
a lost acknowledgement reply. The protocol
run also checks public HTML and machine route cookie equivalence, revision
conflicts, duplicate submission, uniform object denials and expiry mid-form.
A discarded completion reply exercises a committed Valkey transition that
returns a temporary service error. The pending admission blocks immediate
resubmission, and the durable receipt reconciles a later retry.
The research keyboard journey submits both forms, verifies the queued and
cancellation-requested states, and returns after a real native worker turn to
check the final states. A deterministic worker adapter keeps the test offline.
The protocol covers a stale revision, a live retry lease, concurrent
cancellation, an unknown completion and matching replay across the workflow
deadline. Completed subquestions, captured snapshots and charged attempts stay
available through retry. An installed-process case verifies opt-in, the
configured Host and direct TLS. The staged-composition browser journey checks
the labeled form, keyboard submission, escaped evidence, workspace redirect,
and the queued and finished job states around a deterministic native worker
turn. Staged-composition protocol tests cover current membership, credentials,
CSRF, stale forms, duplicate admission, and a lost reply. A paused Valkey
transaction checks byte drift in both source records and logical snapshot
expiry while the snapshot payload is still retained.

## Acceptance evidence

| Contract | Named evidence |
| --- | --- |
| Sign-in recovery, tenant separation and session expiry | The Chromium recovery journey starts at a rejected callback, follows the keyboard recovery link, chooses and switches workspaces, and submits a retained form after Valkey has logically expired its active session. It signs out and follows a fresh protected navigation back to workspace selection. |
| Duplication and forbidden actions | The Chromium journey resubmits the identical saved action, attempts an earlier workspace’s form after switching, and checks the single durable transition and event. The saved, research and staged protocol cases also cover concurrent requests, stale revisions and lost replies. |
| Machine negotiation | The TLS matrix checks JSON problems and absence of redirects for unauthenticated access, pending workspace selection, a foreign object and a cross-workspace cursor, and an expired form submission. Authentication errors include the session challenge. |
| Uniform object denial | The TLS matrix interleaves three rounds for unknown, foreign, expired, policy-denied, credential-unavailable and malformed retained research objects in HTML and JSON. For each representation it checks equal status, content type, cache policy and body, and retains every labeled duration under the existing two-second loopback fixture bound. Deployment timing and overload qualification belong to G02. |
| Accessible recovery and escaped evidence | Chromium checks page titles, language, viewport, named headings and controls, keyboard focus, recovery navigation and reflow at 320 and 1280 CSS px. The retained-evidence journeys also check escaped HTML and links. |
| Public independence and audit | Real T09 TLS, native HTTP cookie parity, and the W10 public peer compare the public root and search across GET and POST in HTML, JSON, YAML, CSV and RSS. T09 records the audit and credential protections. |

An expired HTML form submission redirects to a local sign-in recovery page.
Following its link starts OIDC in a separate browser navigation and returns
to the workflow index. The console retains `form-action 'self'`. Machine requests
still receive a 401 problem response.

The hosted x86 Rust Foundation runtime job runs W10 after T09 with the same
pinned private Valkey binary and the lock-matched Chromium client. It retains
`W10.json` and the public-cookie peer receipts in the runtime artifact. The
gate requires both browser viewport receipts, the complete timing matrix, and
one passing execution of each named case. Compare the receipt’s source SHA to
the reviewed hosted revision before accepting #916. The protected T03 browser
gate continues to cover public search separately.

## Listener and authority

The optional `ssx-server --workflow-console --listen <socket>` mode serves a
separate direct HTTPS origin. Existing public search invocations have their own
listener. Loading the console requires `SLOPSEARX_WORKFLOW_PORTAL_ENABLED`, the
T09 OIDC and membership settings, `VALKEY_URL`, and readable PEM files named by
`SLOPSEARX_PORTAL_TLS_CERT_FILE` and `SLOPSEARX_PORTAL_TLS_KEY_FILE`.
`SLOPSEARX_WORKFLOW_PORTAL_ACTIONS` can enable `workflow.saved.control`,
`workflow.saved.ack`, `workflow.research.cancel`, `workflow.research.retry`
and `workflow.compose` independently. Workspace membership also needs the corresponding grant.
Acknowledgement and research actions require current `workflow.read` access.
The listener projects `MCP_NATIVE_ENGINES`, the native workflow and intent
grants, the staged operator limits, and the sensitive-engine policy from the
console process configuration. The workflow grants are `MCP_GRANT_RESEARCH`,
`MCP_GRANT_DEPENDENCY_DOSSIER`, `MCP_GRANT_SAVED_SEARCHES` and
`MCP_GRANT_STAGED_SEARCH`. Dossier reads also require research and security
grants. `MCP_GRANT_SAVED_SEARCH_EVENTS` controls the saved detail inbox. It starts at
the workspace consumer’s acknowledged position, shows up to 20 retained
events per page, and signs continuation links for that tenant and consumer.
Browsing filters expired stream entries without advancing acknowledgement or
trimming the stream. The acknowledgement form has a separate signed cursor
bound to the tenant, consumer, saved definition and its revision. Valkey
checks that definition and cursor atomically and records the request digest
with the monotonic acknowledgement. A matching receipt can confirm success
through the retained definition’s 300-second storage grace period after
logical expiry. Replay leaves the inbox position and both expiries unchanged.
The inbox retains HTTP 409 for an exhausted workspace consumer limit, as in
Python. The response identifies the consumer limit and tells users how to
recover. Stale definitions and cursors use the existing conflict response.
The listener reads state without instantiating or dispatching search adapters. The mode does
not authorize production activation.

A research form carries a revision derived from the exact retained record and
cancellation marker. The request checks current tenant membership, workflow
and intent grants, engine credentials and any composed source. Valkey compares
both records and records the action receipt in the same transaction as the
retry or cancellation signal. A matching receipt confirms acceptance for 600
seconds while the job still exists and authority is current. Replay can cross
the job deadline, preserves existing expirations, and schedules no work. If a
worker changes the record or marker during submission, the console checks the
latest state and policy up to two more times. Continued changes return a
retryable service error. A new request after the deadline or against a stale
revision returns a conflict.

The native retry endpoint queues work for the existing research worker. The
Python route runs a retry inline. The native console redirects a browser back
to the research detail, where the state reflects the retained job. A machine
client receives HTTP 202 with the detail URL in `Location`. Retry keeps the
original deadline, history and reservation charges. The retry form appears
when Valkey confirms the job has no worker lease. If a worker acquires the
lease before submission, the action returns a conflict. Cancellation records
a durable request, and the worker finalizes
the job at its next authoritative turn. Completed evidence remains available.
The worker may already have handed off an in-flight provider request when
cancellation arrives. Provision the existing research worker for this tenant
to execute queued work and settle requests.

The staged-composition action also requires the staged and research operator
grants. Valkey checks the exact staged record, selected snapshot, and their
logical expiry at admission. The same transaction creates the native research
job and its tenant-scoped idempotency mapping. A matching submission confirms
the retained job while the source remains authorized and live. A changed
question, strategy, source or submitted revision conflicts with the same key.
Replay keeps the original mapping and job lifetime. Missing, expired and
inaccessible source objects share the existing denial response.

The native planner uses currently available credentials and records a warning
for each strategy scope without permitted engines. It rejects a strategy when
it yields no executable queries. An admitted job retains the typed `derived_from` source for the native worker to
revalidate. Like the Python composition form, acceptance redirects to
`/workflows` with HTTP 303. The console starts no adapter activity during
submission. A provisioned worker for the workspace executes the queued job.

The protected transport resolves current tenant membership and grants and
owns CSRF and browser admission. The saved service reapplies current retained
engine policy. Valkey checks the exact saved definition revision and atomically
records the semantic completion with the definition update and enabled pause
event. The additive operation record retains only a request digest for the
remaining saved definition retention. The test removes only its disposable
transport admission key to prove a late retry cannot repeat the write. Resume
preserves the shared schedule and baseline-reset semantics and produces no
pause event. Unknown, expired and foreign objects share the denial response.
