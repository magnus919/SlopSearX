//! Verify the one permitted transition in a registered frozen stage.
use super::{
    capture_schedule::validate_unique_json_keys, intent_replay::canonical, transport::digest,
};
use serde_json::{Value, json};

/// Initial bytes have already been verified against the operator configuration.
/// The independently held active pin must bind the entire late receipt.
pub(super) fn verify(
    initial: &[u8],
    active: &[u8],
    active_pin: &str,
    task_input_manifest: &[u8],
    capture_manifest: &[u8],
) -> Result<Value, String> {
    let parse = |raw: &[u8]| {
        validate_unique_json_keys(raw).map_err(|_| "late registration JSON has duplicate keys")?;
        let value: Value =
            serde_json::from_slice(raw).map_err(|_| "late registration JSON invalid")?;
        if canonical(&value)? != raw {
            return Err("late registration JSON is not canonical".into());
        }
        Ok::<_, String>(value)
    };
    if digest(active) != active_pin {
        return Err("independent late registration pin mismatch".into());
    }
    let mut expected = parse(initial)?;
    let pins = expected["pins"]
        .as_object_mut()
        .ok_or("initial registration pins missing")?;
    for (name, material) in [
        ("task_input_manifest", task_input_manifest),
        ("source_capture_manifest", capture_manifest),
    ] {
        let pin = pins
            .get_mut(name)
            .ok_or("initial registration material pin missing")?;
        *pin = json!(digest(material));
    }
    let active = parse(active)?;
    if active != expected {
        return Err("late registration lineage or derived material pin mismatch".into());
    }
    Ok(active)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_registration_preserves_lineage_and_binds_both_derived_bytes() {
        let initial = json!({"schema":"coverage-study-stage-registration/1",
            "operation_ids":["one","two"],"pins":{"protocol":"fixed",
            "task_input_manifest":"old-task","source_capture_manifest":"old-capture"}});
        let initial_raw = canonical(&initial).unwrap();
        let mut active = initial.clone();
        active["pins"]["task_input_manifest"] = json!(digest(b"task"));
        active["pins"]["source_capture_manifest"] = json!(digest(b"capture"));
        let active_raw = canonical(&active).unwrap();
        let pin = digest(&active_raw);
        assert_eq!(
            verify(&initial_raw, &active_raw, &pin, b"task", b"capture").unwrap(),
            active
        );
        assert!(verify(&initial_raw, &active_raw, &pin, b"task", b"foreign").is_err());
        assert!(verify(&initial_raw, &active_raw, &pin, b"foreign", b"capture").is_err());
        assert!(
            verify(
                &initial_raw,
                &active_raw,
                &digest(&initial_raw),
                b"task",
                b"capture"
            )
            .is_err()
        );
        for (field, replacement) in [
            ("operation_ids", json!(["two", "one"])),
            ("extra", json!(true)),
            (
                "pins",
                json!({"protocol":"other", "task_input_manifest":digest(b"task"),
                "source_capture_manifest":digest(b"capture")}),
            ),
        ] {
            let mut changed = active.clone();
            changed[field] = replacement;
            let raw = canonical(&changed).unwrap();
            assert!(verify(&initial_raw, &raw, &digest(&raw), b"task", b"capture").is_err());
        }
    }
}
