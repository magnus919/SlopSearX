//! Run and bind the saved-event checkpoint and rollback rehearsal.
use crate::{Result, command};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

use super::digest;

const LEGACY_BASE: &str = "8843ad958369913092b94f750fc32192f6eeb106";
const STORE: &str = "slopsearx/saved_store.py";
const EVENTS: &str = "slopsearx/saved_events.py";
const CASES: [(&str, &str); 2] = [
    (
        "g04_saved_event_checkpoint_restart_restore_and_rollback",
        "checkpoint_restart_restore_and_rollback",
    ),
    (
        "g04_saved_event_projection_refuses_unrepresentable_or_changed_authority",
        "projection_refuses_unrepresentable_or_changed_authority",
    ),
];

pub(super) struct LegacyPins([(&'static str, String); 2]);

impl LegacyPins {
    pub(super) fn capture(root: &Path, records: &mut Vec<Value>) -> Result<Self> {
        let mut sources = Vec::new();
        for path in [STORE, EVENTS] {
            let pin = command(
                root,
                "git",
                &["show", &format!("{LEGACY_BASE}:{path}")],
                records,
            )?;
            let actual = fs::read(root.join(path)).map_err(|e| e.to_string())?;
            if actual != pin.as_bytes() {
                return Err(format!(
                    "G04 pinned saved-event legacy source differs: {path}"
                ));
            }
            sources.push(pin);
        }
        let mut scripts = BTreeMap::new();
        for (marker, path) in [
            (
                "_READ_EVENTS = \"\"\"",
                "docs/rust-rewrite/g04/saved-legacy-read.lua",
            ),
            (
                "_ACK_EVENT = \"\"\"",
                "docs/rust-rewrite/g04/saved-legacy-ack.lua",
            ),
        ] {
            let script = sources[0]
                .split_once(marker)
                .and_then(|(_, tail)| tail.split_once("\"\"\""))
                .ok_or("G04 original saved-event script missing")?
                .0;
            let actual = fs::read(root.join(path)).map_err(|e| e.to_string())?;
            if actual != script.as_bytes() {
                return Err(format!("G04 exact saved-event Lua witness differs: {path}"));
            }
            scripts.insert(path, digest(&actual));
        }
        let store = digest(sources[0].as_bytes());
        let events = digest(sources[1].as_bytes());
        records.push(json!({"role":"g04-saved-event-legacy-source", "baseline":LEGACY_BASE,
                            "store_sha256":store,"event_decoder_sha256":events,"lua_sha256":scripts}));
        Ok(Self([(STORE, store), (EVENTS, events)]))
    }

    pub(super) fn revalidate(&self, root: &Path) -> Result<()> {
        for (path, expected) in &self.0 {
            let actual = fs::read(root.join(path)).map_err(|e| e.to_string())?;
            if digest(&actual) != *expected {
                return Err(format!(
                    "G04 legacy saved-event source changed during the rehearsal: {path}"
                ));
            }
        }
        Ok(())
    }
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
            "g04_saved_events",
            "g04_",
            "--",
            "--show-output",
            "--include-ignored",
            "--test-threads=1",
        ],
        records,
    )?;
    let lines: Vec<_> = output
        .lines()
        .filter(|s| s.starts_with("test ") && !s.starts_with("test result: "))
        .collect();
    if lines.len() != CASES.len()
        || !output
            .lines()
            .any(|line| line.starts_with("test result: ok. 2 passed; 0 failed; 0 ignored;"))
        || CASES
            .iter()
            .any(|(test, _)| !lines.contains(&format!("test {test} ... ok").as_str()))
    {
        return Err("G04 requires both completed saved-event rehearsal cases".into());
    }
    let mut cases = BTreeMap::new();
    for raw in output
        .lines()
        .filter_map(|line| line.strip_prefix("G04_SAVED_EVENTS "))
    {
        let value: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
        let name = value["case"]
            .as_str()
            .ok_or("G04 saved-event case identity missing")?
            .to_owned();
        if cases.insert(name, value).is_some() {
            return Err("G04 duplicate saved-event case receipt".into());
        }
    }
    if cases.len() != CASES.len() || CASES.iter().any(|(_, name)| !cases.contains_key(*name)) {
        return Err("G04 saved-event receipt inventory differs".into());
    }
    validate_recovery(&cases[CASES[0].1])?;
    let denied = &cases[CASES[1].1];
    if denied["provider_calls"] != 0
        || denied["legacy_publications"] != 0
        || denied["controls"]
            != json!([
                "ambiguous_legacy_key",
                "legacy_cursor_ahead",
                "missing_consumer_authority",
                "legacy_numeric_precision",
                "authority_changed_after_plan",
                "legacy_horizon_ahead",
                "inventory_changed_without_changing_count",
                "consumer_expired_after_plan",
                "orphan_legacy_acknowledgement",
                "other_key_bytes_changed",
                "other_key_deadline_changed"
            ])
    {
        return Err("G04 saved-event refusal evidence differs".into());
    }
    Ok(json!({"role":"g04-executed-saved-event-rehearsal","cases":cases}))
}

pub(super) fn sha(value: &Value) -> bool {
    value.as_str().is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

pub(super) fn cursor(value: &Value) -> Option<(u64, u64)> {
    let raw = value.as_str()?;
    let (a, b) = raw.split_once('-')?;
    let first = a.parse::<u64>().ok()?;
    let second = b.parse::<u64>().ok()?;
    (first < (1 << 53) && second < (1 << 53) && a == first.to_string() && b == second.to_string())
        .then_some((first, second))
}

pub(super) fn valid_checkpoint(reader: &Value) -> bool {
    let Some(hex) = reader["checkpoint_hex"].as_str() else {
        return false;
    };
    if hex.is_empty() || hex.len() > 131_072 || !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return false;
    }
    let bytes: Option<Vec<u8>> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect();
    bytes.is_some_and(|bytes| {
        (bytes.starts_with(b"REDIS") || bytes.starts_with(b"VALKEY"))
            && reader["checkpoint_sha256"] == digest(&bytes)
    })
}

fn validate_recovery(report: &Value) -> Result<()> {
    let timing = ["backup", "restart", "restore"].iter().all(|key| {
        report[key]["elapsed_us"]
            .as_u64()
            .is_some_and(|duration| duration > 0)
    });
    let inventory = &report["inventory"];
    let ack = &report["cursor"];
    let prior = cursor(&ack["legacy_before"]).ok_or("G04 saved-event legacy cursor missing")?;
    let backed_up =
        cursor(&ack["native_at_backup"]).ok_or("G04 saved-event backed-up cursor missing")?;
    let newer =
        cursor(&ack["native_after_backup"]).ok_or("G04 saved-event post-backup cursor missing")?;
    let expiry = &report["retention"];
    let reader = &report["legacy_reader"];
    if !timing
        || report["provider_calls"] != 0
        || !sha(&report["backup"]["sha256"])
        || !report["backup"]["bytes"]
            .as_u64()
            .is_some_and(|bytes| (1..=65_536).contains(&bytes))
        || report["restart"]["generation_changed"] != true
        || report["restore"]["generation_changed"] != true
        || report["restore"]["archive_bytes_verified"] != true
        || !inventory["keys"]
            .as_u64()
            .is_some_and(|keys| (1..=64).contains(&keys))
        || !sha(&inventory["before_sha256"])
        || inventory["before_sha256"] != inventory["restart_sha256"]
        || inventory["before_sha256"] != inventory["restore_sha256"]
        || !(prior < backed_up && backed_up < newer)
        || cursor(&ack["legacy_after"]) != Some(backed_up)
        || cursor(&ack["legacy_next"]) != Some(newer)
        || ack["native_replay_did_not_regress"] != true
        || [
            "ack_before_ms",
            "native_only_ack_ms",
            "stream_ms",
            "consumers_ms",
            "expired_control_deadline_ms",
        ]
        .iter()
        .any(|key| expiry[key].as_u64().is_none_or(|ms| ms == 0))
        || expiry["ack_before_ms"] != expiry["legacy_after_ms"]
        || expiry["native_only_ack_ms"] != expiry["native_only_legacy_after_ms"]
        || expiry["expired_control_restored"] != false
        || report["projection_writes"] != 2
        || report["retry_writes"] != 0
        || report["post_checkpoint_ack_writes_excluded"] != 1
        || reader["native_only_cursor_preserved"] != true
        || !sha(&reader["resumed_payload_sha256"])
        || !valid_checkpoint(reader)
    {
        return Err(
            "G04 saved-event checkpoint, cursor, expiry or recovery evidence differs".into(),
        );
    }
    Ok(())
}
