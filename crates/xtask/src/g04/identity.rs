//! Exact source pins and partial private identity evidence for G04.
use crate::{Result, command};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

use super::{
    digest,
    saved_events::{sha, valid_checkpoint},
};

const BASELINE: &str = "749dde39204d75c17399104ae6b98ef5029bee4c";
const ORIGINAL: &[&str] = &[
    "slopsearx/mcp/oauth.py",
    "slopsearx/portal_auth.py",
    "slopsearx/portal_oidc.py",
    "slopsearx/portal_rate_limit.py",
    "slopsearx/portal_audit.py",
    "crates/ssx-infra/src/valkey/oauth.rs",
    "crates/ssx-infra/src/valkey/oauth/transition.lua",
    "crates/ssx-infra/src/valkey/browser_identity.rs",
    "crates/ssx-infra/src/browser_identity/sessions.rs",
    "crates/ssx-infra/src/browser_identity/oidc.rs",
];
const FIXTURE: &[&str] = &[
    "crates/ssx-infra/tests/g04_identity.rs",
    "crates/ssx-infra/tests/support/g04_identity_legacy.rs",
    "crates/ssx-infra/tests/support/g04_identity_native.rs",
    "crates/ssx-infra/tests/support/g04_persistent_valkey.rs",
    "crates/ssx-infra/tests/support/g04_identity_qualify.sh",
];
const TEST: &str = "g04_identity_handoff_restart_and_rollback";
const CONTROLS: [&str; 14] = [
    "abandoned_hold_restart",
    "unexpected_key",
    "changed_absolute_deadline",
    "persistent_credential",
    "simultaneous_controller_claims",
    "stopped_fixture_writer_denied",
    "oauth_atomic_redeem_rotate_revoke",
    "credential_deadlines_enforced",
    "portal_oidc_consume_replay",
    "portal_membership_revision_revocation",
    "both_quota_windows_expired",
    "predrain_checkpoint_refused",
    "rollback_denies_old_and_native_handles",
    "audit_and_completed_outcomes_unchanged",
];

pub(super) struct Pins(BTreeMap<&'static str, String>);

impl Pins {
    pub(super) fn capture(root: &Path, records: &mut Vec<Value>) -> Result<Self> {
        let mut pins = BTreeMap::new();
        for &path in ORIGINAL {
            let original = command(
                root,
                "git",
                &["show", &format!("{BASELINE}:{path}")],
                records,
            )?;
            let current = fs::read(root.join(path)).map_err(|error| error.to_string())?;
            if original.as_bytes() != current {
                return Err(format!("G04 pinned identity source differs: {path}"));
            }
            pins.insert(path, digest(&current));
        }
        for &path in FIXTURE {
            pins.insert(
                path,
                digest(&fs::read(root.join(path)).map_err(|error| error.to_string())?),
            );
        }
        records.push(json!({"role":"g04-identity-source","baseline":BASELINE,"sha256":pins}));
        Ok(Self(pins))
    }

    pub(super) fn revalidate(&self, root: &Path) -> Result<()> {
        for (path, expected) in &self.0 {
            let bytes = fs::read(root.join(path)).map_err(|error| error.to_string())?;
            if &digest(&bytes) != expected {
                return Err(format!(
                    "G04 identity source changed during rehearsal: {path}"
                ));
            }
        }
        Ok(())
    }
}

fn duration(value: &Value) -> bool {
    value
        .as_u64()
        .is_some_and(|us| (1..=30_000_000).contains(&us))
}

fn original_reader_material(material: &Value) -> bool {
    material["read_second"]
        .as_u64()
        .is_some_and(|value| value > 0)
        && material["handles"].is_object()
        && material["records"].as_array().is_some_and(|rows| {
            rows.len() == 6
                && rows.iter().all(|row| {
                    row["name"]
                        .as_str()
                        .is_some_and(|name| !name.is_empty() && name.len() <= 1024)
                        && row["deadline_ms"]
                            .as_u64()
                            .is_some_and(|deadline| deadline > 0)
                        && row["raw"].as_str().is_some_and(|raw| {
                            !raw.is_empty()
                                && raw.len() <= 4096
                                && row["sha256"] == digest(raw.as_bytes())
                        })
                })
        })
}

fn verify(case: &Value) -> bool {
    let old = &case["old_checkpoint"];
    let rollback = &case["rollback_checkpoint"];
    case["schema"] == "g04-private-identity-handoff/1"
        && case["legacy_retired"] == 6
        && case["native_retired"] == 6
        && case["independent_promotion_winners"] == 1
        && sha(&old["sha256"])
        && sha(&rollback["sha256"])
        && old["sha256"] != rollback["sha256"]
        && [
            (&old["elapsed_us"], &old["restart_us"]),
            (&rollback["elapsed_us"], &rollback["restore_us"]),
        ]
        .into_iter()
        .all(|(backup, recovery)| duration(backup) && duration(recovery))
        && ["legacy", "native"].into_iter().all(|generation| {
            case[format!("{generation}_quota_deadline_ms")]
                .as_u64()
                .zip(case[format!("{generation}_audit_deadline_ms")].as_u64())
                .is_some_and(|(quota, audit)| quota > 0 && audit > quota)
        })
        && sha(&case["retained_before_restore_sha256"])
        && case["retained_before_restore_sha256"] == case["retained_after_restore_sha256"]
        && case["old_generation_refused"] == true
        && case["legacy_reader_executed"] == false
        && original_reader_material(&case["legacy_reader_input"]["legacy"])
        && original_reader_material(&case["legacy_reader_input"]["fresh_legacy"])
        && case["legacy_reader_input"]["native_handles"].is_object()
        && valid_checkpoint(&case["legacy_reader_input"]["rollback_checkpoint"])
        && case["legacy_reader_input"]["rollback_checkpoint"]["checkpoint_sha256"]
            == rollback["sha256"]
        && case["opaque_outcomes_retained"] == 2
        && case["fresh_legacy_fixture_seeded"] == true
        && case["external_provider_calls"] == 0
        && case["full_oidc_login_tested"] == false
        && case["production_fencing_tested"] == false
        && case["controls"] == json!(CONTROLS)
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
            "g04_identity",
            TEST,
            "--",
            "--show-output",
            "--include-ignored",
            "--test-threads=1",
        ],
        records,
    )?;
    let expected = format!("test {TEST} ... ok");
    let successful: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("test ") && !line.starts_with("test result: "))
        .collect();
    if successful != [expected.as_str()]
        || !stdout
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
    {
        return Err("G04 requires a completed private identity rehearsal".into());
    }
    let mut receipts = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("G04_IDENTITY "));
    let case: Value = serde_json::from_str(
        receipts
            .next()
            .ok_or("G04 missing identity rehearsal evidence")?,
    )
    .map_err(|error| error.to_string())?;
    if receipts.next().is_some() || !verify(&case) {
        return Err("G04 identity rehearsal did not demonstrate the required outcomes".into());
    }
    Ok(json!({"role":"g04-executed-identity-rehearsal","case":case}))
}
