//! Partial private recovery evidence for portal mutations and O01 observations.
use crate::{Result, command};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

use super::{
    digest,
    saved_events::{sha, valid_checkpoint},
};

const BASELINE: &str = "2e3b9f455559c5d7cf823c2d2a2a537fb976cbb3";
const ORIGINAL: &[&str] = &[
    "slopsearx/workflow_portal.py",
    "slopsearx/audit.py",
    "slopsearx/stats.py",
    "slopsearx/adapter.py",
    "crates/ssx-http/src/browser_identity.rs",
    "crates/ssx-application/src/policy.rs",
    "docs/rust-rewrite/f09/profiles.json",
    "crates/ssx-infra/src/browser_identity/sessions.rs",
    "crates/ssx-infra/src/browser_identity/workflows.rs",
    "crates/ssx-infra/src/browser_identity/workflows/compose.rs",
    "crates/ssx-infra/src/valkey/browser_identity.rs",
    "crates/ssx-infra/src/valkey/research/browser.rs",
    "crates/ssx-infra/src/valkey/research/browser_compose.rs",
    "crates/ssx-infra/src/valkey/research_scripts/browser_action.lua",
    "crates/ssx-infra/src/valkey/research_scripts/browser_compose_fence.lua",
    "crates/ssx-infra/src/valkey/saved/events.rs",
    "crates/ssx-infra/src/valkey/saved_scripts/events/ack.lua",
    "crates/ssx-infra/src/valkey/saved_scripts/events/browser_ack.lua",
    "crates/ssx-infra/src/observability/mod.rs",
];
const FIXTURE: &[&str] = &[
    "crates/ssx-infra/tests/g04_final_state.rs",
    "crates/ssx-infra/tests/support/g04_final_mutations.rs",
    "crates/ssx-infra/tests/support/g04_final_observations.rs",
    "crates/ssx-infra/tests/support/g04_persistent_valkey.rs",
    "crates/ssx-infra/tests/support/g04_identity_qualify.sh",
    "crates/xtask/src/g04/final_state.rs",
];
const TEST: &str = "g04_final_state_handoff";
const CONTROLS: &[&str] = &[
    "extra_key_refused",
    "changed_deadline_refused",
    "restart_preserves_hold",
    "pre_handoff_checkpoint_refused",
    "single_restored_owner",
    "native_pending_guard_blocked",
    "done_guard_replays",
    "changed_guard_digest_denied",
    "fenced_finishing",
    "changed_action_denied",
    "tenant_bound_denial",
    "unchanged_retained_bytes_and_deadlines",
    "bounded_composition_index_refresh",
    "unexpected_index_and_durable_changes_rejected",
    "unknown_telemetry_write_not_retried",
    "second_telemetry_connection_detected",
    "caller_cancelled_substitution_detected",
    "stream_ids_and_counts_preserved",
    "redacted_native_observations",
    "missing_stats_absent",
];

pub(super) struct Pins(BTreeMap<&'static str, String>);

impl Pins {
    pub(super) fn capture(root: &Path, records: &mut Vec<Value>) -> Result<Self> {
        let mut pins = BTreeMap::new();
        for &path in ORIGINAL {
            let source = command(
                root,
                "git",
                &["show", &format!("{BASELINE}:{path}")],
                records,
            )?;
            let bytes = fs::read(root.join(path)).map_err(|error| error.to_string())?;
            if source.as_bytes() != bytes {
                return Err(format!("G04 pinned final state source differs: {path}"));
            }
            pins.insert(path, digest(&bytes));
        }
        for &path in FIXTURE {
            pins.insert(
                path,
                digest(&fs::read(root.join(path)).map_err(|error| error.to_string())?),
            );
        }
        records.push(json!({"role":"g04-final-state-source","baseline":BASELINE,"sha256":pins}));
        Ok(Self(pins))
    }

    pub(super) fn revalidate(&self, root: &Path) -> Result<()> {
        for (path, before) in &self.0 {
            if &digest(&fs::read(root.join(path)).map_err(|error| error.to_string())?) != before {
                return Err(format!(
                    "G04 final state source changed during rehearsal: {path}"
                ));
            }
        }
        Ok(())
    }
}

fn positive(value: &Value) -> bool {
    value.as_u64().is_some_and(|number| number > 0)
}

fn deadline_pair(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|values| values.len() == 2 && values.iter().all(positive))
}

fn checked_legacy_mutations(value: &Value, deadlines: &Value) -> bool {
    value["action"] == "workflow.saved.ack"
        && value["tenant"] == "g04-final-tenant"
        && value["principal"] == "g04-final-principal"
        && sha(&value["request_digest"])
        && value["records"].as_array().is_some_and(|rows| {
            rows.len() == 2
                && rows[0]["key"] != rows[1]["key"]
                && rows.iter().zip(["pending", "done"]).all(|(row, state)| {
                    let inputs = [
                        &value["principal"],
                        &value["tenant"],
                        &value["action"],
                        &row["nonce"],
                    ];
                    let names: Option<Vec<_>> = inputs.iter().map(|item| item.as_str()).collect();
                    row["state"] == state
                        && positive(&row["deadline_ms"])
                        && names.is_some_and(|names| {
                            row["key"]
                                == format!(
                                    "portal:mutation:v1:{}",
                                    digest(names.join("\0").as_bytes())
                                )
                        })
                        && row["raw"].as_str().is_some_and(|raw| {
                            raw.len() <= 1024
                                && row["sha256"] == digest(raw.as_bytes())
                                && serde_json::from_str::<Value>(raw).is_ok_and(|record| {
                                    record["request_digest"] == value["request_digest"]
                                        && record["state"] == state
                                        && record["claim_id"].is_string()
                                        && if state == "done" {
                                            record["result"]["status"] == "acknowledged"
                                        } else {
                                            record.get("result").is_none()
                                        }
                                })
                        })
                })
                && {
                    let mut actual: Vec<_> =
                        rows.iter().map(|row| row["deadline_ms"].as_u64()).collect();
                    let mut captured: Vec<_> = deadlines
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(Value::as_u64)
                        .collect();
                    actual.sort_unstable();
                    captured.sort_unstable();
                    actual == captured
                }
        })
}

fn checked_observations(case: &Value) -> bool {
    let legacy = &case["original_reader_input"]["observations"];
    let observed = &case["observations"];
    if legacy["stream"]["key"] != "query_audit:2024-01-02"
        || legacy["hash"]["key"] != "engine_stats:wikipedia:2024-01-02"
        || !positive(&legacy["stream"]["deadline_ms"])
        || !positive(&legacy["hash"]["deadline_ms"])
        || legacy["stream"]["entries"]
            .as_array()
            .is_none_or(|entries| entries.len() != 1)
        || legacy["stream"]["entries"][0][0] != "1704153600100-0"
        || legacy["hash"]["fields"]
            != json!({"queries":3,"results_returned":3,"errors":1,"rate_limited":1,"total_latency_ms":112,"total_score":125})
        || observed["acknowledged_deliveries"] != 3
        || observed["unknown_observation_retries"] != 0
        || observed["unknown_connection_count"] != 1
        || observed["unknown_transaction_count"] != 1
        || observed["negative_controls"]
            != json!({
                "duplicate_connections":2,"duplicate_transactions":2,
                "substituted_rate_limited":1,"substituted_latency_ms":1011
            })
        || observed["unknown_to_writer"] != true
        || observed["unknown_committed_rows"] != 1
        || observed["missing_stats_remain_absent"] != true
    {
        return false;
    }
    let Some(streams) = observed["native_streams"].as_object() else {
        return false;
    };
    let Some(hashes) = observed["native_stats"].as_object() else {
        return false;
    };
    let mut audit = BTreeMap::new();
    for (key, record) in streams {
        let Some(entries) = record["entries"].as_array() else {
            return false;
        };
        if !key.starts_with("query_audit:")
            || !positive(&record["deadline_ms"])
            || entries.is_empty()
        {
            return false;
        }
        for entry in entries {
            let fields = &entry[1];
            if !entry[0]
                .as_str()
                .is_some_and(|id| id.split_once('-').is_some())
                || fields["query"] != "[redacted]"
                || fields["client_ip"] != "[redacted]"
                || fields["engines"] != "wikipedia"
                || fields["engines_ok"] != "1"
                || fields["total_results"] != "1"
                || audit
                    .insert((key, entry[0].as_str()), fields["latency_ms"].as_str())
                    .is_some()
            {
                return false;
            }
        }
    }
    let mut latency: Vec<_> = audit.into_values().collect();
    latency.sort_unstable();
    if latency != [Some("12.0"), Some("19.0")] {
        return false;
    }
    let mut counts = BTreeMap::<&str, i64>::new();
    for (key, record) in hashes {
        let Some(fields) = record["fields"].as_object() else {
            return false;
        };
        if !key.starts_with("engine_stats:wikipedia:") || !positive(&record["deadline_ms"]) {
            return false;
        }
        for (field, value) in fields {
            let Some(value) = value.as_i64().filter(|value| (0..=125).contains(value)) else {
                return false;
            };
            *counts.entry(field).or_default() += value;
        }
    }
    counts
        == BTreeMap::from([
            ("queries", 2),
            ("results_returned", 1),
            ("errors", 1),
            ("rate_limited", 0),
            ("total_latency_ms", 37),
            ("total_score", 125),
        ])
}

fn checked_composition_indexes(value: &Value) -> bool {
    const RETENTION_MS: u64 = 86_400_000;
    let Some((start, finish)) = value["start_ms"]
        .as_u64()
        .zip(value["finish_ms"].as_u64())
        .filter(|(start, finish)| {
            *start > 0 && finish.saturating_sub(*start) <= 30_000 && *finish >= *start
        })
    else {
        return false;
    };
    let Some((lower, upper)) = start
        .checked_add(RETENTION_MS)
        .zip(finish.checked_add(RETENTION_MS))
    else {
        return false;
    };
    let recent = value["recent_deadline_before_ms"]
        .as_u64()
        .zip(value["recent_deadline_after_ms"].as_u64())
        .is_some_and(|(before, after)| {
            before > 0 && after >= before && (lower..=upper).contains(&after)
        });
    let Some((before, after)) = value["ready_members_before"]
        .as_object()
        .zip(value["ready_members_after"].as_object())
    else {
        return false;
    };
    let Some(id) = value["composed_job_id"]
        .as_str()
        .filter(|id| !id.is_empty())
    else {
        return false;
    };
    let ready = before.len() >= 2
        && before.len() == after.len()
        && before
            .get(id)
            .and_then(Value::as_f64)
            .zip(after.get(id).and_then(Value::as_f64))
            .is_some_and(|(old, new)| {
                new >= old && (start as f64..(finish + 1) as f64).contains(&(new * 1000.0))
            })
        && before
            .iter()
            .all(|(key, score)| key == id || after.get(key) == Some(score));
    recent
        && ready
        && value["ready_deadline_before_ms"] == -1
        && value["ready_deadline_after_ms"] == -1
        && sha(&value["recent_dump_sha256_before"])
        && value["recent_dump_sha256_before"] == value["recent_dump_sha256_after"]
}

fn verified(case: &Value) -> bool {
    let old = &case["legacy_checkpoint"];
    let rollback = &case["rollback_checkpoint"];
    let reader = &case["original_reader_input"];
    let deadlines = &case["receipt_deadlines"];
    case["schema"] == "g04-private-final-state/1"
        && case["restored_inventory_rows"]
            .as_u64()
            .is_some_and(|rows| (20..=64).contains(&rows))
        && case["controller_winners"] == 1
        && case["charged_unknown_research_attempts"] == 1
        && case["action_replays"] == json!(["research_cancel", "saved_ack", "staged_compose"])
        && case["controls"] == json!(CONTROLS)
        && case["external_provider_calls"] == 0
        && case["legacy_reader_executed"] == false
        && case["production_fencing_tested"] == false
        && sha(&old["sha256"])
        && sha(&rollback["sha256"])
        && old["sha256"] != rollback["sha256"]
        && [
            &old["backup_us"],
            &rollback["backup_us"],
            &rollback["restart_us"],
            &rollback["restore_us"],
        ]
        .into_iter()
        .all(|duration| {
            duration
                .as_u64()
                .is_some_and(|us| (1..=30_000_000).contains(&us))
        })
        && sha(&case["pre_owner_inventory_sha256"])
        && case["pre_owner_inventory_sha256"] == case["restored_inventory_sha256"]
        && sha(&case["before_replay_sha256"])
        && case["before_replay_sha256"] == case["after_replay_sha256"]
        && case["restored_inventory_sha256"] != case["before_replay_sha256"]
        && case["replay_comparison_scope"] == "excluding_two_verified_derived_indexes"
        && checked_composition_indexes(&case["composition_index_refresh"])
        && deadline_pair(&deadlines["legacy_mutations"])
        && deadline_pair(&deadlines["native_outer_mutations"])
        && [
            "native_research_receipt_ms",
            "native_saved_ack_receipt_ms",
            "native_staged_composition_alias_ms",
        ]
        .iter()
        .all(|key| positive(&deadlines[*key]))
        && valid_checkpoint(&reader["rollback_checkpoint"])
        && reader["rollback_checkpoint"]["checkpoint_sha256"] == rollback["sha256"]
        && checked_legacy_mutations(&reader["portal_mutations"], &deadlines["legacy_mutations"])
        && checked_observations(case)
}

fn controls(case: &Value) -> Result<()> {
    let mutations = [
        ("/after_replay_sha256", json!("0".repeat(64))),
        ("/controller_winners", json!(2)),
        (
            "/receipt_deadlines/native_staged_composition_alias_ms",
            json!(0),
        ),
        ("/charged_unknown_research_attempts", json!(0)),
        (
            "/composition_index_refresh/recent_deadline_after_ms",
            json!(0),
        ),
        (
            "/composition_index_refresh/ready_deadline_after_ms",
            json!(600),
        ),
        (
            "/composition_index_refresh/recent_dump_sha256_after",
            json!("0".repeat(64)),
        ),
        ("/observations/unknown_observation_retries", json!(1)),
        ("/observations/unknown_connection_count", json!(2)),
        ("/observations/unknown_transaction_count", json!(2)),
        (
            "/observations/negative_controls/substituted_latency_ms",
            json!(37),
        ),
        ("/observations/unknown_committed_rows", json!(2)),
        (
            "/original_reader_input/portal_mutations/records/0/raw",
            json!("substituted"),
        ),
        (
            "/original_reader_input/rollback_checkpoint/checkpoint_sha256",
            json!("0".repeat(64)),
        ),
        ("/legacy_reader_executed", json!(true)),
    ];
    for (path, replacement) in mutations {
        let mut altered = case.clone();
        *altered
            .pointer_mut(path)
            .ok_or("G04 final state control target missing")? = replacement;
        if verified(&altered) {
            return Err(format!("G04 final state accepted altered evidence: {path}"));
        }
    }
    let mut altered = case.clone();
    let indexes = &mut altered["composition_index_refresh"];
    let composed = indexes["composed_job_id"]
        .as_str()
        .ok_or("G04 composed id missing")?
        .to_owned();
    let others = indexes["ready_members_after"]
        .as_object_mut()
        .ok_or("G04 ready score map missing")?;
    let (_, score) = others
        .iter_mut()
        .find(|(key, _)| key.as_str() != composed)
        .ok_or("G04 unrelated ready score missing")?;
    let existing = score
        .as_f64()
        .ok_or("G04 unrelated ready score malformed")?;
    *score = json!(existing + 1.0);
    if verified(&altered) {
        return Err("G04 final state accepted altered unrelated ready score".into());
    }
    Ok(())
}

pub(super) fn execute(root: &Path, records: &mut Vec<Value>) -> Result<Value> {
    let output = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-infra",
            "--test",
            "g04_final_state",
            TEST,
            "--",
            "--show-output",
            "--include-ignored",
            "--test-threads=1",
        ],
        records,
    )?;
    let expected = format!("test {TEST} ... ok");
    let tests: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("test ") && !line.starts_with("test result: "))
        .collect();
    if tests != [expected.as_str()]
        || !output
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
    {
        return Err("G04 requires the completed private final state rehearsal".into());
    }
    let mut receipts = output
        .lines()
        .filter_map(|line| line.strip_prefix("G04_FINAL_STATE "));
    let case = serde_json::from_str(receipts.next().ok_or("G04 missing final state evidence")?)
        .map_err(|error| error.to_string())?;
    if receipts.next().is_some() || !verified(&case) {
        return Err("G04 final state rehearsal did not demonstrate the required outcomes".into());
    }
    controls(&case)?;
    Ok(json!({"role":"g04-executed-final-state-rehearsal","case":case}))
}
