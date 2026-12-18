//! Source-bound recovery, recomputation and drain checks for search state.
use crate::{Result, command};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

use super::{
    digest,
    saved_events::{sha, valid_checkpoint},
};

const BASELINE: &str = "c52f482bf7c2100bebccce368c60fcc3813690fb";
const HISTORICAL_GITHUB: &str = "b3b03de7408e678489ff7f9535d1b9bf38160099";
const GITHUB_INPUTS: [&str; 3] = [
    "crates/ssx-application/src/cache.rs",
    "crates/ssx-infra/src/search.rs",
    "crates/ssx-infra/src/valkey/search_runtime.rs",
];
const SOURCES: &[&str] = &[
    "slopsearx/cache.py",
    "slopsearx/ratelimit.py",
    "slopsearx/retrieval_receipts.py",
    "slopsearx/snapshot.py",
    "slopsearx/suggest.py",
    "crates/ssx-application/src/cache.rs",
    "crates/ssx-application/src/receipts.rs",
    "crates/ssx-infra/src/adapters/github.rs",
    "crates/ssx-infra/src/search.rs",
    "crates/ssx-infra/src/suggest.rs",
    "crates/ssx-infra/src/valkey/cache.rs",
    "crates/ssx-infra/src/valkey/rate.rs",
    "crates/ssx-infra/src/valkey/rate/cooldown.lua",
    "crates/ssx-infra/src/valkey/rate/quota.lua",
    "crates/ssx-infra/src/valkey/retrieval.rs",
    "crates/ssx-infra/src/valkey/retrieval_scripts/insert.lua",
    "crates/ssx-infra/src/valkey/search_runtime.rs",
    "crates/ssx-infra/src/valkey/snapshot.rs",
];
const TESTS: [&str; 3] = [
    "test admission::g04_search_admission_drain_and_cooldown ... ok",
    "test cache::g04_search_cache_recompute_and_snapshot_preservation ... ok",
    "test g04_retrieval_receipt_checkpoint_restart_restore ... ok",
];

const RECEIPT_CONTROLS: [&str; 7] = [
    "one_concurrent_insert",
    "conflict_unchanged",
    "capacity_unchanged",
    "snapshot_unchanged",
    "replay_after_snapshot_expiry",
    "receipt_expiry_equality",
    "tenant_denied",
];
const CACHE_CONTROLS: [&str; 8] = [
    "separate_search_keys",
    "unsliced_view",
    "compatible_answer_and_suggestion_hits",
    "exact_cache_key_drain",
    "snapshot_unchanged",
    "native_cache_repopulated",
    "old_github_auth_cache_isolated_from_anonymous",
    "configured_github_cache_bypass_after_rotation",
];
const ADMISSION_CONTROLS: [&str; 7] = [
    "persistent_legacy_blocks_drain",
    "legacy_restart_preserves_deadline",
    "natural_legacy_expiry_before_native",
    "denial_charged",
    "unattributed_bucket_blocks_drain",
    "persistent_cooldown_rejected",
    "missing_cooldown_distinct",
];

pub(super) struct Pins(BTreeMap<&'static str, String>);

impl Pins {
    pub(super) fn capture(root: &Path, records: &mut Vec<Value>) -> Result<Self> {
        let mut pins = BTreeMap::new();
        for &path in SOURCES {
            let pinned = command(
                root,
                "git",
                &["show", &format!("{BASELINE}:{path}")],
                records,
            )?;
            let source = fs::read(root.join(path)).map_err(|error| error.to_string())?;
            if pinned.as_bytes() != source {
                return Err(format!("G04 pinned search-state source differs: {path}"));
            }
            pins.insert(path, digest(&source));
        }
        let mut historical = BTreeMap::new();
        for path in GITHUB_INPUTS {
            let pinned = command(
                root,
                "git",
                &["show", &format!("{HISTORICAL_GITHUB}:{path}")],
                records,
            )?;
            historical.insert(path, digest(pinned.as_bytes()));
        }
        records.push(json!({
            "role":"g04-search-state-source", "baseline":BASELINE, "sha256":pins,
            "historical_github":{"baseline":HISTORICAL_GITHUB,"sha256":historical}
        }));
        Ok(Self(pins))
    }

    pub(super) fn revalidate(&self, root: &Path) -> Result<()> {
        for (path, expected) in &self.0 {
            let source = fs::read(root.join(path)).map_err(|error| error.to_string())?;
            if &digest(&source) != expected {
                return Err(format!(
                    "G04 search-state source changed during the rehearsal: {path}"
                ));
            }
        }
        Ok(())
    }
}

fn positive_integer(value: &Value) -> bool {
    value.as_u64().is_some_and(|number| number != 0)
}

fn duration(value: &Value) -> bool {
    value
        .as_u64()
        .is_some_and(|us| (1..=30_000_000).contains(&us))
}

fn recovery(case: &Value) -> bool {
    let backup = &case["backup"];
    let reader = &case["legacy_reader_input"];
    duration(&backup["elapsed_us"])
        && duration(&case["restart_us"])
        && duration(&case["restore_us"])
        && valid_checkpoint(reader)
        && backup["sha256"] == reader["checkpoint_sha256"]
        && backup["bytes"].as_u64()
            == reader["checkpoint_hex"]
                .as_str()
                .map(|hex| hex.len() as u64 / 2)
        && sha(&case["initial_sha256"])
        && case["initial_sha256"] == case["restarted_sha256"]
        && case["initial_sha256"] == case["restored_sha256"]
        && case["provider_calls"] == 0
}

fn retention(deadline: &Value, horizon: u64) -> bool {
    deadline
        .as_u64()
        .zip(horizon.checked_mul(1000))
        .and_then(|(deadline, instant)| deadline.checked_sub(instant))
        .is_some_and(|grace| (298_000..=302_000).contains(&grace))
}

fn receipt(observation: &Value) -> bool {
    let Some(observed) = observation["observed_at"].as_f64() else {
        return false;
    };
    if !observed.is_finite()
        || observed.fract() != 0.0
        || !(1.0..4_102_444_800.0).contains(&observed)
    {
        return false;
    }
    let horizon = observed + 86_400.0;
    observation["tenant"] == "g04:search"
        && observation["snapshot_id"] == "snap-013579abcdef"
        && observation["result_id"] == "snap-013579abcdef:0"
        && observation["horizon"].as_f64() == Some(horizon)
        && observation["read_at"].as_f64() == Some(observed + 121.0)
        && observation["capacity"] == 20
        && observation["idempotency_key"] == "g04-identical-observation"
        && observation["request_digest"] == "g04-identical-request-digest"
        && observation["receipt_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("receipt-") && id.len() == 32)
        && sha(&observation["receipt_sha256"])
        && sha(&observation["snapshot_sha256"])
        && retention(&observation["receipt_deadline_ms"], horizon as u64)
        && retention(&observation["snapshot_deadline_ms"], observed as u64 + 120)
        && observation["controls"] == json!(RECEIPT_CONTROLS)
}

fn key(value: &Value, prefix: &str) -> bool {
    value
        .as_str()
        .and_then(|value| value.strip_prefix(prefix))
        .is_some_and(|suffix| {
            suffix.len() == 64 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

fn cache(observation: &Value) -> bool {
    let deadlines = observation["cache_deadlines_ms"].as_array();
    observation["query"] == "g04 offline search"
        && observation["snapshot_id"] == "snap-013579abcdef"
        && sha(&observation["snapshot_sha256"])
        && positive_integer(&observation["snapshot_deadline_ms"])
        && observation["read_at"]
            .as_f64()
            .is_some_and(|seconds| seconds.is_finite() && seconds > 0.0)
        && key(&observation["legacy_key"], "search:v2:")
        && key(&observation["native_key"], "search:native:v1:")
        && key(&observation["answer_key"], "answer:v2:")
        && key(&observation["suggestion_key"], "suggest:")
        && key(&observation["positive_suggestion_key"], "suggest:")
        && observation["suggestion_key"] != observation["positive_suggestion_key"]
        && observation["positive_suggestion_query"] == "g04 cached suggestion"
        && deadlines.is_some_and(|values| {
            values.len() == 5
                && values.iter().all(positive_integer)
                && values[4]
                    .as_u64()
                    .unwrap()
                    .checked_sub(values[3].as_u64().unwrap())
                    .is_some_and(|delta| (8_000..=12_000).contains(&delta))
        })
        && observation["controlled_recompute_only"] == true
        && observation["controls"] == json!(CACHE_CONTROLS)
}

fn admission(observation: &Value) -> bool {
    let Some(bucket) = observation["native_server_ms"]
        .as_u64()
        .filter(|ms| *ms > 0)
        .map(|ms| ms / 120_000)
    else {
        return false;
    };
    observation["engine"] == "g04-admission"
        && observation["legacy_key"] == "ratelimit:g04-admission:7"
        && observation["native_bucket_key"] == format!("ratelimit:g04-admission:{bucket}")
        && observation["native_bucket_key"] != observation["legacy_key"]
        && matches!(observation["native_count"].as_u64(), Some(2 | 3))
        && observation["window_ms"] == 120_000
        && observation["cooldown_key"] == "ratelimit:upstream-cooldown:g04-admission"
        && positive_integer(&observation["legacy_deadline_ms"])
        && positive_integer(&observation["native_bucket_deadline_ms"])
        && positive_integer(&observation["cooldown_deadline_ms"])
        && observation["legacy_writer_attempted"] == false
        && observation["controlled_fixture_only"] == true
        && observation["controls"] == json!(ADMISSION_CONTROLS)
}

fn executed(stdout: &str) -> Result<Value> {
    let mut tests = stdout
        .lines()
        .filter(|line| line.starts_with("test ") && !line.starts_with("test result: "))
        .collect::<Vec<_>>();
    tests.sort_unstable();
    if tests != TESTS
        || stdout
            .lines()
            .filter(|line| line.starts_with("test result: ok. 3 passed; 0 failed; 0 ignored;"))
            .count()
            != 1
    {
        return Err("G04 requires exactly three completed search-state rehearsals".into());
    }
    let mut cases = BTreeMap::new();
    for line in stdout
        .lines()
        .filter_map(|line| line.strip_prefix("G04_SEARCH_STATE "))
    {
        let case: Value = serde_json::from_str(line).map_err(|error| error.to_string())?;
        let name = case["case"]
            .as_str()
            .ok_or("G04 unnamed search-state case")?
            .to_owned();
        let observation = &case["observation"];
        let valid = match name.as_str() {
            "receipt_recovery" => receipt(observation),
            "cache_recompute" => cache(observation),
            "admission_drain" => admission(observation),
            _ => false,
        };
        if !valid || !recovery(&case) || cases.insert(name.clone(), case).is_some() {
            return Err(format!(
                "G04 invalid or duplicate search-state evidence for {name}"
            ));
        }
    }
    if cases.len() != TESTS.len() {
        return Err("G04 missing search-state evidence".into());
    }
    Ok(json!({"role":"g04-executed-search-state-rehearsal","cases":cases}))
}

pub(super) fn execute(root: &Path, records: &mut Vec<Value>) -> Result<Value> {
    let stdout = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-infra",
            "--test",
            "g04_search_state",
            "g04_",
            "--",
            "--show-output",
            "--include-ignored",
            "--test-threads=1",
        ],
        records,
    )?;
    executed(&stdout)
}
