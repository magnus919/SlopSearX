# Portal acceptance and release gates

This matrix is the release contract for milestone #9. It separates browser
overhead from upstream engine latency so a slow source is not misdiagnosed as a
slow interface. [ADR 011](adr/011-automate-portal-release-evidence.md) records
the current browser and accessibility evidence decision.

## Browser matrix

T03 runs lock-matched Chromium, Firefox and Playwright WebKit through Native
T03 browser acceptance. A separate macOS job runs native Apple Safari
WebDriver. Release evidence includes the browser version and measured viewport
for desktop 1440×900, narrow 390×844, and minimum 320 CSS px results.

The Safari run also compares 1280×900 with a 640×450 CSS viewport. Halving the
CSS viewport tests the layout space available at 200%-equivalent reflow.
Browser zoom itself and human visual or VoiceOver/NVDA sessions are optional
supplementary evidence.

## Accessibility gates

- Keep the WCAG 2.2 AA design requirements for keyboard access, focus order,
  named controls and state announcements. The browser suite asserts keyboard
  search, scope selection, pagination, result activation and theme controls.
- Use browser role and accessible-name assertions for search, scope and
  primary actions. Safari additionally records native Tab order through the
  filters and checks their visible focus indication.
- Both publication-date fields share visible help explaining that dates are
  optional and a browser may display today as a placeholder. Untouched date
  fields submit empty bounds. An invalid date keeps its error association and
  remains editable. Safari's native placeholder behavior is documented in
  [WebKit issue 219216](https://bugs.webkit.org/show_bug.cgi?id=219216).
- Result lists expose a polite live region. Invalid input exposes a rendered
  alert, associates it with the invalid control and focuses that control for
  recovery. The gate checks the browser semantics and focus behavior.
- Text contrast is at least 4.5:1 for normal text; focus/non-text indicators
  are at least 3:1. Meaning never depends on color alone.
- At 320 CSS px and at the measured half-desktop CSS viewport, preserve query
  editing, source attribution, result activation and pagination. Measure the
  document width and check that controls and result targets are visible within
  the viewport, including through their ancestors, and clear of overlays.
- `prefers-reduced-motion: reduce` removes decorative transitions and loading
  movement.

Reference: [WCAG 2.2](https://www.w3.org/TR/WCAG22/).

## Performance budgets

Measure with a local deterministic fake-engine response and record the browser,
viewport, network profile, and commit. Upstream search time is reported
separately in `meta.response_time_ms`.

| Budget | Target |
| --- | --- |
| Initial HTML shell | ≤ 50 KiB uncompressed and ≤ 15 KiB gzip |
| Portal CSS + JavaScript | ≤ 30 KiB uncompressed; no third-party runtime |
| First contentful paint | ≤ 1.5 s on a mid-tier laptop, simulated Fast 3G |
| Layout shift | CLS ≤ 0.10 through result render |
| Input response | ≤ 100 ms p95 for theme, focus, and disclosure interactions |
| Search handoff | Browser overhead ≤ 150 ms p95 after the response is available |

T03 measures input response inside the browser, from the trusted input event's
timestamp until the expected theme, disclosure, or focus state is present and has
had a rendering opportunity across two animation-frame callbacks. This is a
browser-frame response proxy, not precise INP or physical-paint measurement.
Playwright actionability waits and driver round trips are retained as diagnostics,
not included in the portal response budget. All four samples are retained; with
four samples nearest-rank p95 is the maximum. Each run verifies fast and deliberately
slow handlers and rejects absent input, absent state changes, and untrusted input.

These are budgets for the portal layer, not a promise about third-party engine
latency. A budget exception requires a measured reason and a follow-up issue.

## Deterministic contract fixtures

The browser suite must cover:

1. normal results from multiple engines with one long title;
2. missing date, thumbnail, and optional metadata;
3. empty results with suggestions;
4. partial results naming an unavailable source;
5. all-source failure and cached error;
6. HTTP 400 invalid filter, 429 rate limit, 403 disabled format, and 503
   unavailable responses;
7. unsupported and rejected filters, including strict SafeSearch when no
   selected source enforces it;
8. malicious title, content, URL, and engine name strings;
9. page two and back/forward URL restoration;
10. Dark/Darker persistence with storage enabled and storage blocked.
11. progressive result explanations, including entity grouping lifecycle
    states, escaped contributor/conflict metadata, truthful ranking labels,
    and retrieval eligibility without verification language.

Retired engines must be absent from the browser-visible scope/config projection
and from deterministic search fixtures; this change retires Repology, so the
portal must continue to render package searches using the remaining registries
without presenting Repology as an available source.

The existing MCP `state_factory` harness and SearXNG compatibility suite remain
authoritative for machine behavior. Portal tests assert the HTML projection
without changing those contracts.

## Protected workflow identity gate

The later workflow console must implement the injection boundary and security
contract in [`ADR 002`](adr/002-browser-identity-and-tenant-isolation.md). Its
deterministic route tests inject a fake identity provider and membership
resolver, in-memory sessions, fixed clock, and deterministic token source while
still exercising real cookies, middleware, CSRF checks, content negotiation,
application services, and HTML. A global current-user variable or a fixture
that skips authentication is not acceptable evidence.

Before `/workflows` can be enabled, tests must prove:

1. public `/` and every SearXNG `/search` method/format have equivalent output
   and status with no cookie, a valid workflow cookie, and an invalid cookie;
2. successful login and tenant/privilege changes rotate the session, invalidate
   the old handle, and preserve idle/absolute expiry ceilings;
3. logout, operator revocation, stale principal or membership revisions,
   disabled principals/tenants, and Valkey failure deny protected access
   without affecting public search;
4. every mutation rejects missing/replayed CSRF tokens, cross-origin requests,
   unsafe content types, stale revisions, duplicate submission, and absent
   action grants before the application transition;
5. OIDC state/nonce/PKCE replay, forged issuer/audience/signature, open-return
   redirects, direct spoofed forwarding headers, and token/cookie leakage fail;
6. two-tenant fixtures cannot read, time, list, mutate, or distinguish each
   other's unknown/expired/revoked object IDs; object denial uses the same 404
   body, headers, cache policy, and bounded timing class;
7. explicit machine negotiation receives 401/403 problem responses rather than
   HTML redirects, while protected browser navigation has a safe sign-in path;
8. sign-in, tenant choice, expiry during a form, forbidden action, generic
   unavailable object, and signed-out recovery pass keyboard, live-region,
   narrow viewport, history/cache, and malicious-content journeys; and
9. audit events use closed vocabularies and keyed pseudonyms and contain no raw
   subject, email, query, workflow content, cookie, CSRF value, authorization
   code, OIDC token, or secret.

The exact release head must pass the ordinary unit/type/lint suite, portal
contract and browser jobs, MCP transport tests, Valkey integration, security
cases above, and the pinned SearXNG compatibility suite. Maintainer acceptance
of ADR 002 is a prerequisite, not a substitute for this evidence.

## Portal dependency map and gate ownership

The portal contract depends on the shared search request/response models and
`SearchService`/`ScopeResolver`; the live capability catalog and filter
enforcement resolver; MCP policy inputs for sensitive access; cache and
snapshot view derivation; HTTP route and format negotiation; engine result
schemas; layered configuration; and the Python package/container that serves
the formatter. These are shared backend dependencies, so the portal contract
job runs on every pull request instead of relying on frontend-only path
filters.

`tests/test_server.py` exercises the real FastAPI boundary with deterministic
fake engines and isolated test state. `tests/test_formatter.py` exercises the
HTML projection and escaping rules. The dedicated browser job loads those
same formatter outputs in Chromium and covers landing/search, theme toggle,
source attribution, safe result links, and pagination. A change that removes a
required result or scope field makes the contract assertions fail; a compatible
backend change continues through the same required checks. The normal test
matrix remains authoritative for the API/MCP suites, while these portal jobs
own browser-visible regressions and should be updated alongside any baseline
change.

## Privacy and operations

- No query analytics, third-party tracking, or remote assets by default.
- Request/engine metrics may retain bounded operational counters, but logs and
  traces must not include raw query text or credentials.
- Proxy authentication, TLS, and trusted-forwarded-header behavior are
  deployment concerns and must be documented for each public instance.
- Smoke test `/`, one deterministic HTML search, `/healthz`, and one machine
  format after deployment. Roll back on broken landing/search routes, policy
  bypass, XSS evidence, or a budget regression beyond the documented threshold.

Security review follows the [OWASP XSS Prevention Cheat Sheet](https://cheatsheetseries.owasp.org/cheatsheets/Cross_Site_Scripting_Prevention_Cheat_Sheet.html).

## Evidence record

Each T03 release PR links the exact-revision three-engine and Safari runs,
browser screenshots captured by automation, measured layout and budget output,
and any failed or missing automated checks. Independent agent review of these
artifacts and the acceptance predicates is sufficient. The automated assertions
cover accessible names, roles, focus, and announcement semantics. A screen-reader
speech transcript, human-generated screenshot and literal browser-zoom session
are optional.

For the first release, the historical local review record is:

- 2026-09-11: landing and deterministic all-source-unavailable result states
  were opened from the final image-equivalent app build in the Codex browser at
  desktop width; the hierarchy, Dark default, Darker toggle, scope disclosure,
  empty state, and concise copy were reviewed visually. The narrow viewport is
  exercised by the Chromium journey in CI.
- 2026-09-11: the browser accessibility tree exposed named search controls,
  heading structure, the theme state, and the scope disclosure; keyboard `/`
  focus and the scope controls are covered by the Chromium smoke journey.
- 2026-09-11: `scripts/portal_release_smoke.py` passed against local HTTP for
  both `SLOPSEARX_PORTAL_DEFAULT_THEME=dark` and `darker` (landing 200,
  readiness 200, deterministic search envelope 503 with the requested query).

The existing CI `portal-browser` job retains the Python portal contract. Native
T03 uses the protected `native-t03-browser` job and the separate
`Native portal Safari journeys` workflow for release evidence. Production
canary and rollback evidence belongs in the deployment record described in
[`docs/PORTAL_DEPLOYMENT.md`](PORTAL_DEPLOYMENT.md).

## Capability advisories

Search responses may include up to three structured `meta.advisories`, derived
from current runtime configuration at the read boundary. Notes identify relevant
public sources that are disabled or lack required credentials. Sensitive sources
are never advertised. Actions belong to the platform operator; agents should not
request secrets from searching users or enable paid services on their behalf.

When more than five canonical results are available and reranking is unavailable,
a Jev reranking recommendation attributes substantial ranking gains to operator
production experience. Automatic searches may separately recommend Jev specialist
query planning, based on the operator's reported production results. These notes
carry `quality_evidence: operator_reported_production` and
`expected_quality_gain: unmeasured`: they do not establish uplift for this query.
Reranking and routing notes precede source notes; total disclosure is bounded.
Presentation slicing does not change the threshold. Notes are not cached and do
not alter dispatch, policy, enforcement or ranking. HTTP JSON, YAML and MCP expose
the metadata; HTML shows escaped messages in a collapsed Source availability
disclosure. Explicit invalid MCP scopes may include public-source advisories
alongside their unchanged error. Validation errors without a resolved search
scope need not include advisories.

## Research planning provenance

Research detail projections expose `planning_method`, `parent_attempt_id` and `evidence_reference_count` for caller-directed plans, including null/zero values on legacy records. These are provenance, not quality or completion judgments. Detail markup remains escaped and policy/tenant guarded; no new browser-side execution path or untrusted query text is introduced. Captured evidence-source revocation denies detail access. `tests/test_workflow_console_policy.py` covers metadata and source-policy denial; portal contract/browser suites cover rendering and isolation.
