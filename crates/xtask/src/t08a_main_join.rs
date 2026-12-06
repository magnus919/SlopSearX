//! Closed accepted-CLI/W08-main join. No calls into either historical reader.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{path::Path, process::Command};
#[allow(
    dead_code,
    clippy::duplicate_mod,
    reason = "T08A and A13 compile this source under different module roots; each uses the same stateless T03 proof leaf"
)]
#[path = "../../../docs/rust-rewrite/t03/source-successor-v1.rs"]
mod portal_source_successor;
type Result<T> = std::result::Result<T, String>;
pub(crate) const CAPSULE_PATH: &str = "docs/rust-rewrite/t08a/accepted-w08-main-join-v1.json";
const CAPSULE_SHA: &str = "e7206a5a5b3b9f882519c861e85dbcb71771ed48a156c68b96d06edc0d1e4d21";
const CLI_PARENT: &str = "c9a943f00eb94c739ec6f4d5433ce2c6e1f62b42";
const MAIN_PARENT: &str = "d9d42277657394e9f62061072a95671345a94f38";
const ROWS: [(&str, usize, usize); 4] = [
    ("crates/xtask/src/main.rs", 3, 6),
    (
        "docs/rust-rewrite/a06/source-amendments/shared-successor.rs",
        6,
        1,
    ),
    (
        "docs/rust-rewrite/a06/source-amendments/w07-t02-joint.rs",
        38,
        3,
    ),
    ("crates/xtask/src/w07.rs", 18, 2),
];
#[derive(Clone, Copy)]
pub(crate) enum Parent {
    Cli,
    Main,
}
pub(crate) fn owns(path: &str) -> bool {
    ROWS.iter().any(|row| row.0 == path)
}
fn need(ok: bool, why: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(format!("T08A accepted main join: {why}"))
    }
}
fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
#[cfg(not(unix))]
fn source_mode(root: &Path, path: &str) -> Result<&'static str> {
    // Windows does not expose Unix permission bits. Preserve the committed
    // source mode through the current index and independently reject links.
    let out = Command::new("git")
        .args(["ls-files", "--stage", "--", path])
        .current_dir(root)
        .output()
        .map_err(|e| e.to_string())?;
    need(
        out.status.success() && String::from_utf8_lossy(&out.stdout).starts_with("100644 "),
        "Windows current source index requires100644",
    )?;
    Ok("0644")
}
fn scope(doc: &Value) -> Result<()> {
    need(
        doc["schema"] == "T08A_CLI_ACCEPTED_W08_MAIN_JOIN_V1"
            && doc.as_object().is_some_and(|fields| fields.len() == 3)
            && doc["parents"] == serde_json::json!({"cli":CLI_PARENT,"main":MAIN_PARENT})
            && doc["rows"]
                .as_array()
                .is_some_and(|rows| rows.len() == ROWS.len()),
        "closed parents and four-row scope",
    )?;
    for (index, (path, cli_count, main_count)) in ROWS.iter().enumerate() {
        let row = &doc["rows"][index];
        need(
            row["path"] == *path
                && row.as_object().is_some_and(|fields| fields.len() == 4)
                && row["current"]["path"] == *path
                && row["current"]["mode"] == "0644",
            "exact ordered current path/mode",
        )?;
        for (name, count, commit) in [
            ("cli", cli_count, CLI_PARENT),
            ("main", main_count, MAIN_PARENT),
        ] {
            let frame = &row[name];
            need(
                frame["current"] == row["current"]
                    && frame["prior"]["path"] == *path
                    && frame["prior"]["mode"] == "0644"
                    && frame["prior"]["commit"] == commit
                    && frame["edits"]
                        .as_array()
                        .is_some_and(|edits| edits.len() == *count),
                "closed endpoint path/parent/mode/span count",
            )?;
        }
    }
    Ok(())
}
fn capsule(root: &Path) -> Result<Value> {
    let (raw, mode) = super::bounded_read(root, CAPSULE_PATH, 1048576)?;
    #[cfg(unix)]
    need(mode == 0o644, "opened capsule mode must be regular0644")?;
    #[cfg(not(unix))]
    {
        let _ = mode;
        source_mode(root, CAPSULE_PATH)?;
    }
    need(
        digest(&raw) == CAPSULE_SHA,
        "compiled outer capsule identity",
    )?;
    let doc: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    scope(&doc)?;
    Ok(doc)
}
fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key].as_str().ok_or_else(|| format!("missing {key}"))
}
fn material(row: &Value, bytes: &[u8], mode: &str) -> Result<()> {
    need(
        row["sha256"] == digest(bytes)
            && row["bytes"].as_u64() == Some(bytes.len() as u64)
            && row["mode"] == mode,
        "exact bytes/length/mode",
    )
}
fn inverse(row: &Value, current: &[u8], mode: &str, count: usize) -> Result<Vec<u8>> {
    material(&row["current"], current, mode)?;
    let edits = row["edits"].as_array().ok_or("ordered edits missing")?;
    need(edits.len() == count, "finite edit count")?;
    let mut prior = Vec::new();
    let (mut old_cursor, mut cursor) = (0usize, 0usize);
    for edit in edits {
        let at = edit["at"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("edit offset")?;
        let remove = text(edit, "remove_utf8")?.as_bytes();
        let insert = text(edit, "insert_utf8")?.as_bytes();
        need(remove != insert, "no no-op edit")?;
        let unchanged = at
            .checked_sub(old_cursor)
            .ok_or("overlapping prior spans")?;
        let end = cursor.checked_add(unchanged).ok_or("prefix overflow")?;
        prior.extend_from_slice(current.get(cursor..end).ok_or("current prefix")?);
        let next = end.checked_add(insert.len()).ok_or("insert overflow")?;
        need(
            current.get(end..next) == Some(insert),
            "exact inserted span",
        )?;
        prior.extend_from_slice(remove);
        old_cursor = at
            .checked_add(remove.len())
            .ok_or("prior offset overflow")?;
        cursor = next;
    }
    prior.extend_from_slice(current.get(cursor..).ok_or("current suffix")?);
    material(&row["prior"], &prior, mode)?;
    let mut forward = Vec::new();
    let mut cursor = 0;
    for edit in edits {
        let at = edit["at"].as_u64().unwrap() as usize;
        let remove = text(edit, "remove_utf8")?.as_bytes();
        let next = at.checked_add(remove.len()).ok_or("forward overflow")?;
        need(
            at >= cursor && prior.get(at..next) == Some(remove),
            "forward ordered span",
        )?;
        forward.extend_from_slice(&prior[cursor..at]);
        forward.extend_from_slice(text(edit, "insert_utf8")?.as_bytes());
        cursor = next;
    }
    forward.extend_from_slice(&prior[cursor..]);
    need(forward == current, "full forward reconstruction")?;
    Ok(prior)
}
// T03's four named registration edits precede the unchanged health/T08 frames.
// This admits only the new physical dispatcher and reconstructs its exact parent.
fn pre_t03_registration(path: &str, physical: &[u8]) -> Result<Vec<u8>> {
    if path != "crates/xtask/src/main.rs" {
        return Ok(physical.to_vec());
    }
    need(
        physical.len() == 45399
            && digest(physical)
                == "8552ffd6647bca01c89cba514bb297d00ccfaca8ce4a656ef505222349012e36",
        "T03 exact physical main registration",
    )?;
    let frames: [(&str, &str); 4] = [
        ("mod t02;\nmod t04;", "mod t02;\nmod t03;\nmod t04;"),
        (
            "        \"T02\" => t02::check(root, records),\n        \"T09\"",
            "        \"T02\" => t02::check(root, records),\n        \"T03\" => t03::check(root, records),\n        \"T09\"",
        ),
        (
            "    } else if id == \"T06\" {\n",
            "    } else if id == \"T03\" {\n        \"source-bound real native HTTP and deterministic Chromium browser journeys with measured synthetic budgets; actual Safari, manual visual/assistive technology and 200% zoom acceptance remain separate\"\n    } else if id == \"T06\" {\n",
        ),
        (
            "    fn unknown_and_unimplemented_fail() {\n        let root = Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"../..\");\n        assert!(\n            execute(&root, \"T03\", &mut vec![])\n                .unwrap_err()\n                .contains(\"unimplemented\")\n        );\n",
            "    fn unknown_ids_and_t03_validator_controls_fail_closed() {\n        let root = Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"../..\");\n        t03::validator_controls().unwrap();\n",
        ),
    ];
    let current = std::str::from_utf8(physical).map_err(|e| e.to_string())?;
    let mut prior = current.to_owned();
    for (before, after) in frames {
        need(
            prior.matches(after).count() == 1,
            "T03 unique inverse registration span",
        )?;
        prior = prior.replacen(after, before, 1);
    }
    need(
        prior.len() == 45194
            && digest(prior.as_bytes())
                == "7b84b2b3a0adcd82a6a8bf411f9c2d5696f6c24eac258a2d3f2aa732d19ae653",
        "T03 exact pre-registration main",
    )?;
    let mut forward = prior.clone();
    for (before, after) in frames {
        need(
            forward.matches(before).count() == 1,
            "T03 unique forward registration span",
        )?;
        forward = forward.replacen(before, after, 1);
    }
    need(
        forward.as_bytes() == physical,
        "T03 complete forward registration",
    )?;
    Ok(prior.into_bytes())
}
// One finite health F01 admission successor before the unchanged T08 main frame.
fn pre_health_f01(path: &str, physical: &[u8]) -> Result<Vec<u8>> {
    if path != "crates/xtask/src/main.rs" {
        return Ok(physical.to_vec());
    }
    need(
        physical.len() == 45194
            && digest(physical)
                == "7b84b2b3a0adcd82a6a8bf411f9c2d5696f6c24eac258a2d3f2aa732d19ae653",
        "O02 exact current F01 admission main",
    )?;
    let frames: [(&str, &str); 7] = [
        (
            "mod f14;\nmod f15;\nmod o01;\nmod o03;\nmod o06;\nmod replay;\n",
            "mod f14;\nmod f15;\nmod o01;\nmod o02_health_retirement;\nmod o03;\nmod o06;\nmod replay;\n",
        ),
        (
            "}\nfn source_check(root: &Path, id: &str, records: &mut Vec<Value>) -> Result<()> {\n    let path = root.join(format!(\"crates/xtask/fixtures/{id}.json\"));\n    let f: Fixture = serde_json::from_slice(\n        &fs::read(&path).map_err(|e| format!(\"missing fixture {}: {e}\", path.display()))?,\n    )\n    .map_err(|e| format!(\"malformed fixture: {e}\"))?;\n    validate_fixture(&f, id)?;\n    let tracked = command(root, \"git\", &[\"ls-files\", \"-z\"], records)?;\n    let required: BTreeSet<_> = tracked\n",
            "}\nfn source_check(root: &Path, id: &str, records: &mut Vec<Value>) -> Result<()> {\n    let path = root.join(format!(\"crates/xtask/fixtures/{id}.json\"));\n    let fixture_bytes =\n        fs::read(&path).map_err(|e| format!(\"missing fixture {}: {e}\", path.display()))?;\n    let f: Fixture =\n        serde_json::from_slice(&fixture_bytes).map_err(|e| format!(\"malformed fixture: {e}\"))?;\n    validate_fixture(&f, id)?;\n    let tracked = command(root, \"git\", &[\"ls-files\", \"-z\"], records)?;\n    let required: BTreeSet<_> = tracked\n",
        ),
        (
            "        })\n        .map(str::to_string)\n        .collect();\n    let provided: BTreeSet<_> = f.sources.iter().map(|s| s.path.clone()).collect();\n    if required.is_empty() || required != provided {\n        return Err(\"source fixture coverage is incomplete or unexpected\".into());\n    }\n\n    for s in &f.sources {\n        if id == \"F01\" && snapshot_fixture_amendment::f01(root, &s.path, &s.git_blob)?.is_some() {\n            continue;\n        }\n",
            "        })\n        .map(str::to_string)\n        .collect();\n    let retired = id == \"F01\";\n    if retired {\n        let indexed = tracked\n            .split('\\0')\n            .filter(|p| !p.is_empty())\n            .map(str::to_string)\n            .collect();\n        o02_health_retirement::authenticate(root, &fixture_bytes, &indexed)?;\n    }\n    let mut provided: BTreeSet<_> = f.sources.iter().map(|s| s.path.clone()).collect();\n    if retired {\n        provided.remove(o02_health_retirement::PATH);\n    }\n    if required.is_empty() || required != provided {\n        return Err(\"source fixture coverage is incomplete or unexpected\".into());\n    }\n\n    for s in &f.sources {\n        if retired && s.path == o02_health_retirement::PATH {\n            continue;\n        }\n        if retired && o02_health_retirement::successor(root, &s.path, &s.git_blob)? {\n            continue;\n        }\n        if id == \"F01\" && snapshot_fixture_amendment::f01(root, &s.path, &s.git_blob)?.is_some() {\n            continue;\n        }\n",
        ),
        (
            "            })\n            .map(str::to_string)\n            .collect();\n        if paths.is_empty() || paths != expected {\n            return Err(\"Python source inventory differs from tracked source set\".into());\n        }\n",
            "            })\n            .map(str::to_string)\n            .collect();\n        if retired {\n            paths.remove(o02_health_retirement::PATH);\n        }\n        if paths.is_empty() || paths != expected {\n            return Err(\"Python source inventory differs from tracked source set\".into());\n        }\n",
        ),
        (
            "    }\n    #[test]\n    fn missing_empty_malformed_stale_and_incomplete_fail() {\n        let root = std::env::temp_dir().join(format!(\"ssx-xtask-negative-{}\", std::process::id()));\n        fs::create_dir_all(root.join(\"crates/xtask/fixtures\")).unwrap();\n        let fixture = root.join(\"crates/xtask/fixtures/F01.json\");\n",
            "    }\n    #[test]\n    fn missing_empty_malformed_stale_and_incomplete_fail() {\n        let current = Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"../..\");\n        source_check(&current, \"F01\", &mut vec![]).unwrap();\n        o02_health_retirement::controls(&current).unwrap();\n        let root = std::env::temp_dir().join(format!(\"ssx-xtask-negative-{}\", std::process::id()));\n        fs::create_dir_all(root.join(\"crates/xtask/fixtures\")).unwrap();\n        let fixture = root.join(\"crates/xtask/fixtures/F01.json\");\n",
        ),
        (
            r###"        fs::write(root.join("example.py"), "# real source\n").unwrap();
        command(&root, "git", &["add", "example.py"], &mut records).unwrap();
        fs::write(&fixture,serde_json::to_vec(&json!({"schema_version":1,"plan_id":"F01","sources":[{"path":"example.py","git_blob":"0".repeat(40)}]})).unwrap()).unwrap();
        assert!(
            source_check(&root, "F01", &mut records)
                .unwrap_err()
                .contains("stale source")
        );"###,
            r###"        fs::create_dir_all(root.join("docs/rust-rewrite/architecture")).unwrap();
        fs::write(
            root.join("docs/rust-rewrite/architecture/example.json"),
            "{\"source\":true}\n",
        )
        .unwrap();
        command(
            &root,
            "git",
            &["add", "docs/rust-rewrite/architecture/example.json"],
            &mut records,
        )
        .unwrap();
        let f02_fixture = root.join("crates/xtask/fixtures/F02.json");
        fs::write(&f02_fixture,serde_json::to_vec(&json!({"schema_version":1,"plan_id":"F02","sources":[{"path":"docs/rust-rewrite/architecture/example.json","git_blob":"0".repeat(40)}]})).unwrap()).unwrap();
        assert!(
            source_check(&root, "F02", &mut records)
                .unwrap_err()
                .contains("stale source")
        );"###,
        ),
        (
            r###"        fs::write(&fixture,serde_json::to_vec(&json!({"schema_version":1,"plan_id":"F01","sources":[{"path":"other.py","git_blob":"0".repeat(40)}]})).unwrap()).unwrap();
        assert!(
            source_check(&root, "F01", &mut records)
                .unwrap_err()
                .contains("coverage")
        );"###,
            r###"        fs::write(&f02_fixture,serde_json::to_vec(&json!({"schema_version":1,"plan_id":"F02","sources":[{"path":"other.json","git_blob":"0".repeat(40)}]})).unwrap()).unwrap();
        assert!(
            source_check(&root, "F02", &mut records)
                .unwrap_err()
                .contains("coverage")
        );

        fs::create_dir_all(root.join("docs/rust-rewrite/inventory")).unwrap();
        fs::write(root.join("example.py"), "# tracked source\n").unwrap();
        fs::write(
            root.join("docs/rust-rewrite/inventory/python-disposition.json"),
            r#"{"files":[{"path":"example.py","disposition":"retained","classification":"client"}]}"#,
        )
        .unwrap();
        command(
            &root,
            "git",
            &[
                "add",
                "example.py",
                "docs/rust-rewrite/inventory/python-disposition.json",
            ],
            &mut records,
        )
        .unwrap();
        let python_blob =
            command(&root, "git", &["hash-object", "example.py"], &mut records).unwrap();
        let disposition_blob = command(
            &root,
            "git",
            &[
                "hash-object",
                "docs/rust-rewrite/inventory/python-disposition.json",
            ],
            &mut records,
        )
        .unwrap();
        fs::write(
            &fixture,
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "plan_id": "F01",
                "sources": [
                    {"path": "example.py", "git_blob": python_blob.trim()},
                    {
                        "path": "docs/rust-rewrite/inventory/python-disposition.json",
                        "git_blob": disposition_blob.trim()
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let error = source_check(&root, "F01", &mut records).unwrap_err();
        assert!(
            error.contains("O02 health retirement"),
            "omitting the retired healthcheck row must still run its authenticated proof: {error}"
        );
"###,
        ),
    ];
    let current = std::str::from_utf8(physical).map_err(|e| e.to_string())?;
    let mut prior = current.to_owned();
    for (before, after) in frames {
        need(
            prior.matches(after).count() == 1,
            "O02 unique inverse F01 span",
        )?;
        prior = prior.replacen(after, before, 1);
    }
    need(
        prior.len() == 42077
            && digest(prior.as_bytes())
                == "dbce267dc183e0f092eb880f9600676d217ca6b4e8f2ccc39bf7baf322080ceb",
        "O02 exact pre-F01-retirement main",
    )?;
    let mut forward = prior.clone();
    for (before, after) in frames {
        need(
            forward.matches(before).count() == 1,
            "O02 unique forward F01 span",
        )?;
        forward = forward.replacen(before, after, 1);
    }
    need(
        forward.as_bytes() == physical,
        "O02 complete F01 main reconstruction",
    )?;
    Ok(prior.into_bytes())
}
// The #984 PR changes W07's verifier after the accepted CLI/W08 join was sealed.
// Bind the exact physical change, then invert its three finite spans before the
// existing join check so both accepted parents remain independently authentic.
fn pre_984_w07(path: &str, physical: &[u8]) -> Result<Vec<u8>> {
    if path != "crates/xtask/src/w07.rs" {
        return Ok(physical.to_vec());
    }
    need(
        physical.len() == 42023
            && digest(physical)
                == "55c93c8914529eb5c26df0943068b6fd97200f67c288f63bbafea6033729812c",
        "#984 exact physical W07 verifier",
    )?;
    let inverse_row = serde_json::json!({
        "current": {
            "sha256": "55c93c8914529eb5c26df0943068b6fd97200f67c288f63bbafea6033729812c",
            "bytes": 42023,
            "mode": "0644",
        },
        "prior": {
            "sha256": "4cc2a95645fa639d0873ea1a8803693d63eef074782f41c54540ea04632e6916",
            "bytes": 41464,
            "mode": "0644",
        },
        "edits": [
            {
                "at": 854,
                "remove_utf8": "const REGISTRY_SHA: &str = \"a651a9d36c1d5409edbcb7d79a44ac599468ca493fdd735982bb1d1894e4461d\";",
                "insert_utf8": "const REGISTRY_SHA: &str = \"4d9cb197718db1d06086ee1557f1eb4953bf53b9938eb4bce41da762f70ad1a7\";",
            },
            {
                "at": 10275,
                "remove_utf8": "",
                "insert_utf8": "    // #984 adds exact real-adapter MCP/HTTP suites; all historical W07 suites\n    // and source pins remain unchanged except this reviewed T06 registrar.\n    if expected[\"sources\"][\"crates/xtask/src/t06.rs\"]\n        != \"be30918a7ac4365b2538b58fd1c3c933e6b2bea96d6222d267c4a87d29e413e0\"\n    {\n        return Err(\"W07 original T06 registrar pin changed\".into());\n    }\n    expected[\"sources\"][\"crates/xtask/src/t06.rs\"] =\n        Value::String(\"00a0a0ba122cd15da453cad72a025750e476db71d7ff327bef5b8646ade4cdd7\".into());\n\n",
            },
            {
                "at": 39511,
                "remove_utf8": "",
                "insert_utf8": "            \"crates/xtask/src/t06.rs\",\n",
            },
        ],
    });
    inverse(&inverse_row, physical, "0644", 3)
}

const O04_MAIN_PATH: &str = "crates/xtask/src/main.rs";
const O04_MAIN_PHYSICAL_BYTES: usize = 48542;
const O04_MAIN_PHYSICAL_SHA: &str =
    "d6e6bf437e89b9c42bc716435b7b9e76fd3fd977077be992d8a6e41172297270";
const O04_MAIN_PREDECESSOR_BYTES: usize = 48282;
const O04_MAIN_PREDECESSOR_SHA: &str =
    "a10badc17af803c073c22ff14d45ee5419f525e7cbc24857e18201cef9be5c20";
/// Strict pure inverse for the single O04 readiness() target change.
/// Call only after a caller has admitted this physical source at its own boundary.
fn readiness_main_predecessor(path: &str, physical: &[u8]) -> Result<Vec<u8>> {
    if path != O04_MAIN_PATH {
        return Ok(physical.to_vec());
    }
    need(
        physical.len() == O04_MAIN_PHYSICAL_BYTES && digest(physical) == O04_MAIN_PHYSICAL_SHA,
        "O04 readiness main physical identity",
    )?;
    const AFTER: &str = "    command(\n        root,\n        \"cargo\",\n        &[\n            \"build\",\n            \"--locked\",\n            \"-p\",\n            \"ssx-server\",\n            \"--example\",\n            \"foundation_readiness\",\n        ],\n        records,\n    )?;\n    let binary = root.join(\"target/debug/examples/foundation_readiness\");\n";
    const BEFORE: &str = "    let binary = root.join(\"target/debug/ssx-server\");\n";
    let current = std::str::from_utf8(physical).map_err(|e| e.to_string())?;
    need(
        current.matches(AFTER).count() == 1,
        "O04 readiness edit is unique",
    )?;
    let predecessor = current.replacen(AFTER, BEFORE, 1);
    need(
        predecessor.len() == O04_MAIN_PREDECESSOR_BYTES
            && digest(predecessor.as_bytes()) == O04_MAIN_PREDECESSOR_SHA,
        "O04 readiness exact predecessor identity",
    )?;
    need(
        predecessor.replacen(BEFORE, AFTER, 1).as_bytes() == physical,
        "O04 readiness full forward reconstruction",
    )?;
    Ok(predecessor.into_bytes())
}

fn accepted_current(root: &Path, path: &str, physical: &[u8], opened_mode: u32) -> Result<Vec<u8>> {
    let readiness = readiness_main_predecessor(path, physical)?;
    let issue903 = if path == "docs/rust-rewrite/a06/source-amendments/shared-successor.rs" {
        super::issue903_config_successor::prior(root, path, &readiness, opened_mode)?
    } else {
        readiness
    };
    let upstream = if path == "crates/xtask/src/main.rs" {
        super::upstream_contracts_successor::frame(path, &issue903, 0o644)?
    } else if path == "docs/rust-rewrite/a06/source-amendments/shared-successor.rs" {
        super::rmcp_historical_operand(path, &issue903, "0644")?
            .ok_or("RMCP shared source reader row absent")?
    } else {
        issue903
    };
    let registered = pre_t03_registration(path, &upstream)?;
    let logical = if portal_source_successor::owns(path) {
        portal_source_successor::prior(root, path, &registered)?
    } else {
        registered
    };
    let health = pre_health_f01(path, &logical)?;
    let w07 = pre_984_w07(path, &health)?;
    pre_t08_registration(path, &w07)
}
// Exact additive T08 registration precedes the unchanged accepted CLI/W08 join.
// This is a closed three-span current-source amendment, not an alternate root.
fn pre_t08_registration(path: &str, physical: &[u8]) -> Result<Vec<u8>> {
    if path != "crates/xtask/src/main.rs" {
        return Ok(physical.to_vec());
    }
    need(
        physical.len() == 42077
            && digest(physical)
                == "dbce267dc183e0f092eb880f9600676d217ca6b4e8f2ccc39bf7baf322080ceb",
        "T08 exact physical main registration",
    )?;
    let frames: [(&str, &str); 3] = [
        (
            "ent;\nmod t01;\nmod t02;\nmod t04;\nmod t05;\nmod t06;\nmod t08a;\nmod t08a_child;\npub(crate) use a13::",
            "ent;\nmod t01;\nmod t02;\nmod t04;\nmod t05;\nmod t06;\nmod t08;\nmod t08a;\nmod t08a_child;\npub(crate) use a13::",
        ),
        (
            "\"T09\" => t09::check(root, records),\n        \"T08A\" => t08a::check(root, records),\n        \"T04\" ",
            "\"T09\" => t09::check(root, records),\n        \"T08\" => t08::check(root, records),\n        \"T08A\" => t08a::check(root, records),\n        \"T04\" ",
        ),
        (
            "e = a08::report_scope(&records);\n    let scope = if id == \"T08A\" {\n        \"standalone native ex",
            "e = a08::report_scope(&records);\n    let scope = if id == \"T08\" {\n        \"native default/installed CLI against separate production HTTP/service/npm/private-Valkey qualification processes; finite17 integration cases and O04 artifact handoff; no production startup, provider or release/deployment claim\"\n    } else if id == \"T08A\" {\n        \"standalone native ex",
        ),
    ];
    let current = std::str::from_utf8(physical).map_err(|e| e.to_string())?;
    let mut prior = current.to_owned();
    for (before, after) in frames {
        need(
            prior.matches(after).count() == 1,
            "T08 unique inverse registration span",
        )?;
        prior = prior.replacen(after, before, 1);
    }
    need(
        prior.len() == 41759
            && digest(prior.as_bytes())
                == "7aaacf8aaafda17fbc676f6344720197b77be3be583882bf8d4fff2ac6695bd6",
        "T08 exact pre-registration main",
    )?;
    let mut forward = prior.clone();
    for (before, after) in frames {
        need(
            forward.matches(before).count() == 1,
            "T08 unique forward registration span",
        )?;
        forward = forward.replacen(before, after, 1);
    }
    need(
        forward.as_bytes() == physical,
        "T08 complete forward registration",
    )?;
    Ok(prior.into_bytes())
}
fn interpret(
    doc: &Value,
    proof_root: &Path,
    path: &str,
    physical: &[u8],
    opened_mode: u32,
    mode: &str,
    parent: Parent,
) -> Result<Vec<u8>> {
    let logical = accepted_current(proof_root, path, physical, opened_mode)?;
    let physical = logical.as_slice();
    scope(doc)?;
    let index = ROWS
        .iter()
        .position(|row| row.0 == path)
        .ok_or("unlisted join path")?;
    let row = &doc["rows"][index];
    // Both complete inverses and independent forwards run before either result.
    let cli = inverse(&row["cli"], physical, mode, ROWS[index].1)?;
    let main = inverse(&row["main"], physical, mode, ROWS[index].2)?;
    Ok(match parent {
        Parent::Cli => cli,
        Parent::Main => main,
    })
}
/// Exact physical source admission before any logical parent frame is exposed.
pub(crate) fn project(root: &Path, path: &str, supplied: &[u8], parent: Parent) -> Result<Vec<u8>> {
    project_at(root, root, path, supplied, parent)
}
/// Validate fixture-owned physical files while keeping historical Git proof at `proof_root`.
pub(crate) fn project_at(
    physical_root: &Path,
    proof_root: &Path,
    path: &str,
    supplied: &[u8],
    parent: Parent,
) -> Result<Vec<u8>> {
    need(owns(path), "unlisted physical join path")?;
    let (physical, opened_mode) = super::bounded_read(physical_root, path, 1048576)?;
    #[cfg(unix)]
    let mode = {
        need(
            opened_mode == 0o644,
            "opened source mode must be regular0644",
        )?;
        "0644"
    };
    #[cfg(not(unix))]
    let mode = {
        let _ = opened_mode;
        source_mode(physical_root, path)?
    };
    need(
        physical == supplied,
        "join supplied buffer is not physical current",
    )?;
    interpret(
        &capsule(physical_root)?,
        proof_root,
        path,
        &physical,
        opened_mode,
        mode,
        parent,
    )
}
/// Same controls are reached by owning CLI and W08 composition routes.
pub(crate) fn controls(root: &Path) -> Result<()> {
    let doc = capsule(root)?;
    for (index, (path, cli_count, main_count)) in ROWS.iter().enumerate() {
        let (physical, opened_mode) = super::bounded_read(root, path, 1048576)?;
        #[cfg(unix)]
        need(
            opened_mode == 0o644,
            "opened source mode must be regular0644",
        )?;
        let logical = accepted_current(root, path, &physical, opened_mode)?;
        if *path == "crates/xtask/src/main.rs" {
            let readiness = readiness_main_predecessor(path, &physical)?;
            need(
                readiness_main_predecessor(path, &readiness).is_err(),
                "O04 readiness predecessor cannot masquerade as physical current",
            )?;
            let mut changed_readiness = physical.clone();
            changed_readiness[0] ^= 1;
            need(
                readiness_main_predecessor(path, &changed_readiness).is_err(),
                "O04 readiness inverse rejects changed physical main",
            )?;
            let upstream = super::upstream_contracts_successor::frame(path, &readiness, 0o644)?;
            let registered = pre_t03_registration(path, &upstream)?;
            let health = pre_health_f01(path, &registered)?;
            need(
                pre_t03_registration(path, &registered).is_err(),
                "pre-T03 frame substituted as physical registration",
            )?;
            need(
                pre_t08_registration(path, &health)? == logical,
                "exact pre-health frame reaches existing registration",
            )?;
            need(
                pre_health_f01(path, &health).is_err(),
                "pre-health frame substituted as physical registration",
            )?;
            need(
                accepted_current(root, path, &logical, opened_mode).is_err(),
                "pre-T08 frame substituted as physical registration",
            )?;
        }
        for (name, parent, count, other) in [
            ("cli", Parent::Cli, *cli_count, "main"),
            ("main", Parent::Main, *main_count, "cli"),
        ] {
            let prior = project(root, path, &physical, parent)?;
            let row = &doc["rows"][index][name];
            need(
                inverse(row, &logical, "0644", count)? == prior,
                "pure outer positive before controls",
            )?;
            let commit = text(&row["prior"], "commit")?;
            let git = Command::new("git")
                .args(["show", &format!("{commit}:{path}")])
                .current_dir(root)
                .output()
                .map_err(|e| e.to_string())?;
            let tree = Command::new("git")
                .args(["ls-tree", commit, "--", path])
                .current_dir(root)
                .output()
                .map_err(|e| e.to_string())?;
            need(
                git.status.success()
                    && git.stdout == prior
                    && tree.status.success()
                    && tree.stdout
                        == format!("100644 blob {}\t{path}\n", text(&row["prior"], "git_blob")?)
                            .as_bytes(),
                "actual exact parent Git bytes/mode/blob",
            )?;
            need(
                prior != physical && project(root, path, &prior, parent).is_err(),
                "parent substituted as physical current",
            )?;
            let mut changed = physical.clone();
            changed.push(0);
            need(
                project(root, path, &changed, parent).is_err(),
                "changed supplied physical bytes",
            )?;
            for mode in ["0600", "0755", "4644"] {
                need(
                    interpret(&doc, root, path, &physical, opened_mode, mode, parent).is_err(),
                    "outer wrong mode",
                )?;
            }
            for mutation in 0..4 {
                let mut bad = doc.clone();
                let edits = bad["rows"][index][name]["edits"]
                    .as_array_mut()
                    .ok_or("outer edit array")?;
                match mutation {
                    0 => {
                        edits.pop();
                    }
                    1 => {
                        edits.push(edits[0].clone());
                    }
                    2 => edits[0]["at"] = serde_json::json!(usize::MAX),
                    _ => edits[0]["insert_utf8"] = serde_json::json!("changed"),
                }
                need(
                    interpret(&bad, root, path, &physical, opened_mode, "0644", parent).is_err(),
                    "outer missing/duplicate/moved/changed span",
                )?;
            }
            let mut unselected = doc.clone();
            unselected["rows"][index][other]["prior"]["sha256"] = serde_json::json!("changed");
            need(
                interpret(
                    &unselected,
                    root,
                    path,
                    &physical,
                    opened_mode,
                    "0644",
                    parent,
                )
                .is_err(),
                "unselected endpoint must also authenticate",
            )?;
        }
    }
    for mutation in 0..4 {
        let mut bad = doc.clone();
        match mutation {
            0 => {
                bad["rows"].as_array_mut().ok_or("rows")?.pop();
            }
            1 => {
                let row = bad["rows"][0].clone();
                bad["rows"].as_array_mut().ok_or("rows")?.push(row);
            }
            2 => bad["rows"][0]["path"] = serde_json::json!("unlisted"),
            _ => bad["parents"]["main"] = serde_json::json!(CLI_PARENT),
        }
        need(
            scope(&bad).is_err(),
            "outer missing/extra/path/parent scope rejected",
        )?;
    }
    need(
        project(root, "unlisted", b"", Parent::Cli).is_err(),
        "unlisted physical source rejected",
    )
}
