#[cfg(unix)]
use super::{Scratch, fs};
use super::{Value, digest, json};
#[path = "../../src/coverage_collection.rs"]
mod coverage_collection;

use coverage_collection::{CollectionBindings, VerifiedCollectionPermit};

const STAGE: &str = "abcd1234-5678-4abc-9def-0123456789ab";
const PERMIT_PIN: &str = "89eb9afec006183af19724d93216c40e390be25293bc520a959bf56f3630dfef";

fn fixture_bindings<'a>(pins: &'a [String; 9], revision: &'a str) -> CollectionBindings<'a> {
    CollectionBindings {
        acquisition_plan_sha256: &pins[0],
        candidate_endpoint_sha256: &pins[1],
        candidate_identity_sha256: &pins[2],
        cohorts_sha256: &pins[3],
        input_manifest_sha256: &pins[4],
        legacy_manifest_sha256: &pins[5],
        protocol_sha256: &pins[6],
        source_closure_sha256: &pins[7],
        stage_clock_sha256: &pins[8],
        source_revision: revision,
        stage_kind: "development",
        stage_uuid: STAGE,
    }
}

fn pins() -> [String; 9] {
    std::array::from_fn(|index| (index + 1).to_string().repeat(64))
}

fn receipt(bindings: &CollectionBindings<'_>) -> Value {
    let mut fields = serde_json::to_value(bindings).unwrap();
    fields["pool_input_mode"] = json!("frozen-pool/1");
    json!({
        "bindings": fields,
        "decision": "allow",
        "schema": "coverage-operator-authority-receipt/1",
        "scope": "frozen-pool-collection",
    })
}

fn canonical(value: &Value) -> Vec<u8> {
    ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact).unwrap()
}

#[test]
fn native_collection_permit_binds_exact_pinned_operator_receipt() {
    let pins = pins();
    let revision = "c".repeat(40);
    let bindings = fixture_bindings(&pins, &revision);
    let doc = receipt(&bindings);
    let bytes = canonical(&doc);
    // Issued independently using the Python operator's canonical encoding.
    assert_eq!(digest(&bytes), PERMIT_PIN);
    assert_eq!(
        VerifiedCollectionPermit::verify(&bindings, &bytes, PERMIT_PIN)
            .unwrap()
            .receipt_sha256(),
        PERMIT_PIN
    );
    assert!(VerifiedCollectionPermit::verify(&bindings, &bytes, &"0".repeat(64)).is_err());
    for field in doc["bindings"].as_object().unwrap().keys() {
        let mut changed = doc.clone();
        changed["bindings"][field] = json!("different");
        let raw = canonical(&changed);
        assert!(
            VerifiedCollectionPermit::verify(&bindings, &raw, &digest(&raw)).is_err(),
            "{field}"
        );
    }
    let mut denied = doc;
    denied["decision"] = json!("deny");
    let denied = canonical(&denied);
    assert!(VerifiedCollectionPermit::verify(&bindings, &denied, &digest(&denied)).is_err());

    let duplicate = format!(
        "{{\"decision\":\"deny\",{}",
        &std::str::from_utf8(&bytes).unwrap()[1..]
    );
    let raw = duplicate.as_bytes();
    assert!(VerifiedCollectionPermit::verify(&bindings, raw, &digest(raw)).is_err());
}

#[cfg(unix)]
#[test]
fn native_collection_lease_excludes_retry_and_matches_python_slot() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    let scratch = Scratch::new();
    let root = scratch.0.join("leases");
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let pins = pins();
    let revision = "c".repeat(40);
    let mut bindings = fixture_bindings(&pins, &revision);
    let bytes = canonical(&receipt(&bindings));
    let results = std::thread::scope(|threads| {
        let request = || {
            VerifiedCollectionPermit::verify(&bindings, &bytes, PERMIT_PIN)
                .unwrap()
                .consume(&root)
        };
        let a = threads.spawn(request);
        let b = threads.spawn(request);
        [a.join().unwrap(), b.join().unwrap()]
    });
    let expected = "6da43863482103d425a04662cb85ef1954d5cf7029acae82433be61e9038dabf";
    assert_eq!(
        results
            .iter()
            .filter(|item| item.as_deref() == Ok(expected))
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|item| **item == Err("frozen collection lease already consumed"))
            .count(),
        1
    );
    let path =
        root.join("9d69c28ff89ab2333da6bc5f228420794c8adbd7deb9fd61b5b13466a33f8606.lease.json");
    assert_eq!(digest(&fs::read(&path).unwrap()), expected);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    bindings.candidate_endpoint_sha256 = &pins[8];
    let replacement = canonical(&receipt(&bindings));
    let replacement_pin = digest(&replacement);
    assert_eq!(
        VerifiedCollectionPermit::verify(&bindings, &replacement, &replacement_pin)
            .unwrap()
            .consume(&root),
        Err("frozen collection lease already consumed")
    );
}

#[cfg(unix)]
#[test]
fn native_collection_lease_denies_unsafe_roots_and_incomplete_claims() {
    use std::os::unix::fs::{DirBuilderExt, symlink};

    let scratch = Scratch::new();
    let root = scratch.0.join("leases");
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let exposed = scratch.0.join("exposed");
    fs::DirBuilder::new().mode(0o755).create(&exposed).unwrap();
    let link = scratch.0.join("symlink");
    symlink(&root, &link).unwrap();

    let pins = pins();
    let revision = "c".repeat(40);
    let bindings = fixture_bindings(&pins, &revision);
    let bytes = canonical(&receipt(&bindings));
    let claim = |path: &std::path::Path| {
        VerifiedCollectionPermit::verify(&bindings, &bytes, PERMIT_PIN)
            .unwrap()
            .consume(path)
    };
    assert!(claim(&exposed).is_err());
    assert!(claim(&link).is_err());
    let existing =
        root.join("9d69c28ff89ab2333da6bc5f228420794c8adbd7deb9fd61b5b13466a33f8606.lease.json");
    fs::write(&existing, b"").unwrap();
    assert_eq!(
        claim(&root),
        Err("frozen collection lease already consumed")
    );
    assert!(fs::read(existing).unwrap().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn native_collection_admission_verifies_current_host_before_claiming_lease() {
    use nix::time::{ClockId, clock_gettime};
    use ssx_infra::coverage_collection::CollectionAdmission;
    use std::os::unix::fs::DirBuilderExt;

    let scratch = Scratch::new();
    let root = scratch.0.join("leases");
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();

    let process_clock = clock_gettime(ClockId::CLOCK_MONOTONIC).unwrap();
    let now = process_clock.tv_sec() as f64 + process_clock.tv_nsec() as f64 / 1_000_000_000.0;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    let utc = jiff::Timestamp::now();
    let started = now - 0.25;
    let started_utc = utc
        .checked_sub(jiff::SignedDuration::from_millis(250))
        .unwrap();
    let deadline_utc = started_utc
        .checked_add(jiff::SignedDuration::from_secs(28_800))
        .unwrap();
    let mut doc = json!({
        "schema": "coverage-frozen-collection-stage-clock/1",
        "clock_origin_sha256": "0".repeat(64),
        "stage_started_monotonic": started,
        "stage_deadline_monotonic": started + 28_800.0,
        "stage_started_utc": started_utc.to_string(),
        "stage_deadline_utc": deadline_utc.to_string(),
    });
    let pins = pins();
    let revision = "c".repeat(40);
    let mut bindings = fixture_bindings(&pins, &revision);

    let foreign_clock = canonical(&doc);
    let foreign_clock_pin = digest(&foreign_clock);
    bindings.stage_clock_sha256 = &foreign_clock_pin;
    let foreign_permit = canonical(&receipt(&bindings));
    assert!(matches!(
        CollectionAdmission::claim(
            &bindings,
            &foreign_clock,
            &foreign_permit,
            &digest(&foreign_permit),
            &root,
        ),
        Err("frozen collection clock origin mismatch")
    ));
    assert!(fs::read_dir(&root).unwrap().next().is_none());

    doc["clock_origin_sha256"] = json!(digest(boot.trim().as_bytes()));
    let local_clock = canonical(&doc);
    let local_clock_pin = digest(&local_clock);
    bindings.stage_clock_sha256 = &local_clock_pin;
    let local_permit = canonical(&receipt(&bindings));
    let pin = digest(&local_permit);
    let claim = || CollectionAdmission::claim(&bindings, &local_clock, &local_permit, &pin, &root);
    let admitted = claim().unwrap();
    let remaining = admitted.dispatch_remaining().unwrap();
    assert!(remaining.as_secs() <= 28_500);
    assert!(!remaining.is_zero());
    assert_eq!(admitted.lease_sha256.len(), 64);
    assert!(matches!(
        claim(),
        Err("frozen collection lease already consumed")
    ));
}
