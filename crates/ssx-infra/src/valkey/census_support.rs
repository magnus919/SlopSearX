//! Read-only Valkey primitives used by the migration inventories.
use super::{Failure, Valkey};
use serde::Serialize;
use sha2::{Digest, Sha256};
use ssx_domain::TenantId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "milliseconds", rename_all = "snake_case")]
pub enum TtlObservation {
    Missing,
    Persistent,
    ExpiresInMs(u64),
}

pub(super) async fn ttl(store: &Valkey, key: &str) -> Result<TtlObservation, Failure> {
    let mut command = redis::cmd("PTTL");
    command.arg(key);
    match store.execute(command, false).await? {
        redis::Value::Int(-2) => Ok(TtlObservation::Missing),
        redis::Value::Int(-1) => Ok(TtlObservation::Persistent),
        redis::Value::Int(milliseconds) if milliseconds >= 0 => {
            Ok(TtlObservation::ExpiresInMs(milliseconds as u64))
        }
        _ => Err(Failure::Malformed),
    }
}

pub(super) async fn score(store: &Valkey, key: &str, member: &str) -> Result<Option<f64>, Failure> {
    let mut command = redis::cmd("ZSCORE");
    command.arg(key).arg(member);
    let score: Option<f64> = redis::from_redis_value(store.execute(command, false).await?)
        .map_err(|_| Failure::Malformed)?;
    if score.is_some_and(|value| !value.is_finite()) {
        return Err(Failure::Malformed);
    }
    Ok(score)
}

pub(super) fn opaque_record_id(tenant: &TenantId, operation_id: &str) -> String {
    let mut value = Vec::with_capacity(tenant.as_str().len() + operation_id.len() + 1);
    value.extend_from_slice(tenant.as_str().as_bytes());
    value.push(0);
    value.extend_from_slice(operation_id.as_bytes());
    digest(&value)
}

pub(super) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
