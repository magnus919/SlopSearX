//! Internal, typed no-call admission handoff for the guarded coverage study binary.
//!
//! This API does not execute providers. Its stage facts are untrusted input
//! produced by the read-only native operator inspection command. A caller must
//! inject a source-qualified admission verifier that independently binds every
//! fact to its trusted receipt.
//! The verifier is a trust boundary: a digest or a caller-supplied status alone
//! is never accepted as admission.

use super::guarded_driver::{MAX_ACQUISITION_CALLS, MAX_CAPTURE_CALLS};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(test)]
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::path::Path;

#[cfg(test)]
const LEASE_SCHEMA: &str = "coverage-no-call-selector-lease/1";
#[cfg(test)]
const TERMINAL_SCHEMA: &str = "coverage-no-call-terminal-inventory/1";
#[cfg(test)]
const DISPATCH_GAP: &str = "qualified-end-to-end-study-orchestration-unavailable";
#[cfg(test)]
const MAX_RECEIPT_BYTES: usize = 16_384;
const PIN_NAMES: &[&str] = &[
    "protocol",
    "qualified_source_closure",
    "coverage_source",
    "production_rerank_source",
    "dependency_lock",
    "task_input_manifest",
    "source_capture_manifest",
    "reference_manifest",
    "answer_assessment_plan",
    "acquisition_plan",
    "capture_plan",
];
const BASE_CHECKOUT_SOURCE_NAMES: &[&str] = &[
    "coverage_source",
    "production_rerank_source",
    "dependency_lock",
];
const FROZEN_CHECKOUT_SOURCE_NAMES: &[&str] = &[
    "coverage_study_core",
    "coverage_gate_calculation",
    "coverage_stage_orchestration",
    "coverage_stage_finalization",
    "coverage_operator_runner",
    "coverage_operator_handoff",
    "coverage_atomic_io",
    "coverage_stage_runtime",
    "coverage_local_authority",
    "coverage_frozen_pool_inputs",
    "coverage_frozen_pool_collect",
    "coverage_resource_evidence",
    "coverage_pipeline_inputs",
    "coverage_selector_input_map",
    "coverage_band_companion",
    "coverage_late_registration",
];
#[cfg(test)]
const UNMET_REQUIREMENTS: &[&str] = &[
    "source-reference-closure-verifier",
    "source-qualified-live-acquisition-and-capture-admissions",
    "frozen-first40-and-41to80-scope-decisions",
    "registered-candidate-native-prejev-fallback-binding",
    "qualified-answer-and-scientific-assessment-dispatcher",
];

/// Untrusted stage facts emitted by native operator inspection.
///
/// These facts are derived from registered config, artifacts, checkout, and
/// plans, but they do not attest that full Python preflight passed or that a
/// receipt issuer is authentic. The external admission verifier must check the
/// complete facts object and its source bindings before this API writes files.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(super) struct UntrustedStageFacts {
    schema: String,
    inspection_scope: String,
    config_sha256: String,
    checkout_source_sha256: BTreeMap<String, String>,
    development_receipt_binding_status: String,
    development_receipt_sha256: Option<String>,
    development_stage_uuid: Option<String>,
    development_result_sha256: Option<String>,
    stage_uuid: String,
    stage_kind: String,
    source_revision: String,
    registration_sha256: String,
    pins: BTreeMap<String, String>,
    navigation_skip_reasons: Vec<Option<String>>,
    operation_ids: Vec<String>,
    acquisition_calls: u64,
    scraper_calls: u64,
    health_calls: u64,
    selector_input_map_required: bool,
    selector_input_map_schema: Option<String>,
}

/// Input envelope for source-derived but explicitly untrusted operator facts.
///
/// This constructor checks shape and bounds only. It does not read source
/// files or establish trust. Production code should obtain these values from
/// `guarded-driver inspect`; tests may build controlled summaries.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UntrustedStageFactsInput {
    pub(super) schema: String,
    pub(super) inspection_scope: String,
    pub(super) config_sha256: String,
    pub(super) checkout_source_sha256: BTreeMap<String, String>,
    pub(super) development_receipt_binding_status: String,
    pub(super) development_receipt_sha256: Option<String>,
    pub(super) development_stage_uuid: Option<String>,
    pub(super) development_result_sha256: Option<String>,
    pub(super) stage_uuid: String,
    pub(super) stage_kind: String,
    pub(super) source_revision: String,
    pub(super) registration_sha256: String,
    pub(super) pins: BTreeMap<String, String>,
    pub(super) navigation_skip_reasons: Vec<Option<String>>,
    pub(super) operation_ids: Vec<String>,
    pub(super) acquisition_calls: u64,
    pub(super) scraper_calls: u64,
    pub(super) health_calls: u64,
    pub(super) selector_input_map_required: bool,
    pub(super) selector_input_map_schema: Option<String>,
}

impl UntrustedStageFacts {
    pub(super) fn from_untrusted_inspection(
        input: UntrustedStageFactsInput,
    ) -> Result<Self, String> {
        let expected_operation_ids = super::selector_stage::expected_registered_operation_ids(
            8,
            &input.navigation_skip_reasons,
        )
        .map_err(|_| "untrusted-inspection-stage-facts-invalid".to_string())?;
        let receipt_binding_valid = match input.stage_kind.as_str() {
            "development" => {
                input.development_receipt_binding_status == "not-required"
                    && input.development_receipt_sha256.is_none()
                    && input.development_stage_uuid.is_none()
                    && input.development_result_sha256.is_none()
            }
            "confirmation" => {
                input.development_receipt_binding_status
                    == "digest-schema-and-config-bindings-match-not-issuer-authenticated"
                    && input
                        .development_receipt_sha256
                        .as_deref()
                        .is_some_and(valid_digest)
                    && input
                        .development_stage_uuid
                        .as_deref()
                        .is_some_and(valid_uuid)
                    && input.development_stage_uuid.as_deref() != Some(input.stage_uuid.as_str())
                    && input
                        .development_result_sha256
                        .as_deref()
                        .is_some_and(valid_digest)
            }
            _ => false,
        };
        let source_names = input
            .checkout_source_sha256
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let base_source_names = BASE_CHECKOUT_SOURCE_NAMES
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        let full_source_names = BASE_CHECKOUT_SOURCE_NAMES
            .iter()
            .chain(FROZEN_CHECKOUT_SOURCE_NAMES)
            .copied()
            .collect::<BTreeSet<_>>();
        if input.schema != "coverage-guarded-driver-untrusted-stage-facts/1"
            || input.inspection_scope
                != "registered-config-checkout-stage-plans-and-receipt-binding-only"
            || !valid_digest(&input.config_sha256)
            || (source_names != base_source_names && source_names != full_source_names)
            || input
                .checkout_source_sha256
                .values()
                .any(|pin| !valid_digest(pin))
            || !receipt_binding_valid
            || !valid_uuid(&input.stage_uuid)
            || !matches!(input.stage_kind.as_str(), "development" | "confirmation")
            || !valid_revision(&input.source_revision)
            || !valid_digest(&input.registration_sha256)
            || input.pins.len() != PIN_NAMES.len()
            || input
                .pins
                .keys()
                .any(|name| !PIN_NAMES.contains(&name.as_str()))
            || input.pins.values().any(|pin| !valid_digest(pin))
            || input.operation_ids.iter().any(|id| !valid_operation_id(id))
            || input.operation_ids.iter().collect::<BTreeSet<_>>().len()
                != input.operation_ids.len()
            || input.navigation_skip_reasons.len() != 5
            || input.operation_ids != expected_operation_ids
            || input.acquisition_calls > MAX_ACQUISITION_CALLS
            || input.scraper_calls > MAX_CAPTURE_CALLS
            || input.health_calls != 1
            || input.selector_input_map_required != input.selector_input_map_schema.is_some()
            || input
                .selector_input_map_schema
                .as_deref()
                .is_some_and(|schema| {
                    !matches!(
                        schema,
                        "coverage-selector-input-map/2-draft"
                            | "coverage-selector-input-map/2-registered"
                    )
                })
        {
            return Err("untrusted-inspection-stage-facts-invalid".into());
        }
        Ok(Self {
            schema: input.schema,
            inspection_scope: input.inspection_scope,
            config_sha256: input.config_sha256,
            checkout_source_sha256: input.checkout_source_sha256,
            development_receipt_binding_status: input.development_receipt_binding_status,
            development_receipt_sha256: input.development_receipt_sha256,
            development_stage_uuid: input.development_stage_uuid,
            development_result_sha256: input.development_result_sha256,
            stage_uuid: input.stage_uuid,
            stage_kind: input.stage_kind,
            source_revision: input.source_revision,
            registration_sha256: input.registration_sha256,
            pins: input.pins,
            navigation_skip_reasons: input.navigation_skip_reasons,
            operation_ids: input.operation_ids,
            acquisition_calls: input.acquisition_calls,
            scraper_calls: input.scraper_calls,
            health_calls: input.health_calls,
            selector_input_map_required: input.selector_input_map_required,
            selector_input_map_schema: input.selector_input_map_schema,
        })
    }

    #[cfg(test)]
    pub fn canonical_json_bytes(&self) -> Result<Vec<u8>, String> {
        let value = serde_json::to_value(self).map_err(|_| "untrusted-stage-facts-invalid")?;
        canonical_json(&value)
    }

    #[cfg(test)]
    pub fn canonical_sha256(&self) -> Result<String, String> {
        Ok(digest(&self.canonical_json_bytes()?))
    }
}

/// The verified result returned by a source-qualified external O08 verifier.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg(test)]
pub(super) struct VerifiedAdmission {
    status: String,
    scope: String,
    stage_uuid: String,
    registration_sha256: String,
    receipt_sha256: String,
    facts_sha256: String,
    pins: BTreeMap<String, String>,
}

/// External authority verification dependency. Implementations must validate
/// the issuer and source binding; callers cannot substitute a boolean or hash.
#[cfg(test)]
pub(super) trait AdmissionVerifier {
    fn verify(
        &self,
        facts: &UntrustedStageFacts,
        receipt_bytes: &[u8],
        expected_receipt_sha256: &str,
        scope: &str,
    ) -> Result<VerifiedAdmission, String>;
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg(test)]
pub(super) struct NoCallResult {
    status: String,
    stage_uuid: String,
    admission_scope: String,
    lease_sha256: String,
    terminal_inventory_sha256: String,
    operation_count: usize,
    unmet_requirements: Vec<String>,
    provider_dispatch: bool,
    execution_authorized: bool,
}

/// Verify an externally supplied admission, then consume a durable dry lease.
///
/// No provider request is dispatched. The lease and terminal inventory are
/// written in legacy order and with create-new semantics; a failed second
/// write leaves the first lease in place, making retries fail closed.
#[cfg(test)]
pub(super) fn prepare_no_call_selector_stage(
    facts: &UntrustedStageFacts,
    admission_receipt_bytes: &[u8],
    expected_admission_receipt_sha256: &str,
    admission_verifier: &dyn AdmissionVerifier,
    private_state_directory: &Path,
) -> Result<NoCallResult, String> {
    if admission_receipt_bytes.is_empty() {
        return Err("admission-receipt-required".into());
    }
    if admission_receipt_bytes.len() > MAX_RECEIPT_BYTES {
        return Err("admission-receipt-too-large".into());
    }
    if !valid_digest(expected_admission_receipt_sha256) {
        return Err("admission-receipt-pin-invalid".into());
    }
    if digest(admission_receipt_bytes) != expected_admission_receipt_sha256 {
        return Err("admission-receipt-digest-mismatch".into());
    }
    let facts_sha256 = facts.canonical_sha256()?;
    let admission = admission_verifier.verify(
        facts,
        admission_receipt_bytes,
        expected_admission_receipt_sha256,
        "selector",
    )?;
    if admission.status != "verified-admitted"
        || admission.scope != "selector"
        || admission.stage_uuid != facts.stage_uuid
        || admission.registration_sha256 != facts.registration_sha256
        || admission.receipt_sha256 != expected_admission_receipt_sha256
        || admission.facts_sha256 != facts_sha256
        || admission.pins != facts.pins
    {
        return Err("source-bound-admission-mismatch".into());
    }

    let root = open_private_root(private_state_directory)?;
    let lease = json!({
        "schema": LEASE_SCHEMA,
        "status": "dry-run-consumed-not-executed",
        "stage_uuid": facts.stage_uuid,
        "scope": admission.scope,
        "registration_sha256": facts.registration_sha256,
        "admission_receipt_sha256": admission.receipt_sha256,
        "source_revision": facts.source_revision,
        "pins": facts.pins,
        "operation_ids": facts.operation_ids,
        "dispatch_implemented": false,
        "unmet_requirements": UNMET_REQUIREMENTS,
    });
    let lease_bytes = canonical_json(&lease)?;
    let lease_name = format!("{}.selector.lease.json", facts.stage_uuid);
    write_exclusive(&root, &lease_name, &lease_bytes)?;

    let operations = facts
        .operation_ids
        .iter()
        .enumerate()
        .map(|(index, operation_id)| {
            json!({
                "operation_id": operation_id,
                "status": if index == 0 {
                    "preflight-integrity-stop"
                } else {
                    "not-invoked-after-terminal-stop"
                },
            })
        })
        .collect::<Vec<_>>();
    let terminal = json!({
        "schema": TERMINAL_SCHEMA,
        "status": "no-call-skeleton-terminal",
        "terminal_reason": DISPATCH_GAP,
        "unmet_requirements": UNMET_REQUIREMENTS,
        "stage_uuid": facts.stage_uuid,
        "scope": admission.scope,
        "lease_sha256": digest(&lease_bytes),
        "operation_count": operations.len(),
        "provider_dispatch": false,
        "usage_state": "not-observed",
        "input_tokens": null,
        "output_tokens": null,
        "operations": operations,
    });
    let terminal_bytes = canonical_json(&terminal)?;
    let terminal_name = format!("{}.selector.terminal.json", facts.stage_uuid);
    write_exclusive(&root, &terminal_name, &terminal_bytes)?;

    Ok(NoCallResult {
        status: "no-call-skeleton-terminal".into(),
        stage_uuid: facts.stage_uuid.clone(),
        admission_scope: admission.scope,
        lease_sha256: digest(&lease_bytes),
        terminal_inventory_sha256: digest(&terminal_bytes),
        operation_count: facts.operation_ids.len(),
        unmet_requirements: UNMET_REQUIREMENTS
            .iter()
            .map(|value| (*value).into())
            .collect(),
        provider_dispatch: false,
        execution_authorized: false,
    })
}

/// Legacy guarded-driver status, scoped to this no-call interface.
pub(super) fn status_report() -> Value {
    json!({
        "status_scope": "coverage-guarded-driver-only",
        "status": "skeleton-no-call",
        "provider_dispatch": false,
        "credential_access": false,
        "admission_verifier": "injected-interface-only",
        "qualified_external_admission_verifier": "not-integrated-o08-dependency-required",
        "source_reference_closure": "not-implemented",
        "live_acquisition_transport": "implemented-not-qualified",
        "source_capture_transport": "implemented-not-qualified",
        "selector_transport": "implemented-not-qualified",
        "paired_consumer_inputs": "implemented-not-qualified",
        "first40_and_41to80_scope_decisions": "not-frozen",
        "candidate_native_prejev_fallback_binding": "implemented-not-registered",
        "configured_v1_control_order": "separate-and-not-executed",
        "answer_assessor_orchestration": "not-integrated",
    })
}

#[cfg(test)]
fn canonical_json(value: &Value) -> Result<Vec<u8>, String> {
    ssx_json::canonical::canonical_json_text(
        &value.to_string(),
        ssx_json::canonical::JsonProfile::Utf8Compact,
    )
    .map_err(|_| "driver-record-json-invalid".into())
}

#[cfg(test)]
fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(lower_hex)
}

fn valid_revision(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(lower_hex)
}

fn valid_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                lower_hex(byte)
            }
        })
}

fn valid_operation_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        && value.as_bytes()[0].is_ascii_alphanumeric()
}

fn lower_hex(value: u8) -> bool {
    value.is_ascii_digit() || (b'a'..=b'f').contains(&value)
}

#[cfg(all(test, unix))]
fn open_private_root(path: &Path) -> Result<std::os::fd::OwnedFd, String> {
    use nix::{
        fcntl::{OFlag, open},
        sys::stat::{Mode, SFlag, fstat},
        unistd::geteuid,
    };
    use std::os::unix::fs::MetadataExt;

    let before =
        std::fs::symlink_metadata(path).map_err(|_| "private-state-directory-unavailable")?;
    if !before.is_dir() || before.file_type().is_symlink() || before.mode() & 0o7777 != 0o700 {
        return Err("private-state-directory-mode".into());
    }
    let fd = open(
        path,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| "private-state-directory-open-failed")?;
    let opened = fstat(&fd).map_err(|_| "private-state-directory-open-failed")?;
    if opened.st_mode & 0o7777 != 0o700
        || opened.st_uid != geteuid().as_raw()
        || opened.st_dev as u64 != before.dev()
        || opened.st_ino as u64 != before.ino()
        || SFlag::from_bits_truncate(opened.st_mode) & SFlag::S_IFMT != SFlag::S_IFDIR
    {
        return Err("private-state-directory-owner-or-identity".into());
    }
    Ok(fd)
}

#[cfg(all(test, not(unix)))]
fn open_private_root(_: &Path) -> Result<(), String> {
    Err("private-state-directory-validation-unavailable".into())
}

#[cfg(all(test, unix))]
fn write_exclusive(root: &impl std::os::fd::AsFd, name: &str, bytes: &[u8]) -> Result<(), String> {
    use nix::{
        errno::Errno,
        fcntl::{OFlag, openat},
        sys::stat::Mode,
        unistd::fsync,
    };
    use std::{fs::File, io::Write};

    let fd = openat(
        root,
        name,
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::S_IRUSR | Mode::S_IWUSR,
    )
    .map_err(|error| match error {
        Errno::EEXIST => "one-shot-stage-artifact-already-exists".to_string(),
        _ => "one-shot-stage-artifact-create-failed".to_string(),
    })?;
    let mut file = File::from(fd);
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| "one-shot-stage-artifact-persist-failed")?;
    fsync(root).map_err(|_| "private-state-directory-fsync-failed".into())
}

#[cfg(all(test, not(unix)))]
fn write_exclusive(_: &(), _: &str, _: &[u8]) -> Result<(), String> {
    Err("private-state-directory-validation-unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static ROOT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct TestRoot(std::path::PathBuf);

    impl TestRoot {
        fn new() -> Self {
            let base = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute())
                .expect("SLOPSEARX_TEST_TEMP_ROOT must be an absolute task-owned directory");
            Self::under(&base).expect("test temp root must be an existing real directory")
        }

        fn under(base: &Path) -> Result<Self, &'static str> {
            let metadata =
                std::fs::symlink_metadata(base).map_err(|_| "test temp root must already exist")?;
            if !base.is_absolute() || !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err("test temp root must be an existing real directory");
            }
            let id = ROOT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("ssx-no-call-{}-{id}", std::process::id()));
            std::fs::create_dir(&path).map_err(|_| "create unique test directory")?;
            set_mode(&path, 0o700);
            Ok(Self(path))
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn set_mode(path: &Path, mode: u32) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = (path, mode);
    }

    #[cfg(unix)]
    #[test]
    fn test_root_rejects_symlink_base_without_creating_child() {
        let root = TestRoot::new();
        let link = root.0.join("test-root-link");
        std::os::unix::fs::symlink(&root.0, &link).unwrap();
        let child_count = std::fs::read_dir(&root.0).unwrap().count();

        assert!(TestRoot::under(&link).is_err());
        assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), child_count);

        std::fs::remove_file(link).unwrap();
    }

    fn prepared() -> UntrustedStageFacts {
        UntrustedStageFacts::from_untrusted_inspection(UntrustedStageFactsInput {
            schema: "coverage-guarded-driver-untrusted-stage-facts/1".into(),
            inspection_scope: "registered-config-checkout-stage-plans-and-receipt-binding-only"
                .into(),
            config_sha256: "c".repeat(64),
            checkout_source_sha256: [
                ("coverage_source".into(), "1".repeat(64)),
                ("production_rerank_source".into(), "2".repeat(64)),
                ("dependency_lock".into(), "3".repeat(64)),
            ]
            .into_iter()
            .collect(),
            development_receipt_binding_status: "not-required".into(),
            development_receipt_sha256: None,
            development_stage_uuid: None,
            development_result_sha256: None,
            stage_uuid: "123e4567-e89b-12d3-a456-426614174000".into(),
            stage_kind: "development".into(),
            source_revision: "a".repeat(40),
            registration_sha256: "b".repeat(64),
            pins: PIN_NAMES
                .iter()
                .enumerate()
                .map(|(index, name)| ((*name).into(), format!("{:x}", index + 1).repeat(64)))
                .collect(),
            navigation_skip_reasons: vec![None, None, None, None, None],
            operation_ids: crate::selector_stage::expected_registered_operation_ids(
                8,
                &[None, None, None, None, None],
            )
            .unwrap(),
            acquisition_calls: 13,
            scraper_calls: 26,
            health_calls: 1,
            selector_input_map_required: false,
            selector_input_map_schema: None,
        })
        .unwrap()
    }

    struct TestAdmission {
        calls: std::sync::atomic::AtomicUsize,
        mismatch: bool,
        mismatch_facts: bool,
    }

    impl AdmissionVerifier for TestAdmission {
        fn verify(
            &self,
            prepared: &UntrustedStageFacts,
            _: &[u8],
            expected_receipt_sha256: &str,
            scope: &str,
        ) -> Result<VerifiedAdmission, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(VerifiedAdmission {
                status: "verified-admitted".into(),
                scope: scope.into(),
                stage_uuid: if self.mismatch {
                    "00000000-0000-0000-0000-000000000001".into()
                } else {
                    prepared.stage_uuid.clone()
                },
                registration_sha256: prepared.registration_sha256.clone(),
                receipt_sha256: expected_receipt_sha256.into(),
                facts_sha256: if self.mismatch_facts {
                    "0".repeat(64)
                } else {
                    prepared.canonical_sha256().unwrap()
                },
                pins: prepared.pins.clone(),
            })
        }
    }

    fn call(
        root: &Path,
        verifier: &dyn AdmissionVerifier,
        receipt: &[u8],
        pin: &str,
    ) -> Result<NoCallResult, String> {
        prepare_no_call_selector_stage(&prepared(), receipt, pin, verifier, root)
    }

    fn call_facts(
        facts: &UntrustedStageFacts,
        root: &Path,
        verifier: &dyn AdmissionVerifier,
        receipt: &[u8],
        pin: &str,
    ) -> Result<NoCallResult, String> {
        prepare_no_call_selector_stage(facts, receipt, pin, verifier, root)
    }

    #[cfg(unix)]
    #[test]
    fn serialized_untrusted_facts_bind_to_no_call_verifier_before_writes() {
        // The CLI writes this same Serialize type with serde_json::to_writer;
        // its registered-output field shape is covered by the CLI integration test.
        let emitted = serde_json::to_vec(&prepared()).unwrap();
        let input: UntrustedStageFactsInput = serde_json::from_slice(&emitted).unwrap();
        let facts = UntrustedStageFacts::from_untrusted_inspection(input).unwrap();
        let receipt = b"test-only injected verifier fixture";
        let pin = digest(receipt);

        let accepted_root = TestRoot::new();
        let accepted = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: false,
            mismatch_facts: false,
        };
        let result = call_facts(&facts, &accepted_root.0, &accepted, receipt, &pin).unwrap();
        assert_eq!(result.status, "no-call-skeleton-terminal");
        assert!(!result.provider_dispatch);
        assert!(!result.execution_authorized);
        assert_eq!(accepted.calls.load(Ordering::SeqCst), 1);

        let refused_root = TestRoot::new();
        let mismatched = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: false,
            mismatch_facts: true,
        };
        assert_eq!(
            call_facts(&facts, &refused_root.0, &mismatched, receipt, &pin).unwrap_err(),
            "source-bound-admission-mismatch"
        );
        assert_eq!(mismatched.calls.load(Ordering::SeqCst), 1);
        assert!(std::fs::read_dir(&refused_root.0).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn no_call_stage_writes_private_ordered_dry_lease_and_terminal() {
        let root = TestRoot::new();
        let receipt = b"test-only injected verifier fixture";
        let pin = digest(receipt);
        let verifier = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: false,
            mismatch_facts: false,
        };
        let result = call(&root.0, &verifier, receipt, &pin).unwrap();
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
        assert_eq!(result.status, "no-call-skeleton-terminal");
        assert!(!result.provider_dispatch);
        assert!(!result.execution_authorized);
        assert_eq!(result.operation_count, 39);
        // Independently generated with Python json.dumps(sort_keys=True,
        // separators=(",", ":"), ensure_ascii=False) against the legacy
        // artifact contract. These pins do not use the Rust serializer.
        assert_eq!(
            result.lease_sha256,
            "4317679345002f3cd6fdc0052f204fe7b78ab8b639c4df2e23b15db3ec589131"
        );
        assert_eq!(
            result.terminal_inventory_sha256,
            "91d86588a8db4ef7584e52da4dabbac44ee12452e39ffa253342532df950077c"
        );

        let lease_path = root
            .0
            .join(format!("{}.selector.lease.json", result.stage_uuid));
        let terminal_path = root
            .0
            .join(format!("{}.selector.terminal.json", result.stage_uuid));
        let lease_raw = std::fs::read(&lease_path).unwrap();
        let terminal_raw = std::fs::read(&terminal_path).unwrap();
        assert_eq!(digest(&lease_raw), result.lease_sha256);
        assert_eq!(digest(&terminal_raw), result.terminal_inventory_sha256);
        let lease: Value = serde_json::from_slice(&lease_raw).unwrap();
        let terminal: Value = serde_json::from_slice(&terminal_raw).unwrap();
        assert_eq!(lease["status"], "dry-run-consumed-not-executed");
        assert_eq!(lease["operation_ids"], json!(prepared().operation_ids));
        assert_eq!(terminal["status"], "no-call-skeleton-terminal");
        assert_eq!(terminal["provider_dispatch"], false);
        assert_eq!(terminal["usage_state"], "not-observed");
        assert_eq!(terminal["input_tokens"], Value::Null);
        assert_eq!(terminal["output_tokens"], Value::Null);
        assert_eq!(
            terminal["operations"][0]["status"],
            "preflight-integrity-stop"
        );
        assert_eq!(
            terminal["operations"][0]["operation_id"],
            "neutral-w0-first40"
        );
        assert_eq!(
            terminal["operations"][38]["operation_id"],
            "navigation-05-w0"
        );
        assert!(
            terminal["operations"].as_array().unwrap()[1..]
                .iter()
                .all(|row| row["status"] == "not-invoked-after-terminal-stop")
        );
        assert_mode(&root.0, 0o700);
        assert_mode(&lease_path, 0o600);
        assert_mode(&terminal_path, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn no_call_stage_fails_closed_before_writes_on_stage_or_facts_binding_mismatch() {
        let root = TestRoot::new();
        let receipt = b"test-only injected verifier fixture";
        let pin = digest(receipt);
        let verifier = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: true,
            mismatch_facts: false,
        };
        assert_eq!(
            call(&root.0, &verifier, receipt, &pin).unwrap_err(),
            "source-bound-admission-mismatch"
        );
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
        assert!(std::fs::read_dir(&root.0).unwrap().next().is_none());

        let verifier = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: false,
            mismatch_facts: true,
        };
        assert_eq!(
            call(&root.0, &verifier, receipt, &pin).unwrap_err(),
            "source-bound-admission-mismatch"
        );
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
        assert!(std::fs::read_dir(&root.0).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn no_call_stage_checks_receipt_digest_before_verifier() {
        let root = TestRoot::new();
        let receipt = b"test-only injected verifier fixture";
        let verifier = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: false,
            mismatch_facts: false,
        };
        assert_eq!(
            call(&root.0, &verifier, receipt, &"0".repeat(64)).unwrap_err(),
            "admission-receipt-digest-mismatch"
        );
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 0);
        assert!(std::fs::read_dir(&root.0).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn no_call_stage_one_shot_lease_blocks_replacement() {
        let root = TestRoot::new();
        let receipt = b"test-only injected verifier fixture";
        let pin = digest(receipt);
        let verifier = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: false,
            mismatch_facts: false,
        };
        let first = call(&root.0, &verifier, receipt, &pin).unwrap();
        let lease_path = root
            .0
            .join(format!("{}.selector.lease.json", first.stage_uuid));
        let before = std::fs::read(&lease_path).unwrap();
        assert_eq!(
            call(&root.0, &verifier, receipt, &pin).unwrap_err(),
            "one-shot-stage-artifact-already-exists"
        );
        assert_eq!(std::fs::read(lease_path).unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn terminal_create_failure_preserves_the_exclusive_lease() {
        let root = TestRoot::new();
        let facts = prepared();
        let terminal_path = root
            .0
            .join(format!("{}.selector.terminal.json", facts.stage_uuid));
        let sentinel = b"preexisting terminal must not be replaced";
        std::fs::write(&terminal_path, sentinel).unwrap();
        set_mode(&terminal_path, 0o600);
        let receipt = b"test-only injected verifier fixture";
        let verifier = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: false,
            mismatch_facts: false,
        };
        assert_eq!(
            prepare_no_call_selector_stage(&facts, receipt, &digest(receipt), &verifier, &root.0,)
                .unwrap_err(),
            "one-shot-stage-artifact-already-exists"
        );
        let lease_path = root
            .0
            .join(format!("{}.selector.lease.json", facts.stage_uuid));
        assert!(lease_path.is_file());
        assert_eq!(std::fs::read(&terminal_path).unwrap(), sentinel);
        assert_mode(&lease_path, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn no_call_stage_rejects_unsafe_private_root_after_verification_without_writes() {
        let root = TestRoot::new();
        let target = root.0.join("target");
        std::fs::create_dir(&target).unwrap();
        set_mode(&target, 0o700);
        let link = root.0.join("state-link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let receipt = b"test-only injected verifier fixture";
        let pin = digest(receipt);
        let verifier = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: false,
            mismatch_facts: false,
        };
        assert_eq!(
            call(&link, &verifier, receipt, &pin).unwrap_err(),
            "private-state-directory-mode"
        );
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
        assert!(std::fs::read_dir(&target).unwrap().next().is_none());

        let loose = root.0.join("loose-state");
        std::fs::create_dir(&loose).unwrap();
        set_mode(&loose, 0o755);
        assert_eq!(
            call(&loose, &verifier, receipt, &pin).unwrap_err(),
            "private-state-directory-mode"
        );
        assert!(std::fs::read_dir(&loose).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn untrusted_stage_facts_reject_bad_bounds_and_duplicate_operations() {
        let mut input = prepared_input_for_validation();
        input.operation_ids[1] = input.operation_ids[0].clone();
        assert_eq!(
            UntrustedStageFacts::from_untrusted_inspection(input).unwrap_err(),
            "untrusted-inspection-stage-facts-invalid"
        );

        let mut input = prepared_input_for_validation();
        input.inspection_scope = "caller-says-preflight-passed".into();
        assert!(UntrustedStageFacts::from_untrusted_inspection(input).is_err());
    }

    fn prepared_input_for_validation() -> UntrustedStageFactsInput {
        let stage = prepared();
        UntrustedStageFactsInput {
            schema: stage.schema,
            inspection_scope: stage.inspection_scope,
            config_sha256: stage.config_sha256,
            checkout_source_sha256: stage.checkout_source_sha256,
            development_receipt_binding_status: stage.development_receipt_binding_status,
            development_receipt_sha256: stage.development_receipt_sha256,
            development_stage_uuid: stage.development_stage_uuid,
            development_result_sha256: stage.development_result_sha256,
            stage_uuid: stage.stage_uuid,
            stage_kind: stage.stage_kind,
            source_revision: stage.source_revision,
            registration_sha256: stage.registration_sha256,
            pins: stage.pins,
            navigation_skip_reasons: stage.navigation_skip_reasons,
            operation_ids: stage.operation_ids,
            acquisition_calls: stage.acquisition_calls,
            scraper_calls: stage.scraper_calls,
            health_calls: stage.health_calls,
            selector_input_map_required: stage.selector_input_map_required,
            selector_input_map_schema: stage.selector_input_map_schema,
        }
    }

    fn assert_mode(path: &Path, expected: u32) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o7777,
                expected
            );
        }
        #[cfg(not(unix))]
        let _ = (path, expected);
    }

    #[cfg(not(unix))]
    #[test]
    fn no_call_stage_refuses_platforms_without_private_directory_guarantees() {
        let facts = prepared();
        let receipt = b"test-only injected verifier fixture";
        let verifier = TestAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            mismatch: false,
            mismatch_facts: false,
        };
        assert_eq!(
            prepare_no_call_selector_stage(
                &facts,
                receipt,
                &digest(receipt),
                &verifier,
                Path::new("state-directory-not-opened"),
            )
            .unwrap_err(),
            "private-state-directory-validation-unavailable"
        );
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
    }
}
