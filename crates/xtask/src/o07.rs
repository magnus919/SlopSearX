use crate::{Result, command, source_snapshot, write_evidence};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const LEDGER: &str =
    include_str!("../../../docs/rust-rewrite/o07/o07-command-evidence-ledger.json");

struct TestTarget {
    ledger_name: &'static str,
    cargo_flag: &'static str,
    cargo_name: &'static str,
    linux_pass_count: usize,
    linux_pass_sha256: &'static str,
}

impl TestTarget {
    fn cargo_args(&self) -> [&'static str; 7] {
        [
            "test",
            "--locked",
            "--offline",
            "-p",
            "ssx-infra",
            self.cargo_flag,
            self.cargo_name,
        ]
    }
}

// Sorted exact "test ... ok" lines, with one final newline, from the
// independently audited Linux O07 receipt at #1476, artifact 17332995588,
// plus the frozen projection and registered input-mode test completions.
const TEST_TARGETS: &[TestTarget] = &[
    TestTarget {
        ledger_name: "integration:coverage_study_preflight",
        cargo_flag: "--test",
        cargo_name: "coverage_study_preflight",
        linux_pass_count: 2,
        linux_pass_sha256: "f9f6322110d6f04bf39b824fdbf0bc3b2840a1ffddf1461a258b0c5eaefd4af7",
    },
    TestTarget {
        ledger_name: "integration:o07_migration_ledger",
        cargo_flag: "--test",
        cargo_name: "o07_migration_ledger",
        linux_pass_count: 8,
        linux_pass_sha256: "179330f50ca121a2a209addc0fe3bb88917d89d28f94bffe721c688ac0e6b6d1",
    },
    TestTarget {
        ledger_name: "bin:ssx-coverage-replay",
        cargo_flag: "--bin",
        cargo_name: "ssx-coverage-replay",
        linux_pass_count: 149,
        linux_pass_sha256: "8154d78174106b4955c39e90e8c63dd5487b3b8b6d125c23024640736b041e73",
    },
    TestTarget {
        ledger_name: "integration:coverage_engine_replay",
        cargo_flag: "--test",
        cargo_name: "coverage_engine_replay",
        linux_pass_count: 2,
        linux_pass_sha256: "e3529bb49d9206cba2f5b35eb5985e67120aaae6c3d42cf87571d07e2847d919",
    },
    TestTarget {
        ledger_name: "integration:coverage_acquisition_schedule",
        cargo_flag: "--test",
        cargo_name: "coverage_acquisition_schedule",
        linux_pass_count: 27,
        linux_pass_sha256: "847c5157f8a0dff79414bf8a4aa9e43eb9aabc0a7021ef97565962b96edfb716",
    },
    TestTarget {
        ledger_name: "integration:coverage_operator_inputs",
        cargo_flag: "--test",
        cargo_name: "coverage_operator_inputs",
        linux_pass_count: 41,
        linux_pass_sha256: "28cb5d55c35fb38ae29ff842742bb9904888c750d702eedaaa927cd8bef3d971",
    },
    TestTarget {
        ledger_name: "integration:coverage_operator_checkout",
        cargo_flag: "--test",
        cargo_name: "coverage_operator_checkout",
        linux_pass_count: 24,
        linux_pass_sha256: "90c9124f15c909aaa443e320a7b12d00d0b0ea09081b102153c4740f06eb94d6",
    },
];

const REPLAY_SCOPE: &str = "offline coverage engine, acquisition operation, full-stage replay, durable replay pool snapshots, verified frozen selector and source-capture inputs, research and W0 request compilation, archived response replay, registered selector stage replay, read-only operator config, referenced-file, explicit source-checkout, private-root metadata, and registered frozen-v4 input verification. The guarded-driver inspection derives explicitly untrusted facts from registered config, checkout, and stage plans and checks confirmation receipt bindings; a test-only binary-local no-call seam checks matching facts against an external typed O08 verifier. The answer inspector and executor verify historical or independently pinned native registered handoffs, the registered artifact and pair input pins, active stage clock, independently pinned issuer receipt, and exact permit bindings. Inspector fixtures dispatch nothing. Executor fixtures use only loopback and verify one-shot claims. The offline preflight-study command verifies pinned study registration, source closure, recompiled research requests, navigation, plans, and confirmation receipts, and returns no execution authority. It trusts caller-supplied independent pins and revision labels and performs no checkout or runtime checks. Neither inspection performs provider dispatch, issuer identity authentication beyond the independent receipt digest, or authority issuance. Frozen collection permit and lease compatibility, request-ledger compilation from existing HTTP artifacts, and source-capture scheduling, permit verification, fixture execution, and response and context archiving are tested offline. Native frozen-pool operation, guarded transport, admission, cutoff, and terminal evidence are tested with offline fixtures. The offline registered frozen-stage coordinator covers synthetic success, inconclusive outcomes and binding refusals. The Linux registered executor verifies phase-scoped independent receipts and does not calculate terminal gates or issue authority. The Linux native nonfrozen acquisition entry applies the exact profile-1 and profile-2 permit claims, one-shot lease compatibility, and profile-specific failure behavior; it publishes ordered acquisition and pipeline evidence for independent late registration. The Linux registered selector derivation independently reconstructs ordered selector inputs and request hashes from exact late registration and retained frozen, live or saved lineage without dispatch. The isolated Linux operator fixture checks complete independently admitted Linux execution for both live profiles and saved development, including no current acquisition or capture for saved development. Live provider qualification remains open";
const SAVED_ORIGIN_SCOPE: &str = "historical saved-origin package-tree integrity only: the digest-verified public protocol supplies origin identity and package digest; acquisition-plan and historical-runner sidecars are not verified because the public protocol does not pin them. Traversal uses bounded total entries across both roots, directories, depth, per-file bytes, and aggregate bytes. The per-file origin cap is stricter than the offline-stage cap, and aggregate limits match; traversal bounds are safeguards rather than protocol-declared evidence dimensions. The command grants no target-stage eligibility, authority, import, or quality credit and performs zero current search or capture calls. Synthetic success exists only through cfg(test) registration injection; real CLI refusal is checked for missing and substituted archives";

const REQUIRED_TESTS: &[&str] = &[
    "transport::tests::match_once_in_request_order_and_record_outcomes",
    "transport::tests::reject_tampered_and_unbound_fixtures_before_any_exchange",
    "acquisition_guard::tests::pacing_timeout_consumes_no_physical_request",
    #[cfg(unix)]
    "frozen_pipeline::tests::frozen_projection_preserves_full_pools_hashes_and_canonical_uniqueness",
    "operator_inputs::study_acquisition_tests::frozen_stage_mode_and_profile_preserve_registered_inputs_and_refuse_drift",
    #[cfg(target_os = "linux")]
    "live_acquisition::tests::retained_live_operation_preserves_exact_float_metadata_and_refuses_ambiguous_json",
    #[cfg(target_os = "linux")]
    "live_acquisition::tests::historical_nonfrozen_profiles_and_exact_permits_reject_resealed_drift",
    #[cfg(target_os = "linux")]
    "live_acquisition::tests::post_claim_dispatch_expiry_retains_admission_and_seals_uninvoked_slots",
    #[cfg(target_os = "linux")]
    "live_acquisition::tests::post_claim_evidence_write_failures_use_exclusive_output_and_unknown_counts",
    #[cfg(target_os = "linux")]
    "native_operator_reads_a_separate_custodians_bound_response_before_claiming",
    #[cfg(target_os = "linux")]
    "operator_authority::tests::independent_authority_response_binds_exact_ordered_phase_request",
    #[cfg(target_os = "linux")]
    "selector_stage::operator::tests::operator_selector_rejects_resealed_operation_and_request_binding_drift",
    #[cfg(target_os = "linux")]
    "capture_http::tests::capture_ca_bundle_refuses_private_and_non_certificate_material",
    "study_preflight::tests::bounded_json_scanner_rejects_ambiguous_and_deep_values",
    "study_preflight::tests::preflight_size_limits_count_every_decoded_field",
    "native_study_preflight_checks_pinned_python_fixture_and_resealed_mutations",
    #[cfg(unix)]
    "answer_stage::coordinator_tests::registered_coordinator_runs_only_bound_requests_and_refuses_reuse",
    #[cfg(unix)]
    "answer_authority::tests::native_answer_authority_accepts_pinned_issuer_receipt",
    #[cfg(unix)]
    "answer_authority::tests::native_answer_authority_refuses_mismatched_pin_binding_and_unknown_fields",
    #[cfg(unix)]
    "answer_stage::tests::native_answer_task_material_accepts_python_issuer_shape_and_binds_operation_order",
    #[cfg(unix)]
    "answer_stage::tests::native_answer_task_material_refuses_duplicate_tasks_arm_and_body_pin_drift",
    #[cfg(unix)]
    "answer_stage::tests::native_answer_registered_json_preserves_pinned_formatting",
    #[cfg(unix)]
    "answer_stage::tests::native_answer_material_refuses_resealed_catalog_and_delivery_metadata",
    #[cfg(unix)]
    "answer_stage::tests::native_answer_request_manifest_binds_recompiled_wire_bytes",
    #[cfg(unix)]
    "answer_stage::tests::native_answer_request_manifest_accepts_exact_task_order_and_mode",
    #[cfg(unix)]
    "answer_stage::tests::native_answer_request_manifest_refuses_wrong_mode_order_task_and_duplicate_ids",
    #[cfg(unix)]
    "answer_stage::tests::native_answer_handoff_accepts_issuer_shaped_request_and_manifest",
    #[cfg(unix)]
    "answer_stage::tests::native_answer_handoff_refuses_digest_scope_duplicate_and_shape_drift",
    #[cfg(unix)]
    "late_registration::tests::late_registration_preserves_lineage_and_binds_both_derived_bytes",
    #[cfg(unix)]
    "selector_stage::retained::tests::retained_usage_accepts_the_producers_exact_integer_and_decimal_string_forms",
    "answer_pairs::tests::native_answer_request_schedule_preserves_python_wire_bytes",
    "answer_replay::tests::answer_replay_restores_only_delivered_citations_and_counts_words",
    "answer_replay::tests::answer_replay_classifies_readiness_and_nested_duplicate_keys",
    #[cfg(unix)]
    "answer_wire::tests::answer_wire_refuses_changed_endpoint_or_request",
    #[cfg(unix)]
    "answer_wire::tests::answer_wire_binds_private_destination_and_spends_one_lease",
    #[cfg(unix)]
    "selector_wire::tests::selector_wire_requires_the_matching_permit_and_consumes_one_dispatch",
    #[cfg(unix)]
    "selector_wire::tests::selector_wire_admission_streams_once_over_loopback_with_bound_frames",
    #[cfg(unix)]
    "selector_wire::tests::selector_wire_streams_encoded_response_without_following_redirect",
    "capture_contexts::tests::native_bound_capture_contexts_require_eligible_sources_and_exact_alias_identity",
    "capture_contexts::tests::native_capture_contexts_resolve_aliases_and_preserve_unavailable_sources",
    "capture_contexts::tests::native_capture_contexts_reject_stale_stage_pins_and_duplicate_rows",
    "answer_pairs::tests::native_answer_pairs_match_python_bytes_for_unicode_aliases_and_failures",
    "answer_pairs::tests::native_answer_pairs_refuse_stale_capture_pins_and_changed_membership",
    "native_replay_command_uses_pinned_responses_and_reports_each_dispatch",
    "native_replay_preserves_classified_failures_and_denies_unmatched_requests",
    "native_acquisition_schedule_preserves_all_registered_operations_and_budgets",
    "native_acquisition_schedule_rejects_scope_digest_order_and_budget_drift",
    "capture_schedule::tests::capture_schedule_preserves_order_bodies_and_reserved_calls",
    "capture_schedule::tests::capture_permit_requires_independent_pin_and_exact_registered_bindings",
    "capture_schedule::tests::capture_schedule_rejects_unpinned_or_unregistered_inputs",
    "capture_execution::tests::capture_replay_preserves_classified_failures_and_unicode_context_bound",
    "capture_execution::tests::capture_replay_stops_after_health_or_terminal_failure",
    #[cfg(unix)]
    "capture_execution::tests::capture_replay_archives_only_invoked_slots_and_publishes_report_last",
    #[cfg(unix)]
    "capture_artifacts::tests::capture_archive_context_retains_registered_index_and_exact_bytes",
    #[cfg(target_os = "linux")]
    "capture_live::tests::native_capture_admits_one_stage_and_preserves_terminal_inventory",
    "capture_execution::tests::capture_replay_rejects_reordered_or_mutated_fixture_bindings",
    "owned_wire::tests::owned_wire_retains_encoded_response_without_following_redirect",
    "owned_wire::tests::owned_wire_retains_only_one_overflow_byte",
    "owned_wire::tests::owned_wire_preserves_partial_bytes_on_stream_failure",
    #[cfg(unix)]
    "acquisition_execution::live_tests::live_operation_ranks_a_native_result_and_binds_both_source_exchanges",
    #[cfg(unix)]
    "acquisition_live_stage::tests::admitted_stage_retains_private_inputs_and_an_empty_ledger_at_cutoff",
    #[cfg(unix)]
    "acquisition_live_stage::tests::collected_selector_inputs_preserve_order_and_require_intact_receipts",
    #[cfg(unix)]
    "frozen_collection_selector::tests::collected_selector_requires_native_ranking_explanation",
    #[cfg(unix)]
    "frozen_collection_selector::tests::capture_bindings_keep_python_digest_profile_and_public_url_identity",
    #[cfg(unix)]
    "acquisition_live_stage::tests::preflight_requires_one_exact_native_descriptor_and_bound_permit",
    #[cfg(unix)]
    "acquisition_live_pools::tests::preserves_eligible_natural_results_from_a_partial_operation",
    #[cfg(unix)]
    "acquisition_wire::tests::operator_cancellation_leaves_progress_with_the_attempt_owner",
    "native_registered_operation_replays_ranked_research_and_navigation",
    "native_registered_operation_preserves_inconclusive_replay",
    "native_registered_stage_replays_in_order_after_fixture_failures",
    "acquisition_stage::tests::expired_dispatch_reserve_retains_all_uninvoked_slots_in_order",
    "acquisition_stage::tests::admitted_stage_stops_after_a_dispatched_401",
    "acquisition_stage::tests::admitted_stage_stops_after_a_transport_guard_rejection",
    "acquisition_stage::tests::admitted_stage_stops_after_a_terminal_engine_outcome",
    "native_registered_stage_refuses_unverified_index_or_bundle_before_execution",
    "native_frozen_replay_snapshots_preserve_order_and_bind_every_artifact",
    "native_intent_ranking_manifest_replays_pinned_requests_and_archives",
    #[cfg(unix)]
    "frozen_request_ledger::tests::indexes_actual_private_receipts_and_response_bytes",
    #[cfg(unix)]
    "frozen_request_ledger::tests::retains_only_a_one_byte_overflow_witness",
    #[cfg(unix)]
    "frozen_request_ledger::tests::records_a_before_dispatch_rejection_as_empty_and_incomplete",
    #[cfg(unix)]
    "frozen_request_ledger::tests::rejects_wrong_operation_and_missing_artifacts",
    #[cfg(unix)]
    "frozen_request_ledger::tests::authenticates_incomplete_response_bytes",
    #[cfg(unix)]
    "frozen_collection_receipts::tests::frozen_terminal_clock_preserves_python_fractional_spelling",
    #[cfg(unix)]
    "frozen_collection_receipts::tests::frozen_terminal_publication_checks_window_and_never_replaces_evidence",
    #[cfg(target_os = "linux")]
    "frozen_collection_receipts::tests::frozen_terminal_publication_uses_the_real_host_clock",
    "native_frozen_selector_inputs_verify_membership_and_project_ranked_cards",
    "native_frozen_selector_inputs_reject_bad_pins_tampering_and_reordered_rows",
    "native_coverage_request_compiles_only_verified_complete_research",
    "native_w0_request_compiles_frozen_base_repeat_rotate_navigation_and_neutral",
    "w0_request::tests::private_source_pool_does_not_change_the_existing_request_receipt",
    "native_w0_response_replay_binds_archives_and_preserves_v1_fallback",
    "w0_response::tests::legacy_control_reorders_source_prefix_and_preserves_tail",
    "w0_response::tests::legacy_control_checks_archive_pins_before_response_replay",
    "w0_response::tests::legacy_control_invalid_response_falls_back_to_identity_with_unknown_usage",
    "w0_response::tests::rotated_fallback_keeps_variant_prefix_order_and_original_tail",
    "w0_response::tests::legacy_source_fixture_matches_the_registered_artifact_pin",
    "native_coverage_response_replay_validates_distributions_and_reserves_facets",
    "native_selector_stage_binds_registered_inventory_and_paired_orders",
    "dispatch_registered_selector_route_refuses_malformed_wire_before_authority_or_network",
    "o07_migration_ledger_matches_exact_frozen_owner_set_and_native_help",
    "o07_migration_ledger_rejects_duplicate_unknown_and_unregistered_rows",
    "o07_migration_ledger_rejects_overclaims_fake_cli_and_unknown_fields",
    "o07_migration_ledger_cli_distinguishes_known_and_unknown_commands",
    "o07_migration_ledger_rejects_unsafe_component_paths",
    "o07_migration_ledger_rejects_component_source_hash_drift",
    "o07_migration_ledger_rejects_reviewed_test_source_hash_drift",
    #[cfg(unix)]
    "o07_migration_ledger_rejects_component_symlinks",
    "selector_stage::tests::w0_stage_appends_tail_once_for_ranked_and_rotated_fallback_orders",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_historical_noncanonical_candidate_identity",
    #[cfg(unix)]
    "verify_operator_inputs_reconstructs_registered_plans_without_authority",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_tampered_registered_plan_components",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_historical_pretty_acquisition_plan_pin",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_config_and_registration_pin_drift",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_noncanonical_config_and_missing_artifact",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_tampered_registered_cohort",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_nested_duplicate_keys_in_each_registered_document",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_malformed_or_per_stage_input_modes",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_frozen_or_saved_sources_for_live_mode",
    #[cfg(unix)]
    "inspect_saved_origin_cli_refuses_missing_and_substituted_public_archive",
    #[cfg(unix)]
    "saved_import::tests::saved_development_refuses_confirmation_self_origin_and_other_receipts",
    #[cfg(unix)]
    "saved_import::collection::tests::composed_saved_request_count_refuses_conflicting_counts_and_missing_archives",
    #[cfg(unix)]
    "saved_package::tests::registered_saved_origin_pin_matches_the_checked_in_public_protocol",
    #[cfg(unix)]
    "saved_package::tests::registered_saved_origin_protocol_matches_its_public_registration_snapshots",
    #[cfg(unix)]
    "saved_package::tests::test_temp_root::configured_root_requires_an_explicit_existing_non_symlink_directory",
    #[cfg(unix)]
    "saved_package::tests::synthetic_registration_exercises_historical_package_inspection_without_authority",
    #[cfg(unix)]
    "saved_package::tests::registered_origin_inspection_counts_entries_across_both_roots",
    #[cfg(unix)]
    "saved_package::tests::registered_origin_rejects_same_size_file_replacement_after_hashing",
    #[cfg(unix)]
    "saved_package::tests::registered_origin_rejects_replaced_parent_and_changed_entry_inventory",
    #[cfg(unix)]
    "verify_operator_inputs_refuses_nonprivate_config_and_symlink",
    #[cfg(not(unix))]
    "verify_operator_inputs_refuses_private_config_without_platform_guarantees",
    #[cfg(unix)]
    "verify_operator_inputs_checkout_mode_binds_synthetic_registered_revision",
    #[cfg(unix)]
    "verify_operator_inputs_inspects_both_registered_frozen_v4_triples_for_both_stage_kinds",
    "operator_frozen_data_matches_approved_legacy_sources_and_registered_artifact_bytes",
    "guarded_driver_status_cli_preserves_legacy_status_shape",
    #[cfg(unix)]
    "verify_operator_inputs_rejects_cross_mixed_registered_frozen_v4_triples",
    #[cfg(unix)]
    "verify_operator_inputs_frozen_v4_refuses_mode_companion_and_source_pin_drift",
    #[cfg(unix)]
    "offline_stage_process_rejects_pinned_invalid_fixture_before_output_creation",
    #[cfg(unix)]
    "offline_stage_process_stops_at_inconclusive_acquisition",
    #[cfg(unix)]
    "offline_stage_process_replays_complete_acquisition_to_inconclusive_selector",
    #[cfg(unix)]
    "offline_stage_process_stops_after_terminal_incomplete_capture",
    #[cfg(unix)]
    "offline_stage_process_continues_after_ordinary_capture_source_failure_without_gate_credit",
    #[cfg(unix)]
    "offline_stage_process_completes_synthetic_registered_replay_and_rejects_resealed_task_tamper",
    #[cfg(unix)]
    "native_registered_stage_derives_pairs_and_publishes_bound_handoff_without_python",
    #[cfg(unix)]
    "offline_stage_process_verifies_confirmation_receipt_and_rejects_resealed_mismatch",
    #[cfg(unix)]
    "guarded_driver_inspection_emits_registered_untrusted_facts",
    #[cfg(unix)]
    "guarded_driver_inspection_refuses_saved_development_before_checkout",
    #[cfg(unix)]
    "verify_operator_inputs_checkout_mode_rejects_unsafe_private_root_without_creation",
    #[cfg(unix)]
    "verify_operator_inputs_checkout_mode_rejects_wrong_revision_dirty_and_untracked",
    #[cfg(unix)]
    "verify_operator_inputs_checkout_mode_rejects_include_before_helper_execution",
    "scratch_root_requires_explicit_nonempty_configuration",
    "coverage_replay_help_lists_operator_commands_once",
    #[cfg(target_os = "linux")]
    "inspect_answer_stage_handoff_cli_refuses_missing_or_duplicate_arguments",
    #[cfg(target_os = "linux")]
    "inspect_answer_stage_handoff_accepts_complete_private_issuer_handoff_and_refuses_tampered_pin",
    #[cfg(target_os = "linux")]
    "native_answer_handoff_requires_independent_pins_for_inspection_and_execution",
    #[cfg(target_os = "linux")]
    "saved_development_answer_commands_require_native_and_late_registration_pins",
    "checkout_scratch_root_requires_absolute_existing_real_directory",
    #[cfg(unix)]
    "checkout_scratch_root_rejects_symlink_directory",
    #[cfg(unix)]
    "native_checkout_binds_clean_working_material_to_committed_blobs",
    #[cfg(unix)]
    "native_checkout_accepts_clean_linked_worktree",
    #[cfg(unix)]
    "native_checkout_rejects_linked_worktree_config_include",
    #[cfg(unix)]
    "native_checkout_rejects_assume_unchanged_unrelated_file",
    #[cfg(unix)]
    "native_checkout_rejects_skip_worktree_unrelated_file",
    #[cfg(unix)]
    "native_checkout_config_parser_drains_output_larger_than_pipe_buffer",
    #[cfg(unix)]
    "native_checkout_accepts_only_the_registered_frozen_source_exception",
    #[cfg(unix)]
    "native_checkout_rejects_wrong_revision_path_and_source_material",
    #[cfg(unix)]
    "native_checkout_uses_original_blobs_not_replace_refs",
    #[cfg(unix)]
    "native_checkout_rejects_partial_clone_configuration_without_fetching",
    #[cfg(unix)]
    "native_checkout_rejects_gitlinks_without_invoking_submodule_helpers",
    #[cfg(unix)]
    "native_checkout_rejects_dirty_and_untracked_files_without_mutating_checkout",
    #[cfg(unix)]
    "native_checkout_does_not_run_local_fsmonitor_hooks_or_clean_filters",
    #[cfg(unix)]
    "native_checkout_rejects_missing_config_include_before_repo_git",
    #[cfg(unix)]
    "native_checkout_rejects_unparseable_config_include_without_reading_target",
    #[cfg(not(unix))]
    "native_checkout_fails_closed_before_filesystem_or_git_access",
    "private_root_inspection_reports_missing_without_creating_roots",
    #[cfg(unix)]
    "private_root_inspection_accepts_owned_mode_0700_roots",
    #[cfg(unix)]
    "private_root_inspection_rejects_symlink_file_and_wrong_mode",
    #[cfg(unix)]
    "private_root_inspection_rejects_unsafe_parent_without_creating_roots",
    "private_root_inspection_rejects_missing_or_non_directory_parent",
    #[cfg(not(unix))]
    "private_root_inspection_fails_closed_when_owner_cannot_be_verified",
    "native_acquisition_records_guarded_physical_dispatch_without_following_redirect",
    "collection::native_collection_permit_binds_exact_pinned_operator_receipt",
    #[cfg(unix)]
    "collection::native_collection_lease_excludes_retry_and_matches_python_slot",
    #[cfg(unix)]
    "collection::native_collection_lease_denies_unsafe_roots_and_incomplete_claims",
    #[cfg(target_os = "linux")]
    "collection::native_collection_admission_verifies_current_host_before_claiming_lease",
    #[cfg(target_os = "linux")]
    "collection::native_admitted_stage_replays_only_once_and_without_provider_requests",
    #[cfg(target_os = "linux")]
    "collection::native_frozen_collection_cli_rejects_foreign_clock_without_claiming_lease",
];

#[cfg(unix)]
const GUARDED_DRIVER_TESTS: &[&str] = &[
    "coverage_guarded_driver::tests::test_root_rejects_symlink_base_without_creating_child",
    "coverage_guarded_driver::tests::no_call_stage_writes_private_ordered_dry_lease_and_terminal",
    "coverage_guarded_driver::tests::no_call_stage_fails_closed_before_writes_on_stage_or_facts_binding_mismatch",
    "coverage_guarded_driver::tests::no_call_stage_checks_receipt_digest_before_verifier",
    "coverage_guarded_driver::tests::no_call_stage_one_shot_lease_blocks_replacement",
    "coverage_guarded_driver::tests::no_call_stage_rejects_unsafe_private_root_after_verification_without_writes",
    "coverage_guarded_driver::tests::serialized_untrusted_facts_bind_to_no_call_verifier_before_writes",
    "coverage_guarded_driver::tests::terminal_create_failure_preserves_the_exclusive_lease",
    "coverage_guarded_driver::tests::untrusted_stage_facts_reject_bad_bounds_and_duplicate_operations",
];

#[cfg(not(unix))]
const GUARDED_DRIVER_TESTS: &[&str] = &[
    "coverage_guarded_driver::tests::no_call_stage_refuses_platforms_without_private_directory_guarantees",
];

fn check(root: &Path, records: &mut Vec<Value>) -> Result<()> {
    let ledger: Value = serde_json::from_str(LEDGER).map_err(|error| error.to_string())?;
    let mut outputs = BTreeMap::new();
    for target in TEST_TARGETS {
        let stdout = command(root, "cargo", &target.cargo_args(), records)?;
        verify_target_linked_tests(&ledger, target.ledger_name, &stdout)?;
        records.push(target_evidence(root, &ledger, target.ledger_name, &stdout)?);
        outputs.insert(target.ledger_name, stdout);
    }

    let aggregate = outputs
        .values()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    verify_replay_tests(&aggregate, records)?;

    verify_required_tests(
        &aggregate,
        GUARDED_DRIVER_TESTS,
        "O07 guarded-driver binary",
    )?;
    records.push(json!({
        "O07_guarded_driver_no_call_handoff": {
            "scope": "binary-local untrusted facts and test-only typed O08 verifier seam with durable no-call artifacts; no production no-call path, public library API, trusted CLI receipt path, or provider dispatch",
            "completed_tests": GUARDED_DRIVER_TESTS,
        },
    }));
    Ok(())
}

fn target_evidence(root: &Path, ledger: &Value, target: &str, stdout: &str) -> Result<Value> {
    let completed_test_lines = test_pass_lines(stdout)?;
    let mut source_files = BTreeMap::new();
    for link in ledger_test_links(ledger)? {
        if link["target"] != target || !platform_is_active(link["platform"].as_str().unwrap_or(""))
        {
            continue;
        }
        let path = link["source"]
            .as_str()
            .ok_or("ledger-test-source-invalid")?;
        let bytes = std::fs::read(root.join(path)).map_err(|error| error.to_string())?;
        let sha256 = sha256_hex(&bytes);
        if let Some(previous) = source_files.get(path) {
            if previous != &sha256 {
                return Err("target-source-hash-changed-during-gate".into());
            }
        } else {
            source_files.insert(path.to_owned(), sha256);
        }
    }
    Ok(json!({
        "O07_selected_test_target": {
            "target": target,
            "active_platform": active_platform(),
            "test_output_sha256": sha256_hex(stdout.as_bytes()),
            "completed_test_lines": completed_test_lines,
            "linked_source_sha256": source_files,
        }
    }))
}

fn verify_linux_target(
    root: &Path,
    ledger: &Value,
    target: &TestTarget,
    command_row: &Value,
    declaration: &Value,
) -> Result<()> {
    let stdout = command_row["stdout"]
        .as_str()
        .ok_or("O07 Cargo stdout absent")?;
    if command_row["program"] != "cargo"
        || command_row["args"] != json!(target.cargo_args())
        || command_row["exit_code"].as_i64() != Some(0)
        || declaration["O07_selected_test_target"]["active_platform"] != "linux"
    {
        return Err(format!(
            "O07 successful Linux invocation does not match {}",
            target.ledger_name
        ));
    }
    let expected_summary = format!(
        "test result: ok. {} passed; 0 failed; ",
        target.linux_pass_count
    );
    let mut summaries = stdout
        .lines()
        .filter(|line| line.starts_with("test result:"));
    if !summaries
        .next()
        .is_some_and(|summary| summary.starts_with(expected_summary.as_str()))
        || summaries.next().is_some()
        || stdout
            .lines()
            .filter(|line| line.starts_with("test ") && !line.starts_with("test result:"))
            .any(|line| {
                line.split_once(" ... ").is_none_or(|(_, result)| {
                    result != "ok" && result != "ignored" && !result.starts_with("ignored, ")
                })
            })
    {
        return Err(format!(
            "O07 unsuccessful or malformed test output for {}",
            target.ledger_name
        ));
    }
    let passed = test_pass_lines(stdout)?;
    let mut roster = passed
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    roster.push('\n');
    if passed.len() != target.linux_pass_count
        || sha256_hex(roster.as_bytes()) != target.linux_pass_sha256
    {
        return Err(format!(
            "O07 Linux pass roster changed for {}",
            target.ledger_name
        ));
    }
    verify_target_linked_tests(ledger, target.ledger_name, stdout)?;
    if target_evidence(root, ledger, target.ledger_name, stdout)? != *declaration {
        return Err(format!(
            "O07 completion lines, stdout digest or linked sources do not match {}",
            target.ledger_name
        ));
    }
    Ok(())
}

pub(super) fn verify_linux_receipt_targets(
    root: &Path,
    receipt: &Value,
) -> Result<BTreeMap<&'static str, usize>> {
    let ledger: Value = serde_json::from_str(LEDGER).map_err(|error| error.to_string())?;
    let rows = receipt["commands"]
        .as_array()
        .ok_or("O07 commands missing")?;
    let prefix_len = TEST_TARGETS.len() * 2;
    if rows.len() != prefix_len + 2
        || rows[prefix_len].get("O07_replay").is_none()
        || rows[prefix_len + 1]
            .get("O07_guarded_driver_no_call_handoff")
            .is_none()
    {
        return Err(
            "O07 command and completion inventory does not match the seven selected targets".into(),
        );
    }
    let (pairs, []) = rows[..prefix_len].as_chunks::<2>() else {
        return Err("O07 command and completion pairs have an incomplete remainder".into());
    };
    TEST_TARGETS
        .iter()
        .zip(pairs)
        .map(|(target, [command, declaration])| {
            verify_linux_target(root, &ledger, target, command, declaration)?;
            Ok((target.ledger_name, target.linux_pass_count))
        })
        .collect()
}

#[cfg(all(test, target_os = "linux"))]
mod receipt_tests {
    use super::*;

    #[test]
    fn linux_receipt_refuses_same_count_substitution_duplicate_and_failed_results() {
        let target = &TEST_TARGETS[0];
        let ledger = json!({"entries":[],"regression_tests":[]});
        let root = Path::new(".");
        let stdout = concat!(
            "running 2 tests\n",
            "test native_study_preflight_checks_pinned_python_fixture_and_resealed_mutations ... ok\n",
            "test test_temp_root::configured_root_requires_an_explicit_existing_non_symlink_directory ... ok\n",
            "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.70s\n",
        );
        let command = |text: &str| json!({"program":"cargo","args":target.cargo_args(),"exit_code":0,"stdout":text});
        let declaration = target_evidence(root, &ledger, target.ledger_name, stdout).unwrap();
        verify_linux_target(root, &ledger, target, &command(stdout), &declaration).unwrap();
        for replacement in [
            "test resealed_substitution ... ok",
            "test native_study_preflight_checks_pinned_python_fixture_and_resealed_mutations ... ok",
            "test test_temp_root::configured_root_requires_an_explicit_existing_non_symlink_directory ... FAILED",
        ] {
            let mut changed_declaration = declaration.clone();
            changed_declaration["O07_selected_test_target"]["completed_test_lines"][1] =
                json!(replacement);
            assert!(
                verify_linux_target(
                    root,
                    &ledger,
                    target,
                    &command(stdout),
                    &changed_declaration
                )
                .is_err()
            );
            let changed_stdout = stdout.replace(
                "test test_temp_root::configured_root_requires_an_explicit_existing_non_symlink_directory ... ok",
                replacement,
            );
            changed_declaration["O07_selected_test_target"]["test_output_sha256"] =
                json!(sha256_hex(changed_stdout.as_bytes()));
            assert!(
                verify_linux_target(
                    root,
                    &ledger,
                    target,
                    &command(&changed_stdout),
                    &changed_declaration
                )
                .is_err()
            );
        }
    }
}

fn ledger_test_links(ledger: &Value) -> Result<Vec<&Value>> {
    let mut links = Vec::new();
    for entry in ledger["entries"]
        .as_array()
        .ok_or("ledger-entries-not-array")?
    {
        for link in entry["required_o07_tests"]
            .as_array()
            .ok_or("required-tests-not-array")?
        {
            links.push(link);
        }
    }
    for link in ledger["regression_tests"]
        .as_array()
        .ok_or("ledger-regression-tests-not-array")?
    {
        links.push(link);
    }
    Ok(links)
}

fn platform_is_active(platform: &str) -> bool {
    match platform {
        "any" => true,
        "unix" => cfg!(unix),
        "linux" => cfg!(target_os = "linux"),
        "non-unix" => !cfg!(unix),
        _ => false,
    }
}

fn active_platform() -> &'static str {
    if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(unix) {
        "unix"
    } else {
        std::env::consts::OS
    }
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(64);
    for byte in Sha256::digest(bytes).iter().copied() {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn test_pass_lines(stdout: &str) -> Result<BTreeSet<String>> {
    let mut lines = BTreeSet::new();
    for line in stdout.lines().filter(|line| line.starts_with("test ")) {
        if line.starts_with("test result:") {
            continue;
        }
        let (name, result) = line
            .strip_prefix("test ")
            .and_then(|line| line.split_once(" ... "))
            .ok_or("cargo-test-output-line-malformed")?;
        if result == "ok" && !lines.insert(format!("test {name} ... ok")) {
            return Err(format!("duplicate cargo test pass line: {line}"));
        }
    }
    Ok(lines)
}

fn verify_target_linked_tests(ledger: &Value, target: &str, stdout: &str) -> Result<()> {
    let passed = test_pass_lines(stdout)?;
    for link in ledger_test_links(ledger)? {
        if link["target"] != target {
            continue;
        }
        let platform = link["platform"]
            .as_str()
            .ok_or("ledger-test-platform-invalid")?;
        if !platform_is_active(platform) {
            continue;
        }
        let name = link["name"].as_str().ok_or("ledger-test-name-invalid")?;
        let expected = format!("test {name} ... ok");
        if !passed.contains(&expected)
            || stdout.lines().filter(|line| *line == expected).count() != 1
        {
            return Err(format!("missing or duplicate target test pass: {name}"));
        }
    }
    Ok(())
}

fn verify_replay_tests(stdout: &str, records: &mut Vec<Value>) -> Result<()> {
    verify_required_tests(stdout, REQUIRED_TESTS, "O07 replay")?;
    records.push(json!({
        "O07_replay": {
            "scope": format!("{REPLAY_SCOPE}; {SAVED_ORIGIN_SCOPE}"),
            "completed_tests": REQUIRED_TESTS,
        },
    }));
    Ok(())
}

fn verify_required_tests(stdout: &str, tests: &[&str], label: &str) -> Result<()> {
    for name in tests {
        let passed = format!("test {name} ... ok");
        if stdout.lines().filter(|line| *line == passed).count() != 1 {
            return Err(format!("missing or duplicate {label} test pass: {name}"));
        }
    }
    Ok(())
}

pub(super) fn cli(args: &[String]) -> Result<()> {
    let output = match args {
        [] => None,
        [flag, path] if flag == "--output" => Some(Path::new(path)),
        _ => return Err("usage: cargo xtask check O07 [--output PATH]".into()),
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|error| error.to_string())?;

    let mut identity_commands = Vec::new();
    let head = command(&root, "git", &["rev-parse", "HEAD"], &mut identity_commands)?;
    let tree = command(
        &root,
        "git",
        &["status", "--porcelain=v1", "--untracked-files=all"],
        &mut identity_commands,
    )?;
    let files = source_snapshot(&root, &mut identity_commands)?;
    let toolchain = command(
        &root,
        "rustc",
        &["--version", "--verbose"],
        &mut identity_commands,
    )?;
    let mut commands = Vec::new();
    let result = (|| {
        if !tree.is_empty() {
            return Err("O07 replay qualification requires a clean checkout".into());
        }
        check(&root, &mut commands)?;
        let after = command(&root, "git", &["rev-parse", "HEAD"], &mut identity_commands)?;
        let status_after = command(
            &root,
            "git",
            &["status", "--porcelain=v1", "--untracked-files=all"],
            &mut identity_commands,
        )?;
        if after != head
            || !status_after.is_empty()
            || source_snapshot(&root, &mut identity_commands)? != files
        {
            return Err("O07 replay qualification source changed during execution".into());
        }
        Ok::<_, String>(())
    })();
    let evidence = json!({
        "schema_version": 1,
        "plan_id": "O07",
        "status": if result.is_ok() { "passed" } else { "failed" },
        "scope": format!("{REPLAY_SCOPE}; {SAVED_ORIGIN_SCOPE}"),
        "source": {"head": head.trim(), "working_tree": tree, "files": files},
        "toolchain": toolchain,
        "identity_commands": identity_commands,
        "commands": commands,
        "error": result.as_ref().err(),
    });
    if let Some(path) = output {
        write_evidence(&root, path, &evidence)?;
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&evidence).map_err(|error| error.to_string())?
    );
    result
}
