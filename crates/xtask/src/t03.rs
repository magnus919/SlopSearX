//! T03 real-process HTTP and browser acceptance. Synthetic inputs never contact providers.
use crate::{Result, t08a_child};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Cursor,
    net::SocketAddr,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CONTRAST_VIEWPORT: (u64, u64) = (1440, 900);
const CONTRAST_PNG_LIMIT: u64 = 8 * 1024 * 1024;
// Measure only high-coverage glyph interiors. Interpolate the remaining blend
// from both calibration captures, with a bounded RGB error for raster rounding.
const TEXT_CALIBRATION_COVERAGE: f64 = 0.85;
const TEXT_CALIBRATION_RGB_TOLERANCE: f64 = 6.;

const CLIENT: &str = "crates/ssx-http/tests/t03-browser/run.mjs";
const SOURCE_ASSERTIONS: &[u8] =
    include_bytes!("../../../docs/rust-rewrite/t03/source-assertions-v1.json");
const SOURCE_SUCCESSOR_CROSSWALK: &[u8] =
    include_bytes!("../../../docs/rust-rewrite/t03/source-successor-crosswalk-v1.json");
const LEGACY_FORMATTER_SOURCE: &[u8] = include_bytes!("../../../tests/test_formatter.py");
const LEGACY_BROWSER_SOURCE: &[u8] = include_bytes!("../../../tests/test_portal_browser.py");
const PROTECTED_WORKFLOW: &[u8] = include_bytes!("../../../.github/workflows/ci.yml");
const SCENARIOS: [&str; 6] = [
    "contract",
    "cached-error",
    "rate-limited",
    "html-disabled",
    "unavailable",
    "source-availability",
];
const ENGINES: [&str; 3] = ["chromium", "firefox", "webkit"];
const BROWSER_SOURCE_SUCCESSORS: [(&str, &str, &str, &str, &str, &str); 17] = [
    (
        "B:L52",
        "compact-landing",
        "same_predicate_same_compact_viewport",
        "390x844",
        "390x844",
        "getByRole('heading', { name: 'Search SlopSearX.', exact: true })",
    ),
    (
        "B:L53",
        "compact-landing",
        "same_predicate_same_compact_viewport",
        "390x844",
        "390x844",
        "getByRole('searchbox', { name: 'Search SlopSearX', exact: true })",
    ),
    (
        "B:L56",
        "compact-landing",
        "same_predicate_same_compact_viewport",
        "390x844",
        "390x844",
        "getAttribute('data-theme'), 'darker'",
    ),
    (
        "B:L57",
        "compact-landing",
        "same_predicate_same_compact_viewport",
        "390x844",
        "390x844",
        "getByRole('button', { name: 'Use dark mode', exact: true })",
    ),
    (
        "B:L60",
        "compact-landing",
        "same_predicate_same_compact_viewport",
        "390x844",
        "390x844",
        "document.activeElement === element",
    ),
    (
        "B:L92",
        "results-normal",
        "candidate_text_case_differs",
        "1440x900",
        "1440x900",
        "MATCHED 2 SOURCES",
    ),
    (
        "B:L95",
        "results-normal",
        "same_accessible_name_visibility",
        "1440x900",
        "1440x900",
        "getByRole('link', { name: 'Open JSON view ↗', exact: true })",
    ),
    (
        "B:L96",
        "results-normal",
        "same_accessible_name_visibility",
        "1440x900",
        "1440x900",
        "getByRole('complementary', { name: 'Search summary' })",
    ),
    (
        "B:L98",
        "page-two-history",
        "candidate_fixture_delta",
        "1440x900",
        "1440x900",
        "getByRole('link', { name: 'Previous result page', exact: true })",
    ),
    (
        "B:L99",
        "page-two-history",
        "candidate_fixture_delta",
        "1440x900",
        "1440x900",
        "getByRole('link', { name: 'Try next result page', exact: true })",
    ),
    (
        "B:L100",
        "results-normal",
        "same_role_name_visibility",
        "1440x900",
        "1440x900",
        "getByRole('combobox', { name: 'Scope', exact: true })",
    ),
    (
        "B:L101",
        "results-normal",
        "same_role_name_visibility",
        "1440x900",
        "1440x900",
        "getByRole('button', { name: 'Apply filters', exact: true })",
    ),
    (
        "B:L102",
        "malicious-content",
        "candidate_fixture_delta",
        "1440x900",
        "1440x900",
        "page.locator('script').count(), 1",
    ),
    (
        "B:L106",
        "progressive-explanations",
        "candidate_fixture_delta",
        "1440x900",
        "1440x900",
        "getByText('Cross-source presence').isVisible()",
    ),
    (
        "B:L107",
        "results-normal",
        "candidate_fixture_delta",
        "1440x900",
        "1440x900",
        "getByText('structurally eligible', { exact: true }).isVisible()",
    ),
    (
        "B:L109",
        "viewport-narrow",
        "candidate_fixture_delta",
        "390x844",
        "390x844",
        "viewportObservation(page, 'narrow-390x844')",
    ),
    (
        "F:L673",
        "results-normal",
        "candidate_dom_representation",
        "formatter/no viewport",
        "1440x900",
        "article[data-result-card]",
    ),
];

/// Engines that report blocked-document and subresource HTTP statuses on the
/// console. Measured, not assumed: Chromium and Playwright WebKit both report
/// them, Gecko does not.
fn reports_console_status(engine: &str) -> bool {
    matches!(engine, "chromium" | "webkit")
}
const SOURCE_AVAILABILITY_SUCCESSORS: [(&str, &str, &str, &str, &str); 9] = [
    (
        "F:L615",
        "empty-scrape-request",
        "formatter-input/no viewport",
        "candidate_fixture_delta",
        "No results from some sources.",
    ),
    (
        "F:L616",
        "empty-scrape-request",
        "formatter-input/no viewport",
        "candidate_fixture_delta",
        "notice.getByText('No results from some sources.', { exact: true })",
    ),
    (
        "F:L617",
        "empty-scrape-request",
        "formatter-input/no viewport",
        "candidate_fixture_delta",
        "Duckduckgo (successful scrape returned no results)",
    ),
    (
        "F:L664",
        "mixed-source-request",
        "formatter-input/no viewport",
        "candidate_engine_and_source_count_delta",
        "article.getByText('Research', { exact: true })",
    ),
    (
        "B:L91",
        "mixed-source-request",
        "1440x900",
        "candidate_fixture_delta",
        "article.getByRole('heading', { name: title, exact: true })",
    ),
    (
        "B:L93",
        "mixed-source-request",
        "1440x900",
        "candidate_fixture_delta",
        "article.getByText('Research', { exact: true })",
    ),
    (
        "B:L94",
        "mixed-source-request",
        "1440x900",
        "candidate_fixture_delta",
        "attribution.getByText('Wikipedia', { exact: true })",
    ),
    (
        "B:L97",
        "jev-routing-request",
        "1440x900",
        "candidate_display_label_fixture_delta",
        "explanation.innerText(), 'Specialists added by Jev: PubMed'",
    ),
    (
        "B:L103",
        "mixed-source-request",
        "1440x900",
        "same_expected_url_value",
        "getAttribute('href'),\n      'https://example.com/result'",
    ),
];
const DIRECT_RENDERER_SOURCE_SUCCESSORS: [(&str, &str, &str, &str); 39] = [
    (
        "F:L550",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "assert_unlinked_result",
        "candidate_unlinked_title_instead_of_fragment_link",
    ),
    (
        "F:L730",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "assert_repository_identities",
        "candidate_forged_namespace_ignored",
    ),
    (
        "F:L731",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "assert_repository_identities",
        "candidate_invalid_repository_identity_rejected",
    ),
    (
        "F:L736",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "assert_repository_identities",
        "candidate_forged_namespace_ignored",
    ),
    (
        "F:L746",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "assert_grouping_page",
        "candidate_response_local_grouping_without_expiry",
    ),
    (
        "F:L792",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "assert_grouping_page",
        "candidate_mixed_identity_and_empty_response_without_injected_grouping_status",
    ),
    (
        "F:L548",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "",
        "same_controlled_title_and_content_inputs",
    ),
    (
        "F:L549",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "",
        "same_controlled_title_and_content_inputs",
    ),
    (
        "F:L560",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_escapes_jev_specialist_labels",
        "candidate_display_label_fixture_delta",
    ),
    (
        "F:L561",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_escapes_jev_specialist_labels",
        "candidate_display_label_fixture_delta",
    ),
    (
        "F:L569",
        "browser_enforcement_uses_capture_without_changing_machine_contract",
        "yaml_preserves_jev_routing_metadata",
        "same_jev_metadata_values",
    ),
    (
        "F:L583",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_preserves_only_safe_highlight_tags",
        "same_highlight_content_input",
    ),
    (
        "F:L584",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_preserves_only_safe_highlight_tags",
        "same_highlight_content_input",
    ),
    (
        "F:L585",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_preserves_only_safe_highlight_tags",
        "same_highlight_content_input",
    ),
    (
        "F:L642",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_preserves_packages_scope_with_one_response",
        "same_packages_scope_and_status_inputs",
    ),
    (
        "F:L644",
        "inherited_scope_and_date_journeys_cover_all_16_literal_assertions",
        "",
        "candidate_live_http_fixture",
    ),
    (
        "F:L645",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_preserves_packages_scope_with_one_response",
        "same_packages_scope_and_status_inputs",
    ),
    (
        "F:L646",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_preserves_packages_scope_with_one_response",
        "same_packages_scope_and_status_inputs",
    ),
    (
        "F:L647",
        "inherited_scope_and_date_journeys_cover_all_16_literal_assertions",
        "validate_inherited_pagination",
        "candidate_live_http_fixture",
    ),
    (
        "F:L665",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_explains_the_configured_ranking_strategy",
        "same_source_label_values",
    ),
    (
        "F:L668",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_omits_json_links_when_json_is_disabled",
        "candidate_fixture_unreviewed",
    ),
    (
        "F:L671",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_pagination_context_preserves_original_three_state_contract",
        "candidate_typed_context_only",
    ),
    (
        "F:L672",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_pagination_context_preserves_original_three_state_contract",
        "candidate_typed_context_only",
    ),
    (
        "F:L680",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_pagination_context_preserves_original_three_state_contract",
        "candidate_typed_context_only",
    ),
    (
        "F:L681",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_pagination_context_preserves_original_three_state_contract",
        "candidate_typed_context_only",
    ),
    (
        "F:L688",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_pagination_context_preserves_original_three_state_contract",
        "candidate_typed_context_only",
    ),
    (
        "F:L689",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_pagination_context_preserves_original_three_state_contract",
        "candidate_typed_context_only",
    ),
    (
        "F:L696",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_omits_json_links_when_json_is_disabled",
        "same_json_disabled_predicates",
    ),
    (
        "F:L697",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_omits_json_links_when_json_is_disabled",
        "same_json_disabled_predicates",
    ),
    (
        "F:L728",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_explains_the_configured_ranking_strategy",
        "same_ranking_label_with_fixture_delta",
    ),
    (
        "F:L732",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_explains_publication_entities_and_group_members",
        "same_conflict_field_and_nonadjacent_group_links",
    ),
    (
        "F:L733",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_explains_publication_entities_and_group_members",
        "same_conflict_field_and_nonadjacent_group_links",
    ),
    (
        "F:L778",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_explains_publication_entities_and_group_members",
        "same_doi_pmid_values",
    ),
    (
        "F:L779",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_explains_publication_entities_and_group_members",
        "same_doi_pmid_values",
    ),
    (
        "F:L533",
        "landing_native_form_submits_query_and_scope_together_from_both_buttons",
        "",
        "same_form_action",
    ),
    (
        "F:L598",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "",
        "same_unavailable_notice_fixture",
    ),
    (
        "F:L726",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_explains_the_configured_ranking_strategy",
        "candidate_dom_presence",
    ),
    (
        "F:L729",
        "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
        "renderer_explains_the_configured_ranking_strategy",
        "same_ranking_caveat",
    ),
    (
        "F:L734",
        "inherited_scope_and_date_journeys_cover_all_16_literal_assertions",
        "",
        "candidate_live_http_fixture",
    ),
];
const DIRECT_FORMATTER_RECEIPT_SUCCESSORS: [(&str, &str, &str, &str); 5] = [
    (
        "F:L599",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "source_availability_evidence",
        "formatter-source-availability.json",
    ),
    (
        "F:L600",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "source_availability_evidence",
        "formatter-source-availability.json",
    ),
    (
        "F:L601",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "source_availability_evidence",
        "formatter-source-availability.json",
    ),
    (
        "F:L602",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "source_availability_evidence",
        "formatter-source-availability.json",
    ),
    (
        "F:L603",
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
        "source_availability_evidence",
        "formatter-source-availability.json",
    ),
];
const DIRECT_SIZE_SUCCESSOR_IDS: [&str; 3] = ["F:L801", "F:L802", "F:L803"];
const CURRENT_MEDIA_SUCCESSOR_IDS: [&str; 4] = ["F:L828", "F:L829", "F:L830", "F:L831"];
const HTTP_RECEIPT_COUNT: usize = 111;
const HTTP_TESTS: [&str; 11] = [
    "static_assets_and_highlight_boundary_preserve_safe_progressive_rendering",
    "inherited_scope_and_date_journeys_cover_all_16_literal_assertions",
    "browser_enforcement_uses_capture_without_changing_machine_contract",
    "malicious_optional_empty_partial_and_unavailable_states_are_truthful",
    "unavailable_machine_format_keeps_the_legacy_unknown_scope_summary",
    "invalid_and_sensitive_submissions_keep_only_escaped_public_fields_without_dispatch",
    "cached_rate_limited_and_disabled_format_errors_retain_query_and_join",
    "exact_page_limit_keeps_current_previous_and_disables_only_unadmitted_next",
    "public_routes_ignore_opaque_cookie_bytes",
    "blank_optional_html_bounds_are_absent_and_machine_blanks_stay_rejected",
    "landing_native_form_submits_query_and_scope_together_from_both_buttons",
];
const SOURCES: [(&str, &[u8]); 19] = [
    ("crates/xtask/src/t03.rs", include_bytes!("t03.rs")),
    (
        "crates/ssx-http/src/portal.rs",
        include_bytes!("../../ssx-http/src/portal.rs"),
    ),
    (
        "crates/ssx-http/src/portal/style.css",
        include_bytes!("../../ssx-http/src/portal/style.css"),
    ),
    (
        "crates/ssx-http/src/portal/behavior.js",
        include_bytes!("../../ssx-http/src/portal/behavior.js"),
    ),
    (
        "crates/ssx-http/examples/t03_fixture.rs",
        include_bytes!("../../ssx-http/examples/t03_fixture.rs"),
    ),
    (
        "crates/ssx-http/tests/t03.rs",
        include_bytes!("../../ssx-http/tests/t03.rs"),
    ),
    (
        "crates/ssx-http/tests/support/t03_peer.rs",
        include_bytes!("../../ssx-http/tests/support/t03_peer.rs"),
    ),
    (
        "crates/ssx-http/tests/portal_keyboard.test.mjs",
        include_bytes!("../../ssx-http/tests/portal_keyboard.test.mjs"),
    ),
    (
        CLIENT,
        include_bytes!("../../ssx-http/tests/t03-browser/run.mjs"),
    ),
    (
        "crates/ssx-http/tests/t03-browser/package.json",
        include_bytes!("../../ssx-http/tests/t03-browser/package.json"),
    ),
    (
        "crates/ssx-http/tests/t03-browser/package-lock.json",
        include_bytes!("../../ssx-http/tests/t03-browser/package-lock.json"),
    ),
    (
        "crates/ssx-http/tests/t03-browser/interaction.mjs",
        include_bytes!("../../ssx-http/tests/t03-browser/interaction.mjs"),
    ),
    (
        "crates/ssx-http/tests/t03-browser/interaction.test.mjs",
        include_bytes!("../../ssx-http/tests/t03-browser/interaction.test.mjs"),
    ),
    (
        "docs/rust-rewrite/t03/source-assertions-v1.json",
        SOURCE_ASSERTIONS,
    ),
    (
        "docs/rust-rewrite/t03/source-successor-crosswalk-v1.json",
        SOURCE_SUCCESSOR_CROSSWALK,
    ),
    ("tests/test_formatter.py", LEGACY_FORMATTER_SOURCE),
    ("tests/test_portal_browser.py", LEGACY_BROWSER_SOURCE),
    (".github/workflows/ci.yml", PROTECTED_WORKFLOW),
    (
        "docs/rust-rewrite/t02/original-bindings.json",
        include_bytes!("../../../docs/rust-rewrite/t02/original-bindings.json"),
    ),
];
fn need(ok: bool, message: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(format!("T03 {message}"))
    }
}
fn readiness_acceptance_budget_ms(timeout_ms: u64, includes_setup: bool) -> f64 {
    timeout_ms as f64 * if includes_setup { 4.0 } else { 3.0 } + 1000.0
}
fn validate_readiness_elapsed(readiness: &Value, includes_setup: bool, label: &str) -> Result<()> {
    let timeout_ms = readiness["timeout_ms"]
        .as_u64()
        .ok_or("readiness timeout missing")?;
    let expected_budget_ms = readiness_acceptance_budget_ms(timeout_ms, includes_setup);
    let acceptance_budget_ms = readiness["acceptance_budget_ms"]
        .as_f64()
        .ok_or("readiness aggregate acceptance budget missing")?;
    let elapsed_ms = readiness["elapsed_ms"]
        .as_f64()
        .ok_or("readiness aggregate elapsed time missing")?;
    need(
        acceptance_budget_ms == expected_budget_ms
            && elapsed_ms.is_finite()
            && elapsed_ms >= 0.0
            && elapsed_ms <= expected_budget_ms,
        &format!(
            "{label} aggregate elapsed exceeds its {expected_budget_ms:.0} ms acceptance budget"
        ),
    )
}
fn hash(raw: &[u8]) -> String {
    Sha256::digest(raw)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn regular(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    need(
        metadata.is_file() && !metadata.file_type().is_symlink() && metadata.len() <= limit,
        "regular bounded artifact required",
    )?;
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}
/// Inventory totals describe unresolved source parity; they never admit acceptance.
fn validate_source_assertion_inventory(manifest: &Value) -> Result<()> {
    need(
        manifest["schema"] == "T03_SOURCE_ASSERTIONS_V1"
            && manifest["plan_id"] == "T03"
            && manifest["issue"] == 898,
        "source-assertion manifest identity differs",
    )?;
    let rows = manifest["rows"]
        .as_array()
        .ok_or("T03 source-assertion inventory rows missing")?;
    let inventory = &manifest["inventory_assertions"];
    need(
        !rows.is_empty()
            && manifest["totals"]["assertion_rows"].as_u64() == Some(rows.len() as u64)
            && inventory["expected_total_rows"].as_u64() == Some(rows.len() as u64),
        "source-assertion inventory row totals differ",
    )?;
    let mut ids = BTreeSet::new();
    let mut counts = BTreeMap::from([
        ("unresolved_fixture_predicate_or_contract_gap", 0u64),
        ("existing_counterpart_candidate", 0),
        ("retained_raw_mapping_gap", 0),
        ("reviewed_intentional_difference", 0),
    ]);
    need(
        inventory["require_no_accepted_parity_claims"] == true,
        "source-assertion inventory must require no accepted parity claims",
    )?;
    for row in rows {
        let id = row["id"]
            .as_str()
            .ok_or("T03 source-assertion inventory row ID missing")?;
        need(
            !id.is_empty() && ids.insert(id),
            "source-assertion inventory row IDs must be nonempty and unique",
        )?;
        let classification = row["classification"]
            .as_str()
            .ok_or("T03 source-assertion inventory classification missing")?;
        let count = counts
            .get_mut(classification)
            .ok_or("T03 source-assertion inventory classification unknown")?;
        *count += 1;
        need(
            row["original_assertion_accepted"] == false,
            "source-assertion inventory cannot establish accepted parity",
        )?;
    }
    need(
        inventory["expected_unique_row_ids"].as_u64() == Some(ids.len() as u64),
        "source-assertion inventory unique ID total differs",
    )?;
    let observed = serde_json::to_value(&counts).map_err(|error| error.to_string())?;
    for (name, declared) in [
        (
            "totals.classification_counts",
            &manifest["totals"]["classification_counts"],
        ),
        (
            "inventory_assertions.expected_classification_counts",
            &inventory["expected_classification_counts"],
        ),
    ] {
        need(
            declared == &observed,
            &format!(
                "source-assertion inventory {name} differs: declared={declared}, observed={observed}"
            ),
        )?;
    }
    Ok(())
}
fn source_bytes(path: &str) -> Option<&'static [u8]> {
    SOURCES
        .iter()
        .find_map(|(candidate, bytes)| (*candidate == path).then_some(*bytes))
}
fn contract_region(runner: &str) -> Option<&str> {
    let start = runner.find("async function runContract() {")?;
    let remainder = &runner[start..];
    let end = remainder.find("\nasync function runErrorScenario")?;
    Some(&remainder[..end])
}
fn source_availability_region(runner: &str) -> Option<&str> {
    let start = runner.find("async function runSourceAvailability() {")?;
    let remainder = &runner[start..];
    let end = remainder.find("\nasync function writeRuntimeEvidence")?;
    Some(&remainder[..end])
}
fn contract_page_uses_desktop_viewport(contract: &str) -> bool {
    let Some(first_journey) = contract.find("\n  await check(") else {
        return false;
    };
    let setup = &contract[..first_journey];
    let context = "const context = await newContext({ viewport: { width: 1440, height: 900 } });";
    let page = "const page = await context.newPage();";
    match (setup.find(context), setup.find(page)) {
        (Some(context_at), Some(page_at)) => context_at < page_at,
        _ => false,
    }
}
fn workflow_job_block(workflow: &str, job_id: &str) -> Result<String> {
    let header = format!("  {job_id}:");
    let mut found = false;
    let mut block = String::new();
    for line in workflow.lines() {
        if line == header {
            need(!found, "duplicate protected workflow job")?;
            found = true;
        } else if found
            && line.starts_with("  ")
            && !line.starts_with("    ")
            && line.ends_with(':')
        {
            break;
        }
        if found {
            block.push_str(line);
            block.push('\n');
        }
    }
    need(found, "protected workflow job missing")?;
    Ok(block)
}
fn test_body_calls(source: &str, test: &str, helper: &str) -> bool {
    let marker = format!("fn {test}(");
    let Some(start) = source.find(&marker) else {
        return false;
    };
    let rest = &source[start..];
    let Some(body_start) = rest.find('{') else {
        return false;
    };
    let body = &rest[body_start..];
    let end = body.find("\nfn ").unwrap_or(body.len());
    body[..end].contains(&format!("{helper}("))
}
fn validate_source_successor_crosswalk(
    manifest: &Value,
    crosswalk: &Value,
    workflow_bytes: &[u8],
) -> Result<Value> {
    exact_keys(
        crosswalk,
        &[
            "schema",
            "scope",
            "source_inventory",
            "source_files",
            "native_target_contract",
            "protected_workflow_contract",
            "rows",
        ],
        "T03 source-successor crosswalk",
    )?;
    need(
        crosswalk["schema"] == "T03_SOURCE_SUCCESSOR_CROSSWALK_V1"
            && crosswalk["scope"].as_str().is_some_and(|scope| {
                scope.contains("No row is accepted")
                    && scope.contains("unmapped predicates remain explicit")
            }),
        "source-successor crosswalk identity or scope differs",
    )?;
    need(
        crosswalk["source_inventory"]["path"] == "docs/rust-rewrite/t03/source-assertions-v1.json"
            && crosswalk["source_inventory"]["sha256"] == hash(SOURCE_ASSERTIONS)
            && crosswalk["source_inventory"]["row_count"] == 98
            && manifest["rows"]
                .as_array()
                .is_some_and(|rows| rows.len() == 98)
            && crosswalk["source_inventory"]["classification_counts"]
                == manifest["totals"]["classification_counts"]
            && crosswalk["source_inventory"]["all_original_assertions_accepted"] == false,
        "source-successor crosswalk is not bound to the frozen 98-row inventory",
    )?;
    exact_keys(
        &crosswalk["source_inventory"],
        &[
            "path",
            "sha256",
            "row_count",
            "classification_counts",
            "all_original_assertions_accepted",
        ],
        "T03 crosswalk source inventory",
    )?;

    let pins = crosswalk["source_files"]
        .as_array()
        .ok_or("T03 source-successor source pins missing")?;
    let mut pinned_paths = BTreeSet::new();
    for pin in pins {
        let path = pin["path"]
            .as_str()
            .ok_or("T03 source-successor source path missing")?;
        if path == "tests/test_formatter.py" || path == "tests/test_portal_browser.py" {
            exact_keys(
                pin,
                &["path", "sha256", "baseline_commit", "git_blob"],
                "T03 frozen legacy source pin",
            )?;
        } else {
            exact_keys(pin, &["path", "sha256"], "T03 native source pin")?;
        }
        need(
            pinned_paths.insert(path.to_owned()),
            "duplicate T03 source-successor source pin",
        )?;
        let expected = pin["sha256"]
            .as_str()
            .ok_or("T03 source-successor source digest missing")?;
        let bytes = source_bytes(path).ok_or("T03 crosswalk points outside source inventory")?;
        need(
            hash(bytes) == expected,
            &format!("T03 source-successor source digest differs for {path}"),
        )?;
    }
    need(
        pins.len() == 6
            && pinned_paths.contains("tests/test_formatter.py")
            && pinned_paths.contains("tests/test_portal_browser.py")
            && pinned_paths.contains("docs/rust-rewrite/t03/source-assertions-v1.json")
            && pinned_paths.contains("crates/ssx-http/tests/t03.rs")
            && pinned_paths.contains(CLIENT)
            && pinned_paths.contains(".github/workflows/ci.yml"),
        "T03 source-successor source inventory is incomplete",
    )?;
    let legacy_files = manifest["source_files"]
        .as_array()
        .ok_or("frozen legacy source identities missing")?;
    need(
        legacy_files.len() == 2,
        "T03 frozen source audit must retain its two original source files",
    )?;
    for legacy in legacy_files {
        let path = legacy["path"]
            .as_str()
            .ok_or("legacy source path missing")?;
        let pin = pins
            .iter()
            .find(|pin| pin["path"] == path)
            .ok_or("legacy source has no successor source pin")?;
        need(
            pin["baseline_commit"] == legacy["baseline_commit"]
                && pin["git_blob"] == legacy["git_blob"]
                && pin["sha256"] == legacy["sha256"]
                && legacy["unchanged_at_audit_head"] == true,
            "T03 source-successor crosswalk changed a legacy source identity",
        )?;
    }

    let targets = &crosswalk["native_target_contract"];
    exact_keys(
        targets,
        &[
            "gate_source_path",
            "gate_command",
            "http_test_source_path",
            "http_test_names",
            "browser_source_path",
            "browser_scenarios",
            "browser_engines",
            "validator_functions",
            "test_source_sha256",
            "browser_source_sha256",
        ],
        "T03 native target contract",
    )?;
    need(
        targets["gate_source_path"] == "crates/xtask/src/t03.rs"
            && targets["gate_command"] == "cargo xtask check T03"
            && targets["http_test_source_path"] == "crates/ssx-http/tests/t03.rs"
            && targets["http_test_names"] == json!(HTTP_TESTS)
            && targets["browser_source_path"] == CLIENT
            && targets["browser_scenarios"] == json!(SCENARIOS)
            && targets["browser_engines"] == json!(ENGINES)
            && targets["validator_functions"]
                == json!([
                    "retained_formatter_comparisons",
                    "source_availability_evidence",
                    "compact_formatter_budgets"
                ]),
        "T03 crosswalk points outside the registered native test and gate contract",
    )?;
    need(
        targets["test_source_sha256"]
            == hash(source_bytes("crates/ssx-http/tests/t03.rs").unwrap())
            && targets["browser_source_sha256"] == hash(source_bytes(CLIENT).unwrap()),
        "T03 crosswalk source/test identity pin differs",
    )?;

    let workflow = &crosswalk["protected_workflow_contract"];
    exact_keys(
        workflow,
        &[
            "path",
            "sha256",
            "job_id",
            "job_name",
            "command",
            "dependent_job_id",
            "requires_job_id",
            "purpose",
        ],
        "T03 protected workflow contract",
    )?;
    let workflow_text = std::str::from_utf8(workflow_bytes)
        .map_err(|error| format!("T03 workflow is not UTF-8: {error}"))?;
    need(
        workflow["path"] == ".github/workflows/ci.yml"
            && workflow["sha256"] == hash(workflow_bytes)
            && workflow["job_id"] == "native-t03-browser"
            && workflow["job_name"] == "Native T03 browser acceptance"
            && workflow["command"] == "cargo xtask check T03 --output"
            && workflow["dependent_job_id"] == "integration-ci"
            && workflow["requires_job_id"] == "native-t03-browser"
            && workflow["purpose"].as_str().is_some_and(|text| {
                text.contains("Protected CI dependency only")
                    && text.contains("not itself attest hosted execution")
            }),
        "T03 protected workflow identity or digest differs",
    )?;
    let t03_job = workflow_job_block(workflow_text, "native-t03-browser")?;
    need(
        t03_job.contains("name: Native T03 browser acceptance")
            && t03_job.contains("cargo xtask check T03 --output"),
        "protected workflow T03 job no longer runs the registered gate",
    )?;
    let integration = workflow_job_block(workflow_text, "integration-ci")?;
    let needs = integration
        .split("    needs:")
        .nth(1)
        .ok_or("protected integration job dependency block missing")?;
    need(
        needs
            .lines()
            .skip(1)
            .take_while(|line| line.is_empty() || line.starts_with("      - "))
            .any(|line| line.trim() == "- native-t03-browser"),
        "protected integration job no longer requires the T03 gate",
    )?;

    let original_rows = manifest["rows"]
        .as_array()
        .ok_or("frozen T03 source assertions missing")?;
    let mapped_rows = crosswalk["rows"]
        .as_array()
        .ok_or("T03 source-successor rows missing")?;
    need(
        mapped_rows.len() == original_rows.len() && mapped_rows.len() == 98,
        "T03 source-successor row count differs from the frozen audit",
    )?;
    let mut originals = BTreeMap::new();
    for row in original_rows {
        originals.insert(
            row["id"]
                .as_str()
                .ok_or("frozen source assertion ID missing")?,
            row,
        );
    }
    let mut mapped_ids = BTreeSet::new();
    let mut linked_literal_ids = BTreeSet::new();
    let mut linked_browser_ids = BTreeSet::new();
    let mut linked_direct_renderer_ids = BTreeSet::new();
    let mut linked_direct_formatter_ids = BTreeSet::new();
    let mut linked_direct_size_ids = BTreeSet::new();
    let mut linked_current_media_ids = BTreeSet::new();
    let mut linked_source_availability_ids = BTreeSet::new();
    let mut disposition_counts = BTreeMap::<String, u64>::new();
    for mapped in mapped_rows {
        exact_keys(
            mapped,
            &[
                "id",
                "frozen_classification",
                "original_assertion_accepted",
                "disposition",
                "links",
                "historical_native_evidence_count",
                "unmapped_reason",
            ],
            "T03 source-successor row",
        )?;
        let id = mapped["id"].as_str().ok_or("source-successor ID missing")?;
        need(
            mapped_ids.insert(id.to_owned()),
            "duplicate T03 source-successor row ID",
        )?;
        let original = originals
            .get(id)
            .ok_or("unknown T03 source-successor row ID")?;
        need(
            mapped["frozen_classification"] == original["classification"]
                && mapped["original_assertion_accepted"] == false
                && mapped["historical_native_evidence_count"].as_u64()
                    == original["native_evidence"]
                        .as_array()
                        .map(|rows| rows.len() as u64)
                && original["original_assertion_accepted"] == false,
            "T03 source-successor row changes a frozen classification or acceptance state",
        )?;
        let disposition = mapped["disposition"]
            .as_str()
            .ok_or("T03 source-successor disposition missing")?;
        *disposition_counts
            .entry(disposition.to_owned())
            .or_default() += 1;
        let links = mapped["links"]
            .as_array()
            .ok_or("T03 source-successor links missing")?;
        match disposition {
            "unmapped" | "historical_reference_only" => {
                need(
                    links.is_empty()
                        && mapped["unmapped_reason"]
                            .as_str()
                            .is_some_and(|reason| !reason.is_empty()),
                    "unmapped T03 source-successor row must retain its reason",
                )?;
            }
            "candidate_http_literal_observation"
            | "candidate_browser_journey"
            | "candidate_native_test_or_gate" => {
                need(
                    !links.is_empty() && mapped["unmapped_reason"].is_null(),
                    "candidate T03 source-successor row must contain links only",
                )?;
            }
            _ => return Err("unknown or acceptance-claiming T03 successor disposition".into()),
        }
        let expected_link_kind = match disposition {
            "candidate_http_literal_observation" => Some("retained_http_literal_observation"),
            "candidate_browser_journey" => Some("native_browser_journey"),
            "candidate_native_test_or_gate" => None,
            _ => None,
        };
        if let Some(expected) = expected_link_kind {
            need(
                links.len() == 1 && links[0]["kind"] == expected,
                "T03 successor disposition and link kind disagree",
            )?;
        }
        if disposition == "candidate_native_test_or_gate" {
            need(
                links.len() == 1,
                "T03 native candidate row must bind exactly one registered target",
            )?;
        }
        for link in links {
            match link["kind"].as_str() {
                Some("retained_http_literal_observation") => {
                    exact_keys(
                        link,
                        &[
                            "kind",
                            "gate_path",
                            "validator",
                            "producer_path",
                            "producer_test",
                            "receipt_group",
                            "binding_id",
                            "receipt_field",
                            "relation",
                            "fixture_equivalence",
                            "note",
                        ],
                        "T03 HTTP literal link",
                    )?;
                    let gate_path = link["gate_path"]
                        .as_str()
                        .ok_or("HTTP gate source path missing")?;
                    let producer_path = link["producer_path"]
                        .as_str()
                        .ok_or("HTTP producer source path missing")?;
                    need(
                        gate_path == "crates/xtask/src/t03.rs"
                            && producer_path == "crates/ssx-http/tests/t03.rs"
                            && source_bytes(gate_path).is_some()
                            && source_bytes(producer_path).is_some()
                            && link["validator"] == "retained_formatter_comparisons"
                            && link["receipt_field"] == "observation.body"
                            && link["relation"] == "literal_observation_only"
                            && link["fixture_equivalence"] == "not_reviewed",
                        "T03 HTTP literal observation has an invalid target or overclaim",
                    )?;
                    let producer = link["producer_test"]
                        .as_str()
                        .ok_or("HTTP producer test name missing")?;
                    need(
                        HTTP_TESTS.contains(&producer),
                        "T03 HTTP observation references an unregistered test",
                    )?;
                    let group = link["receipt_group"]
                        .as_str()
                        .ok_or("HTTP receipt group missing")?;
                    let binding = link["binding_id"]
                        .as_str()
                        .ok_or("HTTP binding ID missing")?;
                    let mut found = None;
                    for (registered_group, registered_binding, predicates) in
                        RETAINED_FORMATTER_CHECKS
                    {
                        for &(line, present, literal) in *predicates {
                            if format!("F:L{line}") == id
                                && *registered_group == group
                                && *registered_binding == binding
                            {
                                need(found.is_none(), "duplicate active T03 literal comparison")?;
                                let kind = if present {
                                    "contains"
                                } else {
                                    "does_not_contain"
                                };
                                need(
                                    original["expectation"]
                                        == json!({"kind":kind,"subject":"output","value":literal})
                                        && original["source"]["line"] == line,
                                    "T03 crosswalk literal differs from its frozen source predicate",
                                )?;
                                found = Some((line, literal));
                            }
                        }
                    }
                    need(
                        found.is_some(),
                        "T03 crosswalk points to no active retained literal check",
                    )?;
                    linked_literal_ids.insert(id.to_owned());
                }
                Some("native_browser_journey") => {
                    linked_browser_ids.insert(id.to_owned());
                    exact_keys(
                        link,
                        &[
                            "kind",
                            "path",
                            "target_test_path",
                            "scenario",
                            "journey",
                            "engines",
                            "legacy_engines",
                            "source_predicate",
                            "source_viewport",
                            "native_viewport",
                            "runner_marker",
                            "evidence_step",
                            "relation",
                            "note",
                        ],
                        "T03 browser journey link",
                    )?;
                    need(
                        link["path"] == CLIENT
                            && link["target_test_path"] == "crates/ssx-http/tests/t03.rs"
                            && source_bytes(CLIENT).is_some()
                            && source_bytes("crates/ssx-http/tests/t03.rs").is_some()
                            && SCENARIOS.contains(&link["scenario"].as_str().unwrap_or(""))
                            && link["engines"] == json!(ENGINES)
                            && original["source"]["predicate"] == link["source_predicate"],
                        "T03 browser candidate points outside its registered source/scenario/engine",
                    )?;
                    let journey = link["journey"]
                        .as_str()
                        .ok_or("T03 browser journey missing")?;
                    let runner = std::str::from_utf8(source_bytes(CLIENT).unwrap())
                        .map_err(|error| error.to_string())?;
                    let (
                        expected_scenario,
                        expected_journey,
                        expected_evidence_step,
                        expected_relation,
                        source_viewport,
                        native_viewport,
                        marker,
                        legacy_engines,
                        region,
                    ) = if let Some(expected) = BROWSER_SOURCE_SUCCESSORS
                        .iter()
                        .find(|expected| expected.0 == id)
                    {
                        let contract = contract_region(runner)
                            .ok_or("T03 browser contract function missing")?;
                        (
                            "contract",
                            expected.1,
                            "contract-check",
                            expected.2,
                            expected.3,
                            expected.4,
                            expected.5,
                            if id.starts_with("B:") {
                                json!(["chromium"])
                            } else {
                                json!([])
                            },
                            contract,
                        )
                    } else if let Some(expected) = SOURCE_AVAILABILITY_SUCCESSORS
                        .iter()
                        .find(|expected| expected.0 == id)
                    {
                        let region = source_availability_region(runner)
                            .ok_or("T03 source-availability scenario missing")?;
                        let legacy_engines = if id.starts_with("B:") {
                            json!(["chromium"])
                        } else {
                            json!([])
                        };
                        (
                            "source-availability",
                            "source-availability",
                            expected.1,
                            expected.3,
                            expected.2,
                            "1440x900",
                            expected.4,
                            legacy_engines,
                            region,
                        )
                    } else {
                        return Err(
                            "T03 browser source row is not in a reviewed scenario table".into()
                        );
                    };
                    let marker_start = format!("await check('{journey}', async () => {{");
                    let start = region
                        .find(&marker_start)
                        .ok_or("T03 browser journey is outside its registered scenario")?;
                    let remainder = &region[start..];
                    let block_end = remainder[marker_start.len()..]
                        .find("\n  await check(")
                        .map_or(remainder.len(), |offset| marker_start.len() + offset);
                    let block = &remainder[..block_end];
                    let source_scenario_registered = expected_scenario != "source-availability"
                        || (runner.contains("'source-availability': ['source-availability']")
                            && runner.contains("else if (scenario === 'source-availability') await runSourceAvailability();"));
                    let evidence_step = link["evidence_step"].as_str().unwrap_or("");
                    let evidence_block = if expected_scenario == "source-availability" {
                        match evidence_step {
                            "mixed-source-request" => {
                                block.split("    const emptyScrape =").next().unwrap_or("")
                            }
                            "empty-scrape-request" => block
                                .split("    const emptyScrape =")
                                .nth(1)
                                .unwrap_or("")
                                .split("    const explanation =")
                                .next()
                                .unwrap_or(""),
                            "jev-routing-request" => block
                                .split("    const routed =")
                                .nth(1)
                                .unwrap_or("")
                                .split("    const scoped =")
                                .next()
                                .unwrap_or(""),
                            _ => "",
                        }
                    } else {
                        block
                    };
                    let expected_viewport_present = match native_viewport {
                        "1440x900" => {
                            if expected_scenario == "contract" {
                                contract_page_uses_desktop_viewport(region)
                            } else {
                                region.contains(
                                    "newContext({ viewport: { width: 1440, height: 900 } })",
                                ) && region.contains("const page = await context.newPage();")
                            }
                        }
                        "390x844" => {
                            block.contains("width: 390, height: 844")
                                || block.contains("setViewportSize({ width: 390, height: 844 })")
                        }
                        _ => false,
                    };
                    if expected_scenario == "source-availability" {
                        linked_source_availability_ids.insert(id.to_owned());
                    }
                    need(
                        link["scenario"] == expected_scenario
                            && journey == expected_journey
                            && link["relation"] == expected_relation
                            && link["source_viewport"] == source_viewport
                            && link["native_viewport"] == native_viewport
                            && link["runner_marker"] == marker
                            && evidence_step == expected_evidence_step
                            && link["legacy_engines"] == legacy_engines
                            && region.matches(&marker_start).count() == 1
                            && evidence_block.contains(marker)
                            && expected_viewport_present
                            && source_scenario_registered
                            && link["relation"].as_str().is_some_and(|relation| {
                                relation.contains("candidate") || relation.starts_with("same_")
                            }),
                        "T03 browser source ID, scenario, marker, viewport, engine matrix, or relation differs",
                    )?;
                }
                Some("direct_renderer_test")
                | Some("direct_size_assertion")
                | Some("direct_size_receipt")
                | Some("direct_formatter_receipt")
                | Some("current_media_candidate") => {
                    let keys: &[&str] = match link["kind"].as_str().unwrap() {
                        "direct_renderer_test" => {
                            &["kind", "path", "test", "helper", "relation", "note"]
                        }
                        "direct_size_assertion" => &[
                            "kind",
                            "path",
                            "test",
                            "gate_function",
                            "limit_bytes",
                            "relation",
                            "note",
                        ],
                        "direct_size_receipt" => &[
                            "kind",
                            "path",
                            "test",
                            "helper",
                            "gate_function",
                            "limit_bytes",
                            "relation",
                            "note",
                        ],
                        "direct_formatter_receipt" => &[
                            "kind",
                            "path",
                            "test",
                            "gate_function",
                            "receipt",
                            "relation",
                            "note",
                        ],
                        "current_media_candidate" => &[
                            "kind",
                            "path",
                            "test",
                            "browser_path",
                            "scenario",
                            "journey",
                            "relation",
                            "note",
                        ],
                        _ => unreachable!(),
                    };
                    exact_keys(link, keys, "T03 direct evidence link")?;
                    let path = link["path"]
                        .as_str()
                        .ok_or("direct T03 test source path missing")?;
                    let test = link["test"]
                        .as_str()
                        .ok_or("direct T03 test name missing")?;
                    if link["kind"] == "direct_renderer_test" {
                        linked_direct_renderer_ids.insert(id.to_owned());
                        let helper = link["helper"].as_str().unwrap_or("");
                        let expected = DIRECT_RENDERER_SOURCE_SUCCESSORS
                            .iter()
                            .find(|expected| expected.0 == id)
                            .ok_or("T03 direct renderer row is not in the reviewed helper table")?;
                        need(
                            test == expected.1
                                && helper == expected.2
                                && link["relation"] == expected.3,
                            "T03 direct renderer row maps to the wrong registered test/helper or fixture relation",
                        )?;
                    }
                    if link["kind"] == "direct_formatter_receipt" {
                        linked_direct_formatter_ids.insert(id.to_owned());
                        let expected = DIRECT_FORMATTER_RECEIPT_SUCCESSORS
                            .iter()
                            .find(|expected| expected.0 == id)
                            .ok_or("T03 direct formatter row is not in the reviewed producer-validator table")?;
                        need(
                            test == expected.1
                                && link["gate_function"] == expected.2
                                && link["receipt"] == expected.3
                                && link["relation"] == "candidate_direct_input_review_pending",
                            "T03 direct formatter receipt maps to the wrong producer test, validator, receipt, or relation",
                        )?;
                    }
                    need(
                        path == "crates/ssx-http/tests/t03.rs"
                            && source_bytes(path).is_some()
                            && HTTP_TESTS.contains(&test),
                        "direct T03 candidate references an unregistered HTTP test",
                    )?;
                    if let Some(helper) = link["helper"].as_str() {
                        let test_source = std::str::from_utf8(source_bytes(path).unwrap())
                            .map_err(|error| error.to_string())?;
                        need(
                            test_source.contains(&format!("fn {helper}("))
                                && test_body_calls(test_source, test, helper),
                            "T03 renderer helper is no longer called by its registered test",
                        )?;
                    }
                    if let Some(gate_function) = link["gate_function"].as_str() {
                        need(
                            source_bytes("crates/xtask/src/t03.rs")
                                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                                .is_some_and(|source| {
                                    source.contains(&format!("fn {gate_function}("))
                                }),
                            "T03 direct receipt references an unregistered validator",
                        )?;
                    }
                    if link["kind"] == "direct_size_assertion"
                        || link["kind"] == "direct_size_receipt"
                    {
                        linked_direct_size_ids.insert(id.to_owned());
                        let limit = link["limit_bytes"]
                            .as_u64()
                            .ok_or("T03 direct size limit missing")?;
                        need(
                            original["expectation"]["kind"] == "maximum"
                                && original["expectation"]["value"].as_u64() == Some(limit),
                            "T03 size candidate limit differs from the frozen predicate",
                        )?;
                        let gate_source =
                            std::str::from_utf8(source_bytes("crates/xtask/src/t03.rs").unwrap())
                                .map_err(|error| error.to_string())?;
                        let producer_source = std::str::from_utf8(source_bytes(path).unwrap())
                            .map_err(|error| error.to_string())?;
                        match id {
                            "F:L801" => need(
                                limit == 30_720
                                    && link["gate_function"] == "validate_budgets"
                                    && producer_source
                                        .contains("STYLE.len() + SCRIPT.len() <= 30 * 1024")
                                    && gate_source
                                        .contains("(\"css_js_uncompressed_bytes\", 30720.0)"),
                                "T03 CSS/JS size candidate differs from the active 30 KiB limit",
                            )?,
                            "F:L802" => need(
                                limit == 51_200
                                    && link["gate_function"] == "compact_formatter_budgets"
                                    && gate_source.contains("raw.len() <= 50 * 1024"),
                                "T03 uncompressed formatter size candidate differs from the active 50 KiB limit",
                            )?,
                            "F:L803" => need(
                                limit == 15_360
                                    && link["gate_function"] == "compact_formatter_budgets"
                                    && gate_source.contains("gzip_bytes <= 15 * 1024"),
                                "T03 gzip formatter size candidate differs from the active 15 KiB limit",
                            )?,
                            _ => return Err("unexpected T03 direct size row".into()),
                        }
                    }
                    if link["kind"] == "current_media_candidate" {
                        linked_current_media_ids.insert(id.to_owned());
                        need(
                            link["browser_path"] == CLIENT
                                && link["scenario"] == "contract"
                                && link["journey"] == "partial-results"
                                && SCENARIOS.contains(&"contract"),
                            "T03 media candidate browser scope differs",
                        )?;
                    }
                    need(
                        link["relation"].as_str().is_some_and(|relation| {
                            relation.contains("candidate") || relation.starts_with("same_")
                        }),
                        "T03 direct candidate link overclaims fixture equivalence",
                    )?;
                }
                _ => return Err("unknown T03 source-successor link kind".into()),
            }
        }
    }
    need(
        mapped_ids == originals.keys().map(|id| (*id).to_owned()).collect(),
        "T03 source-successor IDs do not exactly cover the frozen inventory",
    )?;
    need(
        linked_direct_renderer_ids
            == DIRECT_RENDERER_SOURCE_SUCCESSORS
                .iter()
                .map(|row| row.0.to_owned())
                .collect(),
        "T03 direct renderer successor IDs differ from the reviewed helper table",
    )?;
    let expected_browser_ids: BTreeSet<String> = BROWSER_SOURCE_SUCCESSORS
        .iter()
        .map(|row| row.0.to_owned())
        .chain(
            SOURCE_AVAILABILITY_SUCCESSORS
                .iter()
                .map(|row| row.0.to_owned()),
        )
        .collect();
    need(
        linked_browser_ids == expected_browser_ids,
        "T03 browser successor IDs differ from the reviewed scenario tables",
    )?;
    need(
        linked_source_availability_ids
            == SOURCE_AVAILABILITY_SUCCESSORS
                .iter()
                .map(|row| row.0.to_owned())
                .collect(),
        "T03 source-availability successor IDs differ from the reviewed scenario table",
    )?;
    need(
        linked_direct_formatter_ids
            == DIRECT_FORMATTER_RECEIPT_SUCCESSORS
                .iter()
                .map(|row| row.0.to_owned())
                .collect(),
        "T03 direct formatter receipt IDs differ from the reviewed producer-validator table",
    )?;
    need(
        linked_direct_size_ids
            == DIRECT_SIZE_SUCCESSOR_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
        "T03 direct size successor IDs differ from the reviewed size table",
    )?;
    need(
        linked_current_media_ids
            == CURRENT_MEDIA_SUCCESSOR_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
        "T03 current-media successor IDs differ from the reviewed candidate set",
    )?;
    let mut active_literal_ids = BTreeSet::new();
    for (_, _, predicates) in RETAINED_FORMATTER_CHECKS {
        for &(line, _, _) in *predicates {
            active_literal_ids.insert(format!("F:L{line}"));
        }
    }
    need(
        linked_literal_ids == active_literal_ids,
        "T03 source-successor literal links differ from the active gate comparisons",
    )?;
    Ok(json!({
        "schema":crosswalk["schema"],
        "sha256":hash(SOURCE_SUCCESSOR_CROSSWALK),
        "source_inventory_sha256":hash(SOURCE_ASSERTIONS),
        "row_count":mapped_rows.len(),
        "dispositions":disposition_counts,
        "active_literal_comparisons":linked_literal_ids,
        "source_availability_successors":mapped_rows.iter().filter(|row| row["links"][0]["scenario"] == "source-availability").map(|row| json!({"id":row["id"],"scenario":row["links"][0]["scenario"],"journey":row["links"][0]["journey"],"engines":row["links"][0]["engines"],"legacy_engines":row["links"][0]["legacy_engines"],"source_viewport":row["links"][0]["source_viewport"],"native_viewport":row["links"][0]["native_viewport"],"runner_marker":row["links"][0]["runner_marker"],"evidence_step":row["links"][0]["evidence_step"],"relation":row["links"][0]["relation"]})).collect::<Vec<_>>(),
        "direct_renderer_successors":mapped_rows.iter().filter(|row| row["links"][0]["kind"] == "direct_renderer_test").map(|row| json!({"id":row["id"],"test":row["links"][0]["test"],"helper":row["links"][0]["helper"],"relation":row["links"][0]["relation"]})).collect::<Vec<_>>(),
        "original_assertions_accepted":0,
        "protected_workflow":{"job":"native-t03-browser","required_by":"integration-ci","sha256":hash(workflow_bytes)}
    }))
}
fn source_successor_crosswalk_controls(
    manifest: &Value,
    baseline: &Value,
    workflow_bytes: &[u8],
) -> Result<Value> {
    let mut mutants = Vec::<(&str, Value, Vec<u8>)>::new();

    let downgrade = |mut mutant: Value, id: &str| -> Result<Value> {
        let row = mutant["rows"]
            .as_array_mut()
            .ok_or("crosswalk rows missing")?
            .iter_mut()
            .find(|row| row["id"] == id)
            .ok_or("crosswalk row missing")?;
        row["disposition"] = json!("unmapped");
        row["links"] = json!([]);
        row["unmapped_reason"] = json!("negative-control downgrade");
        Ok(mutant)
    };

    let mut missing = baseline.clone();
    missing["rows"]
        .as_array_mut()
        .ok_or("crosswalk rows missing")?
        .pop();
    mutants.push(("missing_row", missing, workflow_bytes.to_vec()));

    let mut duplicate = baseline.clone();
    duplicate["rows"][1]["id"] = duplicate["rows"][0]["id"].clone();
    mutants.push(("duplicate_row", duplicate, workflow_bytes.to_vec()));

    let mut unknown = baseline.clone();
    unknown["rows"][0]["id"] = json!("F:L9999");
    mutants.push(("unknown_row", unknown, workflow_bytes.to_vec()));

    let mut accepted = baseline.clone();
    accepted["rows"][0]["original_assertion_accepted"] = json!(true);
    mutants.push(("false_acceptance", accepted, workflow_bytes.to_vec()));

    let mut kind_mismatch = baseline.clone();
    let row = kind_mismatch["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["disposition"] == "candidate_browser_journey")
        .ok_or("browser candidate row missing")?;
    row["disposition"] = json!("candidate_http_literal_observation");
    mutants.push((
        "disposition_link_mismatch",
        kind_mismatch,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_literal = baseline.clone();
    let row = wrong_literal["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "F:L663")
        .ok_or("F:L663 missing")?;
    row["links"][0]["binding_id"] = json!("state-local");
    mutants.push((
        "wrong_literal_binding",
        wrong_literal,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_browser = baseline.clone();
    let row = wrong_browser["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "B:L52")
        .ok_or("B:L52 missing")?;
    row["links"][0]["journey"] = json!("unregistered-journey");
    mutants.push((
        "unregistered_browser_journey",
        wrong_browser,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_registered_browser = baseline.clone();
    let row = wrong_registered_browser["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "B:L52")
        .ok_or("B:L52 missing")?;
    row["links"][0]["journey"] = json!("page-two-history");
    mutants.push((
        "wrong_registered_browser_journey",
        wrong_registered_browser,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_browser_predicate = baseline.clone();
    let row = wrong_browser_predicate["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "B:L52")
        .ok_or("B:L52 missing")?;
    row["links"][0]["source_predicate"] = json!("a different source predicate");
    mutants.push((
        "wrong_browser_predicate",
        wrong_browser_predicate,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_browser_viewport = baseline.clone();
    let row = wrong_browser_viewport["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "B:L52")
        .ok_or("B:L52 missing")?;
    row["links"][0]["native_viewport"] = json!("1440x900");
    mutants.push((
        "wrong_browser_viewport",
        wrong_browser_viewport,
        workflow_bytes.to_vec(),
    ));

    let mut no_reason = downgrade(baseline.clone(), "F:L746")?;
    let row = no_reason["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["disposition"] == "unmapped")
        .ok_or("unmapped row missing")?;
    row["unmapped_reason"] = Value::Null;
    mutants.push((
        "missing_unmapped_reason",
        no_reason,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_size_limit = baseline.clone();
    let row = wrong_size_limit["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "F:L802")
        .ok_or("F:L802 missing")?;
    row["links"][0]["limit_bytes"] = json!(51_199);
    mutants.push((
        "wrong_size_limit",
        wrong_size_limit,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_source_scenario = baseline.clone();
    let row = wrong_source_scenario["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "F:L615")
        .ok_or("F:L615 missing")?;
    row["links"][0]["scenario"] = json!("contract");
    mutants.push((
        "wrong_source_availability_scenario",
        wrong_source_scenario,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_source_marker = baseline.clone();
    let row = wrong_source_marker["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "B:L103")
        .ok_or("B:L103 missing")?;
    row["links"][0]["runner_marker"] = json!("capturedHref equals expectedHref");
    mutants.push((
        "wrong_source_availability_marker",
        wrong_source_marker,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_source_evidence_step = baseline.clone();
    let row = wrong_source_evidence_step["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "F:L615")
        .ok_or("F:L615 missing")?;
    row["links"][0]["evidence_step"] = json!("mixed-source-request");
    mutants.push((
        "wrong_source_availability_evidence_step",
        wrong_source_evidence_step,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_source_viewport = baseline.clone();
    let row = wrong_source_viewport["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "B:L91")
        .ok_or("B:L91 missing")?;
    row["links"][0]["native_viewport"] = json!("1280x720");
    mutants.push((
        "wrong_source_availability_viewport",
        wrong_source_viewport,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_source_engine_matrix = baseline.clone();
    let row = wrong_source_engine_matrix["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "B:L94")
        .ok_or("B:L94 missing")?;
    row["links"][0]["engines"] = json!(["chromium"]);
    mutants.push((
        "wrong_source_availability_engine_matrix",
        wrong_source_engine_matrix,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_direct_helper = baseline.clone();
    let row = wrong_direct_helper["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "F:L585")
        .ok_or("F:L585 missing")?;
    row["links"][0]["helper"] = json!("renderer_omits_json_links_when_json_is_disabled");
    mutants.push((
        "wrong_direct_renderer_helper",
        wrong_direct_helper,
        workflow_bytes.to_vec(),
    ));

    let mut false_grouping_parity = baseline.clone();
    let row = false_grouping_parity["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "F:L746")
        .ok_or("F:L746 missing")?;
    row["links"][0]["relation"] = json!("same_grouping_lifecycle");
    mutants.push((
        "false_grouping_lifecycle_parity",
        false_grouping_parity,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_formatter_producer = baseline.clone();
    let row = wrong_formatter_producer["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "F:L599")
        .ok_or("F:L599 missing")?;
    row["links"][0]["test"] =
        json!("unavailable_machine_format_keeps_the_legacy_unknown_scope_summary");
    mutants.push((
        "wrong_direct_formatter_producer_test",
        wrong_formatter_producer,
        workflow_bytes.to_vec(),
    ));

    let mut wrong_formatter_validator = baseline.clone();
    let row = wrong_formatter_validator["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "F:L599")
        .ok_or("F:L599 missing")?;
    row["links"][0]["gate_function"] = json!("validate_budgets");
    mutants.push((
        "wrong_direct_formatter_validator",
        wrong_formatter_validator,
        workflow_bytes.to_vec(),
    ));

    let mut deleted_formatter_link = baseline.clone();
    deleted_formatter_link["rows"]
        .as_array_mut()
        .ok_or("crosswalk rows missing")?
        .iter_mut()
        .find(|row| row["id"] == "F:L599")
        .ok_or("F:L599 missing")?["links"] = json!([]);
    mutants.push((
        "deleted_direct_formatter_receipt_link",
        deleted_formatter_link,
        workflow_bytes.to_vec(),
    ));

    mutants.push((
        "downgraded_direct_formatter_receipt",
        downgrade(baseline.clone(), "F:L599")?,
        workflow_bytes.to_vec(),
    ));
    mutants.push((
        "downgraded_direct_size_successor",
        downgrade(baseline.clone(), "F:L801")?,
        workflow_bytes.to_vec(),
    ));
    mutants.push((
        "downgraded_current_media_successor",
        downgrade(baseline.clone(), "F:L828")?,
        workflow_bytes.to_vec(),
    ));
    mutants.push((
        "downgraded_browser_successor",
        downgrade(baseline.clone(), "B:L92")?,
        workflow_bytes.to_vec(),
    ));

    let mut workflow = workflow_bytes.to_vec();
    let changed = std::str::from_utf8(&workflow)
        .map_err(|error| error.to_string())?
        .replacen("- native-t03-browser", "- unrelated-job", 1);
    workflow.clear();
    workflow.extend_from_slice(changed.as_bytes());
    let mut workflow_mutant = baseline.clone();
    workflow_mutant["protected_workflow_contract"]["sha256"] = json!(hash(&workflow));
    mutants.push(("workflow_dependency_drift", workflow_mutant, workflow));

    let mut rejected = Vec::new();
    for (name, mutant, workflow) in mutants {
        need(
            validate_source_successor_crosswalk(manifest, &mutant, &workflow).is_err(),
            &format!("T03 source-successor negative control was accepted: {name}"),
        )?;
        rejected.push(name);
    }
    Ok(json!({"negative_controls":rejected,"all_rejected":true}))
}
fn sources(root: &Path) -> Result<Value> {
    let mut rows = Vec::new();
    for (path, embedded) in SOURCES {
        let physical = regular(&root.join(path), 2 * 1024 * 1024)?;
        need(
            physical == embedded,
            &format!("stale compiled source input {path}"),
        )?;
        rows.push(json!({"path":path,"bytes":physical.len(),"sha256":hash(&physical)}));
    }
    Ok(Value::Array(rows))
}
fn owned_file(base: &Path, path: &str, limit: u64) -> Result<(PathBuf, Vec<u8>)> {
    let candidate = Path::new(path);
    need(candidate.is_absolute(), "artifact path must be absolute")?;
    need(
        !candidate
            .components()
            .any(|part| matches!(part, Component::ParentDir)),
        "artifact path traverses parent",
    )?;
    let relative = candidate
        .strip_prefix(base)
        .map_err(|_| "T03 artifact path is not lexically owned")?;
    let mut checked = base.to_path_buf();
    for component in relative.components() {
        checked.push(component);
        need(
            !fs::symlink_metadata(&checked)
                .map_err(|e| e.to_string())?
                .file_type()
                .is_symlink(),
            "artifact path contains a symlink",
        )?;
    }
    let resolved = candidate.canonicalize().map_err(|e| e.to_string())?;
    need(
        resolved.starts_with(base.canonicalize().map_err(|e| e.to_string())?),
        "artifact escaped owned evidence directory",
    )?;
    let raw = regular(candidate, limit)?;
    Ok((resolved, raw))
}
fn read_completion(
    base: &Path,
    row: &Value,
    path_key: &str,
    hash_key: &str,
) -> Result<(PathBuf, Value)> {
    let (path, raw) = owned_file(
        base,
        row[path_key]
            .as_str()
            .ok_or("T03 completion path missing")?,
        8 * 1024 * 1024,
    )?;
    need(
        row[hash_key] == hash(&raw),
        "artifact digest differs from completion",
    )?;
    let value = serde_json::from_slice(&raw).map_err(|e| format!("T03 receipt JSON: {e}"))?;
    Ok((path, value))
}

fn browser_failure_timing_record(
    browser_dir: &Path,
    stdout: &str,
    scenario: &str,
    engine: &str,
    base_url: &str,
    client_sha: &str,
) -> Value {
    let receipt_path = browser_dir.join(format!("{scenario}.browser-receipt.json"));
    let raw = match fs::read(&receipt_path) {
        Ok(raw) => raw,
        Err(error) => {
            return json!({
                "plan":"T03",
                "role":"browser-failure-timing-evidence",
                "scenario":scenario,
                "engine":engine,
                "receipt_retained":false,
                "error":error.to_string()
            });
        }
    };
    let receipt_sha = hash(&raw);
    let completion_rows = completion_lines(stdout, "T03_BROWSER_COMPLETION ").unwrap_or_default();
    let completion_matches = completion_rows.len() == 1
        && completion_rows[0]["scenario"] == scenario
        && completion_rows[0]["sha256"] == receipt_sha
        && completion_rows[0]["receipt"] == receipt_path.to_string_lossy().as_ref();
    let parsed = serde_json::from_slice::<Value>(&raw);
    let (receipt_identity_matches, handoff_evidence, validation) = match parsed {
        Ok(receipt) => {
            let identity_matches = receipt["schema"] == "T03_BROWSER_V2"
                && receipt["scenario"] == scenario
                && receipt["base_url"] == base_url
                && receipt["client_sha256"] == client_sha
                && receipt["browser"]["name"] == engine;
            let evidence = receipt
                .pointer("/budgets/handoff_evidence")
                .cloned()
                .unwrap_or(Value::Null);
            let validation = match validate_handoff_evidence(scenario, &evidence) {
                Ok(p95) => json!({"valid":true,"recomputed_p95_ms":p95}),
                Err(error) => json!({"valid":false,"error":error}),
            };
            (identity_matches, evidence, validation)
        }
        Err(error) => (
            false,
            Value::Null,
            json!({"valid":false,"error":format!("receipt JSON malformed: {error}")}),
        ),
    };
    json!({
        "plan":"T03",
        "role":"browser-failure-timing-evidence",
        "scenario":scenario,
        "engine":engine,
        "receipt_sha256":receipt_sha,
        "completion_matches_receipt":completion_matches,
        "receipt_identity_matches":receipt_identity_matches,
        "handoff_evidence":handoff_evidence,
        "handoff_validation":validation
    })
}

fn formatter_completion(base: &Path, process_dir: &Path, stdout: &str) -> Result<(Value, String)> {
    let markers = completion_lines(stdout, "T03_FORMATTER_RECEIPT ")?;
    need(
        markers.len() == 1,
        "direct formatter receipt completion marker missing or duplicated",
    )?;
    exact_keys(
        &markers[0],
        &["path", "sha256"],
        "direct formatter receipt completion marker",
    )?;
    let (path, receipt) = read_completion(base, &markers[0], "path", "sha256")?;
    let expected_dir = process_dir.canonicalize().map_err(|e| e.to_string())?;
    need(
        path.parent() == Some(expected_dir.as_path())
            && path.file_name().and_then(|name| name.to_str())
                == Some("formatter-source-availability.json"),
        "direct formatter receipt escaped its source-availability process directory",
    )?;
    let digest = markers[0]["sha256"]
        .as_str()
        .ok_or("direct formatter receipt completion digest missing")?
        .to_owned();
    Ok((receipt, digest))
}
const COMPACT_FORMATTER_FILE: &str = "formatter-compact-results.json";

fn compact_formatter_completion(base: &Path, directory: &Path, stdout: &str) -> Result<Value> {
    let markers = completion_lines(stdout, "T03_COMPACT_FORMATTER_RECEIPT ")?;
    need(
        markers.len() == 1,
        "compact formatter receipt must appear once",
    )?;
    let marker = &markers[0];
    exact_keys(marker, &["path", "sha256"], "compact formatter completion")?;
    let (path, receipt) = read_completion(base, marker, "path", "sha256")?;
    let expected_dir = directory
        .canonicalize()
        .map_err(|error| error.to_string())?;
    need(
        path.parent() == Some(expected_dir.as_path())
            && path.file_name().and_then(|name| name.to_str()) == Some(COMPACT_FORMATTER_FILE),
        "compact formatter receipt escaped its source-availability process directory",
    )?;
    validate_compact_formatter_fixture(&receipt)?;
    Ok(json!({"binding":marker,"receipt":receipt}))
}

fn validate_compact_formatter_fixture(receipt: &Value) -> Result<&str> {
    exact_keys(
        receipt,
        &["schema", "input", "html"],
        "compact formatter receipt",
    )?;
    need(
        receipt["schema"] == "T03_COMPACT_FORMATTER_RECEIPT_V1"
            && receipt["input"]
                == json!({
                    "query":"query",
                    "results":[{
                        "url":"https://example.com",
                        "title":"A result",
                        "content":"A compact explanation fixture",
                        "engine":"brave",
                        "engines":[],
                        "score":1.0,
                        "position":1,
                        "category":"general",
                        "published_date":null,
                        "thumbnail":null,
                        "img_src":null,
                        "tier":1,
                        "has_media":false,
                        "payload":null,
                        "work_group":null
                    }],
                    "meta":null
                }),
        "compact formatter input differs from the original size fixture",
    )?;
    let html = receipt["html"]
        .as_str()
        .ok_or("T03 compact formatter output missing")?;
    need(
        html.starts_with("<!doctype html>")
            && html.matches("<article ").count() == 1
            && html.contains(r#"href="https://example.com""#)
            && html.contains("A compact explanation fixture"),
        "compact formatter output lacks the single original result",
    )?;
    Ok(html)
}

fn compact_formatter_budgets(
    root: &Path,
    manifest: &Value,
    compact: &Value,
    records: &mut Vec<Value>,
) -> Result<Value> {
    let html = validate_compact_formatter_fixture(&compact["receipt"])?;
    let raw = html.as_bytes();
    need(
        raw.len() <= 50 * 1024,
        "compact results exceeded 50 KiB uncompressed",
    )?;
    let path = compact["binding"]["path"]
        .as_str()
        .ok_or("T03 compact receipt path missing")?;
    let mut command = Command::new("node");
    command.args([
        "--input-type=module",
        "-e",
        r#"import { readFileSync } from 'node:fs';
            import { gzipSync } from 'node:zlib';
            import { createHash } from 'node:crypto';
            const receipt = readFileSync(process.argv[1]);
            const html = Buffer.from(JSON.parse(receipt).html, 'utf8');
            const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
            console.log(JSON.stringify({ receipt_sha256: sha256(receipt),
              html_sha256: sha256(html), gzip_bytes: gzipSync(html, {level: 9}).length }));"#,
        "--",
        path,
    ]);
    let output = capture(root, command, Duration::from_secs(30), records)?;
    let measured: Value = serde_json::from_str(&output).map_err(|error| error.to_string())?;
    exact_keys(
        &measured,
        &["receipt_sha256", "html_sha256", "gzip_bytes"],
        "compact gzip measurements",
    )?;
    let gzip_bytes = measured["gzip_bytes"]
        .as_u64()
        .ok_or("T03 compact gzip size missing")?;
    need(
        measured["receipt_sha256"] == compact["binding"]["sha256"]
            && measured["html_sha256"] == hash(raw)
            && gzip_bytes > 0,
        "compact gzip measurement does not bind the checked HTML",
    )?;
    need(
        gzip_bytes <= 15 * 1024,
        "compact results exceeded 15 KiB gzip",
    )?;
    let rows = manifest["rows"]
        .as_array()
        .ok_or("T03 source-assertion rows missing")?;
    let mut comparisons = Vec::new();
    for (id, line, predicate, subject, limit, observed) in [
        (
            "F:L802",
            802,
            "len(output) <= 50 * 1024",
            "len(output)",
            50 * 1024,
            raw.len() as u64,
        ),
        (
            "F:L803",
            803,
            "len(gzip.compress(output)) <= 15 * 1024",
            "len(gzip.compress(output))",
            15 * 1024,
            gzip_bytes,
        ),
    ] {
        let row = rows
            .iter()
            .find(|row| row["id"] == id)
            .ok_or_else(|| format!("T03 {id} source row missing"))?;
        let assertion = format!("assert {predicate}");
        need(
            row["source"]["path"] == "tests/test_formatter.py"
                && row["source"]["baseline_commit"] == "20109f9083babd014971951e8c02565ae51c2326"
                && row["source"]["git_blob"] == "012c9365c62fa4523c3cac67081024995975bdc3"
                && row["source"]["line"] == line
                && row["source"]["assertion"] == assertion
                && row["source"]["assertion_sha256"] == hash(assertion.as_bytes())
                && row["expectation"] == json!({"kind":"maximum","subject":subject,"value":limit}),
            &format!("{id} frozen compact-results predicate differs"),
        )?;
        comparisons.push(
            json!({"id":id,"source":row["source"],"limit_bytes":limit,"actual_bytes":observed}),
        );
    }
    Ok(json!({
        "binding":compact["binding"],
        "html_sha256":hash(raw),
        "gzip_level":9,
        "assertions":comparisons
    }))
}

fn completion_lines(stdout: &str, marker: &str) -> Result<Vec<Value>> {
    stdout
        .lines()
        .filter_map(|line| line.split_once(marker).map(|(_, payload)| payload))
        .map(|payload| {
            serde_json::from_str(payload).map_err(|e| format!("T03 malformed {marker}: {e}"))
        })
        .collect()
}
fn capture(
    root: &Path,
    mut command: Command,
    budget: Duration,
    records: &mut Vec<Value>,
) -> Result<String> {
    command.current_dir(root);
    let program = command.get_program().to_string_lossy().into_owned();
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let output = t08a_child::capture(command, budget, 32 * 1024 * 1024, 8 * 1024 * 1024)?;
    let stdout = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    records.push(json!({"program":program,"args":args,"pid":output.pid,"exit_code":output.status,"stdout":stdout,"stderr":stderr,"error":output.error,"cleanup":output.cleanup}));
    need(
        output.error.is_none() && output.status == Some(0),
        "owned command failed or exceeded deadline",
    )?;
    need(
        output.cleanup["waited"] == true && output.cleanup["tree_retired"] == true,
        "owned command process cleanup incomplete",
    )?;
    Ok(stdout)
}
fn cargo(root: &Path, args: &[&str], budget: Duration, records: &mut Vec<Value>) -> Result<String> {
    let mut command = Command::new("cargo");
    command.args(args);
    capture(root, command, budget, records)
}
fn required_test_inventory(stdout: &str) -> Result<()> {
    let actual: Vec<_> = stdout
        .lines()
        .filter_map(|line| line.strip_suffix(": test"))
        .collect();
    let set: BTreeSet<_> = actual.iter().copied().collect();
    need(
        actual.len() == HTTP_TESTS.len() && set == HTTP_TESTS.into_iter().collect(),
        "HTTP test inventory missing, duplicated or unexpected",
    )
}
fn completed_tests(stdout: &str) -> Result<()> {
    for name in HTTP_TESTS {
        need(
            stdout
                .lines()
                .filter(|line| line.starts_with(&format!("test {name} ... ")))
                .count()
                == 1,
            "HTTP test did not execute exactly once",
        )?;
    }
    need(
        stdout.contains(
            "test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;",
        ),
        "HTTP suite failed, skipped or filtered",
    )
}

#[derive(Clone)]
struct HttpExpected {
    group: &'static str,
    id: String,
    status: u16,
    calls: usize,
}
fn expected_http() -> Vec<HttpExpected> {
    let mut rows = Vec::new();
    let mut add = |group, id: &str, status, calls| {
        rows.push(HttpExpected {
            group,
            id: id.into(),
            status,
            calls,
        })
    };
    for (group, id, status, calls) in [
        ("inherited", "inherited-scope", 200, 2),
        ("inherited", "inherited-date", 200, 1),
        ("metadata", "metadata-html", 200, 1),
        ("metadata", "metadata-json", 200, 1),
        ("metadata", "metadata-yaml", 200, 1),
        ("unavailable-format", "unavailable-html", 503, 0),
        ("unavailable-format", "unavailable-yaml", 503, 0),
        ("denials", "deny-strict", 400, 0),
        ("denials", "deny-date", 400, 0),
        ("denials", "deny-restricted", 403, 0),
        ("denials", "deny-page", 400, 0),
        ("cached-error", "error-recovery", 503, 0),
        ("rate-limited", "error-recovery", 429, 0),
        ("html-disabled", "error-recovery", 403, 0),
        ("page-limit", "page-limit", 200, 2),
        ("cookies", "cookie-landing", 200, 0),
        ("landing-form", "landing-form-source", 200, 0),
        ("landing-form", "landing-submit-0", 200, 1),
        ("landing-form", "landing-submit-1", 200, 1),
    ] {
        add(group, id, status, calls);
    }
    for query in [
        "malicious",
        "local",
        "missing",
        "empty",
        "empty-source",
        "media",
        "partial",
        "all-failed",
        "long",
        "groups",
        "groups-page-2",
        "groups-page-3",
        "repository-identities",
    ] {
        add(
            "states",
            &format!("state-{query}"),
            if query == "all-failed" { 503 } else { 200 },
            2,
        );
    }
    add("source-availability", "source-availability", 200, 4);
    for path in ["root", "search"] {
        for method in ["GET", "POST"] {
            for format in ["html", "json", "yaml", "csv", "rss"] {
                for index in 0..3 {
                    add(
                        "cookies",
                        &format!("cookie-{path}-{method}-{format}-{index}"),
                        200,
                        2,
                    );
                }
            }
        }
    }
    for method in ["GET", "POST"] {
        for format in ["html", "json", "yaml"] {
            for case in ["both-empty", "from-only", "to-only"] {
                add(
                    "blank-bounds",
                    &format!("blank-{method}-{format}-{case}"),
                    if format == "html" { 200 } else { 400 },
                    if format != "html" {
                        0
                    } else if case == "both-empty" {
                        2
                    } else {
                        1
                    },
                );
            }
        }
    }
    rows
}
fn group_for(path: &Path, groups: &BTreeSet<&str>) -> Result<String> {
    let name = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .ok_or("T03 receipt parent missing")?;
    let selected: Vec<_> = groups
        .iter()
        .filter(|group| name.starts_with(&format!("t03-{group}-")))
        .collect();
    need(selected.len() == 1, "unexpected HTTP process directory")?;
    Ok((*selected[0]).to_owned())
}
fn validate_http(base: &Path, stdout: &str, binary: &Path, binary_sha: &str) -> Result<Value> {
    let expected = expected_http();
    need(
        expected.len() == HTTP_RECEIPT_COUNT,
        "compiled HTTP receipt inventory is incomplete",
    )?;
    let groups: BTreeSet<_> = expected.iter().map(|row| row.group).collect();
    need(
        groups.len() == 13,
        "compiled HTTP process inventory is incomplete",
    )?;
    let wanted: BTreeMap<_, _> = expected
        .iter()
        .map(|row| ((row.group.to_owned(), row.id.clone()), row))
        .collect();
    let actual = completion_lines(stdout, "T03_BINDING ")?;
    need(
        actual.len() == wanted.len(),
        "HTTP completion inventory missing or extra",
    )?;
    let mut seen = BTreeSet::new();
    let mut process_dirs = BTreeMap::new();
    let mut wire = Vec::new();
    let mut total_calls = BTreeMap::<String, usize>::new();
    for row in actual {
        exact_keys(
            &row,
            &["id", "receipt", "sha256", "status", "engine_call_delta"],
            "HTTP completion",
        )?;
        let (path, receipt) = read_completion(base, &row, "receipt", "sha256")?;
        exact_keys(
            &receipt,
            &[
                "id",
                "method",
                "target",
                "status",
                "headers",
                "body",
                "engine_call_delta",
            ],
            "HTTP receipt",
        )?;
        let group = group_for(&path, &groups)?;
        let id = row["id"]
            .as_str()
            .ok_or("T03 HTTP completion ID missing")?
            .to_owned();
        need(
            seen.insert((group.clone(), id.clone())),
            "duplicate HTTP completion",
        )?;
        let wanted = wanted
            .get(&(group.clone(), id.clone()))
            .ok_or("T03 unexpected HTTP completion")?;
        need(
            receipt["id"] == id
                && path.file_name().and_then(|name| name.to_str())
                    == Some(format!("{id}.json").as_str()),
            "HTTP receipt identity differs",
        )?;
        for observed in [&row, &receipt] {
            need(
                observed["status"] == wanted.status
                    && observed["engine_call_delta"] == wanted.calls,
                "HTTP status or dispatch count differs",
            )?;
        }
        need(
            receipt["headers"].is_object()
                && receipt["body"].is_string()
                && matches!(receipt["method"].as_str(), Some("GET" | "POST"))
                && receipt["target"]
                    .as_str()
                    .is_some_and(|target| target.starts_with('/')),
            "whole HTTP observation missing",
        )?;
        *total_calls.entry(group.clone()).or_default() += wanted.calls;
        let directory = path
            .parent()
            .ok_or("T03 HTTP receipt directory")?
            .to_path_buf();
        if let Some(previous) = process_dirs.insert(group.clone(), directory.clone()) {
            need(
                previous == directory,
                "multiple HTTP processes for one named scenario",
            )?;
        }
        wire.push(json!({"group":group,"binding":row,"observation":receipt}));
    }
    need(
        seen == wanted.keys().cloned().collect(),
        "HTTP receipt inventory differs",
    )?;
    let terminals = completion_lines(stdout, "T03_TERMINAL ")?;
    need(
        terminals.len() == groups.len(),
        "HTTP joined process inventory missing or extra",
    )?;
    let mut joined = BTreeSet::new();
    let mut processes = Vec::new();
    for row in terminals {
        exact_keys(&row, &["path", "sha256"], "HTTP terminal completion")?;
        let (path, terminal) = read_completion(base, &row, "path", "sha256")?;
        exact_keys(
            &terminal,
            &["child_joined", "child_exit_success", "engine_calls"],
            "HTTP terminal",
        )?;
        let group = group_for(&path, &groups)?;
        need(
            joined.insert(group.clone()),
            "duplicate HTTP terminal process",
        )?;
        need(
            path.parent() == process_dirs.get(&group).map(PathBuf::as_path),
            "HTTP terminal belongs to another process",
        )?;
        need(
            terminal["child_joined"] == true
                && terminal["child_exit_success"] == true
                && terminal["engine_calls"] == total_calls[&group],
            "HTTP process cleanup or total dispatch differs",
        )?;
        let start_path = path
            .parent()
            .ok_or("T03 terminal parent")?
            .join("process-start.json");
        let start: Value =
            serde_json::from_slice(&regular(&start_path, 65536)?).map_err(|e| e.to_string())?;
        exact_keys(
            &start,
            &["binary", "binary_sha256", "pid", "startup"],
            "HTTP startup",
        )?;
        exact_keys(
            &start["startup"],
            &["address", "mode", "renderer", "scenario"],
            "HTTP fixture startup",
        )?;
        need(
            start["binary"] == binary.to_string_lossy().as_ref()
                && start["binary_sha256"] == binary_sha
                && start["pid"].as_u64().is_some_and(|pid| pid > 0)
                && start["startup"]["mode"] == "offline-t03-fixture"
                && start["startup"]["renderer"] == "PublicPortal",
            "HTTP server binary or startup identity differs",
        )?;
        processes.push(
            json!({"group":group,"startup":start,"terminal":terminal,"terminal_binding":row}),
        );
    }
    need(
        joined == groups.into_iter().map(str::to_owned).collect(),
        "HTTP process inventory differs",
    )?;
    let inherited = process_dirs
        .get("inherited")
        .ok_or("T03 inherited process absent")?;
    let source_nodes: Value =
        serde_json::from_slice(&regular(&inherited.join("source-assertions.json"), 65536)?)
            .map_err(|e| e.to_string())?;
    let frozen: Value =
        serde_json::from_slice(SOURCES[SOURCES.len() - 1].1).map_err(|e| e.to_string())?;
    let nodes: Vec<_> = frozen["bindings"]
        .as_array()
        .ok_or("T03 original bindings missing")?
        .iter()
        .filter(|row| row["owner"] == "T03")
        .cloned()
        .collect();
    need(
        nodes.len() == 2
            && nodes
                .iter()
                .map(|node| node["assertions"].as_array().map_or(0, Vec::len))
                .sum::<usize>()
                == 16
            && source_nodes.as_array() == Some(&nodes),
        "original two-node/16-assertion handoff differs",
    )?;
    let assertions = assertion_evidence(&nodes, &wire)?;
    let source_manifest: Value = serde_json::from_slice(SOURCE_ASSERTIONS)
        .map_err(|error| format!("T03 source-assertion manifest JSON: {error}"))?;
    let retained_formatter_assertions = retained_formatter_comparisons(&source_manifest, &wire)?;
    let formatter_dir = process_dirs
        .get("source-availability")
        .ok_or("T03 source-availability process directory missing")?;
    let (formatter_receipt, formatter_sha256) = formatter_completion(base, formatter_dir, stdout)?;
    let compact_formatter = compact_formatter_completion(base, formatter_dir, stdout)?;
    let source_availability_assertions = source_availability_evidence(
        SOURCE_ASSERTIONS,
        &wire,
        &formatter_receipt,
        &formatter_sha256,
        stdout,
    )?;
    for (group, directory) in &process_dirs {
        let mut wanted_files: BTreeSet<_> = expected
            .iter()
            .filter(|row| row.group == group.as_str())
            .map(|row| format!("{}.json", row.id))
            .collect();
        for name in [
            "process-start.json",
            "terminal.json",
            "calls.jsonl",
            "server-stderr.log",
        ] {
            wanted_files.insert(name.into());
        }
        if group == "inherited" {
            wanted_files.insert("source-assertions.json".into());
        }
        if group == "source-availability" {
            wanted_files.insert("formatter-source-availability.json".into());
            wanted_files.insert(COMPACT_FORMATTER_FILE.into());
        }
        let mut actual_files = BTreeSet::new();
        for entry in fs::read_dir(directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            need(
                entry.file_type().map_err(|e| e.to_string())?.is_file(),
                "HTTP evidence contains nonregular or nested artifact",
            )?;
            actual_files.insert(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| "T03 non-UTF8 HTTP artifact name")?,
            );
        }
        need(
            actual_files == wanted_files,
            "HTTP physical artifact inventory differs",
        )?;
        need(
            regular(&directory.join("server-stderr.log"), 1024 * 1024)?.is_empty(),
            "HTTP fixture wrote unexpected stderr",
        )?;
        let calls = String::from_utf8(regular(&directory.join("calls.jsonl"), 8 * 1024 * 1024)?)
            .map_err(|e| e.to_string())?;
        need(
            calls.lines().count() == total_calls[group],
            "HTTP raw engine-call count differs",
        )?;
        for line in calls.lines() {
            validate_engine_call(line, group, "HTTP fixture reached an unexpected engine")?;
        }
    }
    Ok(
        json!({"http_receipts":wire,"processes":processes,"source_assertions":assertions,"retained_formatter_assertions":retained_formatter_assertions,"source_availability_assertions":source_availability_assertions,"compact_formatter":compact_formatter,"child_joined":true,"child_exit_success":true}),
    )
}
// Literal checks against the named deterministic HTTP responses. The
// historical formatter fixtures and their acceptance status stay in the source inventory.
type FormatterPredicate = (usize, bool, &'static str);
const RETAINED_FORMATTER_CHECKS: &[(&str, &str, &[FormatterPredicate])] = &[
    (
        "landing-form",
        "landing-form-source",
        &[
            (532, true, "data-default-theme=\"darker\""),
            (534, true, "data-theme-toggle"),
            (535, true, "Search <em>SlopSearX.</em>"),
            (536, true, "let stored = null"),
            (537, true, "storage is optional"),
        ],
    ),
    ("states", "state-malicious", &[(551, false, "javascript:")]),
    (
        "states",
        "state-groups",
        &[(727, true, "Why this result appeared")],
    ),
    (
        "states",
        "state-local",
        &[
            (747, true, "not eligible"),
            (748, true, "non-global literal IP address"),
        ],
    ),
    (
        "inherited",
        "inherited-scope",
        &[
            (643, true, "name=\"time_range\""),
            (648, true, "pageno=3"),
            (662, true, "Matched 2 sources"),
            (
                663,
                true,
                "title=\"Same result or identified work found by 2 configured engines\"",
            ),
            (666, true, "Open result ↗"),
            (667, true, "Open JSON view ↗"),
            (669, true, "Source status"),
            (735, true, "has not been fetched or verified"),
        ],
    ),
    (
        "states",
        "state-missing",
        &[(670, true, "Page 1 · more may be available")],
    ),
    (
        "denials",
        "deny-strict",
        &[
            (808, true, "role=\"alert\""),
            (809, true, "Field: safesearch"),
            (810, true, "Return to search"),
        ],
    ),
];

fn retained_formatter_comparisons(manifest: &Value, wire: &[Value]) -> Result<Value> {
    let rows = manifest["rows"]
        .as_array()
        .ok_or("T03 source-assertion rows missing")?;
    let mut comparisons = Vec::new();
    for &(group, binding, predicates) in RETAINED_FORMATTER_CHECKS {
        let mut receipts = wire
            .iter()
            .filter(|receipt| receipt["group"] == group && receipt["binding"]["id"] == binding);
        let receipt = receipts
            .next()
            .ok_or_else(|| format!("T03 {binding} receipt missing"))?;
        need(
            receipts.next().is_none(),
            &format!("duplicate {binding} receipt"),
        )?;
        let body = receipt["observation"]["body"]
            .as_str()
            .ok_or_else(|| format!("T03 {binding} response body missing"))?;
        for &(line, present, literal) in predicates {
            let id = format!("F:L{line}");
            let mut matching = rows.iter().filter(|row| row["id"] == id);
            let row = matching
                .next()
                .ok_or_else(|| format!("T03 {id} source row missing"))?;
            let kind = if present {
                "contains"
            } else {
                "does_not_contain"
            };
            let quote = if literal.contains('"') { "'" } else { "\"" };
            let operator = if present { "in" } else { "not in" };
            let predicate = format!("{quote}{literal}{quote} {operator} output");
            let assertion = format!("assert {predicate}");
            need(
                matching.next().is_none()
                    && row["scope"] == "formatter_html"
                    && row["source"]["path"] == "tests/test_formatter.py"
                    && row["source"]["baseline_commit"]
                        == "20109f9083babd014971951e8c02565ae51c2326"
                    && row["source"]["git_blob"] == "012c9365c62fa4523c3cac67081024995975bdc3"
                    && row["source"]["line"] == line
                    && row["source"]["end_line"] == line
                    && row["source"]["file_sha256"]
                        == "28de731a81090067f90eabf2d37c28e92c026da38e0d95007d116f9fe60929b6"
                    && row["source"]["predicate"] == predicate
                    && row["source"]["assertion"] == assertion
                    && row["source"]["assertion_sha256"] == hash(assertion.as_bytes())
                    && row["expectation"]
                        == json!({"kind":kind,"subject":"output","value":literal})
                    && row["expected_predicate_result"] == true
                    && row["original_assertion_accepted"] == false,
                &format!("{id} frozen formatter predicate differs"),
            )?;
            need(
                body.contains(literal) == present,
                &format!("{id} formatter comparison failed for {binding}"),
            )?;
            comparisons.push(json!({
                "id":id,
                "source":row["source"],
                "receipt":receipt["binding"],
                "comparison":row["expectation"],
                "result":true,
                "fixture_equivalence_reviewed":false
            }));
        }
    }
    Ok(Value::Array(comparisons))
}

fn assertion_evidence(nodes: &[Value], wire: &[Value]) -> Result<Value> {
    let mut assertions = Vec::new();
    for (index, (id, literals)) in [
        (
            "inherited-scope",
            &[
                "Scope and filters",
                "name=\"categories\"",
                "value=\"general\"",
                "Past month",
                "← Previous",
                "Try next page →",
                "Why this result appeared",
                "Cross-source presence",
                "it is not confidence",
                "unsupported for this result",
                "structurally eligible",
            ][..],
        ),
        (
            "inherited-date",
            &[
                "name=\"date_from\" value=\"2024-02-29\"",
                "date_from=2024-02-29",
                "published from (2024-02-29): enforced",
            ][..],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let actual = wire
            .iter()
            .find(|row| row["group"] == "inherited" && row["binding"]["id"] == id)
            .ok_or("T03 inherited assertion receipt missing")?;
        let source = nodes[index]["assertions"]
            .as_array()
            .ok_or("T03 source assertions missing")?;
        need(
            source.len() == literals.len() + 1 && actual["observation"]["status"] == 200,
            "inherited status assertion differs",
        )?;
        assertions.push(json!({"source_node":nodes[index]["source_node"],"source":source[0],"receipt":actual["binding"],"comparison":"HTTP status 200"}));
        for (original, literal) in source.iter().skip(1).zip(literals) {
            need(
                actual["observation"]["body"]
                    .as_str()
                    .is_some_and(|body| body.contains(*literal)),
                "inherited literal assertion differs",
            )?;
            assertions.push(json!({"source_node":nodes[index]["source_node"],"source":original,"receipt":actual["binding"],"comparison":{"body_contains":literal}}));
        }
    }
    need(
        assertions.len() == 16,
        "source assertion evidence is incomplete",
    )?;
    Ok(Value::Array(assertions))
}

fn source_availability_evidence(
    source: &[u8],
    wire: &[Value],
    formatter: &Value,
    formatter_sha256: &str,
    test_stdout: &str,
) -> Result<Value> {
    const FIXTURE_SUBSTITUTION: &str = "The frozen Python formatter fixture supplies one climate result, blocked Google, rate-limited Reddit, partial=true, explicit empty_engines=[[duckduckgo, no results]], and one responsive source. The candidate records an equivalent direct PublicPortal formatter input and HTML receipt. Its separate source-availability HTTP/browser scenario exercises the real service's canonical successful-scrape reason; it does not infer empty diagnostics from partial ok/zero outcomes.";
    const CANDIDATE_SCOPE: &str = "Candidate direct formatter-input mapping and separate source-availability HTTP comparison only. Historical candidate_source_availability_2026_11_13 remains unchanged. Original source identities, hashes, predicates and historical receipts are preserved; exact-head hosted validation and human T03 acceptance remain outstanding.";
    const FORMATTER_TEST: &str =
        "malicious_optional_empty_partial_and_unavailable_states_are_truthful";
    const FORMATTER_TEST_OUTPUT_PREFIX: &str =
        "test malicious_optional_empty_partial_and_unavailable_states_are_truthful ... ";
    const FORMATTER_COMPLETION_MARKER: &str = "T03_FORMATTER_RECEIPT";
    const RECEIPT_FILENAME: &str = "formatter-source-availability.json";

    let manifest: Value = serde_json::from_slice(source)
        .map_err(|error| format!("T03 source-assertion manifest JSON: {error}"))?;
    validate_source_assertion_inventory(&manifest)?;
    let candidate = &manifest["evidence_packet"]["candidate_source_availability_repair_2026_11_13"];
    need(
        candidate["http_binding_id"] == "source-availability"
            && candidate["browser_scenario"] == "source-availability"
            && candidate["fixture_substitution"] == FIXTURE_SUBSTITUTION
            && candidate["scope"] == CANDIDATE_SCOPE
            && candidate["source_assertions"]
                == json!(["F:L599", "F:L600", "F:L601", "F:L602", "F:L603"])
            && candidate["direct_formatter_input_mapping"]
                == json!({
                    "schema":"T03_DIRECT_FORMATTER_INPUT_RECEIPT_V1",
                    "filename":RECEIPT_FILENAME,
                    "renderer":"PublicPortal::search",
                    "test_name":FORMATTER_TEST,
                    "test_output_prefix":FORMATTER_TEST_OUTPUT_PREFIX,
                    "completion_marker":FORMATTER_COMPLETION_MARKER,
                    "receipt_field":"output.html",
                    "source_assertions":["F:L599", "F:L600", "F:L601", "F:L602", "F:L603"],
                    "input_contract":{
                        "query":"climate",
                        "result_url":"https://example.com",
                        "result_title":"A result",
                        "unresponsive_engines":[["google", "blocked"], ["reddit", "rate limited"]],
                        "partial":true,
                        "empty_engines":[["duckduckgo", "no results"]],
                        "responsive_engine_count":1
                    }
                }),
        "source-availability candidate mapping differs",
    )?;
    need(
        HTTP_TESTS.contains(&FORMATTER_TEST)
            && test_stdout
                .lines()
                .filter(|line| line.starts_with(FORMATTER_TEST_OUTPUT_PREFIX))
                .count()
                == 1,
        "direct formatter source-availability test did not execute exactly once",
    )?;
    need(
        formatter_sha256.len() == 64
            && formatter_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()),
        "direct formatter receipt digest is invalid",
    )?;
    exact_keys(
        formatter,
        &[
            "schema",
            "renderer",
            "source_assertion_ids",
            "input",
            "output",
        ],
        "direct formatter receipt",
    )?;
    exact_keys(
        &formatter["input"],
        &["response", "meta", "request", "responsive_engine_count"],
        "direct formatter input",
    )?;
    exact_keys(
        &formatter["input"]["response"],
        &[
            "query",
            "results",
            "selected_engines",
            "engine_outcomes",
            "partial",
            "empty_engines",
        ],
        "direct formatter response",
    )?;
    exact_keys(&formatter["output"], &["html"], "direct formatter output")?;
    need(
        formatter["schema"] == "T03_DIRECT_FORMATTER_INPUT_RECEIPT_V1"
            && formatter["renderer"] == "PublicPortal::search"
            && formatter["source_assertion_ids"]
                == json!(["F:L599", "F:L600", "F:L601", "F:L602", "F:L603"])
            && formatter["input"]["response"]["query"] == "climate"
            && formatter["input"]["response"]["results"]
                == json!([{"url":"https://example.com", "title":"A result", "engine":"example"}])
            && formatter["input"]["response"]["selected_engines"]
                == json!(["google", "reddit", "duckduckgo", "example"])
            && formatter["input"]["response"]["engine_outcomes"]
                == json!([
                    {"engine":"google", "status":"blocked", "result_count":0},
                    {"engine":"reddit", "status":"rate_limited", "result_count":0},
                    {"engine":"example", "status":"ok", "result_count":1}
                ])
            && formatter["input"]["response"]["partial"] == true
            && formatter["input"]["response"]["empty_engines"]
                == json!([["duckduckgo", "no results"]])
            && formatter["input"]["meta"].is_null()
            && formatter["input"]["request"]["query"] == "climate"
            && formatter["input"]["responsive_engine_count"] == 1,
        "direct formatter input differs from the frozen Python fixture contract",
    )?;
    let formatter_html = formatter["output"]["html"]
        .as_str()
        .ok_or("T03 direct formatter HTML missing")?;

    let matching_receipts: Vec<_> = wire
        .iter()
        .filter(|entry| {
            entry["group"] == "source-availability"
                && entry["binding"]["id"] == "source-availability"
        })
        .collect();
    need(
        matching_receipts.len() == 1,
        "source-availability HTTP receipt missing or duplicated",
    )?;
    let receipt = matching_receipts[0];
    let http_body = receipt["observation"]["body"]
        .as_str()
        .ok_or("T03 source-availability HTTP response body missing")?;
    need(
        http_body.contains("Duckduckgo (successful scrape returned no results)")
            && !http_body.contains("Duckduckgo (no results)"),
        "source-availability HTTP body lost its canonical scrape diagnostic",
    )?;

    let rows = manifest["rows"]
        .as_array()
        .ok_or("T03 source-assertion rows missing")?;
    let expected = [
        (
            "F:L599",
            599,
            "assert \"Google (blocked)\" in output",
            "5d805a6bad8dae1cbe6d0dfec71323075e4da4b57e492ea3ddff50420a3a99db",
            "\"Google (blocked)\" in output",
            "contains",
            "Google (blocked)",
            "Google (blocked)",
        ),
        (
            "F:L600",
            600,
            "assert \"Reddit (rate limited)\" in output",
            "bbd24f74d65d7cdad763611d6f1a1f660c72dff0dcb7571fdd26548a23975bb8",
            "\"Reddit (rate limited)\" in output",
            "contains",
            "Reddit (rate limited)",
            "Reddit (rate limited)",
        ),
        (
            "F:L601",
            601,
            "assert \"Duckduckgo (no results)\" in output",
            "3ab09e5a46ceb890fcd5b890457b2f7c8fba0254c2383b86ada57c0ac8b39f89",
            "\"Duckduckgo (no results)\" in output",
            "contains",
            "Duckduckgo (no results)",
            "Duckduckgo (successful scrape returned no results)",
        ),
        (
            "F:L602",
            602,
            "assert \"Source status\" in output",
            "b5b013fef9c3409bee416ef32e146523911e3c358e779b6ebd88a92284c97117",
            "\"Source status\" in output",
            "contains",
            "Source status",
            "Source status",
        ),
        (
            "F:L603",
            603,
            "assert output.count(\"Google\") >= 2",
            "8fd4f04ec06cc83fc9e88c01c6507e222910ae5a4c78b5152794d4a7733b20e0",
            "output.count(\"Google\") >= 2",
            "minimum",
            "Google",
            "Google",
        ),
    ];
    let mut evidence = Vec::with_capacity(expected.len());
    for (id, line, assertion, assertion_sha256, predicate, kind, frozen_value, http_value) in
        expected
    {
        let matching_rows: Vec<_> = rows.iter().filter(|row| row["id"] == id).collect();
        need(
            matching_rows.len() == 1,
            &format!("source assertion {id} missing or duplicated"),
        )?;
        let row = matching_rows[0];
        need(
            row["scope"] == "formatter_html"
                && row["source"]["path"] == "tests/test_formatter.py"
                && row["source"]["baseline_commit"] == "20109f9083babd014971951e8c02565ae51c2326"
                && row["source"]["git_blob"] == "012c9365c62fa4523c3cac67081024995975bdc3"
                && row["source"]["file_sha256"]
                    == "28de731a81090067f90eabf2d37c28e92c026da38e0d95007d116f9fe60929b6"
                && row["source"]["function"]
                    == "TestPortalHtml.test_result_page_names_unavailable_sources_in_notice_and_rail"
                && row["source"]["function_line"] == 587
                && row["source"]["line"] == line
                && row["source"]["end_line"] == line
                && row["source"]["assertion"] == assertion
                && row["source"]["assertion_sha256"] == assertion_sha256
                && row["source"]["predicate"] == predicate
                && row["expectation"]["kind"] == kind
                && row["expectation"]["subject"]
                    == if kind == "minimum" {
                        "output.count('Google')"
                    } else {
                        "output"
                    }
                && row["expectation"]["value"]
                    == if kind == "minimum" {
                        json!(2)
                    } else {
                        json!(frozen_value)
                    }
                && row["expected_predicate_result"] == true
                && row["ownership"]["owner_plan_id"] == "T03"
                && row["ownership"]["issue"] == 898
                && row["classification"] == "existing_counterpart_candidate"
                && row["original_assertion_accepted"] == false
                && row["unresolved_gap"]["kind"] == "candidate_gate_and_human_acceptance_pending",
            &format!("source assertion {id} identity or acceptance boundary differs"),
        )?;
        let comparisons = row["native_evidence"]
            .as_array()
            .ok_or_else(|| format!("source assertion {id} mapping missing"))?
            .iter()
            .filter(|entry| entry["kind"] == "candidate_t03_direct_formatter_input_mapping")
            .collect::<Vec<_>>();
        need(
            comparisons.len() == 1
                && comparisons[0]["path"] == "crates/ssx-http/tests/t03.rs"
                && comparisons[0]["test_name"] == FORMATTER_TEST
                && comparisons[0]["receipt_filename"] == RECEIPT_FILENAME
                && comparisons[0]["receipt_field"] == "output.html"
                && comparisons[0]["predicate_in_current_gate"] == true
                && comparisons[0]["test_output_prefix"] == FORMATTER_TEST_OUTPUT_PREFIX
                && comparisons[0]["completion_marker"] == FORMATTER_COMPLETION_MARKER,
            &format!("source assertion {id} direct formatter mapping differs"),
        )?;
        let source_predicate_observed = match kind {
            "contains" => formatter_html.contains(frozen_value),
            "minimum" => formatter_html.matches(frozen_value).count() >= 2,
            _ => false,
        };
        let http_comparison_observed = match kind {
            "contains" => http_body.contains(http_value),
            "minimum" => http_body.matches(http_value).count() >= 2,
            _ => false,
        };
        need(
            source_predicate_observed && http_comparison_observed,
            &format!("source assertion {id} formatter or HTTP comparison failed"),
        )?;
        evidence.push(json!({
            "source_assertion_id": id,
            "source_assertion_sha256": assertion_sha256,
            "scenario": "source-availability",
            "formatter_receipt": {
                "filename": RECEIPT_FILENAME,
                "sha256": formatter_sha256,
                "field": "output.html"
            },
            "source_predicate": {
                "kind": kind,
                "frozen_value": frozen_value,
                "observed": source_predicate_observed
            },
            "candidate_http_comparison": {
                "value": http_value,
                "receipt_sha256": receipt["binding"]["sha256"],
                "observed": http_comparison_observed
            },
            "original_assertion_accepted": row["original_assertion_accepted"],
            "status": "candidate_predicate_observed_pending_acceptance"
        }));
    }
    Ok(Value::Array(evidence))
}
fn exact_keys(value: &Value, expected: &[&str], label: &str) -> Result<()> {
    let actual = value
        .as_object()
        .ok_or_else(|| format!("T03 {label} must be an object"))?;
    need(
        actual.keys().map(String::as_str).collect::<BTreeSet<_>>()
            == expected.iter().copied().collect(),
        &format!("{label} fields differ"),
    )
}

fn bounds_within_tolerance(left: &Value, right: &Value) -> bool {
    ["x", "y", "width", "height"].into_iter().all(|key| {
        let (Some(left), Some(right)) = (
            left.get(key).and_then(Value::as_f64),
            right.get(key).and_then(Value::as_f64),
        ) else {
            return false;
        };
        left.is_finite() && right.is_finite() && (left - right).abs() <= 0.5
    })
}

fn validate_t03_dom_snapshot(snapshot: &Value) -> Result<()> {
    exact_keys(
        snapshot,
        &[
            "connected",
            "visible",
            "enabled",
            "center_hit_target",
            "bounds",
        ],
        "pre-input DOM snapshot",
    )?;
    need(
        snapshot["connected"] == true
            && snapshot["visible"] == true
            && snapshot["enabled"] == true
            && snapshot["center_hit_target"] == true,
        "pre-input DOM snapshot is not connected, visible, enabled and hit-testable",
    )?;
    let bounds = &snapshot["bounds"];
    exact_keys(bounds, &["x", "y", "width", "height"], "pre-input bounds")?;
    need(
        bounds["x"].as_f64().is_some_and(|value| value.is_finite())
            && bounds["y"].as_f64().is_some_and(|value| value.is_finite())
            && bounds["width"]
                .as_f64()
                .is_some_and(|value| value.is_finite() && value > 0.0)
            && bounds["height"]
                .as_f64()
                .is_some_and(|value| value.is_finite() && value > 0.0),
        "pre-input bounds are missing or invalid",
    )
}

fn validate_engine_call(line: &str, group: &str, error: &str) -> Result<ssx_json::Value> {
    // Engine-call query parameters are raw request evidence. The T03 page-limit
    // case intentionally includes a 4,300-digit page token, so parse through the
    // lossless JSON profile instead of serde_json's bounded integer representation.
    let call: ssx_json::Value = ssx_json::from_str(line).map_err(|e| e.to_string())?;
    let engine = call["engine"].as_str();
    let allowed = if group == "source-availability" {
        matches!(
            engine,
            Some("google" | "reddit" | "duckduckgo" | "wikipedia")
        ) || (engine == Some("pubmed")
            && call["query"] == "jev-specialist-routing"
            && call.get("engines") == Some(&ssx_json::Value::Null))
    } else {
        matches!(engine, Some("alpha" | "beta" | "openalex"))
    };
    need(allowed, error)?;
    Ok(call)
}

fn validate_browser_engine_calls(calls: &str, scenario: &str) -> Result<()> {
    let mut pubmed = 0;
    let mut scoped_wikipedia = 0;
    for line in calls.lines() {
        let call = validate_engine_call(
            line,
            scenario,
            "browser fixture reached an unexpected engine",
        )?;
        pubmed += usize::from(call["engine"] == "pubmed");
        scoped_wikipedia += usize::from(
            call["engine"] == "wikipedia"
                && call["query"] == "jev-specialist-routing"
                && call["engines"] == ssx_json::json!(["wikipedia"]),
        );
    }
    if scenario == "source-availability" {
        need(
            pubmed == 1,
            "browser fixture must dispatch to PubMed exactly once",
        )?;
        need(
            scoped_wikipedia == 1,
            "browser fixture must dispatch the scoped Wikipedia request exactly once",
        )?;
    }
    Ok(())
}

fn journey_ids(scenario: &str) -> Result<&'static [&'static str]> {
    match scenario {
        "contract" => Ok(&[
            "results-normal",
            "optional-metadata",
            "empty-date-controls",
            "date-controls-roundtrip",
            "empty-suggestions",
            "partial-results",
            "all-source-failure",
            "filter-rejections",
            "malicious-content",
            "page-two-history",
            "dark-darker-storage",
            "progressive-explanations",
            "keyboard-only",
            "viewport-desktop",
            "compact-landing",
            "viewport-narrow",
            "viewport-320css",
            "reduced-motion",
            "browser-machine-parity",
            "contrast",
        ]),
        "cached-error" => Ok(&["cached-error"]),
        "rate-limited" => Ok(&["rate-limited"]),
        "html-disabled" => Ok(&["disabled-format"]),
        "unavailable" => Ok(&["unavailable-source"]),
        "source-availability" => Ok(&["source-availability"]),
        _ => Err("T03 unknown browser scenario".into()),
    }
}
const HANDOFF_SAMPLE_IDS: [&str; 7] = [
    "results-normal.search",
    "empty-date-controls.apply-filters",
    "page-two-history.initial-search",
    "page-two-history.next-page",
    "page-two-history.previous-page",
    "page-two-history.refine-search",
    "keyboard-only.keyboard-search",
];

fn validate_handoff_evidence(scenario: &str, evidence: &Value) -> Result<Option<f64>> {
    exact_keys(
        evidence,
        &["definition", "samples"],
        "navigation handoff evidence",
    )?;
    need(
        evidence["definition"] == "navigation-dom-content-loaded-minus-response-end-v1",
        "navigation handoff measurement definition",
    )?;
    let samples = evidence["samples"]
        .as_array()
        .ok_or("navigation handoff samples missing")?;
    let expected: &[&str] = if scenario == "contract" {
        &HANDOFF_SAMPLE_IDS
    } else {
        &[]
    };
    need(
        samples.len() == expected.len(),
        "navigation handoff sample count differs",
    )?;
    let mut durations = Vec::with_capacity(samples.len());
    for (index, (sample, expected_id)) in samples.iter().zip(expected).enumerate() {
        exact_keys(
            sample,
            &[
                "id",
                "order",
                "response_end_ms",
                "dom_content_loaded_event_end_ms",
                "duration_ms",
            ],
            "navigation handoff sample",
        )?;
        let response_end = sample["response_end_ms"]
            .as_f64()
            .ok_or("navigation responseEnd missing")?;
        let dom_content_loaded = sample["dom_content_loaded_event_end_ms"]
            .as_f64()
            .ok_or("navigation DOMContentLoaded missing")?;
        let duration = sample["duration_ms"]
            .as_f64()
            .ok_or("navigation handoff duration missing")?;
        let recomputed_duration = dom_content_loaded - response_end;
        let duration_tolerance = 4.0
            * f64::EPSILON
            * dom_content_loaded
                .abs()
                .max(response_end.abs())
                .max(duration.abs())
                .max(1.0);
        need(
            sample["id"] == *expected_id
                && sample["order"].as_u64() == Some(index as u64 + 1)
                && response_end.is_finite()
                && response_end >= 0.0
                && dom_content_loaded.is_finite()
                && dom_content_loaded >= response_end
                && duration.is_finite()
                && duration >= 0.0
                && (duration - recomputed_duration).abs() <= duration_tolerance,
            "navigation handoff identity, order, or timing fields differ",
        )?;
        durations.push(duration);
    }
    if durations.is_empty() {
        return Ok(None);
    }
    durations.sort_by(f64::total_cmp);
    let rank = (0.95 * durations.len() as f64).ceil() as usize;
    Ok(Some(durations[rank.saturating_sub(1)]))
}

fn validate_budgets(scenario: &str, engine: &str, budgets: &Value) -> Result<()> {
    let handoff_p95 = validate_handoff_evidence(scenario, &budgets["handoff_evidence"])?;
    if scenario != "contract" || engine != "chromium" {
        // Only the Chromium contract run carries the CDP-throttled performance
        // profile. Other engines run the same journeys without claiming it.
        return exact_keys(
            budgets,
            &["handoff_evidence"],
            "non-profiled browser budgets",
        );
    }
    exact_keys(
        budgets,
        &[
            "profile",
            "html_uncompressed_bytes",
            "html_gzip_bytes",
            "css_js_uncompressed_bytes",
            "fcp_ms",
            "cls",
            "cls_samples",
            "interaction_p95_ms",
            "interaction_evidence",
            "handoff_p95_ms",
            "handoff_evidence",
        ],
        "budget",
    )?;
    let profile = budgets["profile"]
        .as_str()
        .ok_or("T03 browser budget profile missing")?;
    need(
        profile.contains("synthetic") && profile.to_ascii_lowercase().contains("fast 3g"),
        "budget profile must name synthetic fixture and Fast 3G",
    )?;
    for (name, limit) in [
        ("html_uncompressed_bytes", 51200.0),
        ("html_gzip_bytes", 15360.0),
        ("css_js_uncompressed_bytes", 30720.0),
        ("fcp_ms", 1500.0),
        ("cls", 0.1),
        ("interaction_p95_ms", 100.0),
        ("handoff_p95_ms", 150.0),
    ] {
        let metric = &budgets[name];
        exact_keys(metric, &["observed", "limit", "pass"], "budget metric")?;
        let observed = metric["observed"]
            .as_f64()
            .ok_or("T03 measured budget value missing")?;
        need(
            observed.is_finite()
                && (0.0..=limit).contains(&observed)
                && metric["limit"].as_f64() == Some(limit)
                && metric["pass"] == true,
            &format!(
                "browser budget failed or changed: {name} observed={observed} limit={limit} declared_limit={}",
                metric["limit"]
            ),
        )?;
    }
    need(
        handoff_p95.is_some() && budgets["handoff_p95_ms"]["observed"].as_f64() == handoff_p95,
        "handoff p95 must be recomputed from all seven raw navigation samples",
    )?;
    let evidence = &budgets["interaction_evidence"];
    exact_keys(
        evidence,
        &["definition", "samples", "controls"],
        "interaction evidence",
    )?;
    need(
        evidence["definition"] == "trusted-event-timestamp-to-state-and-next-frame-v1",
        "interaction measurement definition",
    )?;
    let samples = evidence["samples"]
        .as_array()
        .ok_or("interaction samples missing")?;
    need(samples.len() == 4, "all four interaction samples required")?;
    let mut maximum = 0.0_f64;
    for (sample, (id, event)) in samples.iter().zip([
        ("theme", "click"),
        ("theme-storage-blocked", "click"),
        ("disclosure", "keydown"),
        ("focus", "keydown"),
    ]) {
        exact_keys(
            sample,
            &[
                "id",
                "event",
                "trusted",
                "state_observed",
                "duration_ms",
                "driver_ms",
            ],
            "interaction sample",
        )?;
        let duration = sample["duration_ms"]
            .as_f64()
            .ok_or("interaction duration missing")?;
        let driver = sample["driver_ms"]
            .as_f64()
            .ok_or("interaction driver duration missing")?;
        need(
            sample["id"] == id
                && sample["event"] == event
                && sample["trusted"] == true
                && sample["state_observed"] == true
                && duration.is_finite()
                && duration >= 0.0
                && driver.is_finite()
                && driver >= 0.0,
            "trusted interaction identity/state/timing",
        )?;
        maximum = maximum.max(duration);
    }
    need(
        budgets["interaction_p95_ms"]["observed"].as_f64() == Some(maximum),
        "interaction p95 must derive from all four samples",
    )?;
    let controls = &evidence["controls"];
    exact_keys(
        controls,
        &[
            "fast_ms",
            "slow_ms",
            "transient_bounds_rejected",
            "transient_bounds_evidence",
            "transient_bounds_restore_error",
            "absent_input_rejected",
            "absent_state_rejected",
            "untrusted_input_rejected",
            "pre_input",
            "cleanup_error",
        ],
        "interaction controls",
    )?;
    need(
        controls["fast_ms"]
            .as_f64()
            .is_some_and(|value| value.is_finite() && (0.0..=100.0).contains(&value))
            && controls["slow_ms"]
                .as_f64()
                .is_some_and(|value| value.is_finite() && value > 100.0)
            && controls["transient_bounds_rejected"] == true
            && controls["absent_input_rejected"] == true
            && controls["absent_state_rejected"] == true
            && controls["untrusted_input_rejected"] == true,
        "interaction measurement controls must reject transient motion and detect slow/missing/untrusted input",
    )?;
    need(
        controls["transient_bounds_restore_error"].is_null(),
        "transient bounds restoration failed",
    )?;
    let transient = &controls["transient_bounds_evidence"];
    exact_keys(
        transient,
        &[
            "ready",
            "frames_observed",
            "visibility",
            "initial",
            "frame_snapshots",
            "final",
            "rect_stable",
            "browser_ready_ms",
            "bring_to_front_ms",
            "bring_to_front_error",
            "trial_click_ms",
            "trial_click_passed",
            "trial_click_error",
            "elapsed_ms",
            "acceptance_budget_ms",
            "timeout_ms",
            "error",
        ],
        "transient bounds evidence",
    )?;
    need(
        transient["ready"] == false
            && transient["frames_observed"].as_u64() == Some(2)
            && transient["visibility"] == "visible"
            && transient["rect_stable"] == false
            && transient["bring_to_front_error"].is_null()
            && transient["trial_click_passed"] == true
            && transient["trial_click_error"].is_null()
            && transient["error"].is_null()
            && transient["timeout_ms"].as_u64() == Some(5000),
        "transient bounds control must record a bounded rejection after successful readiness setup",
    )?;
    for metric in [
        "browser_ready_ms",
        "bring_to_front_ms",
        "trial_click_ms",
        "elapsed_ms",
    ] {
        need(
            transient[metric]
                .as_f64()
                .is_some_and(|value| value.is_finite() && value >= 0.0),
            &format!("transient bounds timing missing or invalid: {metric}"),
        )?;
    }
    validate_readiness_elapsed(transient, true, "transient bounds readiness")?;
    need(
        transient["browser_ready_ms"]
            .as_f64()
            .is_some_and(|value| value <= 5000.0)
            && transient["bring_to_front_ms"]
                .as_f64()
                .is_some_and(|value| value <= 5000.0)
            && transient["trial_click_ms"]
                .as_f64()
                .is_some_and(|value| value <= 5000.0),
        "transient bounds readiness phases exceeded their bounded timeouts",
    )?;
    let transient_frames = transient["frame_snapshots"]
        .as_array()
        .ok_or("transient frame snapshots missing")?;
    need(
        transient_frames.len() == 2,
        "transient bounds evidence must contain two frame snapshots",
    )?;
    let transient_initial = &transient["initial"];
    validate_t03_dom_snapshot(transient_initial)?;
    let transient_initial_bounds = &transient_initial["bounds"];
    for snapshot in transient_frames
        .iter()
        .chain(std::iter::once(&transient["final"]))
    {
        validate_t03_dom_snapshot(snapshot)?;
    }
    let first_frame_stable =
        bounds_within_tolerance(transient_initial_bounds, &transient_frames[0]["bounds"]);
    let returned_frame_stable =
        bounds_within_tolerance(transient_initial_bounds, &transient_frames[1]["bounds"]);
    let final_stable =
        bounds_within_tolerance(transient_initial_bounds, &transient["final"]["bounds"]);
    need(
        !first_frame_stable && returned_frame_stable && final_stable,
        "transient bounds evidence must show one moved frame followed by return to initial bounds",
    )?;
    need(
        controls["cleanup_error"].is_null(),
        "interaction control browser cleanup failed",
    )?;
    let pre_input = controls["pre_input"]
        .as_array()
        .ok_or("pre-input readiness evidence missing")?;
    need(
        pre_input.len() == 2,
        "fast and slow trusted-click readiness records required",
    )?;
    for (phase, control_name) in pre_input
        .iter()
        .zip(["fast trusted click", "slow trusted click"])
    {
        exact_keys(
            phase,
            &[
                "control",
                "setup_ms",
                "readiness",
                "action_started",
                "action_completed",
                "action_driver_ms",
                "error",
            ],
            "pre-input timing control",
        )?;
        need(
            phase["control"] == control_name
                && phase["action_started"] == true
                && phase["action_completed"] == true
                && phase["error"].is_null()
                && phase["setup_ms"]
                    .as_f64()
                    .is_some_and(|value| value.is_finite() && value >= 0.0)
                && phase["action_driver_ms"]
                    .as_f64()
                    .is_some_and(|value| value.is_finite() && value >= 0.0),
            "pre-input timing control action evidence",
        )?;
        let readiness = &phase["readiness"];
        exact_keys(
            readiness,
            &[
                "ready",
                "frames_observed",
                "visibility",
                "initial",
                "frame_snapshots",
                "final",
                "rect_stable",
                "browser_ready_ms",
                "bring_to_front_ms",
                "bring_to_front_error",
                "trial_click_ms",
                "trial_click_passed",
                "trial_click_error",
                "elapsed_ms",
                "acceptance_budget_ms",
                "timeout_ms",
                "error",
            ],
            "pre-input readiness",
        )?;
        need(
            readiness["ready"] == true
                && readiness["frames_observed"].as_u64() == Some(2)
                && readiness["visibility"] == "visible"
                && readiness["trial_click_passed"] == true
                && readiness["bring_to_front_error"].is_null()
                && readiness["trial_click_error"].is_null()
                && readiness["error"].is_null()
                && readiness["timeout_ms"].as_u64() == Some(5000),
            "trusted-click readiness must prove visible stable hit-tested target after two frames",
        )?;
        for metric in [
            "browser_ready_ms",
            "bring_to_front_ms",
            "trial_click_ms",
            "elapsed_ms",
        ] {
            need(
                readiness[metric]
                    .as_f64()
                    .is_some_and(|value| value.is_finite() && value >= 0.0),
                &format!("pre-input readiness timing missing or invalid: {metric}"),
            )?;
        }
        validate_readiness_elapsed(readiness, false, "pre-input readiness")?;
        need(
            readiness["browser_ready_ms"]
                .as_f64()
                .is_some_and(|value| value <= 5000.0)
                && readiness["bring_to_front_ms"]
                    .as_f64()
                    .is_some_and(|value| value <= 5000.0)
                && readiness["trial_click_ms"]
                    .as_f64()
                    .is_some_and(|value| value <= 5000.0),
            "pre-input readiness phases exceeded their bounded timeouts",
        )?;
        let frame_snapshots = readiness["frame_snapshots"]
            .as_array()
            .ok_or("pre-input frame snapshots missing")?;
        need(
            frame_snapshots.len() == 2,
            "exactly two pre-input animation-frame snapshots are required",
        )?;
        let initial = &readiness["initial"];
        validate_t03_dom_snapshot(initial)?;
        let initial_bounds = &initial["bounds"];
        for snapshot in frame_snapshots
            .iter()
            .chain(std::iter::once(&readiness["final"]))
        {
            validate_t03_dom_snapshot(snapshot)?;
            need(
                bounds_within_tolerance(initial_bounds, &snapshot["bounds"]),
                "pre-input bounds changed across sampled animation frames",
            )?;
        }
        let bounds_stable = frame_snapshots
            .iter()
            .chain(std::iter::once(&readiness["final"]))
            .all(|snapshot| bounds_within_tolerance(initial_bounds, &snapshot["bounds"]));
        need(
            readiness["rect_stable"] == true && bounds_stable,
            "pre-input stability claim conflicts with recorded bounds",
        )?;
    }
    exact_keys(
        &budgets["cls_samples"],
        &["landing", "results", "result_settle_ms"],
        "CLS samples",
    )?;
    for sample in ["landing", "results"] {
        let value = budgets["cls_samples"][sample]
            .as_f64()
            .ok_or("CLS sample missing")?;
        need(
            value.is_finite() && (0.0..=0.1).contains(&value),
            &format!("{sample} CLS exceeds the 0.1 portal budget: observed={value}"),
        )?;
    }
    need(
        budgets["cls_samples"]["result_settle_ms"].as_u64() == Some(250),
        "results CLS must be measured after the documented settle interval",
    )?;
    Ok(())
}

fn validate_synthetic_media_response(response: &Value) -> Result<()> {
    exact_keys(
        response,
        &["url", "status", "content_type", "purpose"],
        "synthetic fixture response",
    )?;
    need(
        response["url"] == "https://cdn.example.com/thumb.jpg"
            && response["status"] == 200
            && response["content_type"] == "image/svg+xml"
            && response["purpose"] == "offline T03 media thumbnail",
        "synthetic media response identity differs",
    )
}

fn validate_browser(
    base: &Path,
    stdout: &str,
    scenario: &str,
    engine: &str,
    base_url: &str,
    client_sha: &str,
) -> Result<Value> {
    let lines: Vec<_> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    need(
        lines.len() == 1 && lines[0].starts_with("T03_BROWSER_COMPLETION "),
        "browser stdout completion inventory differs",
    )?;
    let completion: Value = serde_json::from_str(
        lines[0]
            .strip_prefix("T03_BROWSER_COMPLETION ")
            .ok_or("T03 browser completion missing")?,
    )
    .map_err(|e| e.to_string())?;
    exact_keys(
        &completion,
        &["scenario", "receipt", "sha256"],
        "browser completion",
    )?;
    need(
        completion["scenario"] == scenario,
        "browser completion scenario differs",
    )?;
    let (receipt_path, receipt) = read_completion(base, &completion, "receipt", "sha256")?;
    exact_keys(
        &receipt,
        &[
            "schema",
            "scenario",
            "base_url",
            "client_sha256",
            "browser",
            "completed",
            "skipped",
            "failures",
            "unexpected_requests",
            "synthetic_fixture_responses",
            "console_errors",
            "http_error_responses",
            "http_error_console_statuses",
            "engine_console_parity",
            "search_summary_visible",
            "page_errors",
            "browser_closed",
            "artifacts",
            "budgets",
        ],
        "browser receipt",
    )?;
    need(
        receipt["schema"] == "T03_BROWSER_V2"
            && receipt["scenario"] == scenario
            && receipt["base_url"] == base_url
            && receipt["client_sha256"] == client_sha,
        "stale browser source or fixture input",
    )?;
    exact_keys(
        &receipt["browser"],
        &["name", "version", "playwright_version"],
        "browser identity",
    )?;
    for field in ["name", "version", "playwright_version"] {
        need(
            receipt["browser"][field]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
            "browser runtime identity missing",
        )?;
    }
    need(
        receipt["browser"]["name"] == engine,
        "browser receipt does not name the requested engine",
    )?;
    let expected_console_parity = if reports_console_status(engine) {
        "chromium"
    } else {
        "not-captured"
    };
    need(
        receipt["engine_console_parity"] == expected_console_parity,
        "browser console parity claim differs from the engine",
    )?;
    let lock: Value = serde_json::from_slice(SOURCES[10].1).map_err(|e| e.to_string())?;
    let playwright = lock["packages"]["node_modules/playwright-core"]["version"]
        .as_str()
        .ok_or("T03 locked Playwright version missing")?;
    need(
        receipt["browser"]["playwright_version"] == playwright,
        "browser dependency differs from lockfile",
    )?;
    for field in [
        "skipped",
        "failures",
        "unexpected_requests",
        "console_errors",
        "page_errors",
    ] {
        need(
            receipt[field].as_array().is_some_and(Vec::is_empty),
            &format!("browser {field} must be empty"),
        )?;
    }
    let expected_search_summary = if scenario == "contract" {
        Value::Bool(true)
    } else {
        Value::Null
    };
    need(
        receipt["search_summary_visible"] == expected_search_summary,
        "browser Search summary visibility differs from the scenario contract",
    )?;
    let fixture_responses = receipt["synthetic_fixture_responses"]
        .as_array()
        .ok_or("T03 synthetic fixture response evidence missing")?;
    if scenario == "contract" {
        need(
            fixture_responses.len() == 1,
            "contract browser must record its single offline media thumbnail response",
        )?;
        validate_synthetic_media_response(&fixture_responses[0])?;
    } else {
        need(
            fixture_responses.is_empty(),
            "non-contract browser scenario reported a synthetic media response",
        )?;
    }
    validate_http_error_evidence(&receipt, scenario, engine, base_url)?;
    need(
        receipt["browser_closed"] == true,
        "browser process cleanup not completed",
    )?;
    let completed = receipt["completed"]
        .as_array()
        .ok_or("T03 browser journey inventory missing")?;
    let completed_ids = completed
        .iter()
        .map(|id| {
            id.as_str()
                .ok_or_else(|| "T03 browser journey ID is not text".to_string())
        })
        .collect::<Result<Vec<_>>>()?;
    let expected: BTreeSet<_> = journey_ids(scenario)?.iter().copied().collect();
    need(
        completed_ids.len() == expected.len()
            && completed_ids.into_iter().collect::<BTreeSet<_>>() == expected,
        "browser journey inventory missing, duplicated or unexpected",
    )?;
    let artifacts = receipt["artifacts"]
        .as_array()
        .ok_or("T03 browser artifact inventory missing")?;
    need(!artifacts.is_empty(), "browser artifacts missing")?;
    let mut paths = BTreeSet::new();
    let mut screenshot = false;
    for artifact in artifacts {
        let artifact_kind = artifact["kind"]
            .as_str()
            .ok_or("T03 browser artifact kind missing")?;
        if artifact_kind == "date-roundtrip-machine-response" {
            exact_keys(
                artifact,
                &[
                    "path",
                    "sha256",
                    "bytes",
                    "kind",
                    "content_type",
                    "width",
                    "height",
                ],
                "browser machine response artifact",
            )?;
            need(
                artifact["content_type"].as_str().is_some_and(|value| {
                    !value.is_empty()
                        && value.len() <= 256
                        && !value.contains('\r')
                        && !value.contains('\n')
                }),
                "browser machine response content type missing",
            )?;
        } else {
            exact_keys(
                artifact,
                &["path", "sha256", "bytes", "kind", "width", "height"],
                "browser artifact",
            )?;
        }
        let (path, raw) = owned_file(
            base,
            artifact["path"]
                .as_str()
                .ok_or("T03 browser artifact path missing")?,
            if artifact_kind == "contrast-capture" {
                CONTRAST_PNG_LIMIT
            } else {
                32 * 1024 * 1024
            },
        )?;
        need(
            path != receipt_path && paths.insert(path),
            "browser artifact duplicate or self-reference",
        )?;
        need(
            artifact["sha256"] == hash(&raw)
                && artifact["bytes"].as_u64() == Some(raw.len() as u64),
            "browser artifact size or digest differs",
        )?;
        let kind = artifact["kind"]
            .as_str()
            .ok_or("T03 browser artifact kind missing")?;
        need(!kind.is_empty(), "browser artifact kind is empty")?;
        if kind == "contrast-capture" {
            need(
                scenario == "contract",
                "T03 contrast capture outside its contract",
            )?;
        }
        if kind == "screenshot" {
            screenshot = true;
            need(
                artifact["width"].as_u64().is_some_and(|n| n > 0)
                    && artifact["height"].as_u64().is_some_and(|n| n > 0),
                "screenshot dimensions missing",
            )?;
        }
    }
    need(screenshot, "browser screenshot evidence missing")?;
    validate_budgets(scenario, engine, &receipt["budgets"])?;
    Ok(json!({"completion":completion,"receipt":receipt}))
}

type DateRoundtripCallKey = (String, u64, Option<String>, Option<String>);

fn roundtrip_query_value(url: &url::Url, name: &str) -> Result<Option<String>> {
    let values: Vec<_> = url
        .query_pairs()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .collect();
    need(
        values.len() <= 1,
        &format!("T03 duplicate date-roundtrip URL field {name}"),
    )?;
    Ok(values.into_iter().next().filter(|value| !value.is_empty()))
}

fn roundtrip_request_key(raw: &str, base_url: &str) -> Result<DateRoundtripCallKey> {
    let url = url::Url::parse(raw).map_err(|e| e.to_string())?;
    let base = url::Url::parse(base_url).map_err(|e| e.to_string())?;
    need(
        url.origin() == base.origin()
            && url.path() == "/search"
            && url.username().is_empty()
            && url.password().is_none(),
        "T03 date-roundtrip navigation escaped its loopback search route",
    )?;
    let query = roundtrip_query_value(&url, "q")?.ok_or("T03 date-roundtrip query missing")?;
    need(
        query.starts_with("t03-roundtrip-")
            && roundtrip_query_value(&url, "engines")?.as_deref() == Some("openalex"),
        "T03 date-roundtrip request lost its unique query or explicit OpenAlex scope",
    )?;
    let page = roundtrip_query_value(&url, "pageno")?
        .unwrap_or_else(|| "1".into())
        .parse::<u64>()
        .map_err(|e| e.to_string())?;
    need(page > 0, "T03 date-roundtrip page must be positive")?;
    Ok((
        query,
        page,
        roundtrip_query_value(&url, "date_from")?,
        roundtrip_query_value(&url, "date_to")?,
    ))
}

fn roundtrip_string<'a>(value: &'a Value, key: &str, label: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("T03 date-roundtrip {label}.{key} must be text"))
}

fn roundtrip_form_value(rows: &Value, name: &str, expected: &str) -> Result<()> {
    let rows = rows
        .as_array()
        .ok_or("T03 date-roundtrip FormData must be an array")?;
    let mut actual = Vec::new();
    for row in rows {
        exact_keys(row, &["name", "value"], "date-roundtrip FormData entry")?;
        if row["name"].as_str() == Some(name) {
            actual.push(
                row["value"]
                    .as_str()
                    .ok_or("T03 date-roundtrip FormData value must be text")?,
            );
        }
    }
    need(
        actual.as_slice() == [expected],
        &format!("T03 date-roundtrip FormData field {name} differs"),
    )
}

fn roundtrip_controls(
    value: &Value,
    query: &str,
    date_from: Option<&str>,
    date_to: Option<&str>,
) -> Result<()> {
    exact_keys(
        value,
        &[
            "query",
            "date_from",
            "date_to",
            "date_from_type",
            "date_to_type",
            "date_from_valid",
            "date_to_valid",
        ],
        "date-roundtrip rendered controls",
    )?;
    need(
        roundtrip_string(value, "query", "controls")? == query
            && roundtrip_string(value, "date_from", "controls")? == date_from.unwrap_or("")
            && roundtrip_string(value, "date_to", "controls")? == date_to.unwrap_or("")
            && roundtrip_string(value, "date_from_type", "controls")? == "date"
            && roundtrip_string(value, "date_to_type", "controls")? == "date"
            && value["date_from_valid"] == true
            && value["date_to_valid"] == true,
        "T03 date-roundtrip visible date controls differ from the request",
    )
}

fn roundtrip_html_proof(
    value: &Value,
    date_from: Option<&str>,
    date_to: Option<&str>,
) -> Result<()> {
    exact_keys(
        value,
        &["date_from", "date_to"],
        "date-roundtrip HTML proof",
    )?;
    for (field, expected) in [("date_from", date_from), ("date_to", date_to)] {
        let row = &value[field];
        if let Some(expected) = expected {
            exact_keys(row, &["status", "text"], "date-roundtrip HTML filter row")?;
            let status = roundtrip_string(row, "status", "HTML proof")?;
            let text = roundtrip_string(row, "text", "HTML proof")?;
            need(
                status == "enforced" && text.contains(expected),
                "T03 date-roundtrip HTML proof does not show the requested enforced bound",
            )?;
        } else {
            need(
                row.is_null(),
                "T03 date-roundtrip HTML proof retained a row for an absent bound",
            )?;
        }
    }
    Ok(())
}

fn roundtrip_machine_document(
    observation: &Value,
    format: &str,
    evidence_dir: &Path,
    artifacts: &[Value],
) -> Result<Value> {
    let content_type = roundtrip_string(observation, "content_type", "machine link")?;
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let expected_media_type = match format {
        "json" => "application/json",
        "yaml" => "text/vnd.yaml+markdown",
        _ => return Err("T03 date-roundtrip machine format is invalid".into()),
    };
    need(
        media_type == expected_media_type,
        "T03 machine response content type differs from its format",
    )?;
    let path = roundtrip_string(observation, "body_path", "machine link")?;
    let matching: Vec<_> = artifacts
        .iter()
        .filter(|artifact| {
            artifact["kind"] == "date-roundtrip-machine-response"
                && artifact["path"].as_str() == Some(path)
        })
        .collect();
    need(
        matching.len() == 1,
        "T03 machine response is missing from the owned artifact inventory",
    )?;
    let (_, raw) = owned_file(evidence_dir, path, 8 * 1024 * 1024)?;
    let digest = hash(&raw);
    need(
        observation["body_sha256"] == digest
            && observation["body_bytes"].as_u64() == Some(raw.len() as u64)
            && matching[0]["sha256"] == digest
            && matching[0]["bytes"].as_u64() == Some(raw.len() as u64)
            && matching[0]["content_type"] == content_type,
        "T03 machine response bytes differ from retained evidence",
    )?;
    if format == "json" {
        return serde_json::from_slice(&raw).map_err(|error| error.to_string());
    }
    let text = std::str::from_utf8(&raw).map_err(|error| error.to_string())?;
    let (front_matter, summary) = text
        .split_once("\n---\n")
        .ok_or("T03 YAML response summary delimiter is missing")?;
    need(
        summary.starts_with("## Results Summary\n"),
        "T03 YAML response is missing the expected Markdown summary",
    )?;
    let options = serde_saphyr::options! {
        duplicate_keys: serde_saphyr::DuplicateKeyPolicy::Error,
        budget: serde_saphyr::budget! {
            max_events: 100_000,
            max_aliases: 0,
            max_anchors: 0,
            flow_nesting_limit: 64,
        },
    };
    serde_saphyr::from_str_with_options(front_matter, options)
        .map_err(|error| format!("T03 YAML front matter: {error}"))
}

fn validate_date_roundtrip_machine_proof(proof: &Value) -> Result<()> {
    need(
        proof["status"] == "enforced"
            && proof["requested"]["date_from"] == "2024-02-29"
            && proof["requested"]["date_to"] == "2024-02-29"
            && proof["applied"]["date_from"] == "2024-02-29"
            && proof["applied"]["date_to"] == "2024-02-29"
            && proof["enforced_by"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item == "upstream:openalex")),
        "T03 machine response did not decode to the required date proof",
    )
}

fn validate_date_roundtrip_evidence(
    value: &Value,
    base_url: &str,
    evidence_dir: &Path,
    artifacts: &[Value],
) -> Result<()> {
    exact_keys(
        value,
        &["schema", "seed", "navigation_requests", "observations"],
        "date-roundtrip artifact",
    )?;
    need(
        value["schema"] == "T03_DATE_ROUNDTRIP_V1",
        "T03 date-roundtrip artifact schema differs",
    )?;
    let seed = &value["seed"];
    exact_keys(seed, &["status", "url", "controls"], "date-roundtrip seed")?;
    need(
        seed["status"].as_u64() == Some(200),
        "T03 date-roundtrip seed did not return HTTP 200",
    )?;
    roundtrip_controls(&seed["controls"], "t03-roundtrip-browser", None, None)?;
    let seed_url = roundtrip_string(seed, "url", "seed")?;
    need(
        roundtrip_request_key(seed_url, base_url)?
            == ("t03-roundtrip-browser".into(), 1, None, None),
        "T03 date-roundtrip seed request differs",
    )?;

    let observations = value["observations"]
        .as_array()
        .ok_or("T03 date-roundtrip observations missing")?;
    let expected_ids = [
        "blank-submit",
        "lower-only",
        "upper-only",
        "equal-leap-day",
        "next-page-before-query-refinement",
        "query-refinement",
        "next-page",
        "scope-refinement",
        "scope-restoration",
        "next-page-after-scope",
        "previous-page",
        "json-link",
        "yaml-link",
        "clear-bounds",
        "cleared-machine-links",
    ];
    need(
        observations.len() == expected_ids.len(),
        "T03 date-roundtrip observation count differs",
    )?;
    let mut observation_requests = Vec::new();
    for (observation, expected_id) in observations.iter().zip(expected_ids) {
        need(
            observation["id"].as_str() == Some(expected_id),
            "T03 date-roundtrip observation order or identity differs",
        )?;
        match expected_id {
            "blank-submit" | "lower-only" | "upper-only" | "equal-leap-day"
            | "query-refinement" | "scope-refinement" | "scope-restoration" | "clear-bounds" => {
                exact_keys(
                    observation,
                    &[
                        "id",
                        "kind",
                        "source_page",
                        "form_data",
                        "submitted_url",
                        "final_url",
                        "status",
                        "controls",
                        "html_proof",
                    ],
                    "date-roundtrip form observation",
                )?;
                need(
                    observation["kind"] == "form" && observation["status"].as_u64() == Some(200),
                    "T03 date-roundtrip form submission did not succeed",
                )?;
                let (query, from, to) = match expected_id {
                    "blank-submit" => ("t03-roundtrip-browser", None, None),
                    "lower-only" => ("t03-roundtrip-browser", Some("2024-02-29"), None),
                    "upper-only" => ("t03-roundtrip-browser", None, Some("2024-02-29")),
                    "equal-leap-day" => (
                        "t03-roundtrip-browser",
                        Some("2024-02-29"),
                        Some("2024-02-29"),
                    ),
                    "query-refinement" => (
                        "t03-roundtrip-refined",
                        Some("2024-02-29"),
                        Some("2024-02-29"),
                    ),
                    "scope-refinement" => (
                        "t03-roundtrip-refined",
                        Some("2024-02-29"),
                        Some("2024-03-01"),
                    ),
                    "scope-restoration" => (
                        "t03-roundtrip-refined",
                        Some("2024-02-29"),
                        Some("2024-02-29"),
                    ),
                    _ => ("t03-roundtrip-refined", None, None),
                };
                let source_page = if matches!(expected_id, "query-refinement" | "scope-refinement")
                {
                    2
                } else {
                    1
                };
                need(
                    observation["source_page"].as_u64() == Some(source_page),
                    "T03 query/scope form was not submitted from its required source page",
                )?;
                roundtrip_form_value(&observation["form_data"], "q", query)?;
                roundtrip_form_value(&observation["form_data"], "engines", "openalex")?;
                roundtrip_form_value(&observation["form_data"], "date_from", from.unwrap_or(""))?;
                roundtrip_form_value(&observation["form_data"], "date_to", to.unwrap_or(""))?;
                roundtrip_controls(&observation["controls"], query, from, to)?;
                roundtrip_html_proof(&observation["html_proof"], from, to)?;
                let submitted_url = roundtrip_string(observation, "submitted_url", "form")?;
                need(
                    roundtrip_request_key(submitted_url, base_url)?
                        == (
                            query.into(),
                            1,
                            from.map(str::to_owned),
                            to.map(str::to_owned),
                        ),
                    "T03 date-roundtrip form URL differs from its controls",
                )?;
                need(
                    roundtrip_string(observation, "final_url", "form")? == submitted_url,
                    "T03 date-roundtrip form redirected unexpectedly",
                )?;
                observation_requests.push(submitted_url.to_owned());
            }
            "next-page-before-query-refinement"
            | "next-page"
            | "next-page-after-scope"
            | "previous-page"
            | "json-link"
            | "yaml-link" => {
                exact_keys(
                    observation,
                    &[
                        "id",
                        "kind",
                        "href",
                        "request_url",
                        "final_url",
                        "status",
                        "format",
                        "content_type",
                        "body_path",
                        "controls",
                        "proof",
                        "body_sha256",
                        "body_bytes",
                    ],
                    "date-roundtrip link observation",
                )?;
                need(
                    observation["kind"] == "link" && observation["status"].as_u64() == Some(200),
                    "T03 date-roundtrip link did not return HTTP 200",
                )?;
                let (format, page, query) = match expected_id {
                    "next-page-before-query-refinement" => ("html", 2, "t03-roundtrip-browser"),
                    "next-page" | "next-page-after-scope" => ("html", 2, "t03-roundtrip-refined"),
                    "previous-page" => ("html", 1, "t03-roundtrip-refined"),
                    "json-link" => ("json", 1, "t03-roundtrip-refined"),
                    _ => ("yaml", 1, "t03-roundtrip-refined"),
                };
                need(
                    observation["format"].as_str() == Some(format),
                    "T03 date-roundtrip link format differs",
                )?;
                let request_url = roundtrip_string(observation, "request_url", "link")?;
                let wanted_format = if format == "html" { None } else { Some(format) };
                need(
                    roundtrip_request_key(request_url, base_url)?
                        == (
                            query.into(),
                            page,
                            Some("2024-02-29".into()),
                            Some("2024-02-29".into()),
                        ),
                    "T03 date-roundtrip link dropped query, page or absolute bounds",
                )?;
                let parsed = url::Url::parse(request_url).map_err(|e| e.to_string())?;
                need(
                    roundtrip_query_value(&parsed, "format")?.as_deref() == wanted_format,
                    "T03 date-roundtrip link format query differs",
                )?;
                need(
                    url::Url::parse(roundtrip_string(observation, "href", "link")?)
                        .map_err(|e| e.to_string())?
                        == parsed,
                    "T03 date-roundtrip activated a different URL from its rendered link",
                )?;
                need(
                    roundtrip_string(observation, "final_url", "link")? == request_url,
                    "T03 date-roundtrip link redirected unexpectedly",
                )?;
                let body_hash = roundtrip_string(observation, "body_sha256", "link")?;
                need(
                    body_hash.len() == 64
                        && body_hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && observation["body_bytes"]
                            .as_u64()
                            .is_some_and(|bytes| bytes > 0),
                    "T03 date-roundtrip response body identity is incomplete",
                )?;
                if format == "html" {
                    need(
                        observation["body_path"].is_null(),
                        "T03 HTML response unexpectedly references a machine artifact",
                    )?;
                    let content_type = roundtrip_string(observation, "content_type", "HTML link")?;
                    need(
                        content_type
                            .split(';')
                            .next()
                            .unwrap_or("")
                            .trim()
                            .eq_ignore_ascii_case("text/html"),
                        "T03 HTML link content type differs",
                    )?;
                    roundtrip_controls(
                        &observation["controls"],
                        query,
                        Some("2024-02-29"),
                        Some("2024-02-29"),
                    )?;
                    roundtrip_html_proof(
                        &observation["proof"],
                        Some("2024-02-29"),
                        Some("2024-02-29"),
                    )?;
                } else {
                    let document =
                        roundtrip_machine_document(observation, format, evidence_dir, artifacts)?;
                    let proof = &document["meta"]["date_filter"];
                    validate_date_roundtrip_machine_proof(proof)?;
                    if format == "json" {
                        need(
                            observation["proof"] == *proof,
                            "T03 JavaScript JSON proof differs from retained response bytes",
                        )?;
                    } else {
                        need(
                            observation["proof"].is_null(),
                            "T03 YAML proof must be derived from retained response bytes",
                        )?;
                    }
                }
                observation_requests.push(request_url.to_owned());
            }
            "cleared-machine-links" => {
                exact_keys(
                    observation,
                    &["id", "kind", "links"],
                    "cleared date-roundtrip machine-link inventory",
                )?;
                need(
                    observation["kind"] == "link-inventory",
                    "T03 cleared machine-link observation kind differs",
                )?;
                let links = observation["links"]
                    .as_array()
                    .ok_or("T03 cleared machine links missing")?;
                need(
                    links.len() == 2,
                    "T03 cleared JSON/YAML links are incomplete",
                )?;
                let mut formats = BTreeSet::new();
                for link in links {
                    exact_keys(
                        link,
                        &["format", "href", "date_from_present", "date_to_present"],
                        "cleared date-roundtrip machine link",
                    )?;
                    let format = roundtrip_string(link, "format", "cleared link")?;
                    need(
                        matches!(format, "json" | "yaml")
                            && formats.insert(format.to_owned())
                            && link["date_from_present"] == false
                            && link["date_to_present"] == false,
                        "T03 cleared machine link retained an absolute date bound",
                    )?;
                    let href = url::Url::parse(roundtrip_string(link, "href", "cleared link")?)
                        .map_err(|e| e.to_string())?;
                    need(
                        roundtrip_request_key(href.as_str(), base_url)?
                            == ("t03-roundtrip-refined".into(), 1, None, None)
                            && roundtrip_query_value(&href, "format")?.as_deref() == Some(format),
                        "T03 cleared machine link changed query or retained date state",
                    )?;
                }
                need(
                    formats == ["json".to_owned(), "yaml".to_owned()].into(),
                    "T03 cleared machine link formats differ",
                )?;
            }
            _ => return Err("T03 unexpected date-roundtrip observation ID".into()),
        }
    }

    let navigation_requests = value["navigation_requests"]
        .as_array()
        .ok_or("T03 date-roundtrip navigation request list missing")?;
    need(
        navigation_requests.len() >= 15,
        "T03 browser did not retain every date-roundtrip navigation request",
    )?;
    let mut observed = BTreeMap::<String, usize>::new();
    for request in navigation_requests {
        let request = request
            .as_str()
            .ok_or("T03 date-roundtrip navigation URL must be text")?;
        let key = roundtrip_request_key(request, base_url)?;
        *observed.entry(request.to_owned()).or_default() += 1;
        need(
            key.0.starts_with("t03-roundtrip-"),
            "T03 date-roundtrip captured a non-journey navigation",
        )?;
    }
    for request in std::iter::once(seed_url).chain(observation_requests.iter().map(String::as_str))
    {
        need(
            observed.contains_key(request),
            "T03 date-roundtrip submitted navigation was not retained",
        )?;
    }
    Ok(())
}

fn validate_date_roundtrip_call_log(
    calls_jsonl: &str,
    evidence: &Value,
    base_url: &str,
) -> Result<Value> {
    let mut expected = BTreeMap::<DateRoundtripCallKey, usize>::new();
    for request in evidence["navigation_requests"]
        .as_array()
        .ok_or("T03 date-roundtrip navigation request list missing")?
    {
        let request = request
            .as_str()
            .ok_or("T03 date-roundtrip navigation URL must be text")?;
        *expected
            .entry(roundtrip_request_key(request, base_url)?)
            .or_default() += 1;
    }

    let mut actual = BTreeMap::<DateRoundtripCallKey, usize>::new();
    for line in calls_jsonl.lines() {
        let call: ssx_json::Value = ssx_json::from_str(line).map_err(|e| e.to_string())?;
        let Some(query) = call["query"].as_str() else {
            continue;
        };
        if !query.starts_with("t03-roundtrip-") {
            continue;
        }
        need(
            call["engine"].as_str() == Some("openalex"),
            "T03 date-roundtrip reached an engine outside explicit OpenAlex scope",
        )?;
        let page_wire = ssx_json::to_string(&call["page"]).map_err(|e| e.to_string())?;
        let page = page_wire
            .trim_matches('"')
            .parse::<u64>()
            .map_err(|e| e.to_string())?;
        let date = |key: &str| -> Result<Option<String>> {
            if call[key].is_null() {
                Ok(None)
            } else {
                call[key]
                    .as_str()
                    .map(|value| Some(value.to_owned()))
                    .ok_or_else(|| {
                        format!("T03 date-roundtrip engine call {key} is not text or null")
                    })
            }
        };
        *actual
            .entry((query.to_owned(), page, date("date_from")?, date("date_to")?))
            .or_default() += 1;
    }
    need(
        actual == expected,
        "T03 browser navigation requests differ from the native SearchService call log",
    )?;
    for (key, minimum) in [
        (("t03-roundtrip-browser".into(), 1, None, None), 2),
        (
            (
                "t03-roundtrip-browser".into(),
                2,
                Some("2024-02-29".into()),
                Some("2024-02-29".into()),
            ),
            1,
        ),
        (
            (
                "t03-roundtrip-browser".into(),
                1,
                Some("2024-02-29".into()),
                None,
            ),
            1,
        ),
        (
            (
                "t03-roundtrip-browser".into(),
                1,
                None,
                Some("2024-02-29".into()),
            ),
            1,
        ),
        (
            (
                "t03-roundtrip-browser".into(),
                1,
                Some("2024-02-29".into()),
                Some("2024-02-29".into()),
            ),
            1,
        ),
        (
            (
                "t03-roundtrip-refined".into(),
                1,
                Some("2024-02-29".into()),
                Some("2024-02-29".into()),
            ),
            4,
        ),
        (
            (
                "t03-roundtrip-refined".into(),
                2,
                Some("2024-02-29".into()),
                Some("2024-02-29".into()),
            ),
            2,
        ),
        (
            (
                "t03-roundtrip-refined".into(),
                1,
                Some("2024-02-29".into()),
                Some("2024-03-01".into()),
            ),
            1,
        ),
        (("t03-roundtrip-refined".into(), 1, None, None), 1),
    ] {
        need(
            actual.get(&key).copied().unwrap_or_default() >= minimum,
            "T03 date-roundtrip call log is missing a required browser state",
        )?;
    }
    Ok(json!({
        "navigation_requests":expected.values().sum::<usize>(),
        "service_calls":actual.values().sum::<usize>(),
        "query_states":actual.len(),
        "matched":true,
        "engine":"openalex",
        "source":"synthetic T03 fixture SearchService; provider bytes remain covered by science_openalex integration"
    }))
}

fn observed_contract_artifact(base: &Path, artifacts: &[Value], kind: &str) -> Result<Value> {
    let matches: Vec<_> = artifacts.iter().filter(|row| row["kind"] == kind).collect();
    let [artifact] = matches.as_slice() else {
        return Err(format!("T03 expected one {kind} artifact"));
    };
    let path = roundtrip_string(artifact, "path", kind)?;
    let (_, raw) = owned_file(base, path, 128 * 1024)?;
    need(
        artifact["sha256"] == hash(&raw),
        "T03 artifact digest differs",
    )?;
    serde_json::from_slice(&raw).map_err(|error| error.to_string())
}

fn paired_machine_view(
    browser: &Value,
    format: &str,
    base: &url::Url,
    status: u64,
) -> Result<Value> {
    let machine = &browser["machine"][format];
    let parse = |observation: &Value| -> Result<url::Url> {
        let url = url::Url::parse(roundtrip_string(observation, "url", "public view")?)
            .map_err(|error| error.to_string())?;
        need(
            url.origin() == base.origin()
                && url.path() == "/search"
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none(),
            "T03 parity view request left its public fixture route",
        )?;
        Ok(url)
    };
    let html_url = parse(browser)?;
    let machine_url = parse(machine)?;
    let mut expected: Vec<_> = html_url
        .query_pairs()
        .filter(|(key, _)| key != "format")
        .collect();
    let mut actual: Vec<_> = machine_url
        .query_pairs()
        .filter(|(key, _)| key != "format")
        .collect();
    expected.sort();
    actual.sort();
    need(
        expected == actual
            && roundtrip_query_value(&machine_url, "format")?.as_deref() == Some(format)
            && browser["status"] == status
            && machine["status"] == status,
        "T03 machine view changed parameters or response status",
    )?;
    let body = roundtrip_string(machine, "body", "machine view")?;
    need(
        !body.contains("must-not-render"),
        "T03 machine error exposed an arbitrary parameter",
    )?;
    if format == "json" {
        need(
            machine["content_type"] == "application/json",
            "T03 JSON media type differs",
        )?;
        return serde_json::from_str(body).map_err(|error| error.to_string());
    }
    need(
        machine["content_type"] == "text/vnd.yaml+markdown; charset=utf-8",
        "T03 YAML media type differs",
    )?;
    let yaml = if status == 200 {
        body.split_once("\n---\n## Results Summary\n")
            .ok_or("T03 YAML view lacks its Markdown summary")?
            .0
    } else {
        body
    };
    let options = serde_saphyr::options! {
        duplicate_keys: serde_saphyr::DuplicateKeyPolicy::Error,
        budget: serde_saphyr::budget! { max_events: 10_000, max_aliases: 0, max_anchors: 0, flow_nesting_limit: 32 },
    };
    serde_saphyr::from_str_with_options(yaml, options).map_err(|error| error.to_string())
}

fn paired_machine_result<'a>(view: &'a Value, format: &str) -> Result<&'a Value> {
    let results = view["results"]
        .as_array()
        .ok_or("T03 machine results missing")?;
    if format == "json" {
        need(
            view["number_of_results"] == results.len(),
            "JSON reported result count differs from its result array",
        )?;
    }
    let [result] = results.as_slice() else {
        return Err("T03 machine view changed the rendered result count".into());
    };
    Ok(result)
}

fn validate_public_view_parity(observation: &Value, calls: &str, base_url: &str) -> Result<()> {
    let base = url::Url::parse(base_url).map_err(|error| error.to_string())?;
    let success = &observation["success"];
    let proof = &success["date_proof"];
    validate_date_roundtrip_machine_proof(proof)?;
    need(
        success["query"] == "t03-view-parity"
            && success["enforcement"]["language"] == "unsupported"
            && success["enforcement"]["safesearch"] == "unsupported"
            && success["enforcement"]["date_from"] == "enforced"
            && success["enforcement"]["date_to"] == "enforced"
            && success["responsive"]
                .as_str()
                .is_some_and(|text| text.contains("1 of 1 sources answered")),
        "T03 HTML parity observations lost result or enforcement state",
    )?;
    for format in ["json", "yaml"] {
        let view = paired_machine_view(success, format, &base, 200)?;
        let meta = &view["meta"];
        need(
            view["query"] == success["query"]
                && meta["cached"] == true
                && meta.get("enforcement").is_none()
                && meta["engine_status"]["openalex"]["status"] == "ok"
                && meta["engine_status"]["openalex"]["results"] == 1,
            "T03 preserved machine metadata disagrees with the rendered source outcome",
        )?;
        // Each HTTP read receives its own query ID, including cache hits.
        // Cache-hit status and the single acquisition below prove reuse.
        let query_id = roundtrip_string(meta, "query_id", "public view")?;
        need(
            query_id.strip_prefix("ssx-").is_some_and(|id| {
                id.len() == 12 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
            }),
            "T03 cached machine view lacks its request identity",
        )?;
        let result = paired_machine_result(&view, format)?;
        let date_field = if format == "json" {
            "publishedDate"
        } else {
            "published"
        };
        for (field, machine_field) in [
            ("title", "title"),
            ("url", "url"),
            ("content", "content"),
            ("engines", "engines"),
            ("published", date_field),
        ] {
            need(
                result[machine_field] == success["result"][field],
                &format!("T03 {format} result differs from HTML: {field}"),
            )?;
        }
        let machine_proof = &meta["date_filter"];
        for key in ["status", "engines", "enforced_by", "applied"] {
            need(
                proof[key] == machine_proof[key],
                &format!("T03 {format} date enforcement differs from HTML: {key}"),
            )?;
        }
        for bound in ["date_from", "date_to"] {
            need(
                proof["requested"][bound] == machine_proof["requested"][bound],
                &format!("T03 {format} requested date differs from HTML: {bound}"),
            )?;
        }
        need(
            machine_proof["requested"].get("time_range") == Some(&Value::Null),
            "T03 machine date proof must retain its unset time-range field",
        )?;
    }
    let calls = calls
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let acquisitions: Vec<_> = calls
        .iter()
        .filter(|call| call["query"] == "t03-view-parity")
        .collect();
    need(
        matches!(acquisitions.as_slice(), [call] if call["engine"] == "openalex" && call["date_from"] == "2024-02-29" && call["date_to"] == "2024-02-29")
            && calls
                .iter()
                .all(|call| call["query"] != "<query>" && call["query"] != "restricted"),
        "T03 public views reacquired a capture or dispatched a denied query",
    )?;
    let denials = observation["denials"]
        .as_array()
        .ok_or("T03 negotiated denials missing")?;
    need(
        denials.len() == 2,
        "T03 negotiated denial inventory differs",
    )?;
    for (denial, (status, field, code)) in denials.iter().zip([
        (400, "safesearch", "invalid_filter"),
        (403, "engines", "engine_restricted"),
    ]) {
        need(
            denial["field"] == field
                && denial["alert_message"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty()),
            "T03 rendered denial field or message is missing",
        )?;
        for format in ["json", "yaml"] {
            let view = paired_machine_view(denial, format, &base, status)?;
            need(
                view["field"] == field
                    && view["error"] == code
                    && view["message"] == denial["alert_message"],
                &format!("T03 {format} denial disagrees with the rendered alert"),
            )?;
        }
    }
    Ok(())
}

fn contrast_channels(color: &Value) -> Result<[f64; 3]> {
    let rgb = color.as_array().ok_or("T03 contrast color missing")?;
    need(rgb.len() == 3, "T03 contrast RGB channels missing")?;
    let mut channels = [0.; 3];
    for (channel, value) in channels.iter_mut().zip(rgb) {
        *channel = value
            .as_u64()
            .filter(|value| *value <= 255)
            .ok_or("T03 contrast color channel out of range")? as f64;
    }
    Ok(channels)
}

fn contrast_ratio(foreground: [f64; 3], background: [f64; 3]) -> f64 {
    let luminance = |color: [f64; 3]| {
        color
            .into_iter()
            .zip([0.2126, 0.7152, 0.0722])
            .map(|(byte, weight)| {
                let channel = byte / 255.;
                weight
                    * if channel <= 0.04045 {
                        channel / 12.92
                    } else {
                        ((channel + 0.055) / 1.055).powf(2.4)
                    }
            })
            .sum::<f64>()
    };
    let a = luminance(foreground) + 0.05;
    let b = luminance(background) + 0.05;
    a.max(b) / a.min(b)
}

fn contrast_rect(rect: &Value) -> Result<(f64, f64, f64, f64)> {
    let edge = |name: &str| {
        rect[name]
            .as_f64()
            .ok_or("T03 contrast rectangle edge missing")
    };
    let (left, top, right, bottom) = (edge("left")?, edge("top")?, edge("right")?, edge("bottom")?);
    need(
        right > left && bottom > top,
        "T03 contrast rectangle is empty",
    )?;
    Ok((left, top, right, bottom))
}

struct ContrastCapture {
    pixels: Vec<u8>,
    width: usize,
    channels: usize,
}

impl ContrastCapture {
    fn rgb(&self, column: usize, row: usize) -> [f64; 3] {
        let offset = (row * self.width + column) * self.channels;
        std::array::from_fn(|i| f64::from(self.pixels[offset + i]))
    }
}

fn read_contrast_capture(
    base: &Path,
    artifacts: &[Value],
    filename: &str,
    width: u64,
    height: u64,
) -> Result<ContrastCapture> {
    let expected = base.join(filename);
    let path = expected
        .to_str()
        .ok_or("T03 contrast capture path is not UTF-8")?;
    let matches: Vec<_> = artifacts
        .iter()
        .filter(|item| item["path"] == path)
        .collect();
    let [artifact] = matches.as_slice() else {
        return Err(format!(
            "T03 expected one owned contrast capture {filename}"
        ));
    };
    need(
        artifact["kind"] == "contrast-capture"
            && artifact["width"] == width
            && artifact["height"] == height,
        "T03 contrast capture artifact identity differs",
    )?;
    let (_, raw) = owned_file(base, path, CONTRAST_PNG_LIMIT)?;
    need(
        artifact["sha256"] == hash(&raw) && artifact["bytes"].as_u64() == Some(raw.len() as u64),
        "T03 contrast capture digest or size differs",
    )?;
    let invalid_png = |error: png::DecodingError| format!("T03 contrast PNG {filename}: {error}");
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(raw),
        png::Limits {
            bytes: CONTRAST_PNG_LIMIT as usize,
        },
    );
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let header = decoder.read_header_info().map_err(invalid_png)?;
    need(
        u64::from(header.width) == width
            && u64::from(header.height) == height
            && width > 0
            && width <= CONTRAST_VIEWPORT.0
            && height > 0
            && height <= CONTRAST_VIEWPORT.1,
        "T03 contrast PNG dimensions differ",
    )?;
    let mut reader = decoder.read_info().map_err(invalid_png)?;
    need(
        reader.info().animation_control.is_none() && reader.info().trns.is_none(),
        "T03 contrast capture must be a static opaque PNG",
    )?;
    let channels = match reader.output_color_type() {
        (png::ColorType::Rgb, png::BitDepth::Eight) => 3,
        (png::ColorType::Rgba, png::BitDepth::Eight) => 4,
        _ => return Err("T03 contrast capture must use 8-bit RGB or RGBA".into()),
    };
    let width = width as usize;
    let size = width * height as usize * channels;
    need(
        reader.output_buffer_size() == Some(size),
        "T03 contrast PNG has unexpected output size",
    )?;
    let mut pixels = vec![0; size];
    let frame = reader.next_frame(&mut pixels).map_err(invalid_png)?;
    reader.finish().map_err(invalid_png)?;
    need(
        frame.buffer_size() == size
            && (channels == 3 || pixels.as_chunks::<4>().0.iter().all(|rgba| rgba[3] == 255)),
        "T03 contrast capture must be a full opaque PNG frame",
    )?;
    Ok(ContrastCapture {
        pixels,
        width,
        channels,
    })
}

fn contrast_text_mask(
    bounds: &[(f64, f64, f64, f64)],
    x: u64,
    y: u64,
    width: u64,
    height: u64,
) -> Vec<bool> {
    let mut mask = vec![false; (width * height) as usize];
    // A pixel belongs to a text rectangle when its center lies inside it.
    let edge = |value: f64, start: u64, size: u64| {
        ((value - 0.5).ceil() as u64).clamp(start, start + size) - start
    };
    for &(left, top, right, bottom) in bounds {
        let first_column = edge(left, x, width);
        let end_column = edge(right, x, width);
        for row in edge(top, y, height)..edge(bottom, y, height) {
            let start = (row * width + first_column) as usize;
            let end = (row * width + end_column) as usize;
            mask[start..end].fill(true);
        }
    }
    mask
}

fn validate_contrast_sample(
    base: &Path,
    sample: &Value,
    theme: &str,
    id: &str,
    artifacts: &[Value],
) -> Result<()> {
    let is_focus = id.ends_with("-focus");
    let obscured = id == "obscured-result-focus";
    let minimum = if is_focus { 3. } else { 4.5 };
    need(
        sample["id"] == id
            && sample["minimum"] == minimum
            && sample["passes"] == !obscured
            && if is_focus {
                sample["focus_visible"] == true
            } else {
                sample["focus_visible"].is_null()
            },
        "T03 contrast sample identity, minimum or negative control differs",
    )?;
    let foreground = contrast_channels(&sample["foreground"])?;
    let alpha = sample["opacity"]
        .as_f64()
        .filter(|alpha| (0.0..=1.).contains(alpha))
        .ok_or("T03 contrast opacity invalid")?;
    let clip = &sample["clip"];
    let integer = |object: &Value, name: &str| {
        object[name]
            .as_u64()
            .ok_or("T03 contrast coordinate missing")
    };
    let (cx, cy, width, height) = (
        integer(clip, "x")?,
        integer(clip, "y")?,
        integer(clip, "width")?,
        integer(clip, "height")?,
    );
    let (viewport_width, viewport_height) = CONTRAST_VIEWPORT;
    need(
        width > 0
            && height > 0
            && width <= viewport_width
            && height <= viewport_height
            && cx <= viewport_width - width
            && cy <= viewport_height - height,
        "T03 contrast capture is outside the viewport",
    )?;
    let capture = |state| {
        let filename = format!("contrast-{theme}-{id}-{state}.png");
        need(
            sample["images"][state] == filename,
            "T03 contrast capture name differs",
        )?;
        read_contrast_capture(base, artifacts, &filename, width, height)
    };
    let states: &[&str] = if is_focus {
        &["painted", "background"]
    } else {
        &["painted", "background", "ink-black", "ink-white"]
    };
    exact_keys(&sample["images"], states, "contrast capture names")?;
    let painted_capture = capture("painted")?;
    let background_capture = capture("background")?;
    let (left, top, right, bottom) = contrast_rect(&sample["bounds"])?;
    let text_bounds = sample["text_bounds"]
        .as_array()
        .ok_or("T03 contrast text bounds missing")?
        .iter()
        .map(contrast_rect)
        .collect::<Result<Vec<_>>>()?;
    let outline_center = if is_focus {
        let width = sample["outline"]["width"]
            .as_f64()
            .filter(|value| *value > 0.)
            .ok_or("T03 outline width missing")?;
        let offset = sample["outline"]["offset"]
            .as_f64()
            .filter(|value| *value >= 0.)
            .ok_or("T03 exterior outline offset missing")?;
        need(
            text_bounds.is_empty() && sample["glyph_pixels"].is_null(),
            "T03 focus sample contains text measurements",
        )?;
        width / 2. + offset
    } else {
        need(
            sample["outline"].is_null()
                && !text_bounds.is_empty()
                && sample["glyph_pixels"]
                    .as_u64()
                    .is_some_and(|count| (3..=width * height).contains(&count)),
            "T03 contrast glyph coverage missing",
        )?;
        0.
    };
    let pixels = sample["samples"]
        .as_array()
        .ok_or("T03 rendered background samples missing")?;
    need(
        pixels.len() == if is_focus { 12 } else { 3 },
        "T03 rendered contrast sample count differs",
    )?;
    let glyph_mask = if is_focus {
        Vec::new()
    } else {
        contrast_text_mask(&text_bounds, cx, cy, width, height)
    };
    let effective_foreground = |background: [f64; 3]| {
        std::array::from_fn(|i| foreground[i] * alpha + background[i] * (1. - alpha))
    };
    let measured_ratio = |painted, background| {
        let measured = if is_focus {
            painted
        } else {
            effective_foreground(background)
        };
        contrast_ratio(measured, background)
    };
    let mut ratios = Vec::with_capacity(pixels.len());
    let mut seen = BTreeSet::new();
    for (index, pixel) in pixels.iter().enumerate() {
        let (x, y) = (integer(pixel, "x")?, integer(pixel, "y")?);
        need(
            (cx..cx + width).contains(&x) && (cy..cy + height).contains(&y) && seen.insert((x, y)),
            "T03 contrast witness is outside its capture or duplicated",
        )?;
        let (column, row) = ((x - cx) as usize, (y - cy) as usize);
        let painted = painted_capture.rgb(column, row);
        let background = background_capture.rgb(column, row);
        need(
            painted == contrast_channels(&pixel["painted"])?
                && background == contrast_channels(&pixel["background"])?,
            &format!("T03 {theme} {id} witness RGB differs from PNG at ({x}, {y})"),
        )?;
        let (x, y) = (x as f64, y as f64);
        if is_focus {
            let position = [0.25, 0.5, 0.75][index % 3];
            let row = top + (bottom - top) * position;
            let column = left + (right - left) * position;
            let (side, stroke_x, stroke_y) = [
                ("top", column, top - outline_center),
                ("right", right + outline_center, row),
                ("bottom", column, bottom + outline_center),
                ("left", left - outline_center, row),
            ][index / 3];
            need(
                pixel["side"] == side
                    && x == stroke_x.floor()
                    && y == stroke_y.floor()
                    && (x < left || x >= right || y < top || y >= bottom),
                "T03 focus witness misses the exterior stroke",
            )?;
        } else {
            need(
                pixel["side"].is_null() && glyph_mask[row * width as usize + column],
                "T03 contrast witness falls outside the text bounds",
            )?;
        }
        let delta = painted
            .iter()
            .zip(background)
            .map(|(fg, bg)| (fg - bg).abs() as u64)
            .max()
            .unwrap_or(0);
        let ratio = measured_ratio(painted, background);
        ratios.push(ratio);
        need(
            pixel["delta"] == delta
                && pixel["ratio"]
                    .as_f64()
                    .is_some_and(|value| (value - ratio).abs() < 1e-9)
                && if obscured {
                    delta == 0 && ratio == 1.
                } else {
                    delta > 0 && ratio >= minimum
                },
            &format!("T03 {theme} {id} contrast {ratio:.2} or paired pixel evidence differs"),
        )?;
    }
    if !is_focus {
        let black = capture("ink-black")?;
        let white = capture("ink-white")?;
        let mut interiors: Vec<(f64, usize)> = Vec::with_capacity(3);
        let mut count = 0;
        let mut lowest = [f64::INFINITY; 3];
        for (index, _) in glyph_mask
            .into_iter()
            .enumerate()
            .filter(|(_, within)| *within)
        {
            let (column, row) = (index % width as usize, index / width as usize);
            let painted = painted_capture.rgb(column, row);
            let background = background_capture.rgb(column, row);
            let dark_ink = black.rgb(column, row);
            let light_ink = white.rgb(column, row);
            let coverage = light_ink
                .into_iter()
                .zip(dark_ink)
                .map(|(light, dark)| (light - dark) / 255.)
                .fold(f64::INFINITY, f64::min);
            if coverage >= TEXT_CALIBRATION_COVERAGE
                && (interiors.len() < 3 || coverage > interiors[2].0)
            {
                if interiors.len() == 3 {
                    interiors.pop();
                }
                interiors.push((coverage, index));
                interiors.sort_by(|first, second| second.0.total_cmp(&first.0));
            }
            if painted != background {
                count += 1;
                let ratio = measured_ratio(painted, background);
                if ratio < lowest[2] {
                    lowest[2] = ratio;
                    lowest.sort_by(f64::total_cmp);
                }
            }
        }
        need(
            interiors.len() == 3,
            "T03 text calibration needs three high-coverage pixels",
        )?;
        for (_, index) in interiors {
            let (column, row) = (index % width as usize, index / width as usize);
            let painted = painted_capture.rgb(column, row);
            let background = background_capture.rgb(column, row);
            let dark_ink = black.rgb(column, row);
            let light_ink = white.rgb(column, row);
            let claimed = effective_foreground(background);
            let expected: [f64; 3] = std::array::from_fn(|i| {
                dark_ink[i] + (light_ink[i] - dark_ink[i]) * claimed[i] / 255.
            });
            need(
                (0..3).all(|i| {
                    dark_ink[i] <= background[i]
                        && background[i] <= light_ink[i]
                        && (painted[i] - expected[i]).abs() <= TEXT_CALIBRATION_RGB_TOLERANCE
                }),
                &format!(
                    "T03 {theme} {id} effective foreground differs from calibrated glyph at ({}, {})",
                    cx + column as u64,
                    cy + row as u64
                ),
            )?;
            let observed = std::array::from_fn(|i| {
                (255. * (painted[i] - dark_ink[i]) / (light_ink[i] - dark_ink[i])).clamp(0., 255.)
            });
            need(
                contrast_ratio(observed, background) >= minimum,
                &format!("T03 {theme} {id} calibrated text contrast below {minimum}"),
            )?;
        }
        ratios.sort_by(f64::total_cmp);
        need(
            sample["glyph_pixels"] == count
                && ratios
                    .iter()
                    .zip(lowest)
                    .all(|(observed, expected)| (observed - expected).abs() < 1e-9),
            "T03 glyph count or lowest PNG contrast witnesses differ",
        )?;
    }
    Ok(())
}

fn validate_contrast(base: &Path, observation: &Value, artifacts: &[Value]) -> Result<()> {
    let themes = observation
        .as_array()
        .ok_or("T03 theme contrast measurements missing")?;
    need(themes.len() == 2, "T03 theme contrast inventory differs")?;
    let expected = [
        "search-placeholder",
        "search-hint",
        "footer-hint",
        "search-focus",
        "source-path",
        "scope-help",
        "enforcement",
        "result-focus",
    ];
    need(
        artifacts
            .iter()
            .filter(|artifact| artifact["kind"] == "contrast-capture")
            .count()
            == themes.len()
                * (expected
                    .iter()
                    .map(|id| if id.ends_with("-focus") { 2 } else { 4 })
                    .sum::<usize>()
                    + 2),
        "T03 contrast capture inventory differs",
    )?;
    for (theme, name) in themes.iter().zip(["dark", "darker"]) {
        let samples = theme["samples"]
            .as_array()
            .ok_or("T03 contrast measurements missing")?;
        need(
            theme["theme"] == name && samples.len() == expected.len(),
            "T03 contrast sample inventory differs",
        )?;
        for (sample, id) in samples.iter().zip(expected) {
            validate_contrast_sample(base, sample, name, id, artifacts)?;
        }
        validate_contrast_sample(
            base,
            &theme["obscured"],
            name,
            "obscured-result-focus",
            artifacts,
        )?;
        let result_outline = samples.last().ok_or("T03 result outline sample missing")?;
        for field in ["bounds", "clip", "outline", "foreground", "opacity"] {
            need(
                theme["obscured"][field] == result_outline[field],
                "T03 obscured control changed the outline geometry or color",
            )?;
        }
    }
    Ok(())
}

fn validate_http_error_evidence(
    receipt: &Value,
    scenario: &str,
    engine: &str,
    base_url: &str,
) -> Result<()> {
    let expected: &[u64] = match scenario {
        "contract" => &[400, 403, 503],
        "cached-error" => &[503],
        "rate-limited" => &[429],
        "html-disabled" => &[403],
        "unavailable" => &[503],
        "source-availability" => &[],
        _ => return Err("T03 unknown browser scenario for HTTP statuses".into()),
    };
    let responses = receipt["http_error_responses"]
        .as_array()
        .ok_or("T03 HTTP error response evidence missing")?;
    let mut statuses = Vec::new();
    for response in responses {
        exact_keys(response, &["status", "url"], "HTTP error response")?;
        let status = response["status"]
            .as_u64()
            .ok_or("T03 HTTP error response status missing")?;
        let url = response["url"]
            .as_str()
            .ok_or("T03 HTTP error response URL missing")?;
        let expected_origin = url::Url::parse(base_url).map_err(|e| e.to_string())?;
        let observed_url = url::Url::parse(url).map_err(|e| e.to_string())?;
        need(
            status >= 400
                && expected_origin.origin() == observed_url.origin()
                && observed_url.username().is_empty()
                && observed_url.password().is_none(),
            "T03 unexpected or non-loopback HTTP error response",
        )?;
        statuses.push(status);
    }
    statuses.sort_unstable();
    let mut console_statuses = receipt["http_error_console_statuses"]
        .as_array()
        .ok_or("T03 expected HTTP console status evidence missing")?
        .iter()
        .map(|status| {
            status
                .as_u64()
                .ok_or_else(|| "T03 console HTTP status is not an integer".to_owned())
        })
        .collect::<Result<Vec<_>>>()?;
    console_statuses.sort_unstable();
    // Chromium and Playwright WebKit report the blocked document/subresource
    // status on the console; Gecko does not, so only the response inventory is
    // cross-engine for Firefox.
    let console_expectation = if reports_console_status(engine) {
        statuses == expected && console_statuses == expected
    } else {
        statuses == expected && console_statuses.is_empty()
    };
    need(
        console_expectation,
        "T03 HTTP error responses differ from explicitly asserted scenario statuses",
    )
}

struct Fixture {
    runtime: Option<tokio::runtime::Runtime>,
    child: Option<Box<dyn ChildWrapper>>,
    stdout: Option<tokio::process::ChildStdout>,
    out: PathBuf,
    pid: u32,
    startup: Value,
    base_url: String,
    finished: bool,
}
async fn startup_line(stdout: &mut tokio::process::ChildStdout) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        need(line.len() < 65536, "fixture startup exceeds bound")?;
        let mut byte = [0];
        stdout
            .read_exact(&mut byte)
            .await
            .map_err(|e| e.to_string())?;
        line.push(byte[0]);
        if byte[0] == b'\n' {
            return Ok(line);
        }
    }
}
#[cfg(unix)]
async fn tree_absent(pid: u32) -> bool {
    use nix::{errno::Errno, sys::signal::killpg, unistd::Pid};
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut absent = 0;
    while tokio::time::Instant::now() < deadline {
        if matches!(killpg(Pid::from_raw(pid), None), Err(Errno::ESRCH)) {
            absent += 1;
            if absent == 2 {
                return true;
            }
        } else {
            absent = 0;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}
#[cfg(windows)]
fn job_absent(child: &dyn ChildWrapper) -> bool {
    let any: &dyn std::any::Any = child;
    any.downcast_ref::<process_wrap::tokio::JobObjectChild>()
        .is_some_and(|job| job.active_processes().ok() == Some(0))
}
impl Fixture {
    fn start(binary: &Path, binary_sha: &str, scenario: &str, out: PathBuf) -> Result<Self> {
        fs::create_dir(&out).map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let stderr = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(out.join("fixture-stderr.log"))
            .map_err(|e| e.to_string())?;
        let child = runtime.block_on(async {
            let mut command = tokio::process::Command::new(binary);
            command
                .arg(out.join("calls.jsonl"))
                .arg("dark")
                .arg(scenario)
                .env_clear()
                .env("TZ", "UTC")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(stderr);
            let mut command = CommandWrap::from(command);
            command.wrap(KillOnDrop);
            #[cfg(unix)]
            {
                command.wrap(process_wrap::tokio::ProcessGroup::leader());
            }
            #[cfg(windows)]
            {
                command.wrap(process_wrap::tokio::JobObject);
            }
            command.spawn().map_err(|e| e.to_string())
        })?;
        let mut fixture = Self {
            runtime: Some(runtime),
            child: Some(child),
            stdout: None,
            out,
            pid: 0,
            startup: Value::Null,
            base_url: String::new(),
            finished: false,
        };
        let child = fixture.child.as_mut().ok_or("T03 fixture child absent")?;
        fixture.pid = child.id().ok_or("T03 fixture PID absent")?;
        fixture.stdout = child.stdout().take();
        let stdout = fixture.stdout.as_mut().ok_or("T03 fixture stdout absent")?;
        let raw = fixture
            .runtime
            .as_ref()
            .ok_or("T03 fixture runtime absent")?
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), startup_line(stdout))
                    .await
                    .map_err(|_| "T03 fixture startup deadline".to_owned())?
            })?;
        fs::write(fixture.out.join("fixture-startup.jsonl"), &raw).map_err(|e| e.to_string())?;
        let startup: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        exact_keys(
            &startup,
            &["address", "mode", "renderer", "scenario"],
            "fixture startup",
        )?;
        need(
            startup["mode"] == "offline-t03-fixture"
                && startup["renderer"] == "PublicPortal"
                && startup["scenario"] == scenario,
            "fixture startup scenario or renderer differs",
        )?;
        let address: SocketAddr = startup["address"]
            .as_str()
            .ok_or("T03 fixture listener missing")?
            .parse()
            .map_err(|e| format!("T03 fixture listener: {e}"))?;
        need(
            address.ip().is_loopback() && address.port() != 0,
            "fixture listener must be bound loopback",
        )?;
        fixture.base_url = format!("http://{address}");
        fixture.startup = json!({"pid":fixture.pid,"binary":binary.to_string_lossy().as_ref(),"binary_sha256":binary_sha,"startup":startup,"base_url":fixture.base_url});
        fs::write(
            fixture.out.join("process-start.json"),
            serde_json::to_vec_pretty(&fixture.startup).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok(fixture)
    }
    fn finish(&mut self) -> Result<Value> {
        if self.finished {
            return Err("T03 fixture retirement attempted twice".into());
        }
        self.finished = true;
        let child = self.child.as_mut().ok_or("T03 fixture child absent")?;
        let stdout = &mut self.stdout;
        let pid = self.pid;
        let terminal = self.runtime.as_ref().ok_or("T03 fixture runtime absent")?.block_on(async {
            let mut stop_sent = false;
            if let Some(mut stdin) = child.stdin().take() {
                stop_sent = matches!(tokio::time::timeout(Duration::from_secs(1), stdin.write_all(b"STOP\n")).await, Ok(Ok(())));
                drop(stdin);
            }
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            let mut exit = None;
            while tokio::time::Instant::now() < deadline {
                match child.try_wait() { Ok(Some(status)) => { exit=Some(status); break; }, Ok(None)=>tokio::time::sleep(Duration::from_millis(10)).await, Err(_)=>break }
            }
            let graceful = exit.as_ref().is_some_and(std::process::ExitStatus::success);
            let kill = child.start_kill();
            let waited = matches!(tokio::time::timeout(Duration::from_secs(5), child.wait()).await, Ok(Ok(_)));
            #[cfg(unix)] let retired = tree_absent(pid).await;
            #[cfg(windows)] let retired = job_absent(child.as_ref());
            let mut tail = Vec::new();
            let stdout_eof = if let Some(stdout)=stdout.as_mut() { matches!(tokio::time::timeout(Duration::from_secs(1), stdout.take(65537).read_to_end(&mut tail)).await, Ok(Ok(_))) } else {false};
            json!({"pid":pid,"stop_sent":stop_sent,"child_joined":waited,"child_exit_success":graceful,"tree_retired":retired,"stdout_eof":stdout_eof,"stdout_tail_bytes":tail.len(),"stdout_tail_sha256":hash(&tail),"forced_cleanup_error":kill.err().map(|e|e.to_string()),"deadline_seconds":{"stop":1,"graceful":5,"join":5,"tree_absence":5,"stdout":1}})
        });
        let calls = regular(&self.out.join("calls.jsonl"), 8 * 1024 * 1024)?;
        let stderr = regular(&self.out.join("fixture-stderr.log"), 1024 * 1024)?;
        let mut terminal = terminal;
        terminal["engine_calls"] = json!(
            String::from_utf8(calls.clone())
                .map_err(|e| e.to_string())?
                .lines()
                .count()
        );
        terminal["calls_sha256"] = json!(hash(&calls));
        terminal["calls_jsonl"] = json!(String::from_utf8(calls).map_err(|e| e.to_string())?);
        terminal["stderr_bytes"] = json!(stderr.len());
        terminal["stderr_sha256"] = json!(hash(&stderr));
        fs::write(
            self.out.join("terminal.json"),
            serde_json::to_vec_pretty(&terminal).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        self.child.take();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
        Ok(terminal)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish();
        }
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
        }
        self.child.take();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
    }
}
fn validate_cleanup(terminal: &Value) -> Result<()> {
    need(
        terminal["stop_sent"] == true
            && terminal["child_joined"] == true
            && terminal["child_exit_success"] == true
            && terminal["tree_retired"] == true
            && terminal["stdout_eof"] == true
            && terminal["stdout_tail_bytes"] == 0
            && terminal["stderr_bytes"] == 0,
        "fixture process cleanup incomplete",
    )
}
fn suite_inventory(rows: &[Value], source_sha: &str) -> Result<()> {
    need(
        rows.len() == SCENARIOS.len() * ENGINES.len(),
        "browser scenario inventory missing or extra",
    )?;
    let mut names = BTreeSet::new();
    for row in rows {
        let name = row["scenario"]
            .as_str()
            .ok_or("T03 scenario name missing")?;
        let engine = row["engine"].as_str().ok_or("T03 engine name missing")?;
        need(names.insert((name, engine)), "duplicate browser scenario")?;
        need(SCENARIOS.contains(&name), "unexpected browser scenario")?;
        need(ENGINES.contains(&engine), "unexpected browser engine")?;
        need(
            row["source_sha256"] == source_sha,
            "stale browser suite input",
        )?;
        validate_cleanup(&row["terminal"])?;
    }
    need(
        names
            == SCENARIOS
                .into_iter()
                .flat_map(|scenario| ENGINES.into_iter().map(move |engine| (scenario, engine)))
                .collect(),
        "browser scenario inventory differs",
    )
}
fn controls(rows: &[Value], source_sha: &str) -> Result<Value> {
    suite_inventory(rows, source_sha)?;
    let mut outcomes = Vec::new();
    for (id, reason) in [
        (
            "omission",
            "T03 browser scenario inventory missing or extra",
        ),
        ("duplicate", "T03 duplicate browser scenario"),
        ("stale-input", "T03 stale browser suite input"),
        ("process-cleanup", "T03 fixture process cleanup incomplete"),
        ("engine-substitution", "T03 unexpected browser engine"),
    ] {
        let mut mutant = rows.to_vec();
        match id {
            "omission" => {
                mutant.pop();
            }
            "duplicate" => {
                mutant[1] = mutant[0].clone();
            }
            "stale-input" => {
                mutant[0]["source_sha256"] = json!("stale");
            }
            "engine-substitution" => {
                mutant[0]["engine"] = json!("safari");
            }
            _ => {
                mutant[0]["terminal"]["tree_retired"] = json!(false);
            }
        }
        need(
            suite_inventory(&mutant, source_sha).err().as_deref() == Some(reason),
            "negative control did not reject its named defect",
        )?;
        outcomes.push(json!({"id":id,"expected_rejection":reason,"mutant_sha256":hash(&serde_json::to_vec(&mutant).map_err(|e|e.to_string())?)}));
    }
    Ok(
        json!({"positive_validated_first":true,"positive_sha256":hash(&serde_json::to_vec(rows).map_err(|e|e.to_string())?),"negative_controls":outcomes}),
    )
}
#[cfg(test)]
pub(crate) fn validator_controls() -> Result<()> {
    let rows:Vec<_>=SCENARIOS.into_iter().flat_map(|scenario|ENGINES.into_iter().map(move |engine|json!({"scenario":scenario,"engine":engine,"source_sha256":"synthetic-validator-input","terminal":{"stop_sent":true,"child_joined":true,"child_exit_success":true,"tree_retired":true,"stdout_eof":true,"stdout_tail_bytes":0,"stderr_bytes":0}}))).collect();
    controls(&rows, "synthetic-validator-input")?;
    need(
        expected_http().len() == HTTP_RECEIPT_COUNT && HTTP_TESTS.len() == 11,
        "closed HTTP inventory",
    )
}
pub fn check(root: &Path, records: &mut Vec<Value>) -> Result<()> {
    let manifest: Value = serde_json::from_slice(SOURCE_ASSERTIONS)
        .map_err(|error| format!("T03 source-assertion manifest JSON: {error}"))?;
    validate_source_assertion_inventory(&manifest)?;
    let crosswalk: Value = serde_json::from_slice(SOURCE_SUCCESSOR_CROSSWALK)
        .map_err(|error| format!("T03 source-successor crosswalk JSON: {error}"))?;
    let crosswalk_evidence =
        validate_source_successor_crosswalk(&manifest, &crosswalk, PROTECTED_WORKFLOW)?;
    let crosswalk_controls =
        source_successor_crosswalk_controls(&manifest, &crosswalk, PROTECTED_WORKFLOW)?;
    let before = sources(root)?;
    let source_sha = hash(&serde_json::to_vec(&before).map_err(|e| e.to_string())?);
    records.push(json!({
        "plan":"T03",
        "role":"source-successor-crosswalk",
        "source_sha256":source_sha,
        "evidence":crosswalk_evidence,
        "negative_controls":crosswalk_controls,
        "scope":"additive candidate mapping; no frozen assertion accepted or retired"
    }));
    let base = PathBuf::from(
        std::env::var_os("T03_EVIDENCE_DIR")
            .ok_or("T03_EVIDENCE_DIR must name the registered absolute evidence root")?,
    );
    need(base.is_absolute(), "evidence root must be absolute")?;
    if let Ok(metadata) = fs::symlink_metadata(&base) {
        need(
            !metadata.file_type().is_symlink(),
            "evidence root is a symlink",
        )?;
    }
    let base = crate::validate_output(root, &base)?;
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    need(
        !fs::symlink_metadata(&base)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink(),
        "evidence root is a symlink",
    )?;
    let run = base.join(format!(
        "t03-run-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    fs::create_dir(&run).map_err(|e| e.to_string())?;
    let mut node_identity = Command::new("node");
    node_identity.arg("--version");
    let node_version = capture(root, node_identity, Duration::from_secs(30), records)?;
    need(
        node_version.trim().starts_with('v'),
        "Node runtime identity missing",
    )?;
    let mut interaction_tests = Command::new("node");
    interaction_tests.args([
        "--test",
        "crates/ssx-http/tests/t03-browser/interaction.test.mjs",
    ]);
    capture(root, interaction_tests, Duration::from_secs(30), records)?;
    let build = cargo(
        root,
        &[
            "build",
            "--locked",
            "-p",
            "ssx-http",
            "--example",
            "t03_fixture",
            "--message-format=json",
        ],
        Duration::from_secs(1200),
        records,
    )?;
    let images = build
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| {
            row["reason"] == "compiler-artifact"
                && row["target"]["name"] == "t03_fixture"
                && row["target"]["kind"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind == "example"))
        })
        .filter_map(|row| row["executable"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    need(
        images.len() == 1,
        "fixture compiler artifact identity missing or duplicate",
    )?;
    let binary = PathBuf::from(&images[0])
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let binary_sha = hash(&regular(&binary, 256 * 1024 * 1024)?);
    let list = cargo(
        root,
        &[
            "test", "--locked", "-p", "ssx-http", "--test", "t03", "--", "--list",
        ],
        Duration::from_secs(1200),
        records,
    )?;
    required_test_inventory(&list)?;
    let http_dir = run.join("http");
    fs::create_dir(&http_dir).map_err(|e| e.to_string())?;
    let mut command = Command::new("cargo");
    command
        .args([
            "test",
            "--locked",
            "-p",
            "ssx-http",
            "--test",
            "t03",
            "--",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("T03_EVIDENCE_DIR", &http_dir)
        .env("T03_NATIVE_SERVER_BINARY", &binary);
    let output = capture(root, command, Duration::from_secs(600), records)?;
    completed_tests(&output)?;
    let http = validate_http(&http_dir, &output, &binary, &binary_sha)?;
    let http_receipt_count = http["http_receipts"]
        .as_array()
        .ok_or("validated HTTP receipts missing")?
        .len();
    let http_process_count = http["processes"]
        .as_array()
        .ok_or("validated HTTP processes missing")?
        .len();
    let compact_budgets =
        compact_formatter_budgets(root, &manifest, &http["compact_formatter"], records)?;
    records.push(json!({"plan":"T03","role":"compact-formatter-budgets","source_sha256":source_sha,"evidence":compact_budgets}));
    records.push(json!({"plan":"T03","role":"actual-http-inventory","source_sha256":source_sha,"evidence":http}));
    let client_sha = hash(SOURCES[8].1);
    let mut browser_rows = Vec::new();
    for engine in ENGINES {
        for scenario in SCENARIOS {
            let scenario_dir = run.join(format!("browser-{scenario}-{engine}"));
            let mut fixture = Fixture::start(&binary, &binary_sha, scenario, scenario_dir)?;
            records.push(json!({"plan":"T03","role":"browser-fixture-start","scenario":scenario,"engine":engine,"startup":fixture.startup}));
            let browser_dir = fixture.out.join("browser");
            fs::create_dir(&browser_dir).map_err(|e| e.to_string())?;
            let mut node = Command::new("node");
            node.arg(CLIENT)
                .env("T03_SCENARIO", scenario)
                .env("T03_BROWSER_ENGINE", engine)
                .env("T03_BROWSER_BASE_URL", &fixture.base_url)
                .env("T03_EVIDENCE_DIR", &browser_dir);
            let browser = capture(root, node, Duration::from_secs(600), records);
            if let Err(error) = &browser {
                let stdout = records
                    .last()
                    .and_then(|command| command["stdout"].as_str())
                    .unwrap_or("");
                records.push(browser_failure_timing_record(
                    &browser_dir,
                    stdout,
                    scenario,
                    engine,
                    &fixture.base_url,
                    &client_sha,
                ));
                let receipt = browser_dir.join(format!("{scenario}.browser-receipt.json"));
                if let Ok(bytes) = fs::read(&receipt)
                    && let Ok(receipt) = serde_json::from_slice::<Value>(&bytes)
                {
                    return Err(format!("{error}: browser failures {}", receipt["failures"]));
                }
                return Err(error.clone());
            }
            let terminal = fixture.finish();
            records.push(json!({"plan":"T03","role":"browser-fixture-terminal","scenario":scenario,"terminal":terminal.as_ref().ok(),"error":terminal.as_ref().err()}));
            let terminal = terminal?;
            validate_cleanup(&terminal)?;
            if !matches!(scenario, "contract" | "source-availability") {
                need(
                    terminal["engine_calls"] == 0,
                    "browser error scenario dispatched an engine",
                )?;
            }
            let calls = terminal["calls_jsonl"]
                .as_str()
                .ok_or("T03 browser engine-call observations missing")?;
            validate_browser_engine_calls(calls, scenario)?;
            let mut browser = validate_browser(
                &browser_dir,
                &browser?,
                scenario,
                engine,
                &fixture.base_url,
                &client_sha,
            )?;
            if scenario == "contract" {
                let artifacts = browser["receipt"]["artifacts"]
                    .as_array()
                    .ok_or("T03 browser date-roundtrip artifact inventory missing")?;
                let view_parity =
                    observed_contract_artifact(&browser_dir, artifacts, "public-view-parity")?;
                validate_public_view_parity(&view_parity, calls, &fixture.base_url)?;
                let contrast = observed_contract_artifact(&browser_dir, artifacts, "contrast")?;
                validate_contrast(&browser_dir, &contrast, artifacts)?;
                let date_artifacts: Vec<_> = artifacts
                    .iter()
                    .filter(|artifact| artifact["kind"] == "date-roundtrip")
                    .collect();
                need(
                    date_artifacts.len() == 1,
                    "contract browser must retain one date-roundtrip artifact",
                )?;
                let (path, raw) = owned_file(
                    &browser_dir,
                    date_artifacts[0]["path"]
                        .as_str()
                        .ok_or("T03 date-roundtrip artifact path missing")?,
                    2 * 1024 * 1024,
                )?;
                let date_roundtrip: Value =
                    serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
                validate_date_roundtrip_evidence(
                    &date_roundtrip,
                    &fixture.base_url,
                    &browser_dir,
                    artifacts,
                )?;
                let call_validation =
                    validate_date_roundtrip_call_log(calls, &date_roundtrip, &fixture.base_url)?;
                browser["date_roundtrip_artifact"] = json!({
                    "path":path,
                    "sha256":hash(&raw),
                    "bytes":raw.len(),
                    "evidence":date_roundtrip,
                    "call_log":call_validation
                });
            }
            browser_rows.push(json!({"scenario":scenario,"engine":engine,"source_sha256":source_sha,"startup":fixture.startup,"terminal":terminal,"browser":browser}));
        }
    }
    let negative = controls(&browser_rows, &source_sha)?;
    need(
        sources(root)? == before && hash(&regular(&binary, 256 * 1024 * 1024)?) == binary_sha,
        "source or executed fixture image changed during gate",
    )?;
    records.push(json!({"plan":"T03","role":"native-browser-acceptance","source_inputs":before,"source_sha256":source_sha,"server_binary":{"path":binary,"sha256":binary_sha},"http_tests":HTTP_TESTS,"http_receipts":http_receipt_count,"http_processes":http_process_count,"browser_scenarios":browser_rows,"controls":negative,"evidence_directory":run,"scope":"real native HTTP plus deterministic Chromium and Firefox browser journeys and measured synthetic budgets; actual Safari, manual visual/assistive technology and 200% zoom acceptance remain separate"}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        CLIENT, HANDOFF_SAMPLE_IDS, PROTECTED_WORKFLOW, RETAINED_FORMATTER_CHECKS,
        SOURCE_ASSERTIONS, SOURCE_SUCCESSOR_CROSSWALK, browser_failure_timing_record,
        contract_page_uses_desktop_viewport, contract_region, contrast_ratio, formatter_completion,
        hash, observed_contract_artifact, read_contrast_capture, retained_formatter_comparisons,
        roundtrip_controls, roundtrip_html_proof, roundtrip_machine_document,
        roundtrip_request_key, source_availability_evidence, source_bytes,
        source_successor_crosswalk_controls, validate_browser_engine_calls, validate_budgets,
        validate_contrast_sample, validate_date_roundtrip_call_log,
        validate_date_roundtrip_machine_proof, validate_engine_call, validate_handoff_evidence,
        validate_http_error_evidence, validate_source_assertion_inventory,
        validate_source_successor_crosswalk, validate_synthetic_media_response,
    };
    use serde_json::{Value, json};
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };
    use url::Url;

    fn source_crosswalk_inputs() -> (Value, Value) {
        (
            serde_json::from_slice(SOURCE_ASSERTIONS).unwrap(),
            serde_json::from_slice(SOURCE_SUCCESSOR_CROSSWALK).unwrap(),
        )
    }

    #[test]
    fn validator_controls_match_registered_inventories() {
        super::validator_controls().unwrap();
    }

    #[test]
    fn source_successor_crosswalk_binds_all_rows_and_current_contracts() {
        let (manifest, crosswalk) = source_crosswalk_inputs();
        let evidence =
            validate_source_successor_crosswalk(&manifest, &crosswalk, PROTECTED_WORKFLOW)
                .expect("crosswalk must match immutable inventory and current T03 contracts");
        assert_eq!(evidence["row_count"], 98);
        assert_eq!(evidence["original_assertions_accepted"], 0);
        assert_eq!(
            evidence["dispositions"],
            json!({
                "candidate_native_test_or_gate": 51,
                "candidate_browser_journey": 26,
                "candidate_http_literal_observation": 21,
            })
        );
        assert_eq!(
            evidence["source_availability_successors"]
                .as_array()
                .unwrap()
                .len(),
            9
        );
        assert_eq!(
            evidence["direct_renderer_successors"]
                .as_array()
                .unwrap()
                .len(),
            39
        );
        assert_eq!(
            evidence["active_literal_comparisons"]
                .as_array()
                .unwrap()
                .len(),
            21
        );
        let controls =
            source_successor_crosswalk_controls(&manifest, &crosswalk, PROTECTED_WORKFLOW)
                .expect("crosswalk negative controls must reject known drift");
        assert_eq!(controls["negative_controls"].as_array().unwrap().len(), 27);
    }

    #[test]
    fn handoff_sample_ids_bind_to_their_actual_browser_journeys() {
        let expected = [
            "results-normal.search",
            "empty-date-controls.apply-filters",
            "page-two-history.initial-search",
            "page-two-history.next-page",
            "page-two-history.previous-page",
            "page-two-history.refine-search",
            "keyboard-only.keyboard-search",
        ];
        assert_eq!(HANDOFF_SAMPLE_IDS, expected);

        let runner = std::str::from_utf8(source_bytes(CLIENT).unwrap()).unwrap();
        let contract = contract_region(runner).unwrap();
        let identities = [
            ("results-normal", "results-normal.search"),
            ("empty-date-controls", "empty-date-controls.apply-filters"),
            ("page-two-history", "page-two-history.initial-search"),
            ("page-two-history", "page-two-history.next-page"),
            ("page-two-history", "page-two-history.previous-page"),
            ("page-two-history", "page-two-history.refine-search"),
            ("keyboard-only", "keyboard-only.keyboard-search"),
        ];
        for (journey, id) in identities {
            let marker = format!("await check('{journey}', async () => {{");
            let start = contract
                .find(&marker)
                .unwrap_or_else(|| panic!("registered browser journey missing: {journey}"));
            let remainder = &contract[start + marker.len()..];
            let end = remainder
                .find("\n  await check(")
                .unwrap_or(remainder.len());
            assert!(
                remainder[..end].contains(&format!("'{id}'")),
                "handoff sample {id} is not recorded inside journey {journey}"
            );
            assert_eq!(
                contract.matches(&format!("'{id}'")).count(),
                1,
                "handoff sample ID must be unique: {id}"
            );
        }
    }

    #[test]
    fn desktop_viewport_must_bind_to_contract_page_setup() {
        let runner = String::from_utf8(source_bytes(CLIENT).unwrap().to_vec()).unwrap();
        let contract = contract_region(&runner).unwrap();
        assert!(contract_page_uses_desktop_viewport(contract));

        let wrong_context = runner.replacen(
            "const context = await newContext({ viewport: { width: 1440, height: 900 } });",
            "const context = await newContext({ viewport: { width: 1280, height: 720 } });",
            1,
        );
        let decoy = format!(
            "{wrong_context}\nasync function unrelatedViewport() {{\n  return newContext({{ viewport: {{ width: 1440, height: 900 }} }});\n}}\n"
        );
        assert!(decoy.contains("viewport: { width: 1440, height: 900 }"));
        assert!(!contract_page_uses_desktop_viewport(
            contract_region(&decoy).unwrap()
        ));
    }

    #[test]
    fn source_successor_crosswalk_rejects_row_and_link_drift() {
        let (manifest, baseline) = source_crosswalk_inputs();
        let reject = |mutant: Value| {
            assert!(
                validate_source_successor_crosswalk(&manifest, &mutant, PROTECTED_WORKFLOW)
                    .is_err()
            );
        };

        let mut missing = baseline.clone();
        missing["rows"].as_array_mut().unwrap().pop();
        reject(missing);

        let mut duplicate = baseline.clone();
        duplicate["rows"][1]["id"] = duplicate["rows"][0]["id"].clone();
        reject(duplicate);

        let mut unknown = baseline.clone();
        unknown["rows"][0]["id"] = json!("F:L9999");
        reject(unknown);

        let mut classification = baseline.clone();
        classification["rows"][0]["frozen_classification"] =
            json!("reviewed_intentional_difference");
        reject(classification);

        let mut accepted = baseline.clone();
        accepted["rows"][0]["original_assertion_accepted"] = json!(true);
        reject(accepted);

        let mut literal = baseline.clone();
        let row = literal["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L663")
            .unwrap();
        row["links"][0]["binding_id"] = json!("state-local");
        reject(literal);

        let mut test_name = baseline.clone();
        let row = test_name["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L663")
            .unwrap();
        row["links"][0]["producer_test"] = json!("unregistered_test");
        reject(test_name);

        let mut browser_journey = baseline.clone();
        let row = browser_journey["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "B:L52")
            .unwrap();
        row["links"][0]["journey"] = json!("unregistered-journey");
        reject(browser_journey);

        let mut wrong_registered_journey = baseline.clone();
        let row = wrong_registered_journey["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "B:L52")
            .unwrap();
        row["links"][0]["journey"] = json!("page-two-history");
        reject(wrong_registered_journey);

        let mut wrong_viewport = baseline.clone();
        let row = wrong_viewport["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "B:L52")
            .unwrap();
        row["links"][0]["native_viewport"] = json!("1440x900");
        reject(wrong_viewport);

        let mut wrong_size_limit = baseline.clone();
        let row = wrong_size_limit["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L802")
            .unwrap();
        row["links"][0]["limit_bytes"] = json!(51_199);
        reject(wrong_size_limit);

        let mut missing_reason = baseline.clone();
        let row = missing_reason["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L746")
            .unwrap();
        row["disposition"] = json!("unmapped");
        row["links"] = json!([]);
        row["unmapped_reason"] = Value::Null;
        reject(missing_reason);
    }

    #[test]
    fn source_successor_crosswalk_rejects_workflow_and_inventory_drift() {
        let (manifest, baseline) = source_crosswalk_inputs();
        let mut digest = baseline.clone();
        digest["protected_workflow_contract"]["sha256"] = json!("0".repeat(64));
        assert!(
            validate_source_successor_crosswalk(&manifest, &digest, PROTECTED_WORKFLOW).is_err()
        );

        let mut dependency = PROTECTED_WORKFLOW.to_vec();
        let text = String::from_utf8(dependency.clone()).unwrap();
        let changed = text.replacen("- native-t03-browser", "- unrelated-job", 1);
        dependency.clear();
        dependency.extend_from_slice(changed.as_bytes());
        let mut updated_pin = baseline.clone();
        updated_pin["protected_workflow_contract"]["sha256"] = json!(hash(&dependency));
        assert!(
            validate_source_successor_crosswalk(&manifest, &updated_pin, &dependency).is_err(),
            "a digest-correct workflow that drops the required dependency must fail"
        );

        let mut inventory = baseline;
        inventory["source_inventory"]["row_count"] = json!(97);
        assert!(
            validate_source_successor_crosswalk(&manifest, &inventory, PROTECTED_WORKFLOW).is_err()
        );
    }

    #[test]
    fn retained_formatter_predicates_reject_response_and_mapping_drift() {
        let manifest: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        let mut wire: Vec<_> = RETAINED_FORMATTER_CHECKS
            .iter()
            .map(|(group, binding, predicates)| {
                let body = predicates
                    .iter()
                    .filter_map(|(_, present, literal)| present.then_some(*literal))
                    .collect::<Vec<_>>()
                    .join("\n");
                json!({"group":group,"binding":{"id":binding},"observation":{"body":body}})
            })
            .collect();
        let comparisons = retained_formatter_comparisons(&manifest, &wire).unwrap();
        assert_eq!(comparisons.as_array().unwrap().len(), 21);
        let good = wire.clone();
        for (binding, literal, id) in [
            ("landing-form-source", "data-theme-toggle", "F:L534"),
            ("state-groups", "Why this result appeared", "F:L727"),
            ("deny-strict", "role=\"alert\"", "F:L808"),
        ] {
            let mut missing_literal = good.clone();
            let receipt = missing_literal
                .iter_mut()
                .find(|receipt| receipt["binding"]["id"] == binding)
                .unwrap();
            receipt["observation"]["body"] = json!(
                receipt["observation"]["body"]
                    .as_str()
                    .unwrap()
                    .replace(literal, "")
            );
            assert!(
                retained_formatter_comparisons(&manifest, &missing_literal)
                    .unwrap_err()
                    .contains(id)
            );
        }
        let target = wire
            .iter_mut()
            .find(|receipt| receipt["binding"]["id"] == "state-malicious")
            .unwrap();
        let unsafe_body = format!(
            "{} javascript:",
            target["observation"]["body"].as_str().unwrap()
        );
        target["observation"]["body"] = json!(unsafe_body);
        assert!(
            retained_formatter_comparisons(&manifest, &wire)
                .unwrap_err()
                .contains("F:L551")
        );
        wire = good.clone();
        let local = wire
            .iter_mut()
            .find(|receipt| receipt["binding"]["id"] == "state-local")
            .unwrap();
        local["observation"]["body"] = json!("not eligible");
        assert!(
            retained_formatter_comparisons(&manifest, &wire)
                .unwrap_err()
                .contains("F:L748")
        );
        wire = good.clone();
        wire[0]["observation"]["body"] =
            json!(wire[0]["observation"]["body"].as_str().unwrap().replace(
                "data-default-theme=\"darker\"",
                "data-default-theme=\"dark\""
            ));
        assert!(
            retained_formatter_comparisons(&manifest, &wire)
                .unwrap_err()
                .contains("F:L532")
        );
        wire = good.clone();
        wire[0]["observation"]["body"] = json!(
            wire[0]["observation"]["body"]
                .as_str()
                .unwrap()
                .replace("Search <em>SlopSearX.</em>", "")
        );
        assert!(
            retained_formatter_comparisons(&manifest, &wire)
                .unwrap_err()
                .contains("F:L535")
        );
        wire = good.clone();
        wire.push(good[0].clone());
        assert!(
            retained_formatter_comparisons(&manifest, &wire)
                .unwrap_err()
                .contains("duplicate landing-form-source")
        );
        let mut manifest = manifest;
        let row = manifest["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L535")
            .unwrap();
        row["expectation"]["value"] = json!("weakened predicate");
        assert!(
            retained_formatter_comparisons(&manifest, &good)
                .unwrap_err()
                .contains("frozen formatter predicate differs")
        );
    }

    #[test]
    fn source_assertion_inventory_counts_every_row_without_claiming_acceptance() {
        let manifest: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        validate_source_assertion_inventory(&manifest)
            .expect("current source inventory is consistent");
        assert_eq!(manifest["rows"].as_array().unwrap().len(), 98);
        assert_eq!(
            manifest["totals"]["classification_counts"],
            json!({
                "unresolved_fixture_predicate_or_contract_gap": 47,
                "existing_counterpart_candidate": 33,
                "retained_raw_mapping_gap": 18,
                "reviewed_intentional_difference": 0
            })
        );
    }

    #[test]
    fn source_assertion_inventory_rejects_stale_totals_and_false_acceptance() {
        let manifest: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        for pointer in [
            "/totals/assertion_rows",
            "/inventory_assertions/expected_total_rows",
            "/inventory_assertions/expected_unique_row_ids",
            "/totals/classification_counts/existing_counterpart_candidate",
            "/inventory_assertions/expected_classification_counts/existing_counterpart_candidate",
        ] {
            let mut mutant = manifest.clone();
            *mutant.pointer_mut(pointer).unwrap() = json!(999);
            assert!(
                validate_source_assertion_inventory(&mutant).is_err(),
                "{pointer}"
            );
        }
        for (pointer, value) in [
            ("/rows/0/classification", json!("unknown")),
            ("/rows/0/id", json!("")),
            ("/rows/0/original_assertion_accepted", json!(true)),
            ("/rows/0/original_assertion_accepted", Value::Null),
            (
                "/inventory_assertions/require_no_accepted_parity_claims",
                json!(false),
            ),
        ] {
            let mut mutant = manifest.clone();
            *mutant.pointer_mut(pointer).unwrap() = value;
            assert!(
                validate_source_assertion_inventory(&mutant).is_err(),
                "{pointer}"
            );
        }
        let mut duplicate = manifest.clone();
        duplicate["rows"][1]["id"] = duplicate["rows"][0]["id"].clone();
        assert!(validate_source_assertion_inventory(&duplicate).is_err());
        let mut missing_count = manifest.clone();
        missing_count["totals"]["classification_counts"]
            .as_object_mut()
            .unwrap()
            .remove("reviewed_intentional_difference");
        assert!(validate_source_assertion_inventory(&missing_count).is_err());
    }

    struct TestEvidenceDir(PathBuf);

    impl TestEvidenceDir {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock must be after the Unix epoch")
                .as_nanos();
            let temp_root = PathBuf::from(
                std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
                    .expect("SLOPSEARX_TEST_TEMP_ROOT must be configured"),
            );
            assert!(
                temp_root.is_absolute(),
                "configured test temp root must be absolute"
            );
            let temp_root = temp_root
                .canonicalize()
                .expect("configured test temp root must exist");
            let process_temp_root = std::env::temp_dir()
                .canonicalize()
                .expect("process temp root must exist");
            assert_eq!(
                temp_root, process_temp_root,
                "TMPDIR and SLOPSEARX_TEST_TEMP_ROOT must resolve to the same directory"
            );
            let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .expect("workspace root must exist");
            assert!(
                !temp_root.starts_with(&workspace),
                "test temp root must be outside the source checkout"
            );
            let path = temp_root.join(format!("ssx-t03-evidence-{}-{nonce}", std::process::id()));
            fs::create_dir(&path).expect("create owned T03 unit-test directory");
            Self(path)
        }
    }

    impl Drop for TestEvidenceDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).expect("remove owned T03 unit-test directory");
        }
    }

    fn contrast_test_png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        let mut image = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut image, width, height);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::NoCompression);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(pixels).unwrap();
            writer.finish().unwrap();
        }
        image
    }

    fn write_contrast_test_artifact(
        path: &Path,
        kind: &str,
        raw: &[u8],
        width: Option<u32>,
        height: Option<u32>,
    ) -> Value {
        fs::write(path, raw).unwrap();
        json!({"path":path,"kind":kind,"sha256":hash(raw),"bytes":raw.len(),"width":width,"height":height})
    }

    #[test]
    fn json_parity_requires_the_reported_result_count() {
        let result = json!({"title": "Rendered result"});
        let mut view = json!({"results": [result.clone()], "number_of_results": 1});
        assert_eq!(
            super::paired_machine_result(&view, "json").unwrap(),
            &result
        );

        let rejection = "T03 JSON reported result count differs from its result array";
        for malformed in [json!(false), json!(0), json!(2), json!("1")] {
            view["number_of_results"] = malformed;
            assert_eq!(
                super::paired_machine_result(&view, "json").unwrap_err(),
                rejection
            );
        }

        view.as_object_mut().unwrap().remove("number_of_results");
        assert_eq!(
            super::paired_machine_result(&view, "json").unwrap_err(),
            rejection
        );
        assert_eq!(
            super::paired_machine_result(&view, "yaml").unwrap(),
            &result
        );
    }

    #[test]
    fn contrast_rejects_forged_witness_coordinates_and_image_with_fresh_digests() {
        let directory = TestEvidenceDir::new();
        let base = &directory.0;
        let painted_path = base.join("contrast-dark-search-hint-painted.png");
        let background_path = base.join("contrast-dark-search-hint-background.png");
        let receipt_path = base.join("contract.contrast.json");
        let rgb = |values: [u8; 8]| values.into_iter().flat_map(|v| [v; 3]).collect::<Vec<_>>();
        // The first three pixels have about 90% coverage. The fourth is an
        // anti-aliased edge whose painted contrast alone is below 4.5.
        let painted = contrast_test_png(4, 2, &rgb([227, 226, 225, 39, 131, 131, 131, 131]));
        assert!(contrast_ratio([39.; 3], [16.; 3]) < 4.5);
        let black_name = "contrast-dark-search-hint-ink-black.png";
        let white_name = "contrast-dark-search-hint-ink-white.png";
        let black = contrast_test_png(4, 2, &rgb([6, 5, 4, 14, 130, 130, 130, 130]));
        let white = contrast_test_png(4, 2, &rgb([236, 235, 234, 40, 130, 130, 130, 130]));
        let background = contrast_test_png(4, 2, &rgb([60, 50, 40, 16, 130, 130, 130, 130]));
        let mut artifacts = vec![
            write_contrast_test_artifact(
                &painted_path,
                "contrast-capture",
                &painted,
                Some(4),
                Some(2),
            ),
            write_contrast_test_artifact(
                &background_path,
                "contrast-capture",
                &background,
                Some(4),
                Some(2),
            ),
            write_contrast_test_artifact(
                &base.join(black_name),
                "contrast-capture",
                &black,
                Some(4),
                Some(2),
            ),
            write_contrast_test_artifact(
                &base.join(white_name),
                "contrast-capture",
                &white,
                Some(4),
                Some(2),
            ),
        ];
        let witnesses: Vec<_> = [(227, 60), (226, 50), (225, 40)].into_iter().enumerate()
            .map(|(column, (painted, background))| json!({
                "x":10+column, "y":20, "side":null, "painted":[painted,painted,painted], "background":[background,background,background],
                "delta":painted-background, "ratio":contrast_ratio([245.;3], [f64::from(background);3]),
            }))
            .collect();
        let authentic = json!({
            "id":"search-hint", "minimum":4.5, "passes":true, "focus_visible":null, "outline":null,
            "opacity":1., "foreground":[245,245,245], "clip":{"x":10,"y":20,"width":4,"height":2},
            "bounds":{"left":10,"top":20,"right":14,"bottom":22},
            "text_bounds":[{"left":10.25,"top":20,"right":13.75,"bottom":21.25}],
            "images":{"painted":painted_path.file_name().unwrap().to_str().unwrap(),"background":background_path.file_name().unwrap().to_str().unwrap(),"ink-black":black_name,"ink-white":white_name},
            "glyph_pixels":4, "samples":witnesses,
        });
        let check = |sample: &Value, captures: &[Value]| {
            let mut artifacts = captures.to_vec();
            artifacts.push(write_contrast_test_artifact(
                &receipt_path,
                "contrast",
                &serde_json::to_vec(sample).unwrap(),
                None,
                None,
            ));
            let sample = observed_contract_artifact(base, &artifacts, "contrast").unwrap();
            validate_contrast_sample(base, &sample, "dark", "search-hint", &artifacts)
        };
        check(&authentic, &artifacts).unwrap();

        let mut forged = authentic.clone();
        forged["samples"][0]["background"] = json!([61, 61, 61]);
        forged["samples"][0]["delta"] = json!(166);
        forged["samples"][0]["ratio"] = json!(contrast_ratio([245.; 3], [61.; 3]));
        assert!(
            check(&forged, &artifacts)
                .unwrap_err()
                .contains("witness RGB differs")
        );

        let mut forged_coordinate = authentic.clone();
        forged_coordinate["samples"][0]["x"] = json!(13);
        assert!(
            check(&forged_coordinate, &artifacts)
                .unwrap_err()
                .contains("witness RGB differs")
        );

        let mut false_count = authentic.clone();
        false_count["glyph_pixels"] = json!(3);
        assert!(
            check(&false_count, &artifacts)
                .unwrap_err()
                .contains("glyph count")
        );

        let omitted_low_contrast_glyph =
            contrast_test_png(4, 2, &rgb([60, 50, 40, 128, 130, 130, 130, 130]));
        artifacts[1] = write_contrast_test_artifact(
            &background_path,
            "contrast-capture",
            &omitted_low_contrast_glyph,
            Some(4),
            Some(2),
        );
        assert!(
            check(&authentic, &artifacts)
                .unwrap_err()
                .contains("lowest PNG contrast")
        );

        let alternate = contrast_test_png(4, 2, &rgb([229, 226, 225, 39, 131, 131, 131, 131]));
        assert_eq!(alternate.len(), painted.len());
        artifacts[1] = write_contrast_test_artifact(
            &background_path,
            "contrast-capture",
            &background,
            Some(4),
            Some(2),
        );
        artifacts[0] = write_contrast_test_artifact(
            &painted_path,
            "contrast-capture",
            &alternate,
            Some(4),
            Some(2),
        );
        assert_ne!(artifacts[0]["sha256"], hash(&painted));
        assert!(
            check(&authentic, &artifacts)
                .unwrap_err()
                .contains("witness RGB differs")
        );

        // The actual paint is only one byte brighter than its background.
        // Refresh the image and receipt digests and give the report internally
        // consistent ratios for a forged opaque white foreground.
        let faint = contrast_test_png(4, 2, &rgb([61, 51, 41, 17, 131, 131, 131, 131]));
        artifacts[0] = write_contrast_test_artifact(
            &painted_path,
            "contrast-capture",
            &faint,
            Some(4),
            Some(2),
        );
        let mut white_claim = authentic.clone();
        white_claim["foreground"] = json!([255, 255, 255]);
        white_claim["opacity"] = json!(1);
        for (index, value) in [60, 50, 40].into_iter().enumerate() {
            let witness = &mut white_claim["samples"][index];
            let alleged = contrast_ratio([255.; 3], [f64::from(value); 3]);
            assert!(alleged >= 4.5);
            witness["painted"] = json!([value + 1, value + 1, value + 1]);
            witness["delta"] = json!(1);
            witness["ratio"] = json!(alleged);
        }
        assert!(
            check(&white_claim, &artifacts)
                .unwrap_err()
                .contains("effective foreground differs from calibrated glyph")
        );

        let wrong_parent = base.join("duplicate");
        fs::create_dir(&wrong_parent).unwrap();
        artifacts[0] = write_contrast_test_artifact(
            &wrong_parent.join(painted_path.file_name().unwrap()),
            "contrast-capture",
            &painted,
            Some(4),
            Some(2),
        );
        assert!(
            check(&authentic, &artifacts)
                .unwrap_err()
                .contains("expected one owned contrast capture")
        );
    }

    #[test]
    fn contrast_rejects_png_with_a_different_decoded_size_or_excessive_viewport() {
        let directory = TestEvidenceDir::new();
        let base = &directory.0;
        let path = base.join("contrast-test.png");
        let oversized = contrast_test_png(1441, 1, &vec![0; 1441 * 3]);
        for width in [1440, 1441] {
            let artifact = write_contrast_test_artifact(
                &path,
                "contrast-capture",
                &oversized,
                Some(width),
                Some(1),
            );
            assert!(
                read_contrast_capture(base, &[artifact], "contrast-test.png", u64::from(width), 1)
                    .err()
                    .unwrap()
                    .contains("PNG dimensions differ")
            );
        }
    }

    #[test]
    fn formatter_completion_authenticates_the_owned_process_receipt() {
        let directory = TestEvidenceDir::new();
        let base = &directory.0;
        let process_dir = base.join("t03-source-availability-1-2");
        fs::create_dir_all(&process_dir).unwrap();
        let receipt_path = process_dir.join("formatter-source-availability.json");
        let receipt = json!({"schema":"T03_DIRECT_FORMATTER_INPUT_RECEIPT_V1"});
        let raw = serde_json::to_vec(&receipt).unwrap();
        fs::write(&receipt_path, &raw).unwrap();
        let marker = json!({"path":receipt_path,"sha256":hash(&raw)});
        let line = format!(
            "test malicious_optional_empty_partial_and_unavailable_states_are_truthful ... T03_FORMATTER_RECEIPT {}\n",
            serde_json::to_string(&marker).unwrap()
        );
        let (observed, digest) = formatter_completion(base, &process_dir, &line).unwrap();
        assert_eq!(observed, receipt);
        assert_eq!(digest, hash(&raw));
        assert!(formatter_completion(base, &process_dir, &format!("{line}{line}")).is_err());

        let mut wrong_digest = marker.clone();
        wrong_digest["sha256"] = json!("0".repeat(64));
        let wrong_digest_output = format!(
            "T03_FORMATTER_RECEIPT {}\n",
            serde_json::to_string(&wrong_digest).unwrap()
        );
        assert!(formatter_completion(base, &process_dir, &wrong_digest_output).is_err());

        let other_dir = base.join("t03-other-process-1-2");
        fs::create_dir_all(&other_dir).unwrap();
        let escaped_path = other_dir.join("formatter-source-availability.json");
        fs::write(&escaped_path, &raw).unwrap();
        let escaped_marker = json!({"path":escaped_path,"sha256":hash(&raw)});
        let escaped_output = format!(
            "T03_FORMATTER_RECEIPT {}\n",
            serde_json::to_string(&escaped_marker).unwrap()
        );
        assert!(formatter_completion(base, &process_dir, &escaped_output).is_err());
    }

    #[test]
    fn failed_browser_receipt_retains_raw_handoff_samples_with_digest_binding() {
        let directory = TestEvidenceDir::new();
        let browser_dir = directory.0.join("browser");
        fs::create_dir_all(&browser_dir).unwrap();
        let receipt_path = browser_dir.join("contract.browser-receipt.json");
        let mut budgets = passing_budgets();
        budgets["handoff_evidence"]["samples"][6]["duration_ms"] = json!(194.4);
        budgets["handoff_evidence"]["samples"][6]["dom_content_loaded_event_end_ms"] = json!(300.4);
        budgets["handoff_p95_ms"]["observed"] = json!(194.4);
        budgets["handoff_p95_ms"]["pass"] = json!(false);
        let receipt = json!({
            "schema":"T03_BROWSER_V2",
            "scenario":"contract",
            "base_url":"http://127.0.0.1:4321",
            "client_sha256":"a".repeat(64),
            "browser":{"name":"chromium"},
            "budgets":budgets
        });
        let raw = serde_json::to_vec(&receipt).unwrap();
        fs::write(&receipt_path, &raw).unwrap();
        let completion = json!({
            "scenario":"contract",
            "receipt":receipt_path.to_string_lossy(),
            "sha256":hash(&raw)
        });
        let stdout = format!(
            "T03_BROWSER_COMPLETION {}\n",
            serde_json::to_string(&completion).unwrap()
        );

        let record = browser_failure_timing_record(
            &browser_dir,
            &stdout,
            "contract",
            "chromium",
            "http://127.0.0.1:4321",
            &"a".repeat(64),
        );
        assert_eq!(record["completion_matches_receipt"], true);
        assert_eq!(record["receipt_identity_matches"], true);
        assert_eq!(record["handoff_validation"]["valid"], true);
        assert_eq!(record["handoff_validation"]["recomputed_p95_ms"], 194.4);
        assert_eq!(
            record["handoff_evidence"]["samples"]
                .as_array()
                .unwrap()
                .len(),
            7
        );
        assert!(validate_budgets("contract", "chromium", &receipt["budgets"]).is_err());

        let incomplete_dir = directory.0.join("incomplete");
        fs::create_dir_all(&incomplete_dir).unwrap();
        let incomplete_path = incomplete_dir.join("contract.browser-receipt.json");
        let mut incomplete = receipt;
        incomplete["budgets"]["handoff_evidence"]["samples"]
            .as_array_mut()
            .unwrap()
            .pop();
        let incomplete_raw = serde_json::to_vec(&incomplete).unwrap();
        fs::write(&incomplete_path, &incomplete_raw).unwrap();
        let incomplete_completion = json!({
            "scenario":"contract",
            "receipt":incomplete_path.to_string_lossy(),
            "sha256":hash(&incomplete_raw)
        });
        let incomplete_stdout = format!(
            "T03_BROWSER_COMPLETION {}\n",
            serde_json::to_string(&incomplete_completion).unwrap()
        );
        let incomplete_record = browser_failure_timing_record(
            &incomplete_dir,
            &incomplete_stdout,
            "contract",
            "chromium",
            "http://127.0.0.1:4321",
            &"a".repeat(64),
        );
        assert_eq!(incomplete_record["completion_matches_receipt"], true);
        assert_eq!(incomplete_record["handoff_validation"]["valid"], false);
        assert_eq!(
            incomplete_record["handoff_evidence"]["samples"]
                .as_array()
                .unwrap()
                .len(),
            6
        );
    }

    fn roundtrip_url(
        query: &str,
        page: u64,
        date_from: Option<&str>,
        date_to: Option<&str>,
    ) -> String {
        let mut url = Url::parse("http://127.0.0.1:4321/search").expect("fixture URL");
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("q", query);
            pairs.append_pair("engines", "openalex");
            pairs.append_pair("pageno", &page.to_string());
            if let Some(value) = date_from {
                pairs.append_pair("date_from", value);
            }
            if let Some(value) = date_to {
                pairs.append_pair("date_to", value);
            }
        }
        url.to_string()
    }

    fn rendered_controls(query: &str, date_from: Option<&str>, date_to: Option<&str>) -> Value {
        json!({
            "query": query,
            "date_from": date_from.unwrap_or(""),
            "date_to": date_to.unwrap_or(""),
            "date_from_type": "date",
            "date_to_type": "date",
            "date_from_valid": true,
            "date_to_valid": true
        })
    }

    fn rendered_proof(date_from: Option<&str>, date_to: Option<&str>) -> Value {
        let row = |name: &str, value: Option<&str>| {
            value.map_or(
                Value::Null,
                |value| json!({"status":"enforced", "text":format!("{name}: {value}")}),
            )
        };
        json!({
            "date_from": row("date_from", date_from),
            "date_to": row("date_to", date_to)
        })
    }

    fn machine_response_fixture(
        directory: &Path,
        relative_path: &str,
        content_type: &str,
        bytes: &[u8],
    ) -> (Value, Vec<Value>) {
        let absolute_path = directory.join(relative_path).to_string_lossy().into_owned();
        fs::write(&absolute_path, bytes).expect("write owned machine response");
        let digest = hash(bytes);
        let observation = json!({
            "content_type": content_type,
            "body_path": absolute_path.clone(),
            "body_sha256": digest,
            "body_bytes": bytes.len()
        });
        let artifacts = vec![json!({
            "kind": "date-roundtrip-machine-response",
            "path": absolute_path,
            "sha256": digest,
            "bytes": bytes.len(),
            "content_type": content_type
        })];
        (observation, artifacts)
    }

    fn call_line(
        query: &str,
        engine: &str,
        page: u64,
        date_from: Option<&str>,
        date_to: Option<&str>,
    ) -> String {
        json!({
            "query": query,
            "engine": engine,
            "page": page,
            "date_from": date_from,
            "date_to": date_to
        })
        .to_string()
    }

    pub(super) fn passing_budgets() -> Value {
        let handoff_durations = [10.0, 20.0, 30.0, 40.0, 50.0, 55.0, 60.0];
        let handoff_samples: Vec<_> = HANDOFF_SAMPLE_IDS
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let response_end = 100.0 + index as f64;
                let duration = handoff_durations[index];
                json!({
                    "id":id,
                    "order":index + 1,
                    "response_end_ms":response_end,
                    "dom_content_loaded_event_end_ms":response_end + duration,
                    "duration_ms":duration
                })
            })
            .collect();
        let readiness = || {
            let snapshot = || {
                json!({
                    "connected": true,
                    "visible": true,
                    "enabled": true,
                    "center_hit_target": true,
                    "bounds": {"x": 10.0, "y": 20.0, "width": 80.0, "height": 30.0}
                })
            };
            json!({
                "ready": true,
                "frames_observed": 2,
                "visibility": "visible",
                "initial": snapshot(),
                "frame_snapshots": [snapshot(), snapshot()],
                "final": snapshot(),
                "rect_stable": true,
                "browser_ready_ms": 20.0,
                "bring_to_front_ms": 1.0,
                "bring_to_front_error": null,
                "trial_click_ms": 2.0,
                "trial_click_passed": true,
                "trial_click_error": null,
                "elapsed_ms": 24.0,
                "acceptance_budget_ms": 16000.0,
                "timeout_ms": 5000,
                "error": null
            })
        };
        let transient_movement = || {
            let mut evidence = readiness();
            evidence["ready"] = json!(false);
            evidence["frame_snapshots"][0]["bounds"]["x"] = json!(11.0);
            evidence["rect_stable"] = json!(false);
            evidence["acceptance_budget_ms"] = json!(21000.0);
            evidence
        };
        json!({
            "profile": "synthetic offline T03 fixture; Chromium; Fast 3G emulation",
            "html_uncompressed_bytes": {"observed": 1024.0, "limit": 51200.0, "pass": true},
            "html_gzip_bytes": {"observed": 256.0, "limit": 15360.0, "pass": true},
            "css_js_uncompressed_bytes": {"observed": 512.0, "limit": 30720.0, "pass": true},
            "fcp_ms": {"observed": 900.0, "limit": 1500.0, "pass": true},
            "cls": {"observed": 0.01, "limit": 0.1, "pass": true},
            "cls_samples": {"landing": 0.01, "results": 0.02, "result_settle_ms": 250},
            "interaction_p95_ms": {"observed": 40.0, "limit": 100.0, "pass": true},
            "interaction_evidence": {
                "definition": "trusted-event-timestamp-to-state-and-next-frame-v1",
                "samples": [
                    {"id":"theme", "event":"click", "trusted":true, "state_observed":true, "duration_ms":40.0, "driver_ms":100.0},
                    {"id":"theme-storage-blocked", "event":"click", "trusted":true, "state_observed":true, "duration_ms":30.0, "driver_ms":100.0},
                    {"id":"disclosure", "event":"keydown", "trusted":true, "state_observed":true, "duration_ms":20.0, "driver_ms":100.0},
                    {"id":"focus", "event":"keydown", "trusted":true, "state_observed":true, "duration_ms":10.0, "driver_ms":100.0}
                ],
                "controls": {
                    "fast_ms":20.0,
                    "slow_ms":150.0,
                    "transient_bounds_rejected":true,
                    "transient_bounds_evidence":transient_movement(),
                    "transient_bounds_restore_error":null,
                    "absent_input_rejected":true,
                    "absent_state_rejected":true,
                    "untrusted_input_rejected":true,
                    "cleanup_error":null,
                    "pre_input":[
                        {
                            "control":"fast trusted click",
                            "setup_ms":0.0,
                            "readiness":readiness(),
                            "action_started":true,
                            "action_completed":true,
                            "action_driver_ms":40.0,
                            "error":null
                        },
                        {
                            "control":"slow trusted click",
                            "setup_ms":1.0,
                            "readiness":readiness(),
                            "action_started":true,
                            "action_completed":true,
                            "action_driver_ms":45.0,
                            "error":null
                        }
                    ]
                }
            },
            "handoff_p95_ms": {"observed": 60.0, "limit": 150.0, "pass": true},
            "handoff_evidence": {
                "definition":"navigation-dom-content-loaded-minus-response-end-v1",
                "samples":handoff_samples
            }
        })
    }

    #[test]
    fn synthetic_media_response_requires_the_source_parity_fixture_url() {
        let current = json!({
            "url": "https://cdn.example.com/thumb.jpg",
            "status": 200,
            "content_type": "image/svg+xml",
            "purpose": "offline T03 media thumbnail"
        });
        validate_synthetic_media_response(&current).expect("candidate media URL must validate");

        let obsolete = json!({
            "url": "https://example.org/image-thumb.jpg",
            "status": 200,
            "content_type": "image/svg+xml",
            "purpose": "offline T03 media thumbnail"
        });
        let error = validate_synthetic_media_response(&obsolete).expect_err("old URL must fail");
        assert!(
            error.contains("synthetic media response identity differs"),
            "{error}"
        );
    }

    #[test]
    fn budget_failure_names_the_measured_value_and_limit() {
        let mut budgets = passing_budgets();
        budgets["fcp_ms"]["observed"] = json!(2000.0);
        budgets["fcp_ms"]["pass"] = json!(false);
        let error = validate_budgets("contract", "chromium", &budgets).expect_err("must fail");
        assert!(error.contains("fcp_ms"), "{error}");
        assert!(error.contains("observed=2000"), "{error}");
        assert!(error.contains("limit=1500"), "{error}");
    }

    #[test]
    fn cls_sample_failure_names_the_sample_and_value() {
        let mut budgets = passing_budgets();
        budgets["cls_samples"]["results"] = json!(0.5);
        let error = validate_budgets("contract", "chromium", &budgets).expect_err("must fail");
        assert!(error.contains("results CLS"), "{error}");
        assert!(error.contains("observed=0.5"), "{error}");
    }

    #[test]
    fn passing_budgets_validate() {
        validate_budgets("contract", "chromium", &passing_budgets()).expect("budgets pass");
        let non_profiled = json!({
            "handoff_evidence":passing_budgets()["handoff_evidence"]
        });
        validate_budgets("contract", "firefox", &non_profiled)
            .expect("non-profiled journey has evidence but no budget claim");
    }

    #[test]
    fn handoff_evidence_rejects_omitted_malformed_and_forged_samples() {
        let valid = passing_budgets();
        let evidence = &valid["handoff_evidence"];
        assert_eq!(
            validate_handoff_evidence("contract", evidence).unwrap(),
            Some(60.0)
        );

        let mut fractional_timing = evidence.clone();
        fractional_timing["samples"][0]["response_end_ms"] = json!(124.1);
        fractional_timing["samples"][0]["dom_content_loaded_event_end_ms"] = json!(124.3);
        fractional_timing["samples"][0]["duration_ms"] = json!(0.2);
        validate_handoff_evidence("contract", &fractional_timing)
            .expect("fractional JSON timings tolerate only subtraction roundoff");
        fractional_timing["samples"][0]["duration_ms"] = json!(0.21);
        assert!(validate_handoff_evidence("contract", &fractional_timing).is_err());

        let mut omitted = evidence.clone();
        omitted["samples"].as_array_mut().unwrap().pop();
        assert!(validate_handoff_evidence("contract", &omitted).is_err());

        for (pointer, value) in [
            ("/samples/0/id", json!("unrelated-search")),
            ("/samples/0/order", json!(2)),
            ("/samples/0/response_end_ms", Value::Null),
            ("/samples/0/dom_content_loaded_event_end_ms", json!(99.0)),
            ("/samples/0/duration_ms", json!(11.0)),
        ] {
            let mut malformed = evidence.clone();
            *malformed.pointer_mut(pointer).unwrap() = value;
            assert!(
                validate_handoff_evidence("contract", &malformed).is_err(),
                "{pointer}"
            );
        }

        let mut forged_p95 = valid.clone();
        forged_p95["handoff_p95_ms"]["observed"] = json!(1.0);
        assert!(validate_budgets("contract", "chromium", &forged_p95).is_err());

        let mut failed_budget = valid.clone();
        failed_budget["handoff_evidence"]["samples"][6]["duration_ms"] = json!(194.4);
        failed_budget["handoff_evidence"]["samples"][6]["dom_content_loaded_event_end_ms"] =
            json!(300.4);
        assert_eq!(
            validate_handoff_evidence("contract", &failed_budget["handoff_evidence"]).unwrap(),
            Some(194.4)
        );
        failed_budget["handoff_p95_ms"]["observed"] = json!(194.4);
        failed_budget["handoff_p95_ms"]["pass"] = json!(false);
        assert!(validate_budgets("contract", "chromium", &failed_budget).is_err());
    }

    #[test]
    fn readiness_aggregate_elapsed_uses_distinct_inclusive_acceptance_budgets() {
        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["elapsed_ms"] =
            json!(16000.0);
        validate_budgets("contract", "chromium", &budgets)
            .expect("ordinary readiness accepts its inclusive 16 second total");

        for elapsed in [16000.0001, 1_000_000_000.0] {
            let mut budgets = passing_budgets();
            budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["elapsed_ms"] =
                json!(elapsed);
            let error = validate_budgets("contract", "chromium", &budgets)
                .expect_err("ordinary readiness must reject aggregate elapsed over budget");
            assert!(error.contains("aggregate elapsed"), "{error}");
        }

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["transient_bounds_evidence"]["elapsed_ms"] =
            json!(21000.0);
        validate_budgets("contract", "chromium", &budgets)
            .expect("transient control accepts its inclusive 21 second total");

        for elapsed in [21000.0001, 1_000_000_000.0] {
            let mut budgets = passing_budgets();
            budgets["interaction_evidence"]["controls"]["transient_bounds_evidence"]["elapsed_ms"] =
                json!(elapsed);
            let error = validate_budgets("contract", "chromium", &budgets)
                .expect_err("transient readiness must reject aggregate elapsed over budget");
            assert!(error.contains("aggregate elapsed"), "{error}");
        }

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["acceptance_budget_ms"] =
            json!(21000.0);
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["elapsed_ms"] =
            json!(21000.0);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("ordinary readiness must not borrow transient setup allowance");
        assert!(error.contains("aggregate elapsed"), "{error}");
    }

    #[test]
    fn trusted_click_readiness_requires_frames_and_hit_test_evidence() {
        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["transient_bounds_restore_error"] =
            json!("restore failed");
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("transient restoration failure must reject the receipt");
        assert!(error.contains("restoration failed"), "{error}");

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["frames_observed"] =
            json!(1);
        let error =
            validate_budgets("contract", "chromium", &budgets).expect_err("one frame must fail");
        assert!(error.contains("trusted-click readiness"), "{error}");

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][1]["readiness"]["final"]["center_hit_target"] =
            json!(false);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("occluded target must fail");
        assert!(error.contains("DOM snapshot"), "{error}");

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["cleanup_error"] =
            json!("browser close failed");
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("browser cleanup failure must fail");
        assert!(error.contains("browser cleanup failed"), "{error}");
    }

    #[test]
    fn trusted_click_readiness_recomputes_bounds_and_actionability() {
        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["frame_snapshots"]
            [0]["bounds"]["x"] = json!(11.0);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("intermediate movement must fail even when the final sample returns");
        assert!(error.contains("bounds changed"), "{error}");

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][1]["readiness"]["final"]["bounds"]
            ["x"] = json!(11.0);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("contradictory final bounds must fail");
        assert!(error.contains("bounds changed"), "{error}");

        for field in ["x", "y", "width", "height"] {
            let mut budgets = passing_budgets();
            let initial = budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]
                ["initial"]["bounds"][field]
                .as_f64()
                .expect("fixture bounds are numeric");
            budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["frame_snapshots"]
                [0]["bounds"][field] = json!(initial + 0.5);
            validate_budgets("contract", "chromium", &budgets)
                .expect("0.5 pixel tolerance is inclusive");

            let mut budgets = passing_budgets();
            let initial = budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]
                ["initial"]["bounds"][field]
                .as_f64()
                .expect("fixture bounds are numeric");
            budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["frame_snapshots"]
                [0]["bounds"][field] = json!(initial + 0.5001);
            let error = validate_budgets("contract", "chromium", &budgets)
                .expect_err("movement beyond tolerance must fail");
            assert!(error.contains("bounds changed"), "{error}");
        }

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["frame_snapshots"]
            [0]["bounds"]["x"] = json!(10.4);
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["frame_snapshots"]
            [1]["bounds"]["x"] = json!(10.8);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("cumulative drift from initial must fail");
        assert!(error.contains("bounds changed"), "{error}");

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["frame_snapshots"]
            [0]["visible"] = json!(false);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("intermediate invisibility must fail");
        assert!(error.contains("DOM snapshot"), "{error}");

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["readiness"]["frame_snapshots"] =
            json!([]);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("missing frame snapshots must fail");
        assert!(error.contains("exactly two"), "{error}");

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["transient_bounds_evidence"]["trial_click_passed"] =
            json!(false);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("unrelated trial-click failure must not satisfy the movement control");
        assert!(error.contains("successful readiness setup"), "{error}");

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["transient_bounds_evidence"]["frame_snapshots"]
            [0]["bounds"]["x"] = json!(10.0);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("stable snapshots must not satisfy the movement control");
        assert!(error.contains("one moved frame"), "{error}");

        let mut budgets = passing_budgets();
        budgets["interaction_evidence"]["controls"]["pre_input"][0]["interaction_ms"] = json!(20.0);
        let error = validate_budgets("contract", "chromium", &budgets)
            .expect_err("duplicated phase sample must fail the exact schema");
        assert!(error.contains("fields differ"), "{error}");
    }

    #[test]
    fn date_roundtrip_request_requires_unique_loopback_query_scope_and_bounds() {
        let base = "http://127.0.0.1:4321";
        let valid = roundtrip_url(
            "t03-roundtrip-browser",
            2,
            Some("2024-02-29"),
            Some("2024-03-01"),
        );
        assert_eq!(
            roundtrip_request_key(&valid, base).expect("valid scoped request"),
            (
                "t03-roundtrip-browser".into(),
                2,
                Some("2024-02-29".into()),
                Some("2024-03-01".into())
            )
        );
        let blank = format!(
            "{}&date_from=&date_to=",
            roundtrip_url("t03-roundtrip-browser", 1, None, None)
        );
        assert_eq!(
            roundtrip_request_key(&blank, base).expect("blank bounds normalize to absent"),
            ("t03-roundtrip-browser".into(), 1, None, None)
        );
        for invalid in [
            format!("{valid}&date_from=2024-02-29"),
            format!("{valid}&engines=brave"),
            format!("{valid}&pageno=0"),
            roundtrip_url("t03-roundtrip-browser", 0, None, None),
            valid.replace("127.0.0.1:4321", "127.0.0.1:4322"),
            valid.replace("t03-roundtrip-browser", "ordinary-query"),
        ] {
            assert!(
                roundtrip_request_key(&invalid, base).is_err(),
                "accepted {invalid}"
            );
        }
    }

    #[test]
    fn date_roundtrip_controls_and_optional_html_proof_are_truthful() {
        for (date_from, date_to) in [
            (None, None),
            (Some("2024-02-29"), None),
            (None, Some("2024-02-29")),
            (Some("2024-02-29"), Some("2024-02-29")),
        ] {
            roundtrip_controls(
                &rendered_controls("t03-roundtrip-browser", date_from, date_to),
                "t03-roundtrip-browser",
                date_from,
                date_to,
            )
            .expect("visible valid controls match the request");
            roundtrip_html_proof(&rendered_proof(date_from, date_to), date_from, date_to)
                .expect("proof rows match present bounds and omit absent bounds");
        }

        let mut wrong_type = rendered_controls("t03-roundtrip-browser", None, None);
        wrong_type["date_from_type"] = json!("text");
        assert!(roundtrip_controls(&wrong_type, "t03-roundtrip-browser", None, None).is_err());
        let mut invalid_control = rendered_controls("t03-roundtrip-browser", None, None);
        invalid_control["date_to_valid"] = json!(false);
        assert!(roundtrip_controls(&invalid_control, "t03-roundtrip-browser", None, None).is_err());
        assert!(
            roundtrip_html_proof(&rendered_proof(Some("2024-02-29"), None), None, None).is_err()
        );
        assert!(
            roundtrip_html_proof(
                &rendered_proof(Some("2024-02-28"), None),
                Some("2024-02-29"),
                None
            )
            .is_err()
        );
    }

    #[test]
    fn date_roundtrip_machine_documents_parse_owned_json_and_yaml_bytes() {
        let directory = TestEvidenceDir::new();
        let proof = json!({
            "status":"enforced",
            "requested":{"date_from":"2024-02-29","date_to":"2024-02-29"},
            "applied":{"date_from":"2024-02-29","date_to":"2024-02-29"},
            "enforced_by":["upstream:openalex"]
        });
        let json_body = json!({"meta":{"date_filter":proof}}).to_string();
        let (json_observation, json_artifacts) = machine_response_fixture(
            &directory.0,
            "date-roundtrip.json",
            "application/json; charset=utf-8",
            json_body.as_bytes(),
        );
        let decoded_json =
            roundtrip_machine_document(&json_observation, "json", &directory.0, &json_artifacts)
                .expect("decode the retained JSON response");
        let decoded_proof = &decoded_json["meta"]["date_filter"];
        validate_date_roundtrip_machine_proof(decoded_proof)
            .expect("decoded JSON contains the required bounded-date proof");
        for (pointer, invalid) in [
            ("/status", json!("unsupported")),
            ("/requested/date_from", json!("2024-02-28")),
            ("/applied/date_to", json!("2024-03-01")),
            ("/enforced_by", json!(["local:openalex"])),
        ] {
            let mut altered = decoded_proof.clone();
            *altered.pointer_mut(pointer).expect("proof field exists") = invalid;
            assert!(
                validate_date_roundtrip_machine_proof(&altered).is_err(),
                "accepted {pointer}"
            );
        }

        let yaml_body = concat!(
            "---\n",
            "meta:\n",
            "  date_filter:\n",
            "    status: enforced\n",
            "    requested:\n",
            "      date_from: \"2024-02-29\"\n",
            "      date_to: \"2024-02-29\"\n",
            "    applied:\n",
            "      date_from: \"2024-02-29\"\n",
            "      date_to: \"2024-02-29\"\n",
            "    enforced_by:\n",
            "      - upstream:openalex\n",
            "---\n",
            "## Results Summary\n",
            "\n",
            "Two bounded results.\n",
        )
        .as_bytes();
        let (yaml_observation, yaml_artifacts) = machine_response_fixture(
            &directory.0,
            "date-roundtrip.yaml.md",
            "text/vnd.yaml+markdown; charset=utf-8",
            yaml_body,
        );
        let decoded_yaml =
            roundtrip_machine_document(&yaml_observation, "yaml", &directory.0, &yaml_artifacts)
                .expect("decode the retained YAML front matter");
        validate_date_roundtrip_machine_proof(&decoded_yaml["meta"]["date_filter"])
            .expect("decoded YAML contains the required bounded-date proof");

        let mut mismatched_artifact = json_artifacts.clone();
        mismatched_artifact[0]["content_type"] = json!("text/plain");
        assert!(
            roundtrip_machine_document(
                &json_observation,
                "json",
                &directory.0,
                &mismatched_artifact
            )
            .is_err()
        );
        let mut altered_digest = json_observation;
        altered_digest["body_sha256"] = json!("0".repeat(64));
        assert!(
            roundtrip_machine_document(&altered_digest, "json", &directory.0, &json_artifacts)
                .is_err()
        );
    }

    #[test]
    fn date_roundtrip_call_log_matches_navigation_multiset_and_rejects_drift() {
        let base = "http://127.0.0.1:4321";
        let states = [
            ("t03-roundtrip-browser", 1, None, None, 2),
            (
                "t03-roundtrip-browser",
                2,
                Some("2024-02-29"),
                Some("2024-02-29"),
                1,
            ),
            ("t03-roundtrip-browser", 1, Some("2024-02-29"), None, 1),
            ("t03-roundtrip-browser", 1, None, Some("2024-02-29"), 1),
            (
                "t03-roundtrip-browser",
                1,
                Some("2024-02-29"),
                Some("2024-02-29"),
                1,
            ),
            (
                "t03-roundtrip-refined",
                1,
                Some("2024-02-29"),
                Some("2024-02-29"),
                4,
            ),
            (
                "t03-roundtrip-refined",
                2,
                Some("2024-02-29"),
                Some("2024-02-29"),
                2,
            ),
            (
                "t03-roundtrip-refined",
                1,
                Some("2024-02-29"),
                Some("2024-03-01"),
                1,
            ),
            ("t03-roundtrip-refined", 1, None, None, 1),
        ];
        let mut requests = Vec::new();
        let mut calls = Vec::new();
        for (query, page, date_from, date_to, count) in states {
            let url = roundtrip_url(query, page, date_from, date_to);
            for _ in 0..count {
                requests.push(url.clone());
                calls.push(call_line(query, "openalex", page, date_from, date_to));
            }
        }
        calls.push(call_line("unrelated-fixture-query", "brave", 1, None, None));
        let evidence = json!({"navigation_requests":requests});
        let log = calls.join("\n");
        let summary = validate_date_roundtrip_call_log(&log, &evidence, base)
            .expect("all navigation requests match actual OpenAlex service calls");
        assert_eq!(summary["matched"], true);
        assert_eq!(summary["navigation_requests"], 14);

        let mut missing_call = calls.clone();
        missing_call.remove(0);
        assert!(
            validate_date_roundtrip_call_log(&missing_call.join("\n"), &evidence, base).is_err()
        );
        let mut wrong_engine = calls.clone();
        wrong_engine[0] = call_line("t03-roundtrip-browser", "brave", 1, None, None);
        assert!(
            validate_date_roundtrip_call_log(&wrong_engine.join("\n"), &evidence, base).is_err()
        );
    }

    #[test]
    fn engine_call_keeps_arbitrary_precision_page_evidence() {
        let page = "9".repeat(4300);
        let line = format!(r#"{{"engine":"beta","page":{page}}}"#);
        assert!(validate_engine_call(&line, "contract", "unexpected engine").is_ok());
    }

    #[test]
    fn engine_call_still_rejects_unexpected_engine() {
        assert!(
            validate_engine_call(
                r#"{"engine":"untrusted","page":1}"#,
                "contract",
                "unexpected engine"
            )
            .is_err()
        );
    }

    #[test]
    fn source_availability_engine_calls_are_bound_to_its_fixture_sources() {
        for engine in ["google", "reddit", "duckduckgo", "wikipedia"] {
            let line = format!(r#"{{"engine":"{engine}","page":1}}"#);
            assert!(
                validate_engine_call(&line, "source-availability", "unexpected engine").is_ok()
            );
        }
        for (query, engines, allowed) in [
            ("jev-specialist-routing", json!(null), true),
            ("jev-specialist-routing", json!(["wikipedia"]), false),
            ("source-availability", json!(null), false),
        ] {
            let line = json!({"engine": "pubmed", "query": query, "engines": engines, "page": 1})
                .to_string();
            assert_eq!(
                validate_engine_call(&line, "source-availability", "unexpected engine").is_ok(),
                allowed,
            );
        }
        assert!(
            validate_engine_call(
                r#"{"engine":"pubmed","query":"jev-specialist-routing","page":1}"#,
                "source-availability",
                "missing explicit-engine evidence",
            )
            .is_err()
        );
        assert!(
            validate_engine_call(
                r#"{"engine":"alpha","page":1}"#,
                "source-availability",
                "unexpected engine"
            )
            .is_err()
        );
        let automatic = r#"{"engine":"pubmed","query":"jev-specialist-routing","engines":null}"#;
        let scoped =
            r#"{"engine":"wikipedia","query":"jev-specialist-routing","engines":["wikipedia"]}"#;
        for (log, allowed) in [
            (format!("{automatic}\n{scoped}"), true),
            (format!("{automatic}\n{automatic}\n{scoped}"), false),
            (scoped.into(), false),
            (automatic.into(), false),
        ] {
            assert_eq!(
                validate_browser_engine_calls(&log, "source-availability").is_ok(),
                allowed,
            );
        }
    }

    #[test]
    fn source_availability_assertions_are_bound_to_exact_source_and_http_evidence() {
        let http_body = "Google (blocked) Reddit (rate limited) Duckduckgo (successful scrape returned no results) Source status Google Google";
        let http_receipt = |body: &str, id: &str, group: &str| {
            vec![json!({
                "group": group,
                "binding": {"id": id, "sha256": "a".repeat(64)},
                "observation": {"body": body}
            })]
        };
        let direct_html = "Some sources could not answer this search. Google (blocked) Reddit (rate limited) Duckduckgo (no results) Source status Google Google";
        let formatter_receipt = |html: &str| {
            json!({
                "schema": "T03_DIRECT_FORMATTER_INPUT_RECEIPT_V1",
                "renderer": "PublicPortal::search",
                "source_assertion_ids": ["F:L599", "F:L600", "F:L601", "F:L602", "F:L603"],
                "input": {
                    "response": {
                        "query": "climate",
                        "results": [{"url":"https://example.com", "title":"A result", "engine":"example"}],
                        "selected_engines": ["google", "reddit", "duckduckgo", "example"],
                        "engine_outcomes": [
                            {"engine":"google", "status":"blocked", "result_count":0},
                            {"engine":"reddit", "status":"rate_limited", "result_count":0},
                            {"engine":"example", "status":"ok", "result_count":1}
                        ],
                        "partial": true,
                        "empty_engines": [["duckduckgo", "no results"]]
                    },
                    "meta": null,
                    "request": {"query":"climate"},
                    "responsive_engine_count": 1
                },
                "output": {"html": html}
            })
        };
        let direct = formatter_receipt(direct_html);
        let direct_sha256 = "b".repeat(64);
        let test_output =
            "test malicious_optional_empty_partial_and_unavailable_states_are_truthful ... ok\n";
        let nocapture_output = "test malicious_optional_empty_partial_and_unavailable_states_are_truthful ... T03_FORMATTER_RECEIPT {\"path\":\"/task/source-availability/formatter-source-availability.json\",\"sha256\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"}\n";
        let valid = http_receipt(http_body, "source-availability", "source-availability");
        let evidence = source_availability_evidence(
            SOURCE_ASSERTIONS,
            &valid,
            &direct,
            &direct_sha256,
            test_output,
        )
        .expect("the direct formatter input and independent HTTP comparison should map");
        let evidence = evidence.as_array().expect("candidate evidence is an array");
        assert_eq!(evidence.len(), 5);
        for row in evidence {
            assert_eq!(row["source_predicate"]["observed"], true);
            assert_eq!(
                row["formatter_receipt"]["filename"],
                "formatter-source-availability.json"
            );
            assert_eq!(row["formatter_receipt"]["sha256"], direct_sha256);
            assert_eq!(row["original_assertion_accepted"], false);
            assert_eq!(
                row["status"],
                "candidate_predicate_observed_pending_acceptance"
            );
        }
        assert_eq!(
            evidence[2]["source_predicate"]["frozen_value"],
            "Duckduckgo (no results)"
        );
        assert_eq!(
            evidence[2]["candidate_http_comparison"]["value"],
            "Duckduckgo (successful scrape returned no results)"
        );
        assert_eq!(evidence[2]["candidate_http_comparison"]["observed"], true);
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &valid,
                &direct,
                &direct_sha256,
                nocapture_output,
            )
            .is_ok(),
            "the test harness may print the receipt marker after its output prefix"
        );

        let wrong_binding = http_receipt(http_body, "contract", "source-availability");
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &wrong_binding,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let wrong_group = http_receipt(http_body, "source-availability", "contract");
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &wrong_group,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let mut duplicated_receipts = valid.clone();
        duplicated_receipts.push(valid[0].clone());
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &duplicated_receipts,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );

        let mut missing: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        missing["rows"]
            .as_array_mut()
            .unwrap()
            .retain(|row| row["id"] != "F:L599");
        assert!(
            source_availability_evidence(
                &serde_json::to_vec(&missing).unwrap(),
                &valid,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let mut duplicated: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        let rows = duplicated["rows"].as_array_mut().unwrap();
        let row = rows
            .iter()
            .find(|row| row["id"] == "F:L599")
            .unwrap()
            .clone();
        rows.push(row);
        assert!(
            source_availability_evidence(
                &serde_json::to_vec(&duplicated).unwrap(),
                &valid,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );

        let mut missing_mapping: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        let row = missing_mapping["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L601")
            .unwrap();
        row["native_evidence"]
            .as_array_mut()
            .unwrap()
            .retain(|entry| entry["kind"] != "candidate_t03_direct_formatter_input_mapping");
        assert!(
            source_availability_evidence(
                &serde_json::to_vec(&missing_mapping).unwrap(),
                &valid,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let mut duplicated_mapping: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        let row = duplicated_mapping["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L601")
            .unwrap();
        let mapping = row["native_evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["kind"] == "candidate_t03_direct_formatter_input_mapping")
            .unwrap()
            .clone();
        row["native_evidence"].as_array_mut().unwrap().push(mapping);
        assert!(
            source_availability_evidence(
                &serde_json::to_vec(&duplicated_mapping).unwrap(),
                &valid,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );

        let mut altered_source: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        let row = altered_source["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L601")
            .unwrap();
        row["expectation"]["value"] = json!("Duckduckgo (successful scrape returned no results)");
        assert!(
            source_availability_evidence(
                &serde_json::to_vec(&altered_source).unwrap(),
                &valid,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let mut altered_predicate: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        let row = altered_predicate["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L599")
            .unwrap();
        row["source"]["predicate"] = json!("different descriptive predicate");
        assert!(
            source_availability_evidence(
                &serde_json::to_vec(&altered_predicate).unwrap(),
                &valid,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let mut false_acceptance: Value = serde_json::from_slice(SOURCE_ASSERTIONS).unwrap();
        let row = false_acceptance["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "F:L601")
            .unwrap();
        row["original_assertion_accepted"] = json!(true);
        assert!(
            source_availability_evidence(
                &serde_json::to_vec(&false_acceptance).unwrap(),
                &valid,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );

        let mut wrong_input = direct.clone();
        wrong_input["input"]["response"]["empty_engines"] = json!([]);
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &valid,
                &wrong_input,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let mut changed_reason = direct.clone();
        changed_reason["input"]["response"]["empty_engines"] =
            json!([["duckduckgo", "successful scrape returned no results"]]);
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &valid,
                &changed_reason,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let mut swapped_output = direct.clone();
        swapped_output["output"]["html"] = json!(http_body);
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &valid,
                &swapped_output,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        assert!(
            source_availability_evidence(SOURCE_ASSERTIONS, &valid, &direct, &direct_sha256, "")
                .is_err()
        );
        let invalid_sha = "g".repeat(64);
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &valid,
                &direct,
                &invalid_sha,
                test_output
            )
            .is_err()
        );

        let short_only_http = http_receipt(
            "Google (blocked) Reddit (rate limited) Duckduckgo (no results) Source status Google Google",
            "source-availability",
            "source-availability",
        );
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &short_only_http,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let both_reasons_http = http_receipt(
            "Google (blocked) Reddit (rate limited) Duckduckgo (no results) Duckduckgo (successful scrape returned no results) Source status Google Google",
            "source-availability",
            "source-availability",
        );
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &both_reasons_http,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let missing_canonical_http = http_receipt(
            "Google (blocked) Reddit (rate limited) Source status Google Google",
            "source-availability",
            "source-availability",
        );
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &missing_canonical_http,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
        let insufficient_count_http = http_receipt(
            "Google (blocked) Reddit (rate limited) Duckduckgo (successful scrape returned no results) Source status",
            "source-availability",
            "source-availability",
        );
        assert!(
            source_availability_evidence(
                SOURCE_ASSERTIONS,
                &insufficient_count_http,
                &direct,
                &direct_sha256,
                test_output
            )
            .is_err()
        );
    }

    #[test]
    fn expected_http_error_statuses_are_explicit_and_loopback_bound() {
        let receipt = json!({
            "http_error_responses": [
                {"status":503,"url":"http://127.0.0.1:4321/search?q=failed"},
                {"status":400,"url":"http://127.0.0.1:4321/search?q=invalid"},
                {"status":403,"url":"http://127.0.0.1:4321/search?q=denied"}
            ],
            "http_error_console_statuses": [503,400,403]
        });
        assert!(
            validate_http_error_evidence(&receipt, "contract", "chromium", "http://127.0.0.1:4321")
                .is_ok()
        );

        let unexpected = json!({
            "http_error_responses": [
                {"status":400,"url":"http://127.0.0.1:4321/search?q=invalid"},
                {"status":403,"url":"http://127.0.0.1:4321/search?q=denied"},
                {"status":500,"url":"http://127.0.0.1:4321/search?q=unexpected"}
            ],
            "http_error_console_statuses": [400,403,500]
        });
        assert!(
            validate_http_error_evidence(
                &unexpected,
                "contract",
                "chromium",
                "http://127.0.0.1:4321"
            )
            .is_err()
        );

        // Measured: Playwright WebKit reports console statuses exactly like
        // Chromium, so the Chromium expectation applies to it as well.
        assert!(
            validate_http_error_evidence(&receipt, "contract", "webkit", "http://127.0.0.1:4321")
                .is_ok()
        );
        let gecko_shaped = json!({
            "http_error_responses": [
                {"status":503,"url":"http://127.0.0.1:4321/search?q=failed"},
                {"status":400,"url":"http://127.0.0.1:4321/search?q=invalid"},
                {"status":403,"url":"http://127.0.0.1:4321/search?q=denied"}
            ],
            "http_error_console_statuses": []
        });
        assert!(
            validate_http_error_evidence(
                &gecko_shaped,
                "contract",
                "webkit",
                "http://127.0.0.1:4321"
            )
            .is_err()
        );
        assert!(
            validate_http_error_evidence(
                &gecko_shaped,
                "contract",
                "firefox",
                "http://127.0.0.1:4321"
            )
            .is_ok()
        );

        for url in [
            "http://127.0.0.1:43210/search?q=wrong-port",
            "http://127.0.0.1:4321@evil.example/search?q=userinfo-host",
            "http://user@127.0.0.1:4321/search?q=userinfo-loopback",
        ] {
            let lookalike_origin = json!({
                "http_error_responses": [
                    {"status":400,"url":"http://127.0.0.1:4321/search?q=invalid"},
                    {"status":403,"url":"http://127.0.0.1:4321/search?q=denied"},
                    {"status":503,"url":url}
                ],
                "http_error_console_statuses": [400,403,503]
            });
            assert!(
                validate_http_error_evidence(
                    &lookalike_origin,
                    "contract",
                    "chromium",
                    "http://127.0.0.1:4321"
                )
                .is_err()
            );
        }
    }
}

#[cfg(test)]
#[test]
fn interaction_evidence_rejects_omitted_samples_forged_percentile_and_weak_controls() {
    let valid = tests::passing_budgets();
    for pointer in [
        "/interaction_evidence/samples/0/trusted",
        "/interaction_evidence/samples/0/state_observed",
        "/interaction_evidence/controls/absent_input_rejected",
        "/interaction_evidence/controls/absent_state_rejected",
        "/interaction_evidence/controls/untrusted_input_rejected",
    ] {
        let mut changed = valid.clone();
        *changed.pointer_mut(pointer).unwrap() = json!(false);
        assert!(validate_budgets("contract", "chromium", &changed).is_err());
    }
    let mut changed = valid.clone();
    changed["interaction_evidence"]["samples"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert!(validate_budgets("contract", "chromium", &changed).is_err());
    let mut changed = valid.clone();
    changed["interaction_p95_ms"]["observed"] = json!(1.0);
    assert!(validate_budgets("contract", "chromium", &changed).is_err());
    let mut changed = valid;
    changed["interaction_evidence"]["controls"]["slow_ms"] = json!(99.0);
    assert!(validate_budgets("contract", "chromium", &changed).is_err());
}
