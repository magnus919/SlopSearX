//! Version 1.0.0 O03 receipt semantics, shared by tooling and native evidence verification.
#[path = "coverage_evidence_contract/numeric.rs"]
mod numeric;

pub use numeric::receipt_value;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

type Result<T> = std::result::Result<T, String>;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    sha256: String,
    size_bytes: u64,
    path: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceFile {
    path: String,
    git_blob: String,
    sha256: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceBinding {
    git_commit: String,
    dirty: bool,
    tree_sha256: String,
    files: Vec<SourceFile>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Toolchain {
    rustc: String,
    cargo: String,
    target: String,
    lockfile_sha256: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceReceipt {
    schema_version: String,
    receipt_kind: String,
    plan_id: String,
    git_commit: String,
    dirty: bool,
    tree_sha256: String,
    files: Vec<SourceFile>,
    binary: Artifact,
    toolchain: Toolchain,
    configuration_sha256: String,
}

#[derive(serde::Deserialize)]
#[serde(tag = "status", deny_unknown_fields)]
enum ActualCost {
    #[serde(rename = "known")]
    Known { microusd: u64 },
    #[serde(rename = "unknown")]
    Unknown { reason_code: String },
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeAccounting {
    requests_reserved: u64,
    requests_dispatched: u64,
    requests_settled: u64,
    requests_unresolved: u64,
    requests_released: u64,
    cost_microusd_reserved: u64,
    actual_cost: ActualCost,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Authority {
    issuer: String,
    reservation_id: String,
    authorization_sha256: String,
    scope: Vec<String>,
    status: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Clock {
    source: String,
    started_unix_ms: u64,
    finished_unix_ms: u64,
    monotonic_elapsed_ms: u64,
    deadline_unix_ms: u64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Reservation {
    max_requests: u64,
    max_cost_microusd: u64,
    deadline_unix_ms: u64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeConfiguration {
    sha256: String,
    redacted: bool,
    effective_keys: Vec<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeReceipt {
    schema_version: String,
    receipt_kind: String,
    run_id: String,
    plan_id: String,
    binary: Artifact,
    source: SourceBinding,
    toolchain: Toolchain,
    configuration: RuntimeConfiguration,
    authority: Authority,
    clock: Clock,
    reservation: Reservation,
    accounting: RuntimeAccounting,
    outcome: String,
    failure: Option<RuntimeFailure>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeFailure {
    reason_code: String,
    terminal_evidence: Artifact,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct QualificationCheck {
    check_id: String,
    status: String,
    evidence_sha256: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct QualificationReceipt {
    schema_version: String,
    plan_id: String,
    runtime_receipt_sha256: String,
    checks: Vec<QualificationCheck>,
    outcome: String,
    reason_codes: Vec<String>,
    source_sha256: String,
    decision_timestamp_unix_ms: u64,
}

fn ensure(ok: bool, why: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(why.into()) }
}

pub fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn validate_artifact(a: &Artifact) -> Result<()> {
    ensure(valid_sha256(&a.sha256), "artifact SHA-256 malformed")?;
    ensure(a.size_bytes > 0, "artifact size must be positive")?;
    ensure(!a.path.trim().is_empty(), "artifact path is empty")
}

// Source receipt references are portable repository paths, not arbitrary host
// filenames. Forward slashes are canonical; reject Windows drive/separator and
// trailing-dot/space aliases even when validating on Unix.
pub fn portable_source_path(path: &str) -> bool {
    !path.trim().is_empty()
        && !path.contains(['\\', ':', '\0'])
        && path.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && !part.ends_with(['.', ' '])
        })
}

fn validate_source_files(files: &[SourceFile]) -> Result<()> {
    ensure(!files.is_empty(), "source receipt has no source files")?;
    let mut paths = BTreeSet::new();
    for file in files {
        ensure(
            portable_source_path(&file.path),
            "source path must be a portable canonical repository-relative path",
        )?;
        ensure(paths.insert(file.path.as_str()), "duplicate source path")?;
        ensure(
            file.git_blob.len() == 40
                && file
                    .git_blob
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "source Git blob malformed",
        )?;
        ensure(valid_sha256(&file.sha256), "source file SHA-256 malformed")?;
    }
    Ok(())
}

fn validate_toolchain(t: &Toolchain) -> Result<()> {
    ensure(
        !t.rustc.trim().is_empty() && !t.cargo.trim().is_empty() && !t.target.trim().is_empty(),
        "toolchain identity is incomplete",
    )?;
    ensure(
        valid_sha256(&t.lockfile_sha256),
        "lockfile SHA-256 malformed",
    )
}

pub fn validate_source_receipt(value: Value) -> Result<()> {
    let receipt: SourceReceipt =
        serde_json::from_value(value).map_err(|e| format!("source receipt shape: {e}"))?;
    ensure(
        receipt.schema_version == "1.0.0" && receipt.receipt_kind == "native_source",
        "source receipt version or kind invalid",
    )?;
    ensure(
        valid_plan_id(&receipt.plan_id),
        "source receipt plan id violates schema pattern",
    )?;
    ensure(
        valid_git_commit(&receipt.git_commit),
        "source Git commit malformed",
    )?;
    ensure(!receipt.dirty, "source receipt must bind a clean tree")?;
    ensure(
        valid_sha256(&receipt.tree_sha256) && valid_sha256(&receipt.configuration_sha256),
        "source or configuration digest malformed",
    )?;
    validate_source_files(&receipt.files)?;
    validate_artifact(&receipt.binary)?;
    validate_toolchain(&receipt.toolchain)
}

fn validate_source_binding(source: &SourceBinding) -> Result<()> {
    ensure(
        valid_git_commit(&source.git_commit),
        "runtime source Git commit malformed",
    )?;
    ensure(
        !source.dirty,
        "runtime receipt must bind a clean source tree",
    )?;
    ensure(
        valid_sha256(&source.tree_sha256),
        "runtime source tree digest malformed",
    )?;
    validate_source_files(&source.files)
}

pub fn valid_plan_id(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_uppercase())
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
}

pub fn valid_git_commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

pub fn validate_runtime_receipt(value: Value) -> Result<()> {
    let r: RuntimeReceipt =
        serde_json::from_value(value).map_err(|e| format!("runtime receipt shape: {e}"))?;
    ensure(
        r.schema_version == "1.0.0" && r.receipt_kind == "native_runtime",
        "runtime receipt version or kind invalid",
    )?;
    ensure(
        !r.run_id.trim().is_empty() && valid_plan_id(&r.plan_id),
        "runtime receipt identity missing",
    )?;
    validate_artifact(&r.binary)?;
    validate_source_binding(&r.source)?;
    validate_toolchain(&r.toolchain)?;
    ensure(
        valid_sha256(&r.configuration.sha256) && r.configuration.redacted,
        "runtime configuration must be digest-bound and redacted",
    )?;
    ensure(
        !r.configuration.effective_keys.is_empty()
            && r.configuration
                .effective_keys
                .iter()
                .all(|key| !key.trim().is_empty())
            && r.configuration
                .effective_keys
                .iter()
                .collect::<BTreeSet<_>>()
                .len()
                == r.configuration.effective_keys.len(),
        "runtime configuration requires unique, nonempty effective key names",
    )?;
    ensure(
        !r.authority.issuer.trim().is_empty() && !r.authority.reservation_id.trim().is_empty(),
        "authority identity missing",
    )?;
    ensure(
        valid_sha256(&r.authority.authorization_sha256),
        "authorization digest malformed",
    )?;
    ensure(
        !r.authority.scope.is_empty() && r.authority.scope.iter().all(|s| !s.trim().is_empty()),
        "authority scope missing",
    )?;
    ensure(
        r.authority.scope.iter().collect::<BTreeSet<_>>().len() == r.authority.scope.len(),
        "authority scope contains duplicates",
    )?;
    ensure(
        matches!(r.authority.status.as_str(), "authorized" | "denied"),
        "authority status invalid",
    )?;
    ensure(
        matches!(r.clock.source.as_str(), "fixed" | "system"),
        "clock source invalid",
    )?;
    ensure(
        r.clock.finished_unix_ms >= r.clock.started_unix_ms,
        "wall clock interval is reversed",
    )?;
    ensure(
        (r.accounting.requests_dispatched == 0
            && r.authority.status == "denied"
            && r.outcome == "blocked")
            || r.clock.monotonic_elapsed_ms
                <= r.clock
                    .deadline_unix_ms
                    .saturating_sub(r.clock.started_unix_ms),
        "monotonic duration exceeds deadline budget",
    )?;
    ensure(
        r.reservation.deadline_unix_ms == r.clock.deadline_unix_ms,
        "reservation and clock deadlines differ",
    )?;
    ensure(
        r.accounting.requests_dispatched == 0
            || r.clock.started_unix_ms <= r.reservation.deadline_unix_ms,
        "dispatch began after its reservation deadline",
    )?;
    ensure(
        r.accounting.requests_reserved <= r.reservation.max_requests,
        "requests reserved exceed authorized cap",
    )?;
    ensure(
        r.accounting.requests_dispatched <= r.accounting.requests_reserved,
        "dispatches exceed reserved requests",
    )?;
    ensure(
        r.accounting.requests_reserved
            == r.accounting
                .requests_dispatched
                .checked_add(r.accounting.requests_released)
                .ok_or("request accounting overflow")?,
        "reserved requests do not equal dispatched plus released",
    )?;
    ensure(
        r.accounting.requests_dispatched
            == r.accounting
                .requests_settled
                .checked_add(r.accounting.requests_unresolved)
                .ok_or("request settlement overflow")?,
        "dispatched requests do not equal settled plus unresolved",
    )?;
    ensure(
        r.accounting.cost_microusd_reserved <= r.reservation.max_cost_microusd,
        "reserved cost exceeds authorized cap",
    )?;
    let known_cost = match &r.accounting.actual_cost {
        ActualCost::Known { microusd } => Some(*microusd),
        ActualCost::Unknown { reason_code } => {
            ensure(
                !reason_code.trim().is_empty(),
                "unknown actual cost requires a reason code",
            )?;
            None
        }
    };
    if let Some(actual) = known_cost {
        ensure(
            actual <= r.accounting.cost_microusd_reserved,
            "actual cost exceeds reserved cost",
        )?;
    }
    if r.authority.status == "denied" {
        ensure(
            r.accounting.requests_dispatched == 0,
            "denied authority cannot have dispatched requests",
        )?;
    }
    ensure(
        matches!(
            r.outcome.as_str(),
            "accepted" | "rejected" | "inconclusive" | "blocked" | "failure" | "outcome_unknown"
        ),
        "runtime outcome invalid",
    )?;
    match (r.outcome.as_str(), r.failure.as_ref()) {
        ("failure", Some(failure)) => {
            ensure(
                !failure.reason_code.trim().is_empty(),
                "failure outcome requires a reason code",
            )?;
            validate_artifact(&failure.terminal_evidence)?;
        }
        ("failure", None) => {
            return Err("failure outcome requires reason and terminal evidence".into());
        }
        (_, Some(_)) => {
            return Err("failure details are only valid for failure outcomes".into());
        }
        (_, None) => {}
    }
    ensure(
        r.accounting.requests_unresolved == 0 || r.outcome == "outcome_unknown",
        "unresolved dispatched work requires outcome_unknown, never failure or acceptance",
    )?;
    if r.outcome == "accepted" {
        ensure(
            r.authority.status == "authorized",
            "accepted outcome requires authorized authority",
        )?;
        ensure(
            r.accounting.requests_unresolved == 0,
            "accepted outcome cannot have unresolved dispatches",
        )?;
        ensure(
            known_cost.is_some(),
            "accepted outcome requires known actual cost; unknown is not zero",
        )?;
        ensure(
            r.clock.finished_unix_ms <= r.clock.deadline_unix_ms,
            "accepted outcome completed after its deadline",
        )?;
    }
    if r.outcome == "outcome_unknown" {
        ensure(
            r.accounting.requests_unresolved > 0 || known_cost.is_none(),
            "outcome_unknown requires unresolved work or unknown cost evidence",
        )?;
    }
    Ok(())
}

pub fn validate_qualification_receipt(value: Value) -> Result<()> {
    let q: QualificationReceipt =
        serde_json::from_value(value).map_err(|e| format!("qualification receipt shape: {e}"))?;
    ensure(
        q.schema_version == "1.0.0" && valid_plan_id(&q.plan_id),
        "qualification identity/version invalid",
    )?;
    ensure(
        valid_plan_id(&q.plan_id),
        "qualification plan ID violates schema pattern",
    )?;
    ensure(
        valid_sha256(&q.runtime_receipt_sha256) && valid_sha256(&q.source_sha256),
        "qualification bindings malformed",
    )?;
    ensure(
        q.decision_timestamp_unix_ms > 0 && !q.checks.is_empty(),
        "qualification requires checks and a timestamp",
    )?;
    let mut checks = BTreeSet::new();
    for check in &q.checks {
        ensure(
            !check.check_id.trim().is_empty() && checks.insert(check.check_id.as_str()),
            "qualification check ID is empty or duplicated",
        )?;
        ensure(
            matches!(
                check.status.as_str(),
                "passed" | "failed" | "not_run" | "unknown"
            ),
            "qualification check status invalid",
        )?;
        ensure(
            valid_sha256(&check.evidence_sha256),
            "qualification evidence digest malformed",
        )?;
    }
    ensure(
        matches!(
            q.outcome.as_str(),
            "accepted" | "rejected" | "inconclusive" | "blocked" | "failure" | "outcome_unknown"
        ),
        "qualification outcome invalid",
    )?;
    if q.outcome == "accepted" {
        ensure(
            q.checks.iter().all(|c| c.status == "passed"),
            "accepted qualification requires every check to pass",
        )?;
        ensure(
            q.reason_codes.is_empty(),
            "accepted qualification cannot carry rejection reason codes",
        )?;
    } else {
        ensure(
            !q.reason_codes.is_empty(),
            "nonaccepted qualification requires explicit reason codes",
        )?;
    }
    ensure(
        q.reason_codes.iter().all(|s| !s.trim().is_empty()),
        "qualification reason code is empty",
    )?;
    ensure(
        q.reason_codes.iter().collect::<BTreeSet<_>>().len() == q.reason_codes.len(),
        "qualification reason codes contain duplicates",
    )
}

pub fn validate_qualification_binding(value: Value, runtime_bytes: &[u8]) -> Result<()> {
    validate_qualification_receipt(value.clone())?;
    let q: QualificationReceipt =
        serde_json::from_value(value).map_err(|e| format!("qualification receipt shape: {e}"))?;
    let runtime = receipt_value(runtime_bytes)?;
    ensure(
        q.plan_id == runtime["plan_id"].as_str().unwrap_or_default(),
        "qualification plan does not match its runtime receipt",
    )?;
    ensure(
        q.runtime_receipt_sha256 == sha256_hex(runtime_bytes),
        "qualification does not bind the exact runtime receipt bytes",
    )?;
    ensure(
        q.source_sha256
            == runtime["source"]["tree_sha256"]
                .as_str()
                .unwrap_or_default(),
        "qualification source digest does not match its runtime receipt",
    )?;
    ensure(
        q.decision_timestamp_unix_ms
            >= runtime["clock"]["finished_unix_ms"]
                .as_u64()
                .unwrap_or(u64::MAX),
        "qualification decision predates runtime completion",
    )?;
    if q.outcome == "accepted" {
        ensure(
            runtime["outcome"] == "accepted",
            "accepted qualification requires an accepted runtime receipt",
        )?;
    }
    Ok(())
}
