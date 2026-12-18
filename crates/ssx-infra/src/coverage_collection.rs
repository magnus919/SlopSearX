//! Frozen-collection permit and lease compatibility with the operator runner.
//!
//! The coordinator must obtain the expected receipt digest independently from
//! its trusted issuer. A digest computed from untrusted receipt bytes provides
//! no authorization. The collector must also validate the pinned stage clock
//! and enforce its dispatch limits before it uses the consumed lease.

#[cfg(any(target_os = "linux", test))]
#[path = "coverage_collection/frozen_clock.rs"]
mod frozen_clock;
#[cfg(target_os = "linux")]
pub(super) use frozen_clock::FrozenStageClock;

use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};

const SCOPE: &str = "frozen-pool-collection";
const MAX_RECEIPT_BYTES: usize = 16_384;

#[derive(Serialize)]
pub struct CollectionBindings<'a> {
    pub acquisition_plan_sha256: &'a str,
    pub candidate_endpoint_sha256: &'a str,
    pub candidate_identity_sha256: &'a str,
    pub cohorts_sha256: &'a str,
    pub input_manifest_sha256: &'a str,
    pub legacy_manifest_sha256: &'a str,
    pub protocol_sha256: &'a str,
    pub source_closure_sha256: &'a str,
    pub source_revision: &'a str,
    pub stage_clock_sha256: &'a str,
    pub stage_kind: &'a str,
    pub stage_uuid: &'a str,
}

impl CollectionBindings<'_> {
    fn valid(&self) -> bool {
        valid_stage_uuid(self.stage_uuid)
            && !self.stage_kind.is_empty()
            && self.source_revision.len() == 40
            && self.source_revision.bytes().all(lower_hex)
            && [
                self.acquisition_plan_sha256,
                self.candidate_endpoint_sha256,
                self.candidate_identity_sha256,
                self.cohorts_sha256,
                self.input_manifest_sha256,
                self.legacy_manifest_sha256,
                self.protocol_sha256,
                self.source_closure_sha256,
                self.stage_clock_sha256,
            ]
            .iter()
            .all(|digest| valid_digest(digest))
    }
}

fn valid_stage_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                lower_hex(byte)
            }
        })
}

fn lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn valid_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(lower_hex)
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A permit matched against a separately pinned, exact operator receipt.
#[derive(Debug)]
pub struct VerifiedCollectionPermit<'a> {
    stage_uuid: &'a str,
    receipt_sha256: &'a str,
}

impl<'a> VerifiedCollectionPermit<'a> {
    /// Compare the raw receipt to the canonical closed document. This also
    /// rejects duplicate keys, hidden fields, and alternate JSON encodings.
    pub fn verify(
        bindings: &CollectionBindings<'a>,
        receipt: &[u8],
        expected_receipt_sha256: &'a str,
    ) -> Result<Self, &'static str> {
        if !bindings.valid()
            || receipt.is_empty()
            || receipt.len() > MAX_RECEIPT_BYTES
            || !valid_digest(expected_receipt_sha256)
            || digest(receipt) != expected_receipt_sha256
        {
            return Err("frozen collection receipt pin or bindings invalid");
        }
        let mut bindings_doc = serde_json::to_value(bindings)
            .map_err(|_| "cannot encode frozen collection bindings")?;
        bindings_doc["pool_input_mode"] = json!("frozen-pool/1");
        let document = json!({
            "bindings": bindings_doc,
            "decision": "allow",
            "schema": "coverage-operator-authority-receipt/1",
            "scope": SCOPE,
        });
        let canonical = ssx_json::canonical::canonical_json_text(
            &document.to_string(),
            ssx_json::canonical::JsonProfile::Utf8Compact,
        )
        .map_err(|_| "cannot encode frozen collection receipt")?;
        if canonical != receipt {
            return Err("frozen collection receipt does not bind this stage");
        }
        Ok(Self {
            stage_uuid: bindings.stage_uuid,
            receipt_sha256: expected_receipt_sha256,
        })
    }

    /// Reserve the same stage/scope slot as the Python runner. The lease root
    /// must be the persistent operator-owned root shared by both collectors.
    /// An interrupted claim remains spent and therefore fails closed on retry.
    #[cfg(unix)]
    pub fn consume(self, lease_root: &std::path::Path) -> Result<String, &'static str> {
        consume_stage_lease(lease_root, SCOPE, self.stage_uuid, self.receipt_sha256)
    }
}

/// Consume the legacy source-capture slot after the operator permit has been
/// verified. This is separate from the frozen-pool lease for the same stage.
#[cfg(any(target_os = "linux", all(unix, test)))]
pub(super) fn consume_source_capture_lease(
    lease_root: &std::path::Path,
    stage_uuid: &str,
    verified_permit_sha256: &str,
) -> Result<String, &'static str> {
    if !valid_stage_uuid(stage_uuid) || !valid_digest(verified_permit_sha256) {
        return Err("source capture lease bindings invalid");
    }
    consume_stage_lease(
        lease_root,
        "source-capture",
        stage_uuid,
        verified_permit_sha256,
    )
}

// Match the legacy runner's durable stage slot using a fixed scope and
// already verified claims.
#[cfg(unix)]
fn consume_stage_lease(
    lease_root: &std::path::Path,
    scope: &str,
    stage_uuid: &str,
    receipt_sha256: &str,
) -> Result<String, &'static str> {
    consume_stage_lease_recording_open(
        lease_root,
        scope,
        stage_uuid,
        receipt_sha256,
        |_| Ok(()),
        || {},
    )
}

#[cfg(unix)]
pub(super) fn consume_stage_lease_recording_open(
    lease_root: &std::path::Path,
    scope: &str,
    stage_uuid: &str,
    receipt_sha256: &str,
    before_open: impl FnOnce(&str) -> Result<(), &'static str>,
    on_opened: impl FnOnce(),
) -> Result<String, &'static str> {
    use nix::{
        errno::Errno,
        fcntl::{OFlag, open, openat},
        sys::stat::{Mode, fstat},
        unistd::geteuid,
    };
    use std::{fs::File, io::Write};

    if !valid_stage_uuid(stage_uuid) || !valid_digest(receipt_sha256) {
        return Err("stage lease bindings invalid");
    }
    let root = open(
        lease_root,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| "frozen collection lease root unavailable")?;
    let metadata = fstat(&root).map_err(|_| "frozen collection lease root unavailable")?;
    if metadata.st_mode & 0o7777 != 0o700 || metadata.st_uid != geteuid().as_raw() {
        return Err("frozen collection lease root must be private and operator-owned");
    }

    // A reissued permit for the same collection cannot create another slot.
    let identity = json!([scope, stage_uuid, null]);
    let name = format!("{}.lease.json", digest(identity.to_string().as_bytes()));
    let lease = json!({
        "operation_id": null,
        "permit_sha256": receipt_sha256,
        "request_sha256": null,
        "schema": "coverage-local-one-shot-lease/1",
        "scope": scope,
        "stage_uuid": stage_uuid,
        "status": "consumed",
    });
    let bytes = ssx_json::canonical::canonical_json_text(
        &lease.to_string(),
        ssx_json::canonical::JsonProfile::Utf8Compact,
    )
    .map_err(|_| "cannot encode frozen collection lease receipt")?;
    let pin = digest(&bytes);
    before_open(&pin)?;
    let mut file = File::from(
        openat(
            &root,
            name.as_str(),
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::S_IRUSR | Mode::S_IWUSR,
        )
        .map_err(|error| match error {
            Errno::EEXIST => "frozen collection lease already consumed",
            _ => "cannot create frozen collection lease",
        })?,
    );
    on_opened();
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| File::from(root).sync_all())
        .map_err(|_| "cannot persist frozen collection lease")?;
    Ok(pin)
}

/// The same-host collection window and consumed lease for the registered stage.
#[cfg(target_os = "linux")]
pub struct CollectionAdmission {
    clock: FrozenStageClock,
    pub lease_sha256: String,
}

#[cfg(target_os = "linux")]
impl CollectionAdmission {
    /// Validate the bound clock and operator permit before the irreversible lease
    /// claim. If the window closes during persistence, the slot stays spent.
    pub fn claim(
        bindings: &CollectionBindings<'_>,
        clock_bytes: &[u8],
        receipt: &[u8],
        receipt_sha256: &str,
        lease_root: &std::path::Path,
    ) -> Result<Self, &'static str> {
        let permit = VerifiedCollectionPermit::verify(bindings, receipt, receipt_sha256)?;
        let clock = FrozenStageClock::from_pinned_bytes(clock_bytes, bindings.stage_clock_sha256)?;
        clock.dispatch_remaining()?;
        let lease_sha256 = permit.consume(lease_root)?;
        clock.dispatch_remaining()?;
        Ok(Self {
            clock,
            lease_sha256,
        })
    }

    pub fn dispatch_remaining(&self) -> Result<std::time::Duration, &'static str> {
        self.clock.dispatch_remaining()
    }

    pub fn finalization_remaining(&self) -> Result<std::time::Duration, &'static str> {
        self.clock.finalization_remaining()
    }
}

#[cfg(all(unix, test))]
mod source_capture_tests {
    use super::*;
    use std::{fs, os::unix::fs::DirBuilderExt, path::PathBuf};

    struct LeaseDirectory(PathBuf);

    impl Drop for LeaseDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn source_capture_lease_has_a_distinct_legacy_slot_and_cannot_be_reissued() {
        let path =
            std::env::temp_dir().join(format!("ssx-source-capture-lease-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let root = LeaseDirectory(path);
        let stage_uuid = "12345678-1234-1234-1234-123456789abc";
        let permit = "1".repeat(64);
        let slot = format!(
            "{}.lease.json",
            digest(format!(r#"["source-capture","{stage_uuid}",null]"#).as_bytes())
        );
        assert!(consume_source_capture_lease(&root.0, stage_uuid, "bad-pin").is_err());
        assert!(!root.0.join(&slot).exists());
        let receipt = consume_source_capture_lease(&root.0, stage_uuid, &permit).unwrap();
        let bytes = fs::read(root.0.join(&slot)).unwrap();
        assert_eq!(digest(&bytes), receipt);
        let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            document,
            json!({
                "operation_id": null,
                "permit_sha256": permit,
                "request_sha256": null,
                "schema": "coverage-local-one-shot-lease/1",
                "scope": "source-capture",
                "stage_uuid": stage_uuid,
                "status": "consumed",
            }),
        );
        assert!(consume_source_capture_lease(&root.0, stage_uuid, &"2".repeat(64)).is_err());
        assert_eq!(fs::read(root.0.join(slot)).unwrap(), bytes);
        assert!(consume_stage_lease(&root.0, SCOPE, stage_uuid, &permit).is_ok());
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 2);
    }
}
