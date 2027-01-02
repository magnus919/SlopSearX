//! Bind each F01 state row to an executed, validated G04 observation.
use super::digest;
use crate::Result;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const SEARCH: &str = "g04-executed-search-state-rehearsal";
const IDENTITY: &str = "g04-executed-identity-rehearsal";
const RESEARCH: &str = "g04-executed-research-rehearsal";
const SAVED: &str = "g04-executed-saved-workflow-rehearsal";
const STAGED: &str = "g04-executed-staged-rehearsal";
const FINAL: &str = "g04-executed-final-state-rehearsal";
const MIXED: &str = "g04-executed-offline-mixed-operator";

struct Binding {
    role: &'static str,
    path: &'static str,
    codec: &'static str,
    fixture_disposition: &'static str,
    original_reader: &'static str,
    requirement: &'static str,
}

fn binding(id: &str) -> Option<Binding> {
    let (role, path, codec, fixture_disposition, original_reader, requirement) = match id {
        "state.answer_cache" => (
            SEARCH,
            "/cases/cache_recompute",
            "answer:v2 JSON",
            "derived_fixture_recompute",
            "original cache fallback path",
            "Confirm cold and populated original answer reads across input scopes.",
        ),
        "state.canonical_search_cache" => (
            SEARCH,
            "/cases/cache_recompute",
            "search:v2 JSON to search:native:v1 JSON",
            "derived_fixture_recompute",
            "independent durable IDs and native cold recomputation",
            "Keep cold-cache behavior and durable identity independent.",
        ),
        "state.suggestion_cache" => (
            SEARCH,
            "/cases/cache_recompute",
            "suggest JSON positive and empty values",
            "derived_fixture_recompute",
            "original suggestion hit and miss reader",
            "Confirm both original and native positive, empty, and expired suggestion paths.",
        ),
        "state.engine_rate_window" => (
            SEARCH,
            "/cases/admission_drain",
            "legacy counter to native server-time counter",
            "controlled_fixture_drain",
            "legacy writer window drain",
            "Bind old-window retirement to exclusive writer admission for each quota class.",
        ),
        "state.upstream_cooldown" => (
            SEARCH,
            "/cases/admission_drain",
            "shared cooldown marker and deadline",
            "shared_fixture_expiry",
            "original cooldown absence/expiry interpretation",
            "Verify original reader preserves live cooldown and distinguishes unavailable from absent.",
        ),
        "state.engine_stats" => (
            FINAL,
            "/case/observations",
            "legacy stats hashes to compatible native observation fields",
            "preserved_fixture_evidence",
            "original stats writer and absent-stats behavior",
            "Reconcile original reader coverage for native and unknown observation outcomes.",
        ),
        "state.query_audit" => (
            FINAL,
            "/case/original_reader_input/observations",
            "legacy and native stream field pairs",
            "preserved_fixture_evidence",
            "original audit writer and stream reader",
            "Verify retention/redaction and old-reader treatment of native observation fields.",
        ),
        "state.oauth_access" => (
            IDENTITY,
            "/case",
            "legacy access digest records to native issued authority",
            "exclusive_fixture_drain_reissue",
            "original access lookup denies retired native handle",
            "Tie retired access authorities and new issue to the same exclusive handoff.",
        ),
        "state.oauth_client" => (
            IDENTITY,
            "/case",
            "legacy client JSON to native registration authority",
            "exclusive_fixture_drain_reissue",
            "original client record lookup",
            "Verify retained registration semantics or explicit controlled re-registration.",
        ),
        "state.oauth_code" => (
            IDENTITY,
            "/case",
            "legacy single-use code JSON and native atomic redemption",
            "exclusive_fixture_drain_reissue",
            "original code reader rejects retired generation",
            "Confirm whole old code generation is retired before original issuer resumes.",
        ),
        "state.oauth_refresh" => (
            IDENTITY,
            "/case",
            "legacy refresh records and native rotation/revocation",
            "exclusive_fixture_drain_reissue",
            "original refresh reader rejects retired native token",
            "Bind rotation-family revocation and reissue to exclusive writer handoff.",
        ),
        "state.portal_audit" => (
            IDENTITY,
            "/case",
            "legacy and native portal audit stream field pairs",
            "preserved_fixture_evidence",
            "original audit retention and redacted event reader",
            "Verify original readback of retained native audit without reinterpreting identity.",
        ),
        "state.portal_mutation" => (
            MIXED,
            "/receipt",
            "legacy guard JSON, native guard JSON and saved-control receipt digest",
            "retained_fixture_replay_and_hold",
            "original saved-control revision CAS on resolved checkpoint",
            "Keep unknown or unattributed outcomes fenced. Qualify other mutation actions independently.",
        ),
        "state.portal_oidc_transaction" => (
            IDENTITY,
            "/case",
            "legacy transaction JSON and keyed native transaction",
            "exclusive_fixture_drain_reissue",
            "original consumer denies retired transaction IDs",
            "Reconcile outstanding callbacks before fresh original sign-in.",
        ),
        "state.portal_session" => (
            IDENTITY,
            "/case",
            "legacy session JSON and keyed native session",
            "exclusive_fixture_drain_reissue",
            "original session resolver denies retired native handles",
            "Require a verified exclusive generation and current membership on fresh sign-in.",
        ),
        "state.portal_rate_limit" => (
            IDENTITY,
            "/case",
            "legacy quota counter and native rate window",
            "controlled_fixture_drain",
            "original rate window expiry and readmission",
            "Observe both quota generations drain before admitting the rollback writer.",
        ),
        "state.research_budget" => (
            RESEARCH,
            "/cases/research_snapshot_handoff_and_rollback",
            "embedded research job/attempt JSON",
            "scoped_fixture_only",
            "original job decoder preserves charged unknown attempt",
            "Reconcile every attempt purpose, budget class and unknown external result.",
        ),
        "state.research_idempotency" => (
            RESEARCH,
            "/cases/research_snapshot_handoff_and_rollback",
            "legacy delimiter key to native framed alias",
            "scoped_fixture_only",
            "original alias resolves the same durable job",
            "Prove online admission cannot reissue or misattribute a job from a stale or divergent retained alias.",
        ),
        "state.research_indexes" => (
            MIXED,
            "/receipt",
            "research ready/recent sorted sets and cursor records",
            "scoped_fixture_only",
            "original index eligibility and bounded repair",
            "Verify original readers distinguish ready hints from lease authority.",
        ),
        "state.research_job" => (
            RESEARCH,
            "/cases/research_snapshot_handoff_and_rollback",
            "shared source-compatible research job JSON",
            "scoped_fixture_only",
            "original Rust-created job read by ID and alias",
            "Reconcile original and native job transitions beyond the retained representative states.",
        ),
        "state.research_lease" => (
            MIXED,
            "/receipt/writer_contest",
            "research lease ownership token and absolute deadline",
            "scoped_fixture_only",
            "original write fence after native process termination",
            "Verify every in-flight legacy and native claimant is fenced without resetting the lease.",
        ),
        "state.retrieval_receipt" => (
            MIXED,
            "/receipt/retained_after_physical_expiry_reader_input",
            "mcp:retrieval-receipt:v1 JSON, alias and horizon index",
            "durable_fixture_read",
            "original replay after physical snapshot expiry",
            "Verify original readback at receipt equality/expiry and missing-source controls.",
        ),
        "state.saved_definition" => (
            SAVED,
            "/case",
            "source-compatible saved definition JSON and revision CAS",
            "scoped_fixture_only",
            "original read and stale-revision rejection",
            "Run original writer replay against the exact resolved saved-control checkpoint.",
        ),
        "state.saved_events" => (
            "g04-executed-saved-event-rehearsal",
            "/cases/checkpoint_restart_restore_and_rollback",
            "saved event stream, consumer horizon and framed acknowledgement cursor",
            "scoped_fixture_only",
            "original event reader and consumer cursor reverse projection",
            "Verify original event replay, gap/redaction and lagging consumer authority.",
        ),
        "state.saved_report_baseline" => (
            MIXED,
            "/receipt/legacy_reader_input",
            "saved report and baseline JSON plus report indexes",
            "scoped_fixture_only",
            "original report and baseline link readback",
            "Verify original report lineage and exact baseline across publication interruption.",
        ),
        "state.saved_schedule_lease" => (
            SAVED,
            "/case",
            "saved definition lease token and due sorted set",
            "scoped_fixture_only",
            "original scheduler stale revision/lease fencing",
            "Prove exclusive claimant and expired lease response for the original writer.",
        ),
        "state.saved_tombstone" => (
            SAVED,
            "/case",
            "saved deleted marker and absolute/persistent lifetime",
            "scoped_fixture_only",
            "original tombstone visibility without legacy writer admission",
            "Legacy writer rollback stays held until a pinned writer proves atomic identity denial with retained tombstones.",
        ),
        "state.snapshot" => (
            SEARCH,
            "/cases/cache_recompute",
            "immutable legacy snapshot JSON and independent opaque handle",
            "scoped_fixture_only",
            "original snapshot reader on current native-created bytes",
            "Observe original live, logically expired, physically absent and unavailable results.",
        ),
        "state.staged_admission_index" => (
            STAGED,
            "/cases/admission_rebuild_conflict_and_capacity",
            "legacy staged idempotency keys and ready/admission indexes",
            "scoped_fixture_only",
            "original admission alias replays the same staged record",
            "Check original collision, quota and rebuilt indexes against the same canonical rows.",
        ),
        "state.staged_lease_budget" => (
            STAGED,
            "/cases/restart_recover_and_replay_legacy_admission",
            "staged record lease/accounting and retained claim fence",
            "scoped_fixture_only",
            "original exhausted/unknown charge read and claimant fencing",
            "Verify original writer cannot repeat unknown incurred acquisition.",
        ),
        "state.staged_record" => (
            STAGED,
            "/cases/restart_recover_and_replay_legacy_admission",
            "source-compatible staged record JSON",
            "scoped_fixture_only",
            "original direct and idempotency record readback",
            "Verify original source-lineage and terminal/interrupted state distinctions.",
        ),
        _ => return None,
    };
    Some(Binding {
        role,
        path,
        codec,
        fixture_disposition,
        original_reader,
        requirement,
    })
}

type Locator = (&'static str, &'static str, &'static str);

fn detail_bindings(id: &str) -> &'static [Locator] {
    match id {
        "state.answer_cache" | "state.canonical_search_cache" | "state.suggestion_cache" => &[
            (
                "deadlines",
                SEARCH,
                "/cases/cache_recompute/observation/cache_deadlines_ms",
            ),
            (
                "cold_cache_and_reader_controls",
                SEARCH,
                "/cases/cache_recompute/observation/controls",
            ),
            (
                "rollback_image",
                SEARCH,
                "/cases/cache_recompute/backup/sha256",
            ),
        ],
        "state.engine_rate_window" | "state.upstream_cooldown" => &[
            (
                "legacy_counter_deadline",
                SEARCH,
                "/cases/admission_drain/observation/legacy_deadline_ms",
            ),
            (
                "native_counter_deadline",
                SEARCH,
                "/cases/admission_drain/observation/native_bucket_deadline_ms",
            ),
            (
                "shared_cooldown_deadline",
                SEARCH,
                "/cases/admission_drain/observation/cooldown_deadline_ms",
            ),
            (
                "quota_controls",
                SEARCH,
                "/cases/admission_drain/observation/controls",
            ),
            (
                "rollback_image",
                SEARCH,
                "/cases/admission_drain/backup/sha256",
            ),
        ],
        "state.oauth_access"
        | "state.oauth_client"
        | "state.oauth_code"
        | "state.oauth_refresh"
        | "state.portal_oidc_transaction"
        | "state.portal_session" => &[
            (
                "original_reader_inputs",
                IDENTITY,
                "/case/legacy_reader_input",
            ),
            ("exclusive_authority_controls", IDENTITY, "/case/controls"),
            (
                "rollback_image",
                IDENTITY,
                "/case/rollback_checkpoint/sha256",
            ),
        ],
        "state.portal_rate_limit" => &[
            (
                "legacy_window_deadline",
                IDENTITY,
                "/case/legacy_quota_deadline_ms",
            ),
            (
                "native_window_deadline",
                IDENTITY,
                "/case/native_quota_deadline_ms",
            ),
            ("exclusive_authority_controls", IDENTITY, "/case/controls"),
            (
                "rollback_image",
                IDENTITY,
                "/case/rollback_checkpoint/sha256",
            ),
        ],
        "state.portal_audit" => &[
            (
                "legacy_audit_deadline",
                IDENTITY,
                "/case/legacy_audit_deadline_ms",
            ),
            (
                "native_audit_deadline",
                IDENTITY,
                "/case/native_audit_deadline_ms",
            ),
            (
                "rollback_image",
                IDENTITY,
                "/case/rollback_checkpoint/sha256",
            ),
        ],
        "state.engine_stats" | "state.query_audit" => &[
            (
                "original_observation_inputs",
                FINAL,
                "/case/original_reader_input/observations",
            ),
            ("observation_controls", FINAL, "/case/controls"),
            ("rollback_image", FINAL, "/case/rollback_checkpoint/sha256"),
        ],
        "state.portal_mutation" => &[
            (
                "retained_guard_observations",
                MIXED,
                "/receipt/reverse/observations/mixed",
            ),
            ("scoped_guard_refusals", FINAL, "/case/controls"),
            (
                "resolved_command_receipt",
                MIXED,
                "/receipt/old_writer_readiness/command_receipt_sha256",
            ),
            (
                "resolved_guard_deadline",
                MIXED,
                "/receipt/old_writer_readiness/guard_expiry_ms",
            ),
            (
                "resolved_command_deadline",
                MIXED,
                "/receipt/old_writer_readiness/command_receipt_expiry_ms",
            ),
            (
                "resolved_rollback_image",
                MIXED,
                "/receipt/old_writer_readiness/checkpoint_sha256",
            ),
        ],
        "state.research_job" | "state.research_idempotency" | "state.research_budget" => &[
            (
                "job_deadline",
                RESEARCH,
                "/cases/research_snapshot_handoff_and_rollback/job_expiry_ms",
            ),
            (
                "native_alias_deadline",
                RESEARCH,
                "/cases/research_snapshot_handoff_and_rollback/native_alias_expiry_ms",
            ),
            (
                "legacy_alias_deadline",
                RESEARCH,
                "/cases/research_snapshot_handoff_and_rollback/legacy_alias_expiry_ms",
            ),
            (
                "unknown_attempt_retained",
                RESEARCH,
                "/cases/research_snapshot_handoff_and_rollback/unknown_attempt_preserved",
            ),
            (
                "rollback_refusals",
                RESEARCH,
                "/cases/refuses_unrepresentable_or_incomplete_rollback/controls",
            ),
            (
                "mixed_rollback_image",
                MIXED,
                "/receipt/rollback_checkpoint_sha256",
            ),
        ],
        "state.research_lease" | "state.research_indexes" => &[
            ("lease_reaped_and_fenced", MIXED, "/receipt/writer_contest"),
            (
                "ready_members",
                RESEARCH,
                "/cases/research_snapshot_handoff_and_rollback/ready_members",
            ),
            (
                "recent_members",
                RESEARCH,
                "/cases/research_snapshot_handoff_and_rollback/recent_members",
            ),
            (
                "mixed_rollback_image",
                MIXED,
                "/receipt/rollback_checkpoint_sha256",
            ),
        ],
        "state.retrieval_receipt" => &[
            (
                "physical_receipt_deadlines",
                MIXED,
                "/receipt/retained_after_physical_expiry_reader_input/physical_deadlines",
            ),
            (
                "source_snapshot_deadline",
                MIXED,
                "/receipt/retained_after_physical_expiry_reader_input/original_snapshot_absolute_expiry_ms",
            ),
            (
                "control_cases",
                SEARCH,
                "/cases/receipt_recovery/observation/controls",
            ),
            (
                "mixed_rollback_image",
                MIXED,
                "/receipt/rollback_checkpoint_sha256",
            ),
        ],
        "state.snapshot" => &[
            (
                "snapshot_deadline",
                SEARCH,
                "/cases/cache_recompute/observation/snapshot_deadline_ms",
            ),
            (
                "snapshot_payload",
                SEARCH,
                "/cases/cache_recompute/observation/snapshot_sha256",
            ),
            (
                "rollback_image",
                SEARCH,
                "/cases/cache_recompute/backup/sha256",
            ),
        ],
        "state.saved_definition" | "state.saved_schedule_lease" | "state.saved_tombstone" => &[
            ("lease_before_restart", SAVED, "/case/lease_deadline_ms"),
            (
                "lease_after_restart",
                SAVED,
                "/case/restarted_lease_deadline_ms",
            ),
            (
                "tombstone_before_restore",
                SAVED,
                "/case/tombstone_deadline_ms",
            ),
            (
                "tombstone_after_restore",
                SAVED,
                "/case/restored_tombstone_deadline_ms",
            ),
            ("tombstone_refusal", SAVED, "/case/tombstone_preflight"),
            ("rollback_image", SAVED, "/case/backup/sha256"),
        ],
        "state.saved_report_baseline" => &[
            (
                "report_payload_sha256",
                MIXED,
                "/receipt/legacy_reader_input/report_payload_sha256",
            ),
            (
                "report_deadline",
                MIXED,
                "/receipt/legacy_reader_input/report_absolute_expiry_ms",
            ),
            (
                "mixed_rollback_image",
                MIXED,
                "/receipt/rollback_checkpoint_sha256",
            ),
        ],
        "state.saved_events" => &[
            (
                "acknowledgement_deadline",
                MIXED,
                "/receipt/legacy_reader_input/ack_absolute_expiry_ms",
            ),
            (
                "legacy_acknowledgement",
                MIXED,
                "/receipt/legacy_reader_input/acknowledged",
            ),
            (
                "mixed_rollback_image",
                MIXED,
                "/receipt/rollback_checkpoint_sha256",
            ),
        ],
        "state.staged_record" | "state.staged_admission_index" | "state.staged_lease_budget" => &[
            (
                "lease_before_restart",
                STAGED,
                "/cases/restart_recover_and_replay_legacy_admission/lease_deadline_at_checkpoint_ms",
            ),
            (
                "lease_after_restart",
                STAGED,
                "/cases/restart_recover_and_replay_legacy_admission/lease_deadline_at_restart_ms",
            ),
            (
                "record_after_restore",
                STAGED,
                "/cases/restart_recover_and_replay_legacy_admission/restored_record_deadline_ms",
            ),
            (
                "unknown_observed_calls",
                STAGED,
                "/cases/restart_recover_and_replay_legacy_admission/unknown_observed_calls_preserved",
            ),
            (
                "index_rebuild_controls",
                STAGED,
                "/cases/admission_rebuild_conflict_and_capacity",
            ),
            (
                "rollback_image",
                STAGED,
                "/cases/restart_recover_and_replay_legacy_admission/backup/sha256",
            ),
        ],
        _ => &[],
    }
}

fn evidence_binding(evidence: &[&Value], role: &str, path: &str, id: &str) -> Result<Value> {
    let fixture = evidence
        .iter()
        .find(|case| case["role"] == role)
        .ok_or_else(|| format!("G04 missing validated evidence {role} for {id}"))?;
    let value = fixture
        .pointer(path)
        .filter(|value| !value.is_null())
        .ok_or_else(|| format!("G04 missing observation {path} for {id}"))?;
    let summary = if value.is_number() || value.is_boolean() || value.is_string() {
        value.clone()
    } else {
        Value::Null
    };
    Ok(json!({
        "role":role,"json_pointer":path,"observed_scalar":summary,
        "observation_sha256":digest(&serde_json::to_vec(value).map_err(|error| error.to_string())?),
        "receipt_sha256":digest(&serde_json::to_vec(fixture).map_err(|error| error.to_string())?),
    }))
}

// These are historical observations from separate pinned reader executions. They
// carry forward the exact scope and do not attest to the current executable.
const ORIGINAL_READER_INDEX: &str =
    include_str!("../../../../docs/rust-rewrite/g04/original-reader-evidence.json");

fn historical_reader(id: &str, history: &Value) -> Result<Value> {
    let (case, fields): (&str, &[&str]) = match id {
        "state.oauth_access"
        | "state.oauth_code"
        | "state.oauth_refresh"
        | "state.portal_oidc_transaction"
        | "state.portal_session" => (
            "identity",
            &[
                "original_readers_deny_retired_handles",
                "fresh_original_reader",
            ],
        ),
        "state.oauth_client" => (
            "identity",
            &["source_original_reader", "fresh_original_reader"],
        ),
        "state.engine_stats" | "state.query_audit" => {
            ("observations", &["legacy_observation_writers_matched"])
        }
        "state.portal_mutation" => (
            "observations",
            &["legacy_mutation_guard", "changed_digest_conflicts"],
        ),
        "state.research_job" | "state.research_idempotency" | "state.research_budget" => {
            ("mixed", &["research"])
        }
        "state.retrieval_receipt" => ("mixed", &["retrieval", "retained_after_physical_expiry"]),
        "state.saved_definition"
        | "state.saved_events"
        | "state.saved_report_baseline"
        | "state.staged_record"
        | "state.staged_admission_index" => ("mixed", &["saved_and_staged"]),
        _ => return Ok(Value::Null),
    };
    let receipt = history["receipts"]
        .as_array()
        .and_then(|receipts| receipts.iter().find(|row| row["id"] == case))
        .ok_or("G04 historical original reader receipt missing")?;
    if ![
        "native_receipt_sha256",
        "original_reader_sha256",
        "checkpoint_sha256",
    ]
    .into_iter()
    .all(|key| super::saved_events::sha(&receipt[key]))
    {
        return Err("G04 historical original reader receipt digest invalid".into());
    }
    let mut observations = serde_json::Map::new();
    for field in fields {
        let value = receipt["observations"]
            .get(*field)
            .filter(|value| !value.is_null())
            .ok_or("G04 historical original reader observation missing")?;
        observations.insert((*field).into(), value.clone());
    }
    Ok(json!({
        "source":receipt["source"],"native_receipt_sha256":receipt["native_receipt_sha256"],
        "original_reader_sha256":receipt["original_reader_sha256"],
        "checkpoint_sha256":receipt["checkpoint_sha256"],"observations":observations,
    }))
}

const SAVED_DEFINITION_WRITER: &[u8] =
    include_bytes!("../../../../docs/rust-rewrite/g04/saved-definition-original-writer.json");

fn saved_definition_writer(bytes: &[u8]) -> Result<Value> {
    let receipt: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let receipt_sha256 = digest(bytes);
    if receipt_sha256 != "8a32ce145f524540e6cb2343c83dbb1bbfc4249bdcad379261f66619143eb7a2"
        || receipt["status"] != "passed"
        || receipt["source"] != "ff52685777a0c17452c43911dc9a6641397b5d4a"
        || receipt["native_receipt_sha256"]
            != "62fe0af6af08604cf6e6001665683466684717d5c72d8d93dc10b32204429028"
        || receipt["checkpoint_sha256"]
            != "a257266db10bc3c81f19d8dd12ff328b45b923fcbf9dfb8d4c2df9322961bbea"
        || receipt["legacy_writer"]
            != json!({
                "fresh_original_revision":3,"legacy_guard_replay":true,
                "native_command_receipt_unchanged":true,"stale_original_revision_refused":true
            })
    {
        return Err("G04 original saved-definition writer custody or outcome differs".into());
    }
    Ok(json!({
        "source":receipt["source"],"native_receipt_sha256":receipt["native_receipt_sha256"],
        "checkpoint_sha256":receipt["checkpoint_sha256"],"original_writer_sha256":receipt_sha256,
        "observations":receipt["legacy_writer"],
    }))
}

const SAVED_LEASE_WRITER: &[u8] =
    include_bytes!("../../../../docs/rust-rewrite/g04/saved-lease-handover-evidence.json");

fn saved_lease_writer(bytes: &[u8]) -> Result<Value> {
    let receipt: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let result = &receipt["result"];
    let leases = &result["leases"];
    let definitions = &result["definitions"];
    let positive_deadline = |value: &Value| value.as_u64().is_some_and(|millis| millis > 0);
    let retained_deadline =
        |owner: &Value, restored: &Value| positive_deadline(owner) && owner == restored;
    let tokens = [
        &leases["native_sha256"],
        &leases["original_sha256"],
        &leases["recovered_sha256"],
    ];
    if digest(bytes) != "5980048ddb79f28e34aad716b7de616f77b62308b906cec0e4ff8a52778dc200"
        || receipt["schema"] != "g04-retained-original-lease-handover/1"
        || receipt["source"] != "fd45c187d80a6c58101fa7c2771f5671b185ce67"
        || receipt["source_tree"] != "7007687b576d6456bb909df2c2c61acc9cfb91b1"
        || receipt["original_baseline"] != "577973146b9c78c212dc6005a603156eb9cd65d7"
        || ![
            "test_executable_sha256",
            "test_stdout_sha256",
            "original_peer_sha256",
            "valkey_sha256",
        ]
        .into_iter()
        .all(|key| super::saved_events::sha(&receipt[key]))
        || result["schema"] != "g04-saved-lease-handover/1"
        || result["tenant"] != "g04:saved"
        || result["saved_id"] != "saved-g04-active"
        || result["revision"] != 1
        || result["external_provider_calls"] != 0
        || result["production_promotion"] != false
        || !super::saved_events::sha(&result["native_checkpoint_sha256"])
        || !super::saved_events::sha(&result["rollback_checkpoint_sha256"])
        || result["native_checkpoint_sha256"] == result["rollback_checkpoint_sha256"]
        || !tokens.into_iter().all(super::saved_events::sha)
        || tokens[0] == tokens[1]
        || tokens[0] == tokens[2]
        || tokens[1] == tokens[2]
        || !retained_deadline(
            &leases["native_deadline_ms"],
            &leases["native_restarted_deadline_ms"],
        )
        || !retained_deadline(
            &leases["original_deadline_ms"],
            &leases["original_restored_deadline_ms"],
        )
        || !positive_deadline(&leases["recovered_deadline_ms"])
        || !retained_deadline(
            &definitions["native_deadline_ms"],
            &definitions["native_restarted_deadline_ms"],
        )
        || !retained_deadline(
            &definitions["original_deadline_ms"],
            &definitions["original_restored_deadline_ms"],
        )
        || ![
            "native_expired_original_single_claim",
            "original_expired_native_single_claim",
            "live_original_and_native_contenders_refused",
            "stale_native_mutations_refused",
            "no_stale_report",
        ]
        .into_iter()
        .all(|key| result[key] == true)
        || result["stale_original_mutations"]
            != json!({"renewed":false,"released":false,"published":false})
        || result["recovered_native_report_count"] != 1
    {
        return Err("G04 original/native saved lease custody or handover outcome differs".into());
    }
    Ok(receipt)
}

const SAVED_REPORT_WRITER: &[u8] =
    include_bytes!("../../../../docs/rust-rewrite/g04/saved-report-handover-evidence.json");

fn saved_report_writer(bytes: &[u8]) -> Result<Value> {
    use super::saved_events::sha;

    let receipt: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let result = &receipt["result"];
    let [earlier, later] = result["reports"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    else {
        return Err("G04 saved report handover must retain exactly two reports".into());
    };
    let valid_image = |image: &Value| {
        sha(&image["sha256"])
            && image["deadline_ms"]
                .as_u64()
                .is_some_and(|millis| millis > 0)
    };
    if digest(bytes) != "a1ed2f69fd0e6b6a213f8be126248528959157ed00efa347290e66c116acd46b"
        || receipt["schema"] != "g04-retained-saved-report-handover/1"
        || receipt["source"] != "f685e065296834b31c86f5aa38620f06d1216c7d"
        || receipt["original_baseline"] != "577973146b9c78c212dc6005a603156eb9cd65d7"
        || ![
            "test_executable_sha256",
            "test_stdout_sha256",
            "original_peer_sha256",
            "valkey_sha256",
        ]
        .into_iter()
        .all(|key| sha(&receipt[key]))
        || result["schema"] != "g04-saved-report-handover/1"
        || result["tenant"] != "g04:report"
        || result["saved_id"] != "saved-g04-report"
        || result["revision"] != 1
        || result["external_provider_calls"] != 0
        || result["production_promotion"] != false
        || !sha(&result["before_checkpoint_sha256"])
        || !sha(&result["rollback_checkpoint_sha256"])
        || result["before_checkpoint_sha256"] == result["rollback_checkpoint_sha256"]
        || result["before_commit_signal"] != 9
        || result["before_acknowledgement_signal"] != 9
        || ![earlier, later].into_iter().all(|report| {
            report["run_id"].as_str().is_some_and(|run| !run.is_empty())
                && valid_image(&report["image"])
        })
        || earlier["run_id"] == later["run_id"]
        || earlier["image"]["sha256"] == later["image"]["sha256"]
        || later["run_id"] != result["latest_run_id"]
        || !valid_image(&result["initial_baseline"])
        || !valid_image(&result["retained_baseline"])
        || result["initial_baseline"]["sha256"] == result["retained_baseline"]["sha256"]
        || result["report_index_count"] != 2
        || ![
            "original_and_native_retries_refused",
            "native_and_original_readback",
            "all_images_and_deadlines_unchanged",
            "foreign_tenant_refused",
        ]
        .into_iter()
        .all(|key| result[key] == true)
    {
        return Err("G04 saved report and baseline custody or recovery outcome differs".into());
    }
    Ok(receipt)
}

const SAVED_EVENT_HANDOVER: &[u8] =
    include_bytes!("../../../../docs/rust-rewrite/g04/saved-event-handover-evidence.json");

fn saved_event_handover(bytes: &[u8]) -> Result<Value> {
    use super::saved_events::{cursor, sha};

    let receipt: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let result = &receipt["result"];
    let [first, second, third] = result["cursor"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    else {
        return Err("G04 saved event handover must retain three ordered cursors".into());
    };
    if digest(bytes) != "548100e74abdf1f114992ebc6757336061d4059891a30117ba1d66d67f44bbef"
        || receipt["schema"] != "g04-retained-saved-event-handover/1"
        || receipt["source"] != "fe531a2ea9fff8e9febf3db2d4c8178a8085f1b0"
        || receipt["source_tree"] != "2dcfb8f3c92eec33320b2b72b5aee8821fc20b99"
        || receipt["original_baseline"] != "8843ad958369913092b94f750fc32192f6eeb106"
        || ![
            "test_executable_sha256",
            "test_stdout_sha256",
            "original_peer_sha256",
            "valkey_sha256",
        ]
        .into_iter()
        .all(|key| sha(&receipt[key]))
        || result["schema"] != "g04-original-event-handover/1"
        || result["tenant"] != "g04-workspace"
        || result["consumer"] != "g04-reader"
        || cursor(first)
            .zip(cursor(second))
            .zip(cursor(third))
            .is_none_or(|((first, second), third)| first >= second || second >= third)
        || !sha(&result["checkpoint_sha256"])
        || !sha(&result["rollback_checkpoint_sha256"])
        || result["checkpoint_sha256"] == result["rollback_checkpoint_sha256"]
        || result["ack_deadline_ms"]
            .as_u64()
            .zip(result["refreshed_ack_deadline_ms"].as_u64())
            .is_none_or(|(initial, refreshed)| initial == 0 || refreshed <= initial)
        || result["consumer_horizon_before"]
            .as_f64()
            .zip(result["consumer_horizon_after"].as_f64())
            .is_none_or(|(initial, refreshed)| initial <= 0.0 || refreshed <= initial)
        || result["projection_writes"] != 1
        || result["projection_retry_writes"] != 0
        || result["external_provider_calls"] != 0
        || result["production_promotion"] != false
        || ![
            "original_native_replay",
            "original_native_redaction",
            "original_native_gap",
            "lagging_ack_monotonic",
            "expired_ack_refused",
            "foreign_tenant_empty",
            "foreign_ack_refused",
        ]
        .into_iter()
        .all(|key| result[key] == true)
    {
        return Err("G04 saved event custody or consumer recovery outcome differs".into());
    }
    Ok(receipt)
}

const SAVED_TOMBSTONE_HOLD: &[u8] =
    include_bytes!("../../../../docs/rust-rewrite/g04/saved-tombstone-handover-evidence.json");

fn saved_tombstone_hold(bytes: &[u8]) -> Result<Value> {
    use super::saved_events::sha;

    let receipt: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let result = &receipt["result"];
    let workflow = &receipt["saved_workflow_requalification"];
    if digest(bytes) != "b95d4d5ba55344fcdc65f9ae34db2b516508b229a5f6cbebcc3dacd16eec78db"
        || receipt["schema"] != "g04-retained-saved-tombstone-handover/1"
        || receipt["source"] != "74d13ff92a8b992dca294efd0520756b2543c6e0"
        || receipt["source_tree"] != "0c75ed61006b2abe24c928d72b6a854a36f8d12b"
        || receipt["original_baseline"] != "8843ad958369913092b94f750fc32192f6eeb106"
        || ![
            "test_executable_sha256",
            "test_stdout_sha256",
            "original_peer_sha256",
            "valkey_sha256",
        ]
        .into_iter()
        .all(|key| sha(&receipt[key]))
        || workflow["source"] != "fd45c187d80a6c58101fa7c2771f5671b185ce67"
        || !sha(&workflow["test_stdout_sha256"])
        || !sha(&workflow["test_executable_sha256"])
        || result["schema"] != "g04-saved-tombstone-handover/1"
        || result["tenant"] != "g04-workflow"
        || result["saved_id"] != "g04-tombstone-retired"
        || result["permanent_deadline_ms"] != -1
        || !result["ordinary_delete_deadline_ms"]
            .as_u64()
            .is_some_and(|deadline| deadline > 0)
        || ![
            "marker_sha256",
            "checkpoint_sha256",
            "capsule_sha256",
            "expiring_capsule_sha256",
            "operator_sha256",
        ]
        .into_iter()
        .all(|key| sha(&result[key]))
        || result["capsule_sha256"] == result["expiring_capsule_sha256"]
        || result["rollback_refusal"] != "legacy_writer_hold_saved_tombstone"
        || result["rollback_output_created"] != false
        || result["original_writer_admitted"] != false
        || result["external_provider_calls"] != 0
        || result["production_promotion"] != false
        || ![
            "native_create_refused",
            "native_replay_refused",
            "foreign_identity_unaffected",
            "original_read_only_verified",
            "retained_images_unchanged",
            "original_create_negative_copy_only",
            "expiring_create_preserved",
            "expiring_rollback_held",
        ]
        .into_iter()
        .all(|key| result[key] == true)
    {
        return Err("G04 saved tombstone custody or rollback hold differs".into());
    }
    Ok(receipt)
}

const RESEARCH_JOB_ALIASES: &[u8] = include_bytes!(
    "../../../../docs/rust-rewrite/g04/research-job-alias-reconciliation-evidence.json"
);

fn research_job_alias_reconciliation(bytes: &[u8]) -> Result<Value> {
    use super::saved_events::sha;

    const ROWS: [(&str, &str, &str); 4] = [
        ("research-alpha", "original-intent", "original-alpha"),
        ("research-beta", "original-intent", "original-beta"),
        ("research-alpha", "native-intent", "native-alpha"),
        ("research-beta", "native-intent", "native-beta"),
    ];

    let receipt: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let result = &receipt["result"];
    let lifecycle = &result["lifecycle"];
    let window = &result["valid_alias_window"];
    let expiry = &window["forward_pair_expiry"];
    let target_loss = &window["target_only_loss"];
    let mut expected_rows = BTreeSet::from(ROWS);
    let mut expected_conflicts: BTreeSet<_> = ROWS
        .iter()
        .flat_map(|&(tenant, alias, _)| [(tenant, alias, "legacy"), (tenant, alias, "framed")])
        .collect();
    let positive_expiry = |value: &Value| value.as_u64().filter(|expiry| *expiry > 0);
    for row in result["rows"]
        .as_array()
        .ok_or("G04 research authority rows missing")?
    {
        let (Some(tenant), Some(alias), Some(job)) = (
            row["tenant"].as_str(),
            row["alias"].as_str(),
            row["job"].as_str(),
        ) else {
            return Err("G04 research authority identity missing".into());
        };
        let attempt_state = if alias == "original-intent" {
            "failed"
        } else {
            "interrupted"
        };
        let accounting = &row["accounting"];
        if !expected_rows.remove(&(tenant, alias, job))
            || accounting["id"] != job
            || accounting["tenant"] != tenant
            || accounting["state"] != "failed"
            || accounting["budget"] != json!({"attempts":1,"engine_attempts":1,"results":0})
            || accounting["attempts"]
                .as_array()
                .is_none_or(|attempts| attempts.len() != 1)
            || accounting["attempts"][0][1] != attempt_state
            || !sha(&row["job_sha256"])
            || !sha(&row["alias_sha256"])
            || positive_expiry(&row["job_expiry_ms"])
                .zip(positive_expiry(&row["alias_expiry_ms"]))
                .is_none_or(|(job, alias)| job < alias)
        {
            return Err("G04 research job or alias image differs".into());
        }
    }
    for case in result["conflicts"]
        .as_array()
        .ok_or("G04 research alias conflicts missing")?
    {
        let (Some(tenant), Some(alias), Some(namespace)) = (
            case["tenant"].as_str(),
            case["alias"].as_str(),
            case["namespace"].as_str(),
        ) else {
            return Err("G04 research alias conflict attribution missing".into());
        };
        if !expected_conflicts.remove(&(tenant, alias, namespace))
            || case["operator_refused"] != true
            || case["created"] != false
            || case["authority_unchanged"] != true
            || case["online_refused"] != (namespace == "framed")
        {
            return Err("G04 research alias conflict result differs".into());
        }
    }
    let snapshots = lifecycle["successful_snapshots"]
        .as_array()
        .map(Vec::as_slice);
    let cancellations = lifecycle["cancellations"].as_array().map(Vec::as_slice);
    if digest(bytes) != "a0e5669e21d36c921dc5e22cacf4323ff21fad4a89dd28621197fe200c99a320"
        || receipt["schema"] != "g04-retained-research-job-alias-reconciliation/1"
        || receipt["source"] != "457325fae4dcedc45d3eb2d32f4d9e4a988f5c8f"
        || receipt["source_tree"] != "0ff678670aec99f99a1f8864450d06be5b165ea5"
        || receipt["original_baseline"] != "577973146b9c78c212dc6005a603156eb9cd65d7"
        || ![
            "test_executable_sha256",
            "test_stdout_sha256",
            "original_peer_sha256",
            "valkey_sha256",
        ]
        .into_iter()
        .all(|key| sha(&receipt[key]))
        || result["schema"] != "g04-research-alias-authority/1"
        || !expected_rows.is_empty()
        || !expected_conflicts.is_empty()
        || ![
            "original_checkpoint_sha256",
            "latest_checkpoint_sha256",
            "rollback_capsule_sha256",
            "operator_sha256",
        ]
        .into_iter()
        .all(|key| sha(&result[key]))
        || result["replay_reissued_jobs"] != 0
        || result["lost_charges"] != 0
        || result["external_provider_calls"] != 0
        || result["production_promotion"] != false
        || ![
            "all_retained_authority_images_preserved",
            "cross_tenant_jobs_refused",
            "occupied_native_id_refused",
            "stale_legacy_operator_refused",
            "stale_legacy_original_refused",
            "stale_legacy_native_negative_copy_reissued",
        ]
        .into_iter()
        .all(|key| result[key] == true)
        || ![
            "original_retry_and_extend_prepared",
            "native_retry_and_extend_prepared",
            "original_and_native_live_retry_refused",
            "original_and_native_expiry_preserved",
            "charges_and_attempt_history_preserved",
            "terminal_non_resurrection",
        ]
        .into_iter()
        .all(|key| lifecycle[key] == true)
        || window["fixture_eviction_policy"] != "noeviction"
        || window["production_fencing_verified"] != false
        || !sha(&expiry["forward_capsule_sha256"])
        || positive_expiry(&expiry["paired_alias_deadline_ms"])
            .zip(positive_expiry(&expiry["observed_absent_ms"]))
            .zip(positive_expiry(&expiry["canonical_job_expiry_ms"]))
            .is_none_or(|((alias, observed), job)| observed < alias || observed >= job)
        || expiry["canonical_history_preserved"] != true
        || expiry["native_new_job_after_window"] != true
        || expiry["post_expiry_operator_refusal"] != "job_alias_missing"
        || positive_expiry(&target_loss["alias_deadline_ms"]).is_none()
        || target_loss["paired_alias_images_preserved"] != true
        || target_loss["native_read_malformed"] != true
        || target_loss["native_create_refused"] != true
        || target_loss["original_no_job_no_create"] != true
        || target_loss["new_jobs"] != 0
        || target_loss["remaining_authority_changed"] != false
        || target_loss["operator_refusal"] != "alias_authority_missing"
        || target_loss["rollback_output_created"] != false
        || !sha(&lifecycle["reconciled_capsule_sha256"])
        || lifecycle["provider_calls"] != 0
        || !matches!(snapshots, Some([left, right])
            if left["cursor"] == "snap-510024800001" && right["cursor"] == "snap-510024800002"
                && [left, right].into_iter().all(|snapshot|
                    sha(&snapshot["sha256"]) && positive_expiry(&snapshot["expiry_ms"]).is_some()))
        || !matches!(cancellations, Some([left, right])
            if left["job"] == "original-alpha" && right["job"] == "native-alpha"
                && [left, right].into_iter().all(|cancel|
                    cancel["operator_hold"] == "undrained_research_authority"
                        && cancel["terminal_replay_preserved"] == true
                        && sha(&cancel["marker_sha256"])
                        && positive_expiry(&cancel["marker_expiry_ms"]).is_some()))
    {
        return Err("G04 research lifecycle or alias reconciliation evidence differs".into());
    }
    Ok(receipt)
}

const RESEARCH_LEASE_INDEX_HANDOVER: &[u8] =
    include_bytes!("../../../../docs/rust-rewrite/g04/research-lease-index-handover-evidence.json");

fn research_lease_index_handover(bytes: &[u8]) -> Result<Value> {
    let receipt: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let sha = super::saved_events::sha;
    let cases = receipt["result"].as_array().map(Vec::as_slice);
    let positive = |value: &Value| value.as_i64().filter(|millis| *millis > 0);
    let valid_case = |case: &Value| {
        let restored = positive(&case["lease_expiry_after_restart"]);
        let successor = positive(&case["successor_lease_expiry_ms"]);
        let retention = positive(&case["job_retention_after_restart_ms"]);
        let deadline = case["deadline"].as_f64();
        let recent = case["repaired_recent_score"].as_f64();
        let ready = case["repaired_ready_score"].as_f64();
        matches!((restored, successor, retention, deadline, recent, ready),
            (Some(restored), Some(successor), Some(retention), Some(deadline), Some(recent), Some(ready))
            if restored < successor && successor < retention && deadline > successor as f64 / 1000.0
                && (deadline - recent - 600.0).abs() < 0.001
                && (ready - successor as f64 / 1000.0).abs() < 0.010)
            && case["ready_tenants"]
                == json!(["research-lease-bystander", "research-lease-fixture"])
            && case["race_original_won"].is_boolean()
            && sha(&case["checkpoint_sha256"])
            && [
                "losers_fenced_before_and_after_reclaim",
                "stale_due_hint_refused",
                "private_race_exactly_one_claimant",
                "bystander_unchanged",
            ]
            .into_iter()
            .all(|key| case[key] == true)
    };
    if digest(bytes) != "bd6bef5913a482b9f7576049ae3b7b554eda525b26d2e481a5d54eb047a0a082"
        || receipt["schema"] != "g04-retained-research-lease-index-handover/1"
        || receipt["source"] != "d1f0ec4439cf3b9bd9f9870fad299bda63b2a9b6"
        || receipt["source_tree"] != "90a4094c739d9cfd93f6d1e6784dab37dfc5dd50"
        || receipt["original_baseline"] != "577973146b9c78c212dc6005a603156eb9cd65d7"
        || receipt["production_promotion"] != false
        || ![
            "original_peer_sha256",
            "test_executable_sha256",
            "test_stdout_sha256",
            "valkey_sha256",
        ]
        .into_iter()
        .all(|key| sha(&receipt[key]))
        || receipt["network"]["unix_socket"] != true
        || ![
            "192.0.2.1/tcp",
            "192.0.2.1/udp",
            "2001:db8::1/tcp",
            "2001:db8::1/udp",
        ]
        .into_iter()
        .all(|key| receipt["network"]["external_ip_connect_denied"][key] == "EPERM")
        || !matches!(cases, Some([native_first, original_first])
            if native_first["original_first"] == false && original_first["original_first"] == true
                && native_first["checkpoint_sha256"] != original_first["checkpoint_sha256"]
                && valid_case(native_first) && valid_case(original_first))
    {
        return Err("G04 original/native research lease or index handover evidence differs".into());
    }
    Ok(receipt)
}

const RESEARCH_BUDGET_HANDOVER: &[u8] =
    include_bytes!("../../../../docs/rust-rewrite/g04/research-budget-handover-evidence.json");

fn research_budget_cases(result: &Value) -> bool {
    let valid_case = |case: &Value, original_first| {
        case["original_first"] == original_first
            && case["attempts"] == 9
            && case["engine_attempts"] == 11
            && case["results"] == 2
            && case["queries"] == 8
            && case["distinct_leads"] == 1
            && case["attempts_exhausted_no_redrive"] == true
            && case["unknown_attempt_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
            && case["unknown_error"]
                == "Previous dispatch outcome is unknown after worker recovery; reservation retained"
            && case["job_retention_expiry_ms"]
                .as_i64()
                .is_some_and(|expiry| expiry > 0)
            && super::saved_events::sha(&case["rollback_capsule_sha256"])
            && case["controls"]
                == json!({
                    "attempts":"refused",
                    "engine_attempts":"refused",
                    "results":"refused",
                    "missing_counter":"refused",
                    "pre_ledger":"admitted_exact",
                    "overcharge_after_lowered_ceiling":"admitted_exact",
                })
    };
    matches!(result.as_array().map(Vec::as_slice), Some([native_first, original_first])
        if valid_case(native_first, false) && valid_case(original_first, true)
            && native_first["rollback_capsule_sha256"] != original_first["rollback_capsule_sha256"])
}

fn research_budget_handover(bytes: &[u8]) -> Result<Value> {
    let receipt: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if digest(bytes) != "a8c6d7392b4b3617ccf74b53df8ebf924b25bca588a0e918b67fd0504482c85c"
        || receipt["schema"] != "g04-retained-research-budget-handover/1"
        || receipt["source"] != "457325fae4dcedc45d3eb2d32f4d9e4a988f5c8f"
        || receipt["source_tree"] != "0ff678670aec99f99a1f8864450d06be5b165ea5"
        || receipt["original_baseline"] != "577973146b9c78c212dc6005a603156eb9cd65d7"
        || receipt["external_provider_calls"] != 0
        || receipt["production_promotion"] != false
        || ![
            "original_peer_sha256",
            "test_executable_sha256",
            "test_stdout_sha256",
            "valkey_sha256",
        ]
        .into_iter()
        .all(|key| super::saved_events::sha(&receipt[key]))
        || receipt["network"]["unix_socket"] != true
        || ![
            "192.0.2.1/tcp",
            "192.0.2.1/udp",
            "2001:db8::1/tcp",
            "2001:db8::1/udp",
        ]
        .into_iter()
        .all(|key| receipt["network"]["external_ip_connect_denied"][key] == "EPERM")
        || !research_budget_cases(&receipt["result"])
    {
        return Err("G04 private research budget handover evidence differs".into());
    }
    Ok(receipt)
}

const STAGED_RECORD_INDEX_HANDOVER: &[u8] =
    include_bytes!("../../../../docs/rust-rewrite/g04/staged-record-index-handover-evidence.json");

fn staged_record_index_cases(result: &Value) -> bool {
    let valid = |case: &Value, original_first| {
        let required = [
            "live_image_restored",
            "terminal_image_restored",
            "stale_save_refused",
            "exact_interrupted_history",
            "terminal_cross_read",
            "tenant_index_rebuilt",
            "ready_hint_rebuilt",
            "identity_collisions_refused",
            "quota_preserved",
            "tampered_plan_refused",
            "authoritative_images_unchanged",
        ];
        let valid_settlement = |settlement: &Value, expected_runtime| {
            settlement
                .as_object()
                .is_some_and(|evidence| evidence.len() == 4)
                && settlement["runtime"] == expected_runtime
                && settlement["successor_lease_present"] == true
                && super::saved_events::sha(&settlement["inventory_before_sha256"])
                && settlement["inventory_before_sha256"] == settlement["inventory_after_sha256"]
        };
        let settlements_valid = match (
            original_first,
            case["stale_settlements"].as_array().map(Vec::as_slice),
        ) {
            (false, Some([original, native])) => {
                valid_settlement(original, "original_python")
                    && valid_settlement(native, "native_rust")
                    && original["inventory_after_sha256"] == native["inventory_before_sha256"]
            }
            (true, Some([original])) => valid_settlement(original, "original_python"),
            _ => false,
        };
        case["original_first"] == original_first
            && settlements_valid
            && case["provider_calls"] == 0
            && case["index_members"] == 32
            && ["record_expiry_ms", "idempotency_expiry_ms"]
                .into_iter()
                .all(|key| case[key].as_i64().is_some_and(|deadline| deadline > 0))
            && [
                "checkpoint_sha256",
                "terminal_checkpoint_sha256",
                "record_sha256",
                "plan_digest",
            ]
            .into_iter()
            .all(|key| super::saved_events::sha(&case[key]))
            && case["checkpoint_sha256"] != case["terminal_checkpoint_sha256"]
            && ["interrupted_attempt_id", "terminal_attempt_id"]
                .into_iter()
                .all(|key| case[key].as_str().is_some_and(|id| !id.is_empty()))
            && case["interrupted_attempt_id"] != case["terminal_attempt_id"]
            && case["controls"]
                .as_object()
                .is_some_and(|controls| controls.len() == required.len())
            && required
                .into_iter()
                .all(|key| case["controls"][key] == true)
    };
    matches!(result.as_array().map(Vec::as_slice), Some([native_first, original_first])
        if valid(native_first, false) && valid(original_first, true)
            && native_first["terminal_checkpoint_sha256"] != original_first["terminal_checkpoint_sha256"])
}

fn staged_record_index_handover(bytes: &[u8]) -> Result<Value> {
    let receipt: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if digest(bytes) != "fff05c96214a913199869a40babcf69e126e6b576d1c213688dcb90a78fa2cb2"
        || receipt["schema"] != "g04-retained-staged-record-index-handover/2"
        || receipt["source"] != "289699250898252eb76056cb8ded34b787bd7bc8"
        || receipt["source_tree"] != "0660b44b533521959dbc2b45fa51c218e6ad3949"
        || receipt["original_baseline"] != "b3b03de7408e678489ff7f9535d1b9bf38160099"
        || receipt["production_promotion"] != false
        || ![
            "original_peer_sha256",
            "test_executable_sha256",
            "test_stdout_sha256",
            "valkey_sha256",
        ]
        .into_iter()
        .all(|key| super::saved_events::sha(&receipt[key]))
        || receipt["network"]["unix_socket"] != true
        || ![
            "192.0.2.1/tcp",
            "192.0.2.1/udp",
            "2001:db8::1/tcp",
            "2001:db8::1/udp",
        ]
        .into_iter()
        .all(|key| receipt["network"]["external_ip_connect_denied"][key] == "EPERM")
        || !staged_record_index_cases(&receipt["result"])
    {
        return Err("G04 private staged record and admission index evidence differs".into());
    }
    Ok(receipt)
}

pub(super) fn verify_retained_material(pins: &BTreeMap<&str, String>) -> Result<()> {
    for receipt in [
        saved_lease_writer(SAVED_LEASE_WRITER)?,
        saved_report_writer(SAVED_REPORT_WRITER)?,
        saved_event_handover(SAVED_EVENT_HANDOVER)?,
        saved_tombstone_hold(SAVED_TOMBSTONE_HOLD)?,
        research_job_alias_reconciliation(RESEARCH_JOB_ALIASES)?,
        research_lease_index_handover(RESEARCH_LEASE_INDEX_HANDOVER)?,
        research_budget_handover(RESEARCH_BUDGET_HANDOVER)?,
        staged_record_index_handover(STAGED_RECORD_INDEX_HANDOVER)?,
    ] {
        let source_files = receipt["source_files_sha256"]
            .as_object()
            .ok_or("G04 retained proof source bindings missing")?;
        for (path, expected) in source_files {
            if pins.get(path.as_str()).map(String::as_str) != expected.as_str() {
                return Err(format!("G04 retained proof source changed: {path}"));
            }
        }
    }
    Ok(())
}

pub(super) fn bind(census: Value, evidence: &[&Value]) -> Result<Value> {
    let history: Value =
        serde_json::from_str(ORIGINAL_READER_INDEX).map_err(|error| error.to_string())?;
    if history["schema"] != "g04-historical-original-readers/1" {
        return Err("G04 historical original reader schema invalid".into());
    }
    let mut valkey = Vec::new();
    let mut process_config = Vec::new();
    for row in census.as_array().ok_or("G04 missing namespace census")? {
        let id = row["id"].as_str().ok_or("G04 missing namespace identity")?;
        if matches!(id, "state.oauth_client_file" | "state.portal_membership") {
            let mut row = row.clone();
            row["stage"] = json!("separate_non_valkey_owner");
            process_config.push(row);
            continue;
        }
        let Binding {
            role,
            path,
            codec,
            fixture_disposition,
            original_reader,
            requirement,
        } = binding(id).ok_or_else(|| format!("G04 missing per-namespace binding for {id}"))?;
        let recompute = fixture_disposition == "derived_fixture_recompute";
        let mut row = row.clone();
        row["serializer"] = json!(codec);
        row["stage"] = json!("scoped_fixture_only");
        row["fixture_disposition"] = json!(fixture_disposition);
        row["disposition"] = json!(if recompute { "recompute" } else { "blocked" });
        row["original_reader"] = json!({
            "contract":original_reader,
            "historical_evidence":historical_reader(id, &history)?,
            "current_gate_status": if recompute { "not_required_for_derived_recompute" } else { "independent_replay_required" },
        });
        row["remaining_acceptance"] = json!(requirement);
        if id == "state.saved_definition" {
            row["disposition"] = json!("durable_exact");
            row["original_reader"]["current_gate_status"] =
                json!("original_writer_replay_verified");
            row["original_reader"]["writer_evidence"] =
                saved_definition_writer(SAVED_DEFINITION_WRITER)?;
            row["remaining_acceptance"] = Value::Null;
        }
        if id == "state.saved_schedule_lease" {
            row["disposition"] = json!("exclusive_lease_handover");
            row["original_reader"]["current_gate_status"] =
                json!("original_writer_handover_verified");
            row["original_reader"]["writer_evidence"] = saved_lease_writer(SAVED_LEASE_WRITER)?;
            row["remaining_acceptance"] = Value::Null;
        }
        if id == "state.saved_report_baseline" {
            row["disposition"] = json!("durable_exact");
            row["original_reader"]["current_gate_status"] =
                json!("original_and_native_publication_recovery_verified");
            row["original_reader"]["writer_evidence"] = saved_report_writer(SAVED_REPORT_WRITER)?;
            row["remaining_acceptance"] = Value::Null;
        }
        if id == "state.saved_events" {
            row["disposition"] = json!("durable_exact");
            row["original_reader"]["current_gate_status"] =
                json!("original_and_native_event_consumer_recovery_verified");
            row["original_reader"]["reader_evidence"] = saved_event_handover(SAVED_EVENT_HANDOVER)?;
            row["remaining_acceptance"] = Value::Null;
        }
        if id == "state.saved_tombstone" {
            row["original_reader"]["current_gate_status"] =
                json!("original_reader_verified_legacy_writer_held");
            row["original_reader"]["reader_evidence"] = saved_tombstone_hold(SAVED_TOMBSTONE_HOLD)?;
        }
        if id == "state.research_job" {
            row["disposition"] = json!("durable_exact");
            row["original_reader"]["current_gate_status"] =
                json!("original_native_private_job_lifecycle_verified");
            row["original_reader"]["reader_evidence"] =
                research_job_alias_reconciliation(RESEARCH_JOB_ALIASES)?;
            row["remaining_acceptance"] = Value::Null;
        }
        if id == "state.research_budget" {
            row["disposition"] = json!("durable_exact");
            row["original_reader"]["current_gate_status"] =
                json!("original_native_private_budget_conservation_verified");
            row["original_reader"]["reader_evidence"] =
                research_budget_handover(RESEARCH_BUDGET_HANDOVER)?;
            row["remaining_acceptance"] = Value::Null;
        }
        if id == "state.research_lease" {
            row["disposition"] = json!("exclusive_lease_handover");
            row["original_reader"]["current_gate_status"] =
                json!("original_native_private_lease_handover_verified");
            row["original_reader"]["writer_evidence"] =
                research_lease_index_handover(RESEARCH_LEASE_INDEX_HANDOVER)?;
            row["remaining_acceptance"] = Value::Null;
        }
        if id == "state.research_indexes" {
            row["disposition"] = json!("recompute");
            row["original_reader"]["current_gate_status"] =
                json!("original_native_private_ready_and_recent_recovery_verified");
            row["original_reader"]["reader_evidence"] =
                research_lease_index_handover(RESEARCH_LEASE_INDEX_HANDOVER)?;
            row["remaining_acceptance"] = Value::Null;
        }
        if id == "state.research_idempotency" {
            row["original_reader"]["current_gate_status"] =
                json!("drained_alias_bijection_verified_online_admission_blocked");
            row["original_reader"]["reader_evidence"] =
                research_job_alias_reconciliation(RESEARCH_JOB_ALIASES)?;
        }
        if matches!(id, "state.staged_record" | "state.staged_admission_index") {
            let lineage =
                &row["original_reader"]["historical_evidence"]["observations"]["saved_and_staged"];
            if lineage["saved_to_staged_link"] != "same-tenant-source-report-and-revision"
                || lineage["status"] != "passed"
            {
                return Err("G04 original staged lineage evidence differs".into());
            }
            row["disposition"] = json!("durable_exact");
            row["original_reader"]["current_gate_status"] =
                json!("original_native_private_staged_record_index_verified");
            row["original_reader"]["writer_evidence"] =
                staged_record_index_handover(STAGED_RECORD_INDEX_HANDOVER)?;
            row["remaining_acceptance"] = Value::Null;
        }
        let mut references = serde_json::Map::new();
        references.insert(
            "fixture".into(),
            evidence_binding(evidence, role, path, id)?,
        );
        for (label, role, path) in detail_bindings(id) {
            references.insert((*label).into(), evidence_binding(evidence, role, path, id)?);
        }
        if id == "state.staged_record" {
            references.insert(
                "saved_source_lineage".into(),
                evidence_binding(
                    evidence,
                    MIXED,
                    "/receipt/legacy_reader_input/staged_payload_sha256",
                    id,
                )?,
            );
        }
        if references.len() < 3 {
            return Err(format!(
                "G04 missing authority or retention bindings for {id}"
            ));
        }
        row["evidence"] = Value::Object(references);
        valkey.push(row);
    }
    if valkey.len() != 31 || process_config.len() != 2 {
        return Err("G04 F02 namespace count differs from reviewed scope".into());
    }
    Ok(
        json!({"role":"g04-namespace-coverage","completion":"incomplete",
        "state_records":valkey,"process_config":process_config}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn research_lease_and_index_receipt_binds_current_sources() {
        let mut records = Vec::new();
        super::super::operator::capture(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .as_path(),
            &mut records,
        )
        .unwrap();
        assert_eq!(records.len(), 1);

        let mut invalid = research_lease_index_handover(RESEARCH_LEASE_INDEX_HANDOVER).unwrap();
        invalid["result"][0]["stale_due_hint_refused"] = json!(false);
        assert!(research_lease_index_handover(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }

    #[test]
    fn staged_receipt_binds_authority_and_index_controls() {
        let mut records = Vec::new();
        super::super::operator::capture(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            &mut records,
        )
        .unwrap();
        let mut receipt = staged_record_index_handover(STAGED_RECORD_INDEX_HANDOVER).unwrap();
        receipt["result"][0]["controls"]["quota_preserved"] = json!(false);
        assert!(!staged_record_index_cases(&receipt["result"]));
        assert!(staged_record_index_handover(&serde_json::to_vec(&receipt).unwrap()).is_err());
    }

    #[test]
    fn staged_receipt_requires_each_stale_runtime_and_unchanged_authority() {
        let receipt = staged_record_index_handover(STAGED_RECORD_INDEX_HANDOVER).unwrap();
        let result = receipt["result"].clone();
        for (row, settlement, wrong_runtime) in [
            (0, 0, "native_rust"),
            (0, 1, "original_python"),
            (1, 0, "native_rust"),
        ] {
            for (field, invalid) in [
                ("runtime", json!(wrong_runtime)),
                ("successor_lease_present", json!(false)),
                ("inventory_after_sha256", json!("0".repeat(64))),
            ] {
                let mut altered = result.clone();
                altered[row]["stale_settlements"][settlement][field] = invalid;
                assert!(
                    !staged_record_index_cases(&altered),
                    "row {row}, settlement {settlement}: {field}"
                );
            }

            let mut altered = result.clone();
            altered[row]["stale_settlements"]
                .as_array_mut()
                .unwrap()
                .remove(settlement);
            assert!(
                !staged_record_index_cases(&altered),
                "row {row}: missing settlement"
            );
        }

        let mut altered = result.clone();
        for field in ["inventory_before_sha256", "inventory_after_sha256"] {
            altered[0]["stale_settlements"][1][field] = json!("0".repeat(64));
        }
        assert!(
            !staged_record_index_cases(&altered),
            "disconnected inventory images"
        );

        let mut altered = result.clone();
        altered[0]["controls"]["stale_save_refused"] = json!(false);
        assert!(!staged_record_index_cases(&altered), "accepted stale save");
    }

    #[test]
    fn research_budget_receipt_rejects_changed_charge_evidence() {
        let mut receipt = research_budget_handover(RESEARCH_BUDGET_HANDOVER).unwrap();
        receipt["result"][0]["engine_attempts"] = json!(10);
        assert!(!research_budget_cases(&receipt["result"]));
    }

    #[test]
    fn research_authority_proof_rejects_alias_and_charge_substitutions() {
        assert!(research_job_alias_reconciliation(RESEARCH_JOB_ALIASES).is_ok());
        let mut altered: Value = serde_json::from_slice(RESEARCH_JOB_ALIASES).unwrap();
        altered["result"]["rows"][0]["accounting"]["budget"]["attempts"] = json!(0);
        assert!(research_job_alias_reconciliation(&serde_json::to_vec(&altered).unwrap()).is_err());
        let mut altered: Value = serde_json::from_slice(RESEARCH_JOB_ALIASES).unwrap();
        altered["result"]["conflicts"][0]["operator_refused"] = json!(false);
        assert!(research_job_alias_reconciliation(&serde_json::to_vec(&altered).unwrap()).is_err());
        let mut altered: Value = serde_json::from_slice(RESEARCH_JOB_ALIASES).unwrap();
        altered["result"]["valid_alias_window"]["production_fencing_verified"] = json!(true);
        assert!(research_job_alias_reconciliation(&serde_json::to_vec(&altered).unwrap()).is_err());
    }

    #[test]
    fn saved_writer_proofs_reject_substituted_receipts() {
        assert!(saved_definition_writer(SAVED_DEFINITION_WRITER).is_ok());
        assert!(saved_lease_writer(SAVED_LEASE_WRITER).is_ok());
        assert!(saved_definition_writer(SAVED_LEASE_WRITER).is_err());
        assert!(saved_lease_writer(SAVED_DEFINITION_WRITER).is_err());
        assert!(saved_report_writer(SAVED_REPORT_WRITER).is_ok());
        assert!(saved_report_writer(SAVED_LEASE_WRITER).is_err());
        assert!(saved_event_handover(SAVED_EVENT_HANDOVER).is_ok());
        assert!(saved_event_handover(SAVED_REPORT_WRITER).is_err());
        assert!(saved_tombstone_hold(SAVED_TOMBSTONE_HOLD).is_ok());
        assert!(saved_tombstone_hold(SAVED_EVENT_HANDOVER).is_err());
        let mut changed_tombstone: Value = serde_json::from_slice(SAVED_TOMBSTONE_HOLD).unwrap();
        changed_tombstone["result"]["original_writer_admitted"] = json!(true);
        assert!(saved_tombstone_hold(&serde_json::to_vec(&changed_tombstone).unwrap()).is_err());
        let mut changed_event: Value = serde_json::from_slice(SAVED_EVENT_HANDOVER).unwrap();
        changed_event["result"]["cursor"][1] = changed_event["result"]["cursor"][0].clone();
        assert!(saved_event_handover(&serde_json::to_vec(&changed_event).unwrap()).is_err());
        let mut changed_report: Value = serde_json::from_slice(SAVED_REPORT_WRITER).unwrap();
        changed_report["result"]["reports"][1]["image"]["deadline_ms"] = json!(1);
        assert!(saved_report_writer(&serde_json::to_vec(&changed_report).unwrap()).is_err());

        let mut replaced_lease: Value = serde_json::from_slice(SAVED_LEASE_WRITER).unwrap();
        replaced_lease["result"]["tenant"] = json!("another-tenant");
        assert!(saved_lease_writer(&serde_json::to_vec(&replaced_lease).unwrap()).is_err());
    }
}
