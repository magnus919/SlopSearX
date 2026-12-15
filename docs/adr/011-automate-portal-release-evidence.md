# ADR 011: Automate portal release evidence

- **Status:** Accepted by the maintainer. Implementation is pending reviewed merge.
- **Scope:** Public search portal browser and accessibility evidence for T03 and subsequent portal releases
- **Decision authority:** Maintainer direction on 2026-12-15 that portal acceptance requires no human-generated artifacts
- **Date:** 2026-12-15
- **Amends:** [ADR 001 evidence and fitness functions](001-web-portal-architecture.md#evidence-and-fitness-functions)

## Context

ADR 001 made keyboard and screen-reader checks part of the first portal release
criteria. T03 can collect repeatable, revision-bound evidence for browser
journeys, keyboard behavior, accessibility semantics and layout. Screen-reader
sessions can supply additional observations about spoken output. Making those
sessions mandatory would keep release acceptance dependent on human-generated
artifacts.

## Decision

Require the exact-revision browser runs, budgets, automated screenshots and
independent evidence review defined in [Portal acceptance](../PORTAL_ACCEPTANCE.md).
An independent agent may perform the review. Use keyboard journeys, browser
role and accessible-name assertions, focus checks, live-region semantics and
invalid-input alert associations as the automated accessibility evidence.
The layout checks exercise the 320 CSS px viewport and measured
200%-equivalent reflow. Apple Safari WebDriver provides separate native browser
evidence alongside Chromium, Firefox and Playwright WebKit.

Screen-reader sessions, human visual inspection with separately produced
artifacts and literal browser-zoom captures are optional. Automated evidence
covers browser behavior and semantics. Screen-reader speech remains a separate
observation when a session is performed.

This decision supersedes the screen-reader session requirement in ADR 001
and applies the automated evidence contract to visual and reflow qualification.
ADR 001 retains its historical wording. Keyboard checks, design requirements,
HTTP policy parity, deterministic failure fixtures and browser journeys remain
release criteria.

## Confirmation

The [accessibility gates](../PORTAL_ACCEPTANCE.md#accessibility-gates) specify
required assertions. The [evidence record](../PORTAL_ACCEPTANCE.md#evidence-record)
identifies the exact-revision runs and retained artifacts. Record failed or missing
checks in the release evidence. Adoption depends on the reviewed implementation
and successful runs for the applicable release revision. Follow [PR #1427](https://github.com/magnus919/SlopSearX/pull/1427).
