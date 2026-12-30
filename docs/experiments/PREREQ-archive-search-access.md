# Archive search access prerequisite

## Registration

2026-12-29, Codex, source baseline `42fe6fdfd1f3575d99e8361d9b02f8421ff95808`.
The three newly filed archive adapter requests ask whether historical researchers
can discover records or finding aids that general web search misses. Native
integration would require an approved machine-search interface for that
particular task. This is a source-access prerequisite, with no search behavior,
relevance, or runtime qualification claim.

- Scope and priority. Check [Digitalarkivet #1512](https://github.com/magnus919/SlopSearX/issues/1512),
  [FamilySearch #1513](https://github.com/magnus919/SlopSearX/issues/1513), and
  [TsDIAL Archium #1514](https://github.com/magnus919/SlopSearX/issues/1514).
  Prefer this newly surfaced access decision to repeating first-page retrieval
  comparisons without judged current inputs or refreshing blocked documentation.
  Digitalarkivet has a potentially documented 1910 census exception.
  FamilySearch already identifies a direct access restriction. TsDIAL describes
  a browser catalog whose machine access needs verification.
- Baseline and metric. The issues contain separate proposals but no shared
  decision record with official evidence, verified scope, and a next gate for
  each route. Minimum is 3/3 such rows for the fixed three issues. Independently
  report how many routes are eligible for a bounded service-path experiment.
  A positive machine route needs both a documented interface whose operations
  match the requested search and documented permission for the intended use.
  A restricted route needs explicit primary-source restrictions. Mark the rest
  unconfirmed and distinguish findability of documentation from existence.
- Plan. Inspect only relevant provider and government documentation, published
  data catalog records, and official URLs they identify as documentation.
  Preserve reference links and record observed limits. An archived or vintage
  description can identify a lead without confirming current availability.
  Count the three fixed route decisions without a statistical interval.
- Guardrails. No live archive searches, provider calls, credentials, data
  downloads, undocumented endpoints, permission overrides, or contacts with
  archive staff. A browser search or viewer does not establish machine access.
  Stop once each route has a bounded classification, or at 45 minutes.
  Documentation and inert evidence only. An unresolved route leaves the adapter
  unimplemented and names the missing evidence.

## Readout

> **Maintainer decision, 2026-12-29.** FamilySearch is out of scope for
> SlopSearX, including discovery-only and manual-handoff adapters.
> [Issue #1513](https://github.com/magnus919/SlopSearX/issues/1513) was closed
> as not planned. This decision supersedes the FamilySearch next steps in
> the original assessment below.

Registration commit `8287bd140680b8df519b2d924a15e5802f2a7449`.
**3/3 routes classified. 0/3 full native search proposals cleared the gate.**
One narrower candidate has official machine-interface documentation and a
cataloged distribution license. Its present availability and suitability for
this project remain unverified.

| Request | Verified scope | Decision and next gate |
| --- | --- | --- |
| [Digitalarkivet #1512](https://github.com/magnus919/SlopSearX/issues/1512) | The 1910 census manual documents property lookup by name or coordinates, person lookup by name or specified fields, and stable property and person identifiers. The national data catalog describes the distribution as JSON/XML and lists CC BY 3.0 Norway. Its distribution status is unspecified and it registers no API record. The archive also describes broader data-sharing APIs as work in progress. [Census API manual](https://xml.arkivverket.no/folketellinger/API_1910_koord.pdf) · [National data catalog](https://data.norge.no/nb/datasets/c05ebfb7-bef9-3a10-8318-6c8be87a7000/folketeljinga-1910) · [Archive update](https://www.nasjonalarkivet.no/digitalarkivet-oppsummert-til-na-i-2026-bedre-sammenheng-fra-bevaring-til-bruk/) | The 1910 census is the strongest separately bounded lead. Verify present availability, applicable access limits, attribution and intended reuse before a live qualification. A successful test would support only the documented census operations. Machine access for other censuses, church registers and the wider catalog remains unconfirmed. |
| [FamilySearch #1513](https://github.com/magnus919/SlopSearX/issues/1513) | The compatibility guide excludes general historical-record search from the API and prohibits using supplied FSI content in AI systems. The site terms restrict automated collection without prior written permission. Approved Family Tree record hinting has a separate scope. [Compatibility guide](https://developers.familysearch.org/main/docs/compatibility-review-process) · [Matching and hinting guide](https://developers.familysearch.org/main/docs/family-tree-matching-and-hinting) · [Site terms](https://www.familysearch.org/en/legal/terms) | Direct historical-record search is restricted. Keep the issue's manual discovery route separate. Reopen native evaluation only with the necessary written permission and a documented interface for that use. |
| [TsDIAL Archium #1514](https://github.com/magnus919/SlopSearX/issues/1514) | The archive describes browser search over finding-aid text and case titles, digitized file viewing, and reading-room requests for material that has not been digitized. The archive also posts new catalog additions. The reviewed pages establish the browser workflow and do not document a reusable machine interface or permission for this use. [Official Archium catalog](https://archium.tsdial.archives.gov.ua/) · [Archive announcements](https://tsdial.archives.gov.ua/) | Machine access and reuse are unconfirmed. Require an official catalog API or suitable published export with reuse terms and stable identifiers. Treat named index entries and case descriptions as finding aids. |

The 1910 manual is an official source, distinct from the historical catalog's
wider modernization plans. Catalog discoverability and the stated license
apply to the identified distribution. They do not verify a currently working
endpoint or access rules for other archive collections.

The assessment covered the fixed published references. It cannot establish
that no additional interface exists. No archive searches, data retrieval,
credentials, provider dispatches, runtime edits, or integration PRs. No
retrieval effect, hosted checks, or release verification. Provider charges
were zero. Subscription usage was unavailable.
