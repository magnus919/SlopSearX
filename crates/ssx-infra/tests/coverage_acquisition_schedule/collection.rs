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
