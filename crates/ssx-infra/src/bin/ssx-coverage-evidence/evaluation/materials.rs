//! Exact registered method material locks, independent of any stage authority.

use super::{Result, canonical, decode, digest};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

const ROOT: &str = "docs/experiments/evidence/coverage-first-study";
const LEGACY_THRESHOLDS: &str = "b6353b480fd88543da530ef6b03129d26743f8f273e8a80d543320167399f7dd";
const V4_THRESHOLDS: &str = "7d3038ec9409f0f3178f02f0afa731a0df0ed6d7c6630ec52a3debd3660012d3";
const EXECUTION_FIELDS: &[&str] = &[
    "quality",
    "task_use",
    "provider_schedule",
    "acquisition",
    "capture",
    "consumer",
    "phase_limits",
    "variants",
    "primary_control",
    "candidate_source_sha256",
];
const V4_ORIGINAL: &str = "research-task-use-method-materials";
const V4_CORRECTED: &str = "input-corrected-method-materials";
const SAVED: &str = "saved-development-method-materials";
const SAVED_COMPAT: &str = "saved-development-wire-compatibility-method-materials";
const SAVED_FLOAT: &str = "saved-development-wire-float-method-materials";
const FROZEN: &str = "frozen-input-method-materials";
const LOCKS: [(&str, &str); 8] = [
    (
        FROZEN,
        "7d1dd8c0858f084ac0e503d28ab4ed0b82fb5010b4071c651d0e0d19c99b4b9e",
    ),
    (
        V4_CORRECTED,
        "de02324f00cb47acc85ae1f6ac72ff7f96d0738602aceda8e40c02dff8c030ec",
    ),
    (
        "prospective-2026-10-15-research-task-use-v4",
        "925addaf2d74296aa0fc0b070948512a825ee7300a492433d6819543867a5376",
    ),
    (
        V4_ORIGINAL,
        "925addaf2d74296aa0fc0b070948512a825ee7300a492433d6819543867a5376",
    ),
    (
        "retry-2026-10-15-research-task-use-v4",
        "925addaf2d74296aa0fc0b070948512a825ee7300a492433d6819543867a5376",
    ),
    (
        SAVED,
        "2c4740ccc25857c4d94bd398d787c8563257579748a27848135c1137f78b5b2c",
    ),
    (
        SAVED_COMPAT,
        "98456fea27e5725c92b037f5ce325fee8fc37d5c7fccfec2412ffd671ded48f4",
    ),
    (
        SAVED_FLOAT,
        "5267e99b1fdd6bffaadcbf1de2f4e134ebd9013e11897a29c51302edc8c640e2",
    ),
];

pub(super) struct Materials {
    pub(super) protocol: Value,
    pub(super) cohorts: Value,
    pub(super) companion: Value,
    pub(super) lock_pin: String,
    pub(super) protocol_pin: String,
    pub(super) cohorts_pin: String,
    pub(super) companion_pin: String,
    pub(super) threshold_pin: String,
}

fn read(path: &Path, max: usize) -> Result<Vec<u8>> {
    let info = fs::symlink_metadata(path).map_err(|_| "method material unavailable")?;
    if !info.is_file() || info.len() == 0 || info.len() > max as u64 {
        return Err("method material kind or size invalid".into());
    }
    let mut raw = Vec::new();
    File::open(path)
        .map_err(|_| "method material unavailable")?
        .take(max as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "method material cannot be read")?;
    if raw.len() > max || raw.len() as u64 != info.len() {
        return Err("method material changed or exceeded its limit".into());
    }
    Ok(raw)
}

fn load_named(root: &Path, name: &str, lock_pin: &str) -> Result<Materials> {
    let directory = root.join(ROOT).join(name);
    let lock_raw = read(&directory.join("material-lock.json"), 16_384)?;
    if digest(&lock_raw) != lock_pin {
        return Err("unregistered method lock bytes".into());
    }
    let lock = decode(&lock_raw)?;
    let load_pinned = |filename, key| {
        let raw = read(&directory.join(filename), 262_144)?;
        let pin = digest(&raw);
        if lock[key] != pin {
            return Err(format!("method material pin mismatch for {filename}"));
        }
        Ok((decode(&raw)?, pin))
    };
    let (protocol, protocol_pin) = load_pinned("protocol.json", "protocol_sha256")?;
    let (cohorts, cohorts_pin) = load_pinned("cohorts.json", "cohorts_sha256")?;
    let (companion, companion_pin) =
        load_pinned("band-companion-contract.json", "band_companion_sha256")?;
    let v4 = protocol["schema"] == "coverage-first-study-protocol/4";
    let threshold_pin = digest(&canonical(
        &json!({"quality":protocol["quality"],"task_use":protocol["task_use"]}),
    )?);
    let execution = EXECUTION_FIELDS
        .iter()
        .map(|key| {
            protocol
                .get(*key)
                .cloned()
                .map(|value| (key.to_string(), value))
                .ok_or("frozen execution contract field missing")
        })
        .collect::<std::result::Result<serde_json::Map<_, _>, _>>()?;
    let declared_modes = lock.get("pool_input_mode_by_stage");
    if protocol["cohorts_sha256"] != cohorts_pin
        || companion["protocol_sha256"] != protocol_pin
        || companion["cohorts_sha256"] != cohorts_pin
        || companion["schema"] != "coverage-first-band-companion/1"
        || companion["stage_kind"] != "development_and_confirmation"
        || lock["execution_contract_sha256"] != digest(&canonical(&Value::Object(execution))?)
        || declared_modes.is_some_and(|modes| modes != &protocol["pool_input_mode_by_stage"])
        || lock
            .get("candidate_source_sha256")
            .is_some_and(|candidate| candidate != &protocol["candidate_source_sha256"])
        || lock
            .get("quality_task_use_sha256")
            .is_some_and(|threshold| threshold != &threshold_pin)
        || threshold_pin != if v4 { V4_THRESHOLDS } else { LEGACY_THRESHOLDS }
        || (v4
            && (protocol["quality"]["useful_count_role"] != "diagnostic_only"
                || protocol["quality"]
                    .get("useful_count_loss_allowed")
                    .is_some()))
        || (!v4 && protocol["quality"].get("useful_count_role").is_some())
    {
        return Err("method source, companions, or frozen thresholds disagree".into());
    }
    Ok(Materials {
        protocol,
        cohorts,
        companion,
        lock_pin: lock_pin.into(),
        protocol_pin,
        cohorts_pin,
        companion_pin,
        threshold_pin,
    })
}

pub(super) fn load(root: &Path, name: &str) -> Result<Materials> {
    let (_, pin) = LOCKS
        .iter()
        .find(|(locked, _)| *locked == name)
        .ok_or("unknown frozen coverage method lock")?;
    load_named(root, name, pin)
}

fn only_changed(before: &Value, after: &Value, key: &str) -> bool {
    let Some(before) = before.as_object() else {
        return false;
    };
    let Some(after) = after.as_object() else {
        return false;
    };
    before.len() == after.len()
        && before
            .get(key)
            .zip(after.get(key))
            .is_some_and(|(old, new)| old != new)
        && before
            .iter()
            .all(|(name, value)| name == key || after.get(name) == Some(value))
}

pub(super) fn verify_all(root: &Path) -> Result<Value> {
    let evidence = LOCKS.iter().map(|(name, pin)| {
        let material = load_named(root, name, pin)?;
        Ok(json!({"name":name,"lock_sha256":material.lock_pin,"protocol_sha256":material.protocol_pin,
            "cohorts_sha256":material.cohorts_pin,"companion_sha256":material.companion_pin,"threshold_sha256":material.threshold_pin}))
    }).collect::<Result<Vec<_>>>()?;
    let frozen = load(root, FROZEN)?;
    let saved = load(root, SAVED)?;
    let compatibility = load(root, SAVED_COMPAT)?;
    let wire_float = load(root, SAVED_FLOAT)?;
    let original = load(root, V4_ORIGINAL)?;
    let corrected = load(root, V4_CORRECTED)?;
    if !only_changed(
        &saved.protocol,
        &compatibility.protocol,
        "candidate_source_sha256",
    ) || !only_changed(
        &compatibility.protocol,
        &wire_float.protocol,
        "candidate_source_sha256",
    ) || !only_changed(&original.protocol, &corrected.protocol, "cohorts_sha256")
        || [&compatibility, &wire_float]
            .iter()
            .any(|item| item.cohorts_pin != saved.cohorts_pin)
        || saved.cohorts_pin != frozen.cohorts_pin
        || saved.protocol["saved_development_origin"]["historical_grades_reused"] != false
        || saved.protocol["saved_development_origin"]["original_quality_credit"] != false
        || saved.protocol["pool_input_mode_by_stage"]["development"] != "saved-corpus/1"
        || saved.protocol["pool_input_mode_by_stage"]["confirmation"] != "frozen-pool/1"
    {
        return Err("frozen saved, parser-only, or corrected method controls disagree".into());
    }
    let mut comparison = original.cohorts.clone();
    let development = &mut comparison["stages"][0];
    for (inventory, key, id, old, new) in [
        (
            "research_cases",
            "task_id",
            "D27-R05",
            "artifact registry",
            "container registry",
        ),
        (
            "navigation_targets",
            "target_id",
            "D27-N03",
            "backstage platform",
            "backstage",
        ),
    ] {
        let cases = development[inventory]
            .as_array_mut()
            .ok_or("method correction inventory missing")?;
        let case = cases
            .iter_mut()
            .find(|row| row[key] == id)
            .ok_or("method correction identity missing")?;
        if case["search_query"] != old {
            return Err("method correction original query differs".into());
        }
        case["search_query"] = json!(new);
    }
    if comparison != corrected.cohorts {
        return Err("corrected cohort includes an unreviewed change".into());
    }
    Ok(
        json!({"schema":"slopsearx-o08-method-lock-audit/1","locks":evidence,
        "status":"verified","stage_admission_created":false,"quality_credit":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_eight_method_locks_and_documented_differences_are_exact() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let audit = verify_all(&root).unwrap();
        assert_eq!(audit["locks"].as_array().unwrap().len(), 8);
        assert_eq!(audit["stage_admission_created"], false);
        assert!(load(&root, "invented-method").is_err());
        assert!(load_named(&root, FROZEN, &"0".repeat(64)).is_err());
    }
}
