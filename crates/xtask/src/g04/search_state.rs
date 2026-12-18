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
const ADMISSION_CONTROLS: [&str; 9] = [
    "persistent_legacy_blocks_drain",
    "legacy_restart_preserves_deadline",
    "natural_legacy_expiry_before_native",
    "denial_charged",
    "extended_cooldown_deadline",
    "native_bucket_deadline",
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
        && case["external_provider_calls"] == 0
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

fn suggestion_probe(probe: &Value) -> bool {
    probe
        == &json!({
            "uncached_result":["fixture fallback suggestion"],
            "uncached_requests":{"brave":1,"duckduckgo":1},
            "restored_empty_requests":{"brave":0,"duckduckgo":0},
            "restored_populated_requests":{"brave":0,"duckduckgo":0}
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
        && suggestion_probe(&observation["suggestion_probe"])
        && observation["controlled_recompute_only"] == true
        && observation["controls"] == json!(CACHE_CONTROLS)
}

fn deadline_in_window(deadline: u64, before: u64, after: u64, retention: u64) -> bool {
    before
        .checked_add(retention)
        .zip(after.checked_add(retention))
        .is_some_and(|(lower, upper)| (lower..=upper).contains(&deadline))
}

fn cooldown_extension(observation: &Value) -> bool {
    let publication = &observation["cooldown_publication"];
    let (Some(before), Some(after), Some(original), Some(extended)) = (
        publication["before_ms"].as_u64(),
        publication["after_ms"].as_u64(),
        publication["original_deadline_ms"].as_u64(),
        observation["cooldown_deadline_ms"].as_u64(),
    ) else {
        return false;
    };
    before > 0
        && original > before
        && extended > original
        && publication["published_seconds"] == 120
        && publication["requested_ms"] == 120_000
        && deadline_in_window(extended, before, after, 120_000)
}

fn bucket_deadline(bucket: &Value, window: u64, creating: bool) -> Option<u64> {
    let before = bucket["before_ms"].as_u64()?;
    let server = bucket["server_ms"].as_u64()?;
    let after = bucket["after_ms"].as_u64()?;
    let deadline = bucket["deadline_ms"].as_u64()?;
    (before > 0
        && (before..=after).contains(&server)
        && bucket["key"] == format!("ratelimit:g04-admission:{}", server / window)
        && bucket["key"] != "ratelimit:g04-admission:7"
        && deadline > server
        && (!creating || deadline_in_window(deadline, server, after, window * 2)))
    .then_some(deadline)
}

fn admission(observation: &Value) -> bool {
    let Some(window) = observation["window_ms"]
        .as_u64()
        .filter(|ms| *ms == 120_000)
    else {
        return false;
    };
    let first = &observation["first_acquire"];
    let denied = &observation["denied_acquire"];
    let same_bucket = first["key"] == denied["key"];
    let (Some(first_deadline), Some(denied_deadline)) = (
        bucket_deadline(first, window, true),
        bucket_deadline(denied, window, !same_bucket),
    ) else {
        return false;
    };
    first["count"] == 1
        && first["allowed"] == true
        && denied["count"] == if same_bucket { 3 } else { 2 }
        && denied["allowed"] == false
        && first["after_ms"].as_u64().unwrap() <= denied["before_ms"].as_u64().unwrap()
        && (!same_bucket || first_deadline == denied_deadline)
        && observation["engine"] == "g04-admission"
        && observation["legacy_key"] == "ratelimit:g04-admission:7"
        && observation["native_bucket_key"] == denied["key"]
        && observation["native_count"] == denied["count"]
        && observation["native_server_ms"] == denied["server_ms"]
        && observation["native_bucket_deadline_ms"] == denied["deadline_ms"]
        && observation["cooldown_key"] == "ratelimit:upstream-cooldown:g04-admission"
        && positive_integer(&observation["legacy_deadline_ms"])
        && cooldown_extension(observation)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestion_control_rejects_missing_fallback_response_and_any_restored_dispatch() {
        let baseline = json!({
            "uncached_result":["fixture fallback suggestion"],
            "uncached_requests":{"brave":1,"duckduckgo":1},
            "restored_empty_requests":{"brave":0,"duckduckgo":0},
            "restored_populated_requests":{"brave":0,"duckduckgo":0}
        });
        assert!(suggestion_probe(&baseline));
        for (pointer, value) in [
            ("/uncached_result", json!([])),
            ("/uncached_requests/duckduckgo", json!(0)),
            ("/restored_empty_requests/duckduckgo", json!(1)),
            ("/restored_populated_requests/brave", json!(1)),
        ] {
            let mut changed = baseline.clone();
            *changed.pointer_mut(pointer).unwrap() = value;
            assert!(!suggestion_probe(&changed), "{pointer}");
        }
    }

    fn admission_fixture() -> Value {
        json!({
            "engine":"g04-admission","legacy_key":"ratelimit:g04-admission:7","legacy_deadline_ms":360_000,
            "native_bucket_key":"ratelimit:g04-admission:1","native_count":3,
            "native_server_ms":120_132,"window_ms":120_000,"native_bucket_deadline_ms":360_122,
            "first_acquire":{"key":"ratelimit:g04-admission:1","count":1,"allowed":true,
                "before_ms":120_120,"after_ms":120_123,"server_ms":120_122,"deadline_ms":360_122},
            "denied_acquire":{"key":"ratelimit:g04-admission:1","count":3,"allowed":false,
                "before_ms":120_130,"after_ms":120_135,"server_ms":120_132,"deadline_ms":360_122},
            "cooldown_key":"ratelimit:upstream-cooldown:g04-admission","cooldown_deadline_ms":240_105,
            "cooldown_publication":{"before_ms":120_100,"after_ms":120_110,
                "original_deadline_ms":180_000,"requested_ms":120_000,"published_seconds":120},
            "legacy_writer_attempted":false,"controlled_fixture_only":true,"controls":ADMISSION_CONTROLS
        })
    }

    #[test]
    fn admission_rejects_unextended_cooldown_and_wrong_bucket_deadlines() {
        let baseline = admission_fixture();
        assert!(admission(&baseline));
        for (pointer, value) in [
            ("/cooldown_deadline_ms", json!(180_000)),
            ("/cooldown_deadline_ms", json!(240_099)),
            ("/cooldown_deadline_ms", json!(240_111)),
            ("/cooldown_publication/after_ms", json!(u64::MAX)),
            ("/first_acquire/server_ms", json!(120_119)),
            ("/first_acquire/deadline_ms", json!(240_122)),
            ("/first_acquire/deadline_ms", json!(360_124)),
            ("/denied_acquire/deadline_ms", json!(360_132)),
        ] {
            let mut changed = baseline.clone();
            *changed.pointer_mut(pointer).unwrap() = value;
            if pointer == "/denied_acquire/deadline_ms" {
                changed["native_bucket_deadline_ms"] =
                    changed["denied_acquire"]["deadline_ms"].clone();
            }
            assert!(!admission(&changed), "{pointer}");
        }
    }

    #[test]
    fn rollover_requires_the_denied_acquire_to_create_its_own_full_retention() {
        let mut rolled = admission_fixture();
        rolled["denied_acquire"] = json!({
            "key":"ratelimit:g04-admission:2","count":2,"allowed":false,
            "before_ms":240_000,"after_ms":240_004,"server_ms":240_002,"deadline_ms":480_002
        });
        rolled["native_bucket_key"] = json!("ratelimit:g04-admission:2");
        rolled["native_count"] = json!(2);
        rolled["native_server_ms"] = json!(240_002);
        rolled["native_bucket_deadline_ms"] = json!(480_002);
        assert!(admission(&rolled));
        rolled["denied_acquire"]["deadline_ms"] = json!(360_122);
        rolled["native_bucket_deadline_ms"] = json!(360_122);
        assert!(!admission(&rolled));
    }
}
