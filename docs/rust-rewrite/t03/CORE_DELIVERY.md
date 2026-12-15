# T03 public portal: core delivery

This is the first bounded implementation slice for [issue #898](https://github.com/magnus919/SlopSearX/issues/898), under the [Rust rewrite case study](../CASE_STUDY.md). It does **not** complete T03 or authorize closure of that issue.

## Production behavior

`ssx_http::portal::PublicPortal` renders the public portal using the existing Rust HTTP router and its single `SearchService::capture_read` boundary. `HttpState::with_public_portal(theme)` is the composition seam for later O04 server assembly. The synthetic `t03_fixture` example uses this real router and renderer with local engine fixtures; it makes no provider requests.

The renderer supplies query-preserving search/scope forms, exact page navigation, machine-format links, actual filter enforcement, source badges, dates, ranking explanations, retrieval eligibility, shared entity grouping, named partial/unavailable states, suggestions, and escaped error recovery. Its immutable discovery snapshot excludes sensitive engines. Result links accept only absolute HTTP(S); textual fields are escaped and highlights accept only attribute-free `strong`, `em`, and `mark` tokens. CSS and JavaScript are static Rust-included assets. Native forms and links remain usable without JavaScript.

The pure entity collector moved from MCP into `ssx-application::entity_projection`, without changing the grouping algorithm. Both MCP and HTML use that collector. The existing MCP frozen-source entity/Unicode corpus validates the extraction.

Error rendering receives only allowlisted public form fields through the default-compatible `HtmlRenderer::error_with_request` method. Cookies, headers, arbitrary parameters, configuration and credentials are excluded. Invalid fields are escaped; rendering does not dispatch or resolve policy again. The legacy T02 renderer keeps its previous behavior.

## HTTP compatibility

1. HTML receives the enforcement map from the already validated `ScopePreview` captured by the single search authority, on both fresh and cached reads. It does not trigger a second policy/routing pass. JSON and YAML retain their existing metadata contracts; adding their enforcement object requires a sequenced compatibility/proof change.
2. For negotiated **HTML only**, empty optional `date_from` and `date_to` form controls mean no bound. One-sided bounds remain supported. Explicit blank bounds in JSON/YAML requests retain their existing rejection before engine dispatch. This makes ordinary browser form submission work without weakening the machine contract.
3. The new portal has fuller HTML than the frozen legacy T02 shell. It is selected explicitly through the public factory; later production assembly remains O04 work.

Frozen T02 source captures, comparisons and manifests are unchanged. The initial proposed additive machine `meta.enforcement` was removed during independent review because it would invalidate exact-body qualification. A future machine-metadata addition must use reviewed successor comparisons that allow only that field, preserve every existing comparison, and include negative controls. Historical captures must stay immutable.

## Bounded local evidence

The native `cargo xtask check T03` gate is now implemented in
`crates/xtask/src/t03.rs` and mirrored by the `native-t03-browser` CI job. It
validates the HTTP and synthetic browser receipts, exact source and binary
identities, loopback-only traffic, joined cleanup, and browser budgets. Each of
the six browser scenarios runs on Chromium, Firefox and WebKit from the same
lock-matched `playwright-core` client; the receipt identity must name the
requested engine, and the suite inventory rejects missing, duplicated or
engine-substituted rows. Only the Chromium contract run carries the
CDP-throttled performance-budget profile; Firefox and WebKit execute the same
journeys without CDP and do not claim those timing budgets. The separate macOS
Safari workflow uses the platform's `safaridriver`. The CLI's top-level T03
summary string stays at its custody-frozen historical wording; the authoritative
engine coverage is the gate's own browser-scenario records and this note. Its
CLS budget checks both the landing document and populated results document
after a 250 ms settle interval; it reports the larger value and preserves both
samples. The Chromium interaction budget applies the declared CDP profile to
every measured page, including the separate storage-blocked context; a guard
rejects any budget sample from an unprofiled page. Firefox and WebKit journeys
remain unthrottled and do not claim this budget. This is an automation slice,
not completion of #898.

`crates/ssx-http/tests/t03.rs` runs a real native HTTP child process and saves whole response/status/header/call-count receipts with startup binary identity and joined shutdown receipts. Its eleven cases cover the 16 inherited literal portal assertions, captured browser enforcement without machine-wire changes, landing query/scope submission through both native buttons, and exact large-page state, malicious/optional/empty/partial/unavailable/grouped results, invalid and sensitive scope rejection without dispatch, cached error/429/disabled format recovery, the 4300-digit page limit, cookie noninterference and the 18-request blank-date matrix.

The existing T09 OIDC/TLS flow additionally passes its actually issued session cookie to a 60-request public-route matrix: GET/POST × `/`/`/search` × HTML/JSON/YAML/CSV/RSS × absent/valid/invalid cookie, plus landing. Bodies compare with only query ID and measured response time normalized. Cookie bytes are not stored in receipts. The original T09 assertions remain intact.

`portal_keyboard.test.mjs` executes the production script through Node's built-in test runner. It verifies j/k focuses a real result link, Enter remains native for the focused link/disclosure/buttons, and slash does not steal typing focus. This is a keyboard-handler unit test, not browser layout/accessibility qualification.

Local raw logs, per-command exits, source inventories and storage measurements are retained under `/Volumes/tank01/magnus/rust-builds/slopsearx/issue898-portal-20261103/`; the task ledger is its sibling `storage-ledger/issue898-t03-20261103.json`. Rust1.99 is used explicitly. The pinned toolchain emits a nonfatal `rust-objcopy`/missing `libLLVM.dylib` warning while stripping debug information; raw outputs preserve it.

## Automated browser acceptance

The native Safari workflow retains measured desktop, narrow, and 320 CSS px
viewports. Its additional 1280×900 to 640×450 CSS viewport comparison exercises
200%-equivalent reflow. The receipt records element bounds and hit-test points,
query edits, source attribution, trusted result activation, and pagination at
the compact widths. It also records native Tab order, visible focus styles and
the invalid-filter alert, error association and repair focus. Safari keeps the
untouched-date and escaped-result journeys. Its screenshots carry bytes,
dimensions and digests alongside the tested revision and fixture binary.
Chromium, Firefox and Playwright WebKit continue to provide browser
role/name assertions and the existing contract coverage. Performance budgets
retain their existing measurement profile and limits.

[Portal acceptance](../../PORTAL_ACCEPTANCE.md) requires the automated
evidence for the applicable revision and independent review. An agent can
perform the review. Human visual or VoiceOver/NVDA sessions and literal
browser-zoom captures are optional.

## Remaining acceptance before T03 completion

- Complete source-assertion ownership/evidence reconciliation and verify the protected workflow dependency.
- Reconcile reviewed successor source identities for changed shared implementation paths and preserve historical bindings. Any future machine enforcement metadata is a separate compatibility change with narrow comparisons and negative controls.
- Retain exact-revision hosted browser and Safari evidence, including
  accessibility semantics, layout observations, screenshots and the existing
  performance budgets. Keep local and hosted failures in the evidence record.
- Complete exact-head CI, portal/image acceptance and independent review
  before merge. O04 production composition and live upstream behavior require
  their own evidence.

## Portal evidence after PR #1241

A historical interaction-budget incident on PR #1419 is retained without changing
its threshold: run `49330944880` recorded 433.4 ms against the 100 ms budget in
one Chromium keyboard-focus sample. Its T03 browser bundle is artifact
`16781100194` (SHA-256 `c03bdb489b4a3f956f954e35563c90bd5666e8d3cdbe60b30d526c918c874e38`);
the embedded `T03.json` digest is
`d2bda57e3a215fe4ceebf97af874abb984f56faa2b3e75b0780297f24f2d4cc1`. The same
browser and Playwright versions passed two preceding runs, and T03/browser
sources matched; the cause remains unknown. The 100 ms budget is unchanged.

The subsequent #1420 T03 run `49344027298` recorded a Chromium contract
handoff P95 of `194.40000000002328 ms` against the existing 150 ms limit. Its
artifact `16789031964` contains only `T03.json` (archive SHA-256
`67899bcff5f1050fbda35fa97909f2bd01c986c6157b9628fa299b298baca7b5`; extracted
file SHA-256
`e1dee13106f0d6100152e203f53280e8e4ebc28a9305a12709d16eb73f484361`). The
browser receipt and individual samples were not retained, so the cause and
sample-level distribution are unknown. Network transfer is excluded from this
metric: it is navigation `domContentLoadedEventEnd - responseEnd` under the
existing Fast 3G emulation and 4x CPU throttle. The 150 ms limit and nearest-rank
P95 calculation are unchanged.

New `T03_BROWSER_V2` receipts retain the ordered raw responseEnd,
DOMContentLoaded, and derived duration values for all seven existing measured
navigations, including when the browser command fails. The xtask validator
checks each navigation identity and order, recomputes each duration and P95,
and rejects missing, malformed or inconsistent samples. This adds diagnostic
evidence for future runs; it cannot reconstruct the missing samples from
`49344027298` or explain its outlier. Firefox and WebKit receipts retain the
same navigation samples but still make no throttled performance-budget claim.

The exact-main [T03 job](https://github.com/magnus919/SlopSearX/actions/runs/45969208731/job/140405204440)
passed on `ee12cbf2e0baa99939671a04789ca8c4e287d95f`. Its
[artifact](https://github.com/magnus919/SlopSearX/actions/runs/45969208731/artifacts/15184591478)
contains 18 Chromium, Firefox and Playwright WebKit browser receipts, 11
executed Rust HTTP tests and 22 source-bound formatter comparisons. The
comparisons await source review for fixture equivalence.

[Apple Safari 27.2](https://github.com/magnus919/SlopSearX/actions/runs/45960593856)
passed all seven journeys on candidate `87aa81209dcdd0814ce25ad52a43d89e20ad583c`,
whose source tree matches the merge. The
[Safari capture bundle](https://github.com/magnus919/SlopSearX/actions/runs/45960593856/artifacts/15180817473)
shows the desktop and narrow layouts and escaped result content. The page-two
capture ends above the pagination controls. The navigation assertion comes
from the WebDriver journey.

The [compact-layout fix](https://github.com/magnus919/SlopSearX/pull/1241) was
also tested locally in Chromium 151.0.7922.34 against the offline native portal
fixture. The disposable extension set the active tab to 200% with
`chrome.tabs.setZoom` and read back factor 2 with `chrome.tabs.getZoom`. The
effective viewport was 720 CSS pixels wide. Keyboard query editing, source
attribution, result activation, and pagination worked. The stacked form
covered 30 sampled hit-test points on the focused result link before the fix
and zero after it. The zoom exercise covered Chromium and left interactive
visual and assistive-technology acceptance open.

The browser source audit found that the original landing assertions `B:L52`,
`B:L53`, `B:L56`, `B:L57` and `B:L60` ran at 390 × 844 while their native
counterparts ran at desktop width. The `compact-landing` journey runs those
five predicates against a fresh native landing page and retains the matching
viewport observation and screenshot. Both browser and Rust receipt inventories
require this journey. The exact-main artifact above predates the compact
journey. Review its named receipt in the successor run.

## Bounded publication-date proof presentation (#984)

The selected `PublicPortal` renders the closed `SearchResponse.date_filter` proof used by JSON/YAML. It shows requested and applied inclusive bounds, the selected `openalex` engine and `upstream:openalex` provenance. The request or scope-enforcement preview cannot fabricate that proof. A separate source-outcome message distinguishes returned results, a valid empty response, an unavailable upstream and an unknown acquisition outcome; enforcing constraints does not establish that results were acquired.

`ssx-http/tests/science_openalex.rs` extends the actual registered OpenAlex/shared-service/private-Valkey portal composition with one-sided leap-day and two-sided bounds through GET/form POST on `/` and `/search`. It resubmits both rendered forms, follows JSON/YAML and pagination links, checks exact upstream filter bytes and publication days, and preserves missing-proof reacquisition. Separate actual-upstream controls distinguish HTTP 200/empty from HTTP 503/error. A pure rendering negative control refuses proof inferred only from request or metadata.

This slice changes HTML presentation only. Shared validation, explicit audited OpenAlex-only scope, machine metadata and cache policy remain authoritative. The current revision still requires the hosted automated browser evidence, budget results and source-binding reconciliation. O04 retains its separate production-composition gate.

The source assertion inventory now derives its classification totals from all 98
rows and requires both summary count declarations to agree (47 unresolved,
33 candidate counterparts, 18 retained raw mapping gaps). The T03 gate also
rejects duplicate or missing row identities, unknown classifications and accepted
parity claims. These checks establish inventory consistency only; the source
assertions still require their original acceptance evidence. Current-main date
roundtrip and profiling controls remain alongside the empty-date-control journey
and source/media evidence in this candidate.

The additive `source-successor-crosswalk-v1.json` maps every frozen source row
to a current native candidate, a historical reference, or an explicit remaining
gap. The gate checks the crosswalk against the immutable inventory, current
registered HTTP/browser targets, retained literal comparisons, and the protected
CI workflow dependency. It records the crosswalk as mapping evidence only. All
98 original assertions remain unaccepted; source links do not prove execution,
fixture equivalence, visual acceptance, or hosted CI results. The crosswalk
has 51 native-test/gate links, 26 browser-journey links and 21 retained
HTTP-literal observations. All 98 rows have a candidate mapping. The number of
accepted original rows is zero. The Rust
validator binds direct rows to an independent row-to-test/helper table and
rejects changed helpers or fixture-relation labels. It also reports an explicit
source-availability matrix: F:L615–617 and F:L664, plus B:L91/93/94/97/103,
are tied to the registered `source-availability` browser scenario, exact
request steps (`mixed-source-request`, `empty-scrape-request`, or
`jev-routing-request`), assertion markers, 1440x900 setup, and
Chromium/Firefox/Playwright WebKit runs. The
legacy F formatter rows have no browser-engine provenance; legacy B rows are
Chromium-only. These mappings preserve their fixture substitutions.

The current helpers cover the exact escaped title/content, attributed strong
highlight, packages selection and 1-of-2 outcome, partial filter status, disabled
JSON links, RRF wording, publication conflict and DOI/PMID labels, and nonadjacent
member links. The Jev display candidate renders configured `PubMed` while the
legacy value is lowercase `pubmed`. F:L643/648 retain their whole-response
literal observations. For F:L647 and F:L648, the inherited page-two HTTP test
also parses the single Previous and Next links and checks page one and three
respectively. Both targets preserve `q=test`, `categories=general` and
`time_range=month`. Negative controls reject duplicate links, duplicate page
parameters and incorrect destinations.

### Reviewed native successors

Independent review at `dfd333500849b7360ca0f7a138341b00e02ee083` approved the
nine native successors documented here. This review covers the observed
native behavior and the decisions in the table. The frozen inventory retains
all 98 original rows and zero original assertion acceptances.

The native HTTP tests parse the masthead theme button (F:L534,
`landing-form/landing-form-source`), both result disclosure summaries (F:L727,
`states/state-groups`), and the alert containing the SafeSearch field error
(F:L808, `denials/deny-strict`). The gate checks the frozen literals against
the retained response bodies. The review approved these three rendered
counterparts within their native fixtures.

| Frozen rows | Native HTTP evidence | Reviewed decision |
| --- | --- | --- |
| F:L550 | `states/state-malicious` retains the title and explains that the result has no safe web destination. The parsed card has no link. The direct renderer also checks the original URL, title and content. | The noninteractive title is the intentional successor to the formatter’s `href="#"` placeholder. |
| F:L730, F:L731, F:L736 | `states/state-repository-identities` derives a normalized group from the valid repository. It ignores `repository<script>` in both adapter payloads, preserves the invalid repository’s card, and explains that `example&co/search` cannot supply an identity. Raw and escaped forged metadata are absent. | Typed adapter identities define the native grouping boundary. The historical formatter accepted a caller-supplied group. |
| F:L746 | `states/state-groups`, `state-groups-page-2` and `state-groups-page-3` follow the native Next links for the same query. Group membership comes from each current response. | Response-local grouping is intentional. The Python HTTP route also computes groups from each response, uses `available` or `unavailable`, and persists no public grouping snapshot. The frozen formatter received an injected `expired` value. |
| F:L792 | On page two, one result retains a supported identity and the other explains why its identity is unsupported. Previous-page conflict links are absent. Page three shows the empty state without result cards or grouping disclosures. | The per-result unsupported message and the empty response are the intentional public states. The frozen formatter received two injected labels on a populated result. |

The HTTP gate requires 111 named responses across 13 fixtures. It validates
each response, its status and dispatch count, and each fixture’s joined exit.
Exact-revision hosted validation remains required.

For the browser rows, each link carries the frozen predicate and its source
viewport alongside the specifically registered native journey, expected
candidate observation, and native viewport. For example, B:L52 is tied to the
heading-visibility predicate in the Python 390×844 compact landing fixture and
the native `compact-landing` 390×844 journey. The frozen browser suite uses
Chromium; the current candidate suite uses Chromium, Firefox, and Playwright
WebKit. Those links remain candidates and do not claim engine or fixture parity.
The size crosswalk also preserves the compact-fixture delta: Python's helper
defaults to `engine=brave` and `engines={brave}` and sets
`grouping_status=empty`, while the native fixture has `engine=brave`, an empty
`engines` collection, and derives grouping state from the current result. The
same independent review accepted this native fixture for measuring the
50 KiB uncompressed and 15 KiB gzip limits only. The fixture delta remains
recorded and does not establish Python formatter or grouping equivalence.

The HTTP receipt validator applies 21 frozen formatter literal predicates to
named native responses for landing, result, malformed-content and error paths.
The landing-form fixture starts with the darker theme and checks that the
response declares that default. Each result includes its original source row and
current HTTP receipt binding under `retained_formatter_assertions`. The browser
theme journey also checks that switching to the darker theme exposes a visible
button named “Use dark mode”. The check covers the entire
malformed-content response for the forbidden URL scheme. A separate
`state-local` response uses the frozen loopback URL and verifies both
the ineligible handoff label and its literal-IP reason (F:L747 and F:L748).
The gate rejects missing, duplicate or mismatched evidence. The historical
inventory retains its original acceptance states. The compact-results budget
uses the original query and single ordinary result
in a direct native formatter fixture. The native renderer derives grouping
from the result. The gate measures that receipt’s exact UTF-8 bytes and its
level-nine gzip representation against the original 50 KiB and 15 KiB caps.
The browser landing-page budgets run separately.

The fast and slow trusted-click controls first record a bounded pre-input readiness
phase: the target is brought forward, a trial click proves Playwright actionability
without dispatching input, and snapshots taken before and during two sampled browser
animation frames confirm bounds within 0.5 CSS pixels of the initial sample,
visibility and hit testing. A controlled one-frame move-and-return must be rejected.
This is bounded sampling, not proof of continuous stability or physical paint.
Preparation measurements stay separate from the interaction samples. Ordinary
readiness has a 16,000 ms aggregate acceptance ceiling: up to 5,000 ms each for
bringing the page forward and trial actionability, plus the 6,000 ms observation
watchdog. The synthetic transient-movement control has a 21,000 ms ceiling because
it adds a bounded 5,000 ms setup hook. These are receipt acceptance budgets;
individual timers are soft deadlines and can overrun under host suspension. The
100 ms interaction budget, 1500 ms missing-input/state guard and slow, absent and
untrusted negative controls remain unchanged. The trusted click itself is also
bounded by the 1500 ms guard. Transient-control restoration has a separate 1,000 ms
bound; a restoration failure rejects the receipt but retains captured snapshots and
a separate diagnostic. A page-close failure is also recorded separately and cannot
replace the original measurement error.

## Formatter pagination context

`PublicPortal::search_with_context` accepts a typed `PortalRenderContext` with
optional `has_more`. It preserves the frozen Python formatter contract: unknown
availability offers “Try next page” only for nonempty results; explicit false
omits next navigation; explicit true offers “Next page” with its definite
accessible name, including when the current result list is empty. Previous-page
and exact query/filter/page serialization remain independent of this option.

The native HTTP `HtmlRenderer::search` path always uses the default unknown
context. Neither `SearchResponse` nor the HTTP server supplies an authoritative
upstream `has_more`; no availability is inferred from query parameters, response
metadata, result count, or snapshot remainder. Machine formats and their schemas
are unchanged. Pure renderer cases execute within the existing static formatter
test; they remain candidate evidence for F:L680/L681/L688/L689 and do not establish
HTTP upstream availability, hosted browser, human, or full T03 acceptance.

## Search summary landmark

The `results-normal` journey records whether the browser saw a visible
`complementary` landmark named `Search summary`, the predicate in frozen browser
assertion B:L96. The T03 validator requires `search_summary_visible: true` in
each contract browser receipt and a null value for other scenarios.

## Contrast and public view parity

The browser gate records contrast for the empty search placeholder, search and
footer hints, result path, filter help, and enforcement text in Dark and
Darker. Paired captures with text hidden locate rendered glyph pixels. The gate
checks 4.5:1 using the computed text color against the matching background at
the three lowest-contrast glyph pixels. For search and result focus, it checks
3:1 at three points on each exterior outline edge against the same pixels with
the outline hidden. An obscured result outline must fail in both themes while the
link remains keyboard-focused. The gate retains painted and hidden PNGs and the sampled coordinates and
colors for each measurement. Text also has black and white calibration PNGs at
the same crop. The Rust gate decodes the images and checks the recorded RGB
values at those coordinates. The three highest-coverage glyph pixels must
agree with the claimed effective foreground and reach 4.5:1 after accounting
for antialiasing. Rust also recomputes the glyph count, lowest text contrast
samples, and focus ratios.

The public view parity journey renders a bounded OpenAlex result and reads the
JSON and YAML URLs from the browser. One fixture acquisition supplies all three
views. Retained receipts compare the query, result count, title, URL, snippet,
source attribution, publication date, source outcome, and publication-date
proof. HTML also explains unsupported language and SafeSearch. The machine
formats retain their established metadata fields. Strict SafeSearch and
restricted-source denials agree on HTTP status, message and field in all three
formats, with zero fixture acquisition. JSON and YAML retain the same error codes.
