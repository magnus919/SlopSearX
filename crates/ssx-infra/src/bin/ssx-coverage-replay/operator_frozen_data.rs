//! One versioned, native-owned contract for operator source and frozen-pool pins.
//!
//! Python remains the migration reference. Its resolver is checked from the
//! Python test lane against this embedded data; the executable has no Python
//! runtime dependency.

use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

const DATA: &str = include_str!("operator_frozen_data.json");

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OperatorFrozenData {
    schema: String,
    pub(super) qualified_source_pins: Vec<SourcePin>,
    pub(super) saved_corpus_source_pin_additions: Vec<SourcePin>,
    pub(super) frozen_v4_materials: Vec<FrozenV4Materials>,
    pub(super) frozen_v4_acquisition_profile: Value,
    python_resolved_profile: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SourcePin {
    pub(super) name: String,
    pub(super) path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FrozenV4Materials {
    pub(super) material_set: String,
    pub(super) protocol_sha256: String,
    pub(super) cohorts_sha256: String,
    pub(super) companion_sha256: String,
}

static FROZEN_DATA: LazyLock<OperatorFrozenData> = LazyLock::new(|| {
    let data: OperatorFrozenData =
        serde_json::from_str(DATA).expect("embedded operator frozen data must remain valid JSON");
    assert_eq!(data.schema, "slopsearx-operator-frozen-data/1");
    assert_eq!(data.qualified_source_pins.len(), 16);
    assert_eq!(data.saved_corpus_source_pin_additions.len(), 2);
    assert_eq!(data.frozen_v4_materials.len(), 2);
    let mut source_names = std::collections::BTreeSet::new();
    assert!(
        data.qualified_source_pins
            .iter()
            .chain(&data.saved_corpus_source_pin_additions)
            .all(|pin| source_names.insert(pin.name.as_str()) && !pin.path.is_empty())
    );
    let mut material_sets = std::collections::BTreeSet::new();
    assert!(
        data.frozen_v4_materials
            .iter()
            .all(|materials| material_sets.insert(materials.material_set.as_str()))
    );
    assert_eq!(
        data.python_resolved_profile["identifier"],
        data.frozen_v4_acquisition_profile["execution_profile"]
    );
    assert_eq!(
        data.python_resolved_profile["request_timeout_seconds"]
            .as_f64()
            .unwrap(),
        data.frozen_v4_acquisition_profile["timeout_seconds"]
            .as_f64()
            .unwrap()
    );
    assert_eq!(
        data.python_resolved_profile["logical_query_timeout_seconds"]
            .as_f64()
            .unwrap(),
        data.frozen_v4_acquisition_profile["logical_query_timeout_seconds"]
            .as_f64()
            .unwrap()
    );
    assert!(
        data.python_resolved_profile["continue_after_ordinary_failure"]
            .as_bool()
            .unwrap()
    );
    data
});

pub(super) fn data() -> &'static OperatorFrozenData {
    &FROZEN_DATA
}
