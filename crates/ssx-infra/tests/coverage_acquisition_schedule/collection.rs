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
    assert!(VerifiedCollectionPermit::verify(&bindings, &bytes, PERMIT_PIN).is_ok());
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
fn host_stage_clock(origin: &str) -> Value {
    use nix::time::{ClockId, clock_gettime};
    let process_clock = clock_gettime(ClockId::CLOCK_MONOTONIC).unwrap();
    let now = process_clock.tv_sec() as f64 + process_clock.tv_nsec() as f64 / 1_000_000_000.0;
    let utc = jiff::Timestamp::now();
    let started = now - 0.25;
    let started_utc = utc
        .checked_sub(jiff::SignedDuration::from_millis(250))
        .unwrap();
    let deadline_utc = started_utc
        .checked_add(jiff::SignedDuration::from_secs(28_800))
        .unwrap();
    json!({
        "schema": "coverage-frozen-collection-stage-clock/1",
        "clock_origin_sha256": origin,
        "stage_started_monotonic": started,
        "stage_deadline_monotonic": started + 28_800.0,
        "stage_started_utc": started_utc.to_string(),
        "stage_deadline_utc": deadline_utc.to_string(),
    })
}

#[cfg(target_os = "linux")]
#[test]
fn native_collection_admission_verifies_current_host_before_claiming_lease() {
    use coverage_collection::CollectionAdmission;
    use std::os::unix::fs::DirBuilderExt;

    let scratch = Scratch::new();
    let root = scratch.0.join("leases");
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();

    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    let mut doc = host_stage_clock(&"0".repeat(64));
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
    let finalization_remaining = admitted.finalization_remaining().unwrap();
    let dispatch_remaining = admitted.dispatch_remaining().unwrap();
    assert!(finalization_remaining.as_secs() <= 28_800);
    assert!(dispatch_remaining.as_secs() <= 28_500);
    assert!(finalization_remaining > dispatch_remaining);
    assert!(!dispatch_remaining.is_zero());
    assert_eq!(admitted.lease_sha256.len(), 64);
    assert!(matches!(
        claim(),
        Err("frozen collection lease already consumed")
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn native_admitted_stage_replays_only_once_and_without_provider_requests() {
    use super::{MANIFEST, MANIFEST_SHA, accepted, confirmation_replay_index, denied};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    let scratch = Scratch::new();
    let index = confirmation_replay_index(&scratch);
    let lease_root = scratch.0.join("leases");
    let snapshots = scratch.0.join("admitted-snapshots");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&lease_root)
        .unwrap();

    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    let clock_origin = digest(boot.trim().as_bytes());
    let clock = canonical(&host_stage_clock(&clock_origin));
    let clock_pin = digest(&clock);
    let manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    let field = |name: &str| manifest[name].as_str().unwrap();
    let candidate_endpoint = "a".repeat(64);
    let candidate_identity = "b".repeat(64);
    let bindings = CollectionBindings {
        acquisition_plan_sha256: field("acquisition_plan_sha256"),
        candidate_endpoint_sha256: &candidate_endpoint,
        candidate_identity_sha256: &candidate_identity,
        cohorts_sha256: field("cohorts_sha256"),
        input_manifest_sha256: field("input_manifest_sha256"),
        legacy_manifest_sha256: MANIFEST_SHA,
        protocol_sha256: field("protocol_sha256"),
        source_closure_sha256: field("source_closure_sha256"),
        source_revision: field("source_revision"),
        stage_clock_sha256: &clock_pin,
        stage_kind: field("stage"),
        stage_uuid: field("stage_uuid"),
    };
    let permit = canonical(&receipt(&bindings));
    let permit_pin = digest(&permit);
    let replay_index_pin = digest(&serde_json::to_vec(&index).unwrap());
    let mut descriptor_doc = json!({
        "schema": "slopsearx-admitted-acquisition-replay/1",
        "replay_index_sha256": replay_index_pin,
        "stage_clock_sha256": clock_pin,
        "permit_sha256": permit_pin,
        "candidate_identity_sha256": candidate_identity,
        "candidate_endpoint_sha256": candidate_endpoint,
    });
    let descriptor = canonical(&descriptor_doc);
    let descriptor_pin = digest(&descriptor);
    let descriptor_path = scratch.0.join("admission.json");
    fs::write(&descriptor_path, &descriptor).unwrap();
    fs::write(scratch.0.join("clock.json"), clock).unwrap();
    fs::write(scratch.0.join("permit.json"), permit).unwrap();
    let run = |pin: &str| {
        scratch
            .replay_stage_command(&index, None, Some(&snapshots))
            .arg("--admission")
            .arg(&descriptor_path)
            .arg(pin)
            .arg(&lease_root)
            .output()
            .unwrap()
    };
    denied(
        run(&"0".repeat(64)),
        "admitted replay descriptor digest mismatch",
    );
    assert!(fs::read_dir(&lease_root).unwrap().next().is_none());

    descriptor_doc["replay_index_sha256"] = json!("0".repeat(64));
    let mismatched = canonical(&descriptor_doc);
    fs::write(&descriptor_path, &mismatched).unwrap();
    denied(
        run(&digest(&mismatched)),
        "admitted replay index does not match the operator descriptor",
    );
    assert!(fs::read_dir(&lease_root).unwrap().next().is_none());
    fs::write(&descriptor_path, &descriptor).unwrap();

    let result = run(&descriptor_pin);
    // The registered fixture has known inconclusive research operations.
    assert!(!result.status.success());
    let output: Value = serde_json::from_slice(&result.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&result.stderr)));
    assert_eq!(output["status"], "inconclusive");
    assert_eq!(output["operations"].as_array().unwrap().len(), 13);
    assert_eq!(output["provider_requests"], 0);
    assert_eq!(output["fresh_execution_authorized"], false);
    assert_eq!(
        output["offline_admission"]["descriptor_sha256"],
        descriptor_pin
    );
    assert_eq!(
        output["offline_admission"]["replay_index_sha256"],
        replay_index_pin
    );
    assert_eq!(output["offline_admission"]["permit_sha256"], permit_pin);
    assert_eq!(output["offline_admission"]["stage_clock_sha256"], clock_pin);
    assert_eq!(fs::read_dir(&lease_root).unwrap().count(), 1);
    let lease_path = fs::read_dir(&lease_root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let document_path = snapshots.join("admission.json");
    assert_eq!(
        fs::metadata(&document_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let admission = fs::read(&document_path).unwrap();
    let mut expected = json!({
        "schema": "coverage-frozen-collection-admission/1",
        "pool_input_mode": "frozen-pool/1",
        "stage_clock_sha256": clock_pin,
        "clock_origin_sha256": clock_origin,
        "stage_uuid": field("stage_uuid"),
        "stage": field("stage"),
        "source_revision": field("source_revision"),
        "source_closure_sha256": field("source_closure_sha256"),
        "protocol_sha256": field("protocol_sha256"),
        "cohorts_sha256": field("cohorts_sha256"),
        "input_manifest_sha256": field("input_manifest_sha256"),
        "acquisition_plan_sha256": field("acquisition_plan_sha256"),
        "candidate_identity_sha256": candidate_identity,
        "candidate_endpoint_sha256": candidate_endpoint,
        "stage_manifest_sha256": MANIFEST_SHA,
        "permit_sha256": permit_pin,
        "lease_sha256": digest(&fs::read(lease_path).unwrap()),
    });
    let snapshot_document = |value: &Value| {
        let mut bytes = canonical(value);
        bytes.push(b'\n');
        bytes
    };
    assert_eq!(admission, snapshot_document(&expected));
    let index_path = snapshots.join("frozen-replay-pool-index.json");
    let index_bytes = fs::read(&index_path).unwrap();
    let mut index_document: Value = serde_json::from_slice(&index_bytes).unwrap();
    let index_pin = output["snapshot_index"]["sha256"].as_str().unwrap();
    assert_eq!(index_document["admission_sha256"], digest(&admission));
    accepted(scratch.selector_inputs(&snapshots, index_pin));
    expected["stage_uuid"] = json!("00000000-0000-0000-0000-000000000000");
    let tampered = snapshot_document(&expected);
    fs::write(document_path, &tampered).unwrap();
    denied(
        scratch.selector_inputs(&snapshots, index_pin),
        "frozen replay digest mismatch",
    );
    index_document["admission_sha256"] = json!(digest(&tampered));
    let repinned = snapshot_document(&index_document);
    fs::write(index_path, &repinned).unwrap();
    denied(
        scratch.selector_inputs(&snapshots, &digest(&repinned)),
        "frozen replay admission binding mismatch",
    );
    denied(
        run(&descriptor_pin),
        "frozen collection lease already consumed",
    );
}

#[cfg(target_os = "linux")]
#[test]
fn native_frozen_collection_cli_rejects_foreign_clock_without_claiming_lease() {
    use super::{MANIFEST, MANIFEST_SHA, PLAN, PLAN_SHA, denied};
    use sha2::{Digest, Sha256};
    use std::{
        io::{Read, Write},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        process::Command,
    };

    let scratch = Scratch::new();
    let input = scratch.0.join("input");
    let collection = scratch.0.join("collection");
    let leases = scratch.0.join("leases");
    for path in [&input, &collection, &leases] {
        fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    }

    let clock = canonical(&host_stage_clock(&"0".repeat(64)));
    let clock_pin = digest(&clock);
    let manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    let field = |name: &str| manifest[name].as_str().unwrap();
    let candidate_endpoint = "a".repeat(64);
    let candidate_identity = "b".repeat(64);
    let bindings = CollectionBindings {
        acquisition_plan_sha256: PLAN_SHA,
        candidate_endpoint_sha256: &candidate_endpoint,
        candidate_identity_sha256: &candidate_identity,
        cohorts_sha256: field("cohorts_sha256"),
        input_manifest_sha256: field("input_manifest_sha256"),
        legacy_manifest_sha256: MANIFEST_SHA,
        protocol_sha256: field("protocol_sha256"),
        source_closure_sha256: field("source_closure_sha256"),
        source_revision: field("source_revision"),
        stage_clock_sha256: &clock_pin,
        stage_kind: field("stage"),
        stage_uuid: field("stage_uuid"),
    };
    let permit = canonical(&receipt(&bindings));
    let executable = env!("CARGO_BIN_EXE_ssx-coverage-replay");
    let mut hasher = Sha256::new();
    let mut executable_file = fs::File::open(executable).unwrap();
    let mut buffer = [0; 16 * 1024];
    loop {
        let read = executable_file.read(&mut buffer).unwrap();
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let executable_pin: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut descriptor = canonical(&json!({
        "schema": "coverage-native-frozen-acquisition-admission/1",
        "stage_manifest_sha256": MANIFEST_SHA,
        "acquisition_plan_sha256": PLAN_SHA,
        "stage_clock_sha256": clock_pin,
        "permit_sha256": digest(&permit),
        "candidate_identity_sha256": candidate_identity,
        "candidate_endpoint_sha256": candidate_endpoint,
        "producer_executable_sha256": executable_pin,
    }));
    descriptor.push(b'\n');
    for (file, raw) in [
        ("acquisition-manifest.json", MANIFEST),
        ("acquisition-plan.json", PLAN),
        ("clock.json", clock.as_slice()),
        ("permit.json", permit.as_slice()),
        ("descriptor.json", descriptor.as_slice()),
    ] {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(input.join(file))
            .unwrap()
            .write_all(raw)
            .unwrap();
    }
    let result = Command::new(executable)
        .env_clear()
        .arg("collect-frozen-pools")
        .arg(&input)
        .arg(digest(&descriptor))
        .arg(&collection)
        .arg(&leases)
        .output()
        .unwrap();
    denied(result, "frozen collection clock origin mismatch");
    assert!(fs::read_dir(&leases).unwrap().next().is_none());
    assert!(fs::read_dir(&collection).unwrap().next().is_none());
}
