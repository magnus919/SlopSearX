//! Retain scoped evidence only after the runner verifies the final source snapshot.
use crate::Result;
use serde_json::{Value, json};

const PENDING: &str = "evidence_before_source_revalidation";

pub(super) fn defer(candidate: Value, records: &mut Vec<Value>) {
    records.push(json!({(PENDING):candidate}));
}

pub(super) fn finish(result: Result<()>, records: &mut Vec<Value>, incomplete: &str) -> Result<()> {
    let candidate = if records.last().is_some_and(|row| row.get(PENDING).is_some()) {
        records
            .pop()
            .and_then(|mut row| row.as_object_mut()?.remove(PENDING))
    } else {
        None
    };
    result?;
    records.push(candidate.ok_or("Acceptance check completed without validated scoped evidence")?);
    Err(incomplete.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_gate_publishes_only_after_source_revalidation() {
        let diagnostic = json!({"program":"cargo","exit_code":0});
        let receipt = json!({"role":"test-scoped-receipt"});
        let incomplete = "gate incomplete";
        let mut records = vec![diagnostic.clone()];
        defer(receipt.clone(), &mut records);
        assert_eq!(
            finish(Err("source changed".into()), &mut records, incomplete),
            Err("source changed".into())
        );
        assert_eq!(records.as_slice(), std::slice::from_ref(&diagnostic));

        defer(receipt.clone(), &mut records);
        assert_eq!(
            finish(Ok(()), &mut records, incomplete),
            Err(incomplete.into())
        );
        assert_eq!(records, [diagnostic, receipt]);
        assert!(finish(Ok(()), &mut vec![], incomplete).is_err());
    }
}
