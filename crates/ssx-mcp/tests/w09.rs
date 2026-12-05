//! The checked W09 map links the entire F01 inventory to transport tests.
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().expect("nonempty ledger field")
}

#[test]
fn behavior_ledger_maps_every_f01_capability_to_an_existing_transport_case() {
    let ledger: Value =
        serde_json::from_str(include_str!("../../../docs/rust-rewrite/w09/behavior.json")).unwrap();
    let source: Value = serde_json::from_str(include_str!(
        "../../../docs/rust-rewrite/inventory/surfaces.json"
    ))
    .unwrap();
    assert_eq!(ledger["schema"], 1);
    let mut expected = BTreeSet::new();
    for (list, identity, kind) in [
        ("tools", "name", "tool"),
        ("prompts", "name", "prompt"),
        ("resources", "uri", "resource"),
    ] {
        for row in source["mcp"][list].as_array().unwrap() {
            let id = text(row, identity);
            let kind = if kind == "resource" && id.contains('{') {
                "resource_template"
            } else {
                kind
            };
            assert!(expected.insert((kind, id)), "duplicate F01 identity {id}");
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cases = ledger["cases"].as_object().expect("W09 transport cases");
    for (id, case) in cases {
        let target = text(case, "target");
        assert!(
            ["t06_transport", "w03", "w05", "w07_mcp"].contains(&target),
            "{id}"
        );
        assert!(!text(case, "transport").is_empty(), "{id}");
        let declaration = text(case, "test").rsplit("::").next().unwrap();
        let test_source =
            std::fs::read_to_string(root.join(format!("crates/ssx-mcp/tests/{target}.rs")))
                .unwrap();
        assert!(
            test_source.contains(&format!("fn {declaration}(")),
            "missing W09 case {id}: {target}::{declaration}"
        );
    }
    let mut covered = BTreeSet::new();
    let mut used = BTreeSet::new();
    for row in ledger["capabilities"].as_array().unwrap() {
        let kind = text(row, "kind");
        let native = text(row, "native");
        assert!(
            [
                "crates/ssx-mcp/src/search_surface/mod.rs",
                "crates/ssx-mcp/src/research_planning.rs",
                "crates/ssx-mcp/src/saved_events.rs",
                "crates/ssx-mcp/src/evidence/tools.rs",
                "crates/ssx-mcp/src/staged_tools.rs",
                "crates/ssx-mcp/src/dossier_read.rs",
            ]
            .contains(&native),
            "unknown W09 native owner {native}"
        );
        assert!(root.join(native).is_file(), "{native} missing");
        let ids = row["ids"].as_array().expect("W09 capability IDs");
        assert!(!ids.is_empty(), "empty W09 capability group");
        for id in ids {
            let id = id.as_str().unwrap();
            assert!(covered.insert((kind, id)), "duplicate mapping {id}");
        }
        let witnesses = row["cases"].as_array().expect("W09 capability witnesses");
        assert!(!witnesses.is_empty(), "{native} has no transport test");
        for witness in witnesses {
            let witness = witness.as_str().unwrap();
            assert!(
                cases.contains_key(witness),
                "unregistered witness {witness}"
            );
            used.insert(witness);
        }
    }
    assert_eq!(covered, expected);
    assert_eq!(
        used,
        cases.keys().map(String::as_str).collect::<BTreeSet<_>>()
    );
}
