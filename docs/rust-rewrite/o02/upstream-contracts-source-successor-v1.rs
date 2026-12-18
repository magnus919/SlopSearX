//! Exact O02 additive frame before the unchanged T08A historical custody chains.
//! `frame` proves bytes only; callers retain physical read/mode authority.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Component, Path},
    process::Command,
};
type Result<T> = std::result::Result<T, String>;
const PATH: &str = "docs/rust-rewrite/o02/UPSTREAM_CONTRACTS_SOURCE_SUCCESSOR.json";
const RAW: &[u8] = include_bytes!("UPSTREAM_CONTRACTS_SOURCE_SUCCESSOR.json");
const SHA: &str = "7c2a0024e2d1d3abe37ab6e49337e9fcfd989c406c3bf154c6a7b44e29ed534b";
const BASE: &str = "661af83a1b95a3e7873cfda99c05d0fb6a02fe0a";
const SCOPE: &str = "Two exact additive upstream-contracts dispatcher and dependency insertions per path; reconstruct accepted main and lock before unchanged historical custody. No historical acceptance or runtime qualification is conferred.";
pub(crate) const LOCK_BYTES: usize = 94340;
pub(crate) const LOCK_SHA: &str =
    "fcc6f4375b5f967d6a1d96172a0707438957e95fbddd83a502105bf5fede4847";
struct Pin {
    path: &'static str,
    current_bytes: usize,
    current_sha: &'static str,
    prior_bytes: usize,
    prior_sha: &'static str,
    prior_blob: &'static str,
}
const PINS: [Pin; 2] = [
    Pin {
        path: "Cargo.lock",
        current_bytes: LOCK_BYTES,
        current_sha: LOCK_SHA,
        prior_bytes: 94314,
        prior_sha: "89545e8f75650c1d83c7aa5a36c92bc878184cf87cf42d3d0e93b2acc0a1ccd7",
        prior_blob: "46165dce1a345c7608b3d1ee6dfd249233e6e973",
    },
    Pin {
        path: "crates/xtask/src/main.rs",
        current_bytes: 45733,
        current_sha: "d1375df4b4210f8ac4f8b6c62b65c8d1c72531f70fe5ef593c556fa0c454bb91",
        prior_bytes: 45399,
        prior_sha: "8552ffd6647bca01c89cba514bb297d00ccfaca8ce4a656ef505222349012e36",
        prior_blob: "5e9e83d404bb649051c50b604ad2f1b267e211ab",
    },
];
fn need(ok: bool, reason: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(format!("O02 upstream source successor: {reason}"))
    }
}
fn digest(raw: &[u8]) -> String {
    Sha256::digest(raw)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn keys(value: &Value, expected: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.len() == expected.len() && expected.iter().all(|k| o.contains_key(*k)))
}
fn scope(doc: &Value) -> Result<()> {
    need(
        keys(doc, &["schema", "baseline", "scope", "rows"])
            && doc["schema"] == "O02_UPSTREAM_CONTRACTS_SOURCE_SUCCESSOR_V1"
            && doc["baseline"] == BASE
            && doc["scope"] == SCOPE
            && doc["rows"]
                .as_array()
                .is_some_and(|rows| rows.len() == PINS.len()),
        "closed capsule header/two-path scope",
    )?;
    for (pin, row) in PINS.iter().zip(doc["rows"].as_array().ok_or("O02 rows")?) {
        need(
            keys(
                row,
                &["path", "prior", "prior_git_blob", "current", "edits"],
            ) && row["path"] == pin.path
                && row["prior"]
                    == json!({"bytes":pin.prior_bytes,"sha256":pin.prior_sha,"mode":"0644"})
                && row["prior_git_blob"] == pin.prior_blob
                && row["current"]
                    == json!({"bytes":pin.current_bytes,"sha256":pin.current_sha,"mode":"0644"})
                && row["edits"]
                    .as_array()
                    .is_some_and(|edits| edits.len() == 2),
            "closed ordered path/material/blob/two-edit row",
        )?;
        for edit in row["edits"].as_array().ok_or("O02 edits")? {
            need(
                keys(edit, &["at", "remove_utf8", "insert_utf8"])
                    && edit["at"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .is_some()
                    && edit["remove_utf8"] == ""
                    && edit["insert_utf8"].as_str().is_some_and(|s| !s.is_empty()),
                "closed additive typed span",
            )?;
        }
    }
    Ok(())
}
fn decode(raw: &[u8]) -> Result<Value> {
    need(
        raw == RAW && digest(raw) == SHA,
        "compiled capsule bytes/hash",
    )?;
    let doc: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    scope(&doc)?;
    Ok(doc)
}
fn inverse(pin: &Pin, row: &Value, current: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644 && current.len() == pin.current_bytes && digest(current) == pin.current_sha,
        "exact current bytes/hash/mode",
    )?;
    need(
        keys(
            row,
            &["path", "prior", "prior_git_blob", "current", "edits"],
        ) && row["path"] == pin.path
            && row["prior"]
                == json!({"bytes":pin.prior_bytes,"sha256":pin.prior_sha,"mode":"0644"})
            && row["prior_git_blob"] == pin.prior_blob
            && row["current"]
                == json!({"bytes":pin.current_bytes,"sha256":pin.current_sha,"mode":"0644"}),
        "exact inverse caller tuple",
    )?;
    let edits = row["edits"].as_array().ok_or("O02 edits missing")?;
    need(edits.len() == 2, "exact two additive spans")?;
    let mut prior = Vec::with_capacity(pin.prior_bytes);
    let (mut old_cursor, mut cursor) = (0usize, 0usize);
    let mut previous = None;
    for edit in edits {
        need(
            keys(edit, &["at", "remove_utf8", "insert_utf8"]) && edit["remove_utf8"] == "",
            "closed insertion fields",
        )?;
        let at = edit["at"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("O02 span offset")?;
        need(
            previous.is_none_or(|old| at > old),
            "strict ordered unique offsets",
        )?;
        let inserted = edit["insert_utf8"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("O02 nonempty span")?
            .as_bytes();
        let unchanged = at.checked_sub(old_cursor).ok_or("O02 overlapping span")?;
        let end = cursor.checked_add(unchanged).ok_or("O02 prefix overflow")?;
        prior.extend_from_slice(
            current
                .get(cursor..end)
                .ok_or("O02 prefix outside source")?,
        );
        let next = end
            .checked_add(inserted.len())
            .ok_or("O02 insertion overflow")?;
        need(
            current.get(end..next) == Some(inserted),
            "exact inserted bytes",
        )?;
        old_cursor = at;
        cursor = next;
        previous = Some(at);
    }
    prior.extend_from_slice(current.get(cursor..).ok_or("O02 suffix outside source")?);
    need(
        prior.len() == pin.prior_bytes && digest(&prior) == pin.prior_sha,
        "exact accepted predecessor bytes/hash",
    )?;
    let mut forward = Vec::with_capacity(current.len());
    let mut cursor = 0usize;
    for edit in edits {
        let at = edit["at"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("O02 forward offset")?;
        forward.extend_from_slice(prior.get(cursor..at).ok_or("O02 forward ordered prefix")?);
        forward.extend_from_slice(
            edit["insert_utf8"]
                .as_str()
                .ok_or("O02 forward insertion")?
                .as_bytes(),
        );
        cursor = at;
    }
    forward.extend_from_slice(prior.get(cursor..).ok_or("O02 forward suffix")?);
    need(forward == current, "complete forward reconstruction")?;
    Ok(prior)
}
const QUALIFICATION_MAIN_BYTES: usize = 46663;
const QUALIFICATION_MAIN_SHA: &str =
    "0eae1d6ada27e01be97bcf41c71b2206e499e27ed932d1259a304de4c9c6efb6";
const PRIOR_QUALIFICATION_MAIN_BYTES: usize = 45996;
const PRIOR_QUALIFICATION_MAIN_SHA: &str =
    "15123e0c22a41d3cfaf3a7be88e3bdff56332fbab69e08f19d17df6f3679fbcb";
const FOUNDATION_HANDOFF: &str = r###"            // The prerequisites partition owns the xtask tests.
            let mut test_args = vec![
                "test",
                "--locked",
                "--workspace",
                "--exclude",
                "xtask",
                "--features",
                "ssx-cli-hyper/full,ssx-cli-hyper/source-client-framing",
            ];
            if let Some(mode) = std::env::var_os("SSX_FOUNDATION_A13_HANDOFF") {
                if mode != "1" || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
                    return Err("A13 handoff requires the hosted Foundation workflow".into());
                }
                // The Foundation aggregate requires the matching A13 receipts.
                test_args.extend([
                    "--",
                    "--exact",
                    "--skip",
                    "source_inventory_is_closed_and_bound_without_original_execution",
                    "--skip",
                    "hibp_static_source_inventory_closed",
                    "--skip",
                    "intelx_static_source_inventory_closed",
                ]);
            }
            command(root, "cargo", &test_args, records)?;
"###;
const PRIOR_FOUNDATION_TEST: &str = r###"            // xtask unit tests are run by the outer workspace gate; excluding this package prevents recursive invocation.
            command(
                root,
                "cargo",
                &[
                    "test",
                    "--locked",
                    "--workspace",
                    "--exclude",
                    "xtask",
                    "--features",
                    "ssx-cli-hyper/full,ssx-cli-hyper/source-client-framing",
                ],
                records,
            )?;
"###;

const SNAPSHOT_BATCH_MAIN_BYTES: usize = 47874;
const SNAPSHOT_BATCH_MAIN_SHA: &str =
    "dab6a82ff6f6d0c85112eda05e13ca46c640825a9b0a9d274d2f5eccf24adc53";
const T07_MAIN_BYTES: usize = 48180;
const T07_MAIN_SHA: &str = "0c43fa5336a3835d34c0715489f1b612e977e1716310b56c4b436e8476c6387c";
const T07_MAIN_SPANS: [&str; 3] = [
    "mod t07;\n",
    "        \"T07\" => t07::check(root, records),\n",
    "    } else if id == \"T07\" {\n        \"source-bound direct/gateway MCP surface parity, error envelopes and cancellation/session lifecycle; installed Apple Silicon public-root HTTPS is separately bound to its exact binary and source revision in hosted CI\"\n",
];
const SNAPSHOT_BATCH_SPANS: [(&str, &str); 2] = [
    (
        r###"    let mut sources = Vec::new();
    for path in paths.split('\0').filter(|p| !p.is_empty()).filter(|p| {
"###,
        r###"    let in_scope = |p: &&str| {
"###,
    ),
    (
        r###"    }) {
        let hash = command(root, "git", &["hash-object", "--", path], records)?;
        sources.push(json!({"path":path,"git_blob":hash.trim()}));
"###,
        r###"    };
    let mut paths = paths
        .split('\0')
        .filter(|p| !p.is_empty())
        .filter(in_scope)
        .peekable();

    const MAX_PATHS: usize = 128;
    // Leave room for Git arguments and platform command-line quoting.
    const MAX_PATH_BYTES: usize = 12 * 1024;
    let mut sources = Vec::new();
    while let Some(path) = paths.next() {
        let mut args = vec!["hash-object", "--", path];
        let mut path_bytes = path.len() + 1;
        while args.len() - 2 < MAX_PATHS {
            let Some(path) = paths.next_if(|path| path_bytes + path.len() < MAX_PATH_BYTES) else {
                break;
            };
            path_bytes += path.len() + 1;
            args.push(path);
        }

        let output = command(root, "git", &args, records)?;
        let mut hashes = output.lines();
        for path in &args[2..] {
            let hash = hashes
                .next()
                .filter(|hash| {
                    matches!(hash.len(), 40 | 64)
                        && hash
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
                .ok_or("source snapshot Git hash missing or malformed")?;
            sources.push(json!({"path":path,"git_blob":hash}));
        }
        if hashes.next().is_some() {
            return Err("source snapshot Git returned extra hashes".into());
        }
"###,
    ),
];

const O04_GATE_MAIN_BYTES: usize = 49620;
const O04_GATE_MAIN_SHA: &str = "5cb03d1c6856045fa25bbb2954ffc7218724dd1603c55e625c54b603765583ab";
fn o04_gate_main_prior(physical: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644
            && physical.len() == O04_GATE_MAIN_BYTES
            && digest(physical) == O04_GATE_MAIN_SHA,
        "exact O04 gate registration main bytes/hash/mode",
    )?;
    let mut prior = std::str::from_utf8(physical)
        .map_err(|error| error.to_string())?
        .to_owned();
    for extra in [
        "mod o04;\n",
        "        \"O04\" => o04::check(root, records),\n",
        "id == \"O04\" {\n        o04::SCOPE\n    } else if ",
    ] {
        need(
            prior.matches(extra).count() == 1,
            "exact O04 gate main registration span",
        )?;
        prior = prior.replacen(extra, "", 1);
    }
    need(
        prior.len() == G04_MAIN_BYTES && digest(prior.as_bytes()) == G04_MAIN_SHA,
        "O04 gate registration reconstructs exact G04 main",
    )?;
    Ok(prior.into_bytes())
}

const G04_MAIN_BYTES: usize = 49520;
const G04_MAIN_SHA: &str = "ec6835d4c3d59df39697a11ab0069f4fa34b0fabf4508aa64362843b6f3ac5cb";
const G04_MAIN_SPANS: [(&str, &str); 5] = [
    ("mod f15;\nmod o01;", "mod f15;\nmod g04;\nmod o01;"),
    (
        "        \"F15\" => f15::check(root, records),\n        \"F03\" => {",
        "        \"F15\" => f15::check(root, records),\n        \"G04\" => g04::check(root, records),\n        \"F03\" => {",
    ),
    (
        "    } else if id == \"O05\" {\n",
        "    } else if id == \"G04\" {\n        \"private research and snapshot rollback rehearsal with exclusive writer, expiry and refusal controls. Full migration qualification remains incomplete\"\n    } else if id == \"O05\" {\n",
    ),
    (
        "    let a08_scope = a08::report_scope(&records);",
        "    result = match id {\n        \"G04\" => partial_evidence::finish(result, &mut records, g04::INCOMPLETE),\n        \"O05\" => partial_evidence::finish(result, &mut records, o05::INCOMPLETE),\n        _ => result,\n    };\n    let a08_scope = a08::report_scope(&records);",
    ),
    (
        "mod o06;\nmod replay;",
        "mod o06;\nmod partial_evidence;\nmod replay;",
    ),
];
fn g04_main_prior(current: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644 && current.len() == G04_MAIN_BYTES && digest(current) == G04_MAIN_SHA,
        "exact G04 registration main bytes/hash/mode",
    )?;
    let mut prior = std::str::from_utf8(current)
        .map_err(|error| error.to_string())?
        .to_owned();
    for (before, after) in G04_MAIN_SPANS {
        need(prior.matches(after).count() == 1, "exact G04 main span")?;
        prior = prior.replacen(after, before, 1);
    }
    need(
        prior.len() == O05_MAIN_BYTES && digest(prior.as_bytes()) == O05_MAIN_SHA,
        "G04 registration reconstructs exact O05 main",
    )?;
    let mut forward = prior.clone();
    for (before, after) in G04_MAIN_SPANS {
        need(
            forward.matches(before).count() == 1,
            "exact G04 predecessor span",
        )?;
        forward = forward.replacen(before, after, 1);
    }
    need(
        forward.as_bytes() == current,
        "complete G04 registration reconstruction",
    )?;
    Ok(prior.into_bytes())
}

const O05_MAIN_BYTES: usize = 49042;
const O05_MAIN_SHA: &str = "09a1ddcef07357b96970589027201169f216aa6259d8b2d2d3192bedaab87c82";
const O05_MAIN_SPANS: [(&str, &str); 3] = [
    ("mod o03;\nmod o06;\n", "mod o03;\nmod o05;\nmod o06;\n"),
    (
        "        \"O03\" => o03::check(root, records),\n        \"O06\"",
        "        \"O03\" => o03::check(root, records),\n        \"O05\" => o05::check(root, records),\n        \"O06\"",
    ),
    (
        "    } else if id == \"O06\" {\n",
        "    } else if id == \"O05\" {\n        \"scoped Python-free native test replacement and exact residual source inventory. Full qualification remains incomplete\"\n    } else if id == \"O06\" {\n",
    ),
];
fn o05_main_prior(current: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644 && current.len() == O05_MAIN_BYTES && digest(current) == O05_MAIN_SHA,
        "exact O05 registration main bytes/hash/mode",
    )?;
    let mut prior = std::str::from_utf8(current)
        .map_err(|error| error.to_string())?
        .to_owned();
    for (before, after) in O05_MAIN_SPANS {
        need(prior.matches(after).count() == 1, "exact O05 main span")?;
        prior = prior.replacen(after, before, 1);
    }
    need(
        prior.len() == W10_MAIN_BYTES && digest(prior.as_bytes()) == W10_MAIN_SHA,
        "O05 registration reconstructs exact W10 main",
    )?;
    let mut forward = prior.clone();
    for (before, after) in O05_MAIN_SPANS {
        need(
            forward.matches(before).count() == 1,
            "exact O05 predecessor span",
        )?;
        forward = forward.replacen(before, after, 1);
    }
    need(
        forward.as_bytes() == current,
        "complete O05 registration reconstruction",
    )?;
    Ok(prior.into_bytes())
}

const W10_MAIN_BYTES: usize = 48833;
const W10_MAIN_SHA: &str = "9a06b2d344a7482710ef1853761e5906e7867aa8113d832f7116fd2374d5d40c";
const W10_MAIN_SPANS: [(&str, &str); 3] = [
    ("mod w09;\nmod w11;\n", "mod w09;\nmod w10;\nmod w11;\n"),
    (
        "        \"W09\" => w09::check(root, records),\n        \"W11\" => w11::check(root, records),\n",
        "        \"W09\" => w09::check(root, records),\n        \"W10\" => w10::check(root, records),\n        \"W11\" => w11::check(root, records),\n",
    ),
    (
        "    } else if id == \"W09\" {\n        w09::scope()\n",
        "    } else if id == \"W10\" {\n        \"first W10 saved-search slice only: T09 direct TLS identity, real tenant-bound Valkey control and replay, locked Chromium keyboard journey; other workflow families and final W10 acceptance remain open\"\n    } else if id == \"W09\" {\n        w09::scope()\n",
    ),
];
fn w10_main_prior(current: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644 && current.len() == W10_MAIN_BYTES && digest(current) == W10_MAIN_SHA,
        "exact W10 registration main bytes/hash/mode",
    )?;
    let text = std::str::from_utf8(current).map_err(|error| error.to_string())?;
    let mut prior = text.to_owned();
    for (before, after) in W10_MAIN_SPANS {
        need(prior.matches(after).count() == 1, "exact W10 main span")?;
        prior = prior.replacen(after, before, 1);
    }
    need(
        prior.len() == O04_MAIN_PHYSICAL_BYTES && digest(prior.as_bytes()) == O04_MAIN_PHYSICAL_SHA,
        "W10 registration reconstructs the exact O04 readiness main",
    )?;
    let mut forward = prior.clone();
    for (before, after) in W10_MAIN_SPANS {
        need(
            forward.matches(before).count() == 1,
            "exact W10 predecessor span",
        )?;
        forward = forward.replacen(before, after, 1);
    }
    need(
        forward.as_bytes() == current,
        "complete W10 registration reconstruction",
    )?;
    Ok(prior.into_bytes())
}

const W09_MAIN_BYTES: usize = 48282;
const W09_MAIN_SHA: &str = "a10badc17af803c073c22ff14d45ee5419f525e7cbc24857e18201cef9be5c20";

const O04_MAIN_PHYSICAL_BYTES: usize = 48542;
const O04_MAIN_PHYSICAL_SHA: &str =
    "d6e6bf437e89b9c42bc716435b7b9e76fd3fd977077be992d8a6e41172297270";
// Preserve W09's exact current source after moving the F03 readiness probe.
fn readiness_main_prior(physical: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644
            && physical.len() == O04_MAIN_PHYSICAL_BYTES
            && digest(physical) == O04_MAIN_PHYSICAL_SHA,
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
        predecessor.len() == W09_MAIN_BYTES && digest(predecessor.as_bytes()) == W09_MAIN_SHA,
        "O04 readiness exact predecessor identity",
    )?;
    need(
        predecessor.replacen(BEFORE, AFTER, 1).as_bytes() == physical,
        "O04 readiness full forward reconstruction",
    )?;
    Ok(predecessor.into_bytes())
}

fn w09_main_prior(current: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644 && current.len() == W09_MAIN_BYTES && digest(current) == W09_MAIN_SHA,
        "exact W09 registration main bytes/hash/mode",
    )?;
    let mut prior = std::str::from_utf8(current)
        .map_err(|error| error.to_string())?
        .to_owned();
    for insertion in [
        "mod w09;\n",
        "        \"W09\" => w09::check(root, records),\n",
        "    } else if id == \"W09\" {\n        w09::scope()\n",
    ] {
        need(prior.matches(insertion).count() == 1, "exact W09 main span")?;
        prior = prior.replacen(insertion, "", 1);
    }
    need(
        prior.len() == T07_MAIN_BYTES && digest(prior.as_bytes()) == T07_MAIN_SHA,
        "W09 registration reconstructs the exact T07 main",
    )?;
    Ok(prior.into_bytes())
}

fn t07_main_prior(current: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644 && current.len() == T07_MAIN_BYTES && digest(current) == T07_MAIN_SHA,
        "exact T07 registration main bytes/hash/mode",
    )?;
    let mut prior = std::str::from_utf8(current)
        .map_err(|e| e.to_string())?
        .to_owned();
    for insertion in T07_MAIN_SPANS {
        need(prior.matches(insertion).count() == 1, "exact T07 main span")?;
        prior = prior.replacen(insertion, "", 1);
    }
    need(
        prior.len() == SNAPSHOT_BATCH_MAIN_BYTES
            && digest(prior.as_bytes()) == SNAPSHOT_BATCH_MAIN_SHA,
        "T07 registration reconstructs the exact snapshot batching main",
    )?;
    Ok(prior.into_bytes())
}

fn snapshot_batch_prior(current: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644
            && current.len() == SNAPSHOT_BATCH_MAIN_BYTES
            && digest(current) == SNAPSHOT_BATCH_MAIN_SHA,
        "exact source snapshot batching main bytes/hash/mode",
    )?;
    let mut prior = std::str::from_utf8(current)
        .map_err(|e| e.to_string())?
        .to_owned();
    for (before, after) in SNAPSHOT_BATCH_SPANS {
        need(
            prior.matches(after).count() == 1,
            "exact snapshot batching span",
        )?;
        prior = prior.replacen(after, before, 1);
    }
    need(
        prior.len() == QUALIFICATION_MAIN_BYTES
            && digest(prior.as_bytes()) == QUALIFICATION_MAIN_SHA,
        "snapshot batching reconstructs the exact Foundation qualification main",
    )?;
    let mut forward = prior.clone();
    for (before, after) in SNAPSHOT_BATCH_SPANS {
        need(
            forward.matches(before).count() == 1,
            "exact serial snapshot span",
        )?;
        forward = forward.replacen(before, after, 1);
    }
    need(
        forward.as_bytes() == current,
        "complete snapshot batching reconstruction",
    )?;
    Ok(prior.into_bytes())
}

fn qualification_prior(current: &[u8], mode: u32) -> Result<Vec<u8>> {
    need(
        mode == 0o644
            && current.len() == QUALIFICATION_MAIN_BYTES
            && digest(current) == QUALIFICATION_MAIN_SHA,
        "exact O02 qualification main bytes/hash/mode",
    )?;
    let mut prior = std::str::from_utf8(current)
        .map_err(|e| e.to_string())?
        .to_owned();
    need(
        prior.matches(FOUNDATION_HANDOFF).count() == 1,
        "exact Foundation handoff span",
    )?;
    prior = prior.replacen(FOUNDATION_HANDOFF, PRIOR_FOUNDATION_TEST, 1);
    need(
        prior.len() == PRIOR_QUALIFICATION_MAIN_BYTES
            && digest(prior.as_bytes()) == PRIOR_QUALIFICATION_MAIN_SHA,
        "Foundation handoff reconstructs the exact O02 qualification main",
    )?;
    for insertion in [
        r#"        "O02" => o06::check_operations(root, records),"#,
        r#"    } else if id == "O02" {
        "offline native health, portal smoke, upstream replay, OCI digest and promotion transaction checks; shipping assembly, registry observation and deployment remain separate""#,
    ] {
        let insertion = format!("{insertion}\n");
        need(
            prior.matches(&insertion).count() == 1,
            "exact O02 registration span",
        )?;
        prior = prior.replacen(&insertion, "", 1);
    }
    let pin = &PINS[1];
    need(
        prior.len() == pin.current_bytes && digest(prior.as_bytes()) == pin.current_sha,
        "O02 registration reconstructs the existing main frame",
    )?;
    Ok(prior.into_bytes())
}

pub(crate) fn frame(path: &str, current: &[u8], mode: u32) -> Result<Vec<u8>> {
    if path == "crates/xtask/src/main.rs" {
        let o05 = g04_main_prior(&o04_gate_main_prior(current, mode)?, mode)?;
        let readiness = w10_main_prior(&o05_main_prior(&o05, mode)?, mode)?;
        let t07 = w09_main_prior(&readiness_main_prior(&readiness, mode)?, mode)?;
        let predecessor = snapshot_batch_prior(&t07_main_prior(&t07, mode)?, mode)?;
        return historical_frame(path, &qualification_prior(&predecessor, mode)?, mode);
    }
    historical_frame(path, current, mode)
}

fn historical_frame(path: &str, current: &[u8], mode: u32) -> Result<Vec<u8>> {
    let index = PINS
        .iter()
        .position(|pin| pin.path == path)
        .ok_or("O02 unowned source path")?;
    let doc = decode(RAW)?;
    inverse(&PINS[index], &doc["rows"][index], current, mode)
}
fn confined(root: &Path, path: &str) -> Result<std::path::PathBuf> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut full = root.clone();
    let components = Path::new(path).components().collect::<Vec<_>>();
    need(!components.is_empty(), "nonempty relative source path")?;
    for (index, component) in components.iter().enumerate() {
        let Component::Normal(name) = component else {
            return Err("O02 unsafe source path component".into());
        };
        full.push(name);
        let metadata = fs::symlink_metadata(&full).map_err(|e| e.to_string())?;
        need(
            !metadata.file_type().is_symlink()
                && if index + 1 == components.len() {
                    metadata.is_file()
                } else {
                    metadata.is_dir()
                },
            "regular source with no symlink ancestors",
        )?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            need(
                metadata.file_attributes() & 0x400 == 0,
                "no Windows reparse point",
            )?;
        }
    }
    need(
        full.canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(root),
        "source confined to root",
    )?;
    Ok(full)
}
fn same_source(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    if !before.is_file() || !after.is_file() || before.len() != after.len() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        before.mode() & 0o7777 == 0o644
            && after.mode() & 0o7777 == 0o644
            && before.dev() == after.dev()
            && before.ino() == after.ino()
            && before.mtime() == after.mtime()
            && before.mtime_nsec() == after.mtime_nsec()
            && before.ctime() == after.ctime()
            && before.ctime_nsec() == after.ctime_nsec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        before.file_attributes() & 0x400 == 0
            && after.file_attributes() & 0x400 == 0
            && before.file_attributes() == after.file_attributes()
            && before.creation_time() == after.creation_time()
            && before.last_write_time() == after.last_write_time()
    }
    #[cfg(not(any(unix, windows)))]
    false
}
fn physical(root: &Path, path: &str, expected_bytes: usize) -> Result<Vec<u8>> {
    let full = confined(root, path)?;
    let before = fs::symlink_metadata(&full).map_err(|e| e.to_string())?;
    need(
        before.is_file()
            && !before.file_type().is_symlink()
            && before.len() == expected_bytes as u64
            && before.len() <= 1_048_576,
        "regular exact-size bounded physical source",
    )?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        need(before.mode() & 0o7777 == 0o644, "physical source mode0644")?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        options.custom_flags(0o400000 | 0o4000); // O_NOFOLLOW | O_NONBLOCK
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "dragonfly",
            target_os = "openbsd",
            target_os = "netbsd"
        ))]
        options.custom_flags(0x100 | 0x4); // O_NOFOLLOW | O_NONBLOCK
        #[cfg(not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "dragonfly",
            target_os = "openbsd",
            target_os = "netbsd"
        )))]
        return Err("O02 no-follow source open is not implemented for this Unix".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Open the leaf itself and deny concurrent writers/deletion while held.
        options.custom_flags(0x00200000).share_mode(0x00000001); // OPEN_REPARSE_POINT, FILE_SHARE_READ
        let out = Command::new("git")
            .args(["ls-files", "--stage", "--", path])
            .current_dir(root)
            .output()
            .map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout);
        need(
            out.status.success()
                && text.lines().count() == 1
                && text.starts_with("100644 ")
                && text.ends_with(&format!(" 0\t{path}\n")),
            "Windows exact current stage-zero Git mode/path",
        )?;
    }
    #[cfg(not(any(unix, windows)))]
    return Err("O02 source admission requires Unix or Windows".into());
    let file = options.open(&full).map_err(|e| e.to_string())?;
    let opened = file.metadata().map_err(|e| e.to_string())?;
    need(
        same_source(&before, &opened),
        "same opened regular source identity/mode",
    )?;
    let mut bytes = Vec::with_capacity(expected_bytes);
    (&file)
        .take(expected_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let after = file.metadata().map_err(|e| e.to_string())?;
    let current_full = confined(root, path)?;
    let current = fs::symlink_metadata(current_full).map_err(|e| e.to_string())?;
    need(
        bytes.len() == expected_bytes
            && same_source(&opened, &after)
            && same_source(&after, &current)
            && !current.file_type().is_symlink(),
        "descriptor/path identity unchanged after size-plus-one read",
    )?;
    Ok(bytes)
}
pub(crate) fn controls(root: &Path, admitted_lock: &[u8]) -> Result<()> {
    let runtime = physical(root, PATH, RAW.len())?;
    let doc = decode(&runtime)?;
    need(
        decode(&[RAW, b" "].concat()).is_err(),
        "altered capsule rejected",
    )?;
    for (index, pin) in PINS.iter().enumerate() {
        let actual = if pin.path == "Cargo.lock" {
            admitted_lock.to_vec()
        } else {
            let registered = physical(root, pin.path, O04_GATE_MAIN_BYTES)?;
            let physical = o04_gate_main_prior(&registered, 0o644)?;
            let mut drift = registered.clone();
            drift[0] ^= 1;
            need(
                o04_gate_main_prior(&drift, 0o644).is_err()
                    && o04_gate_main_prior(&physical, 0o644).is_err()
                    && o04_gate_main_prior(&registered, 0o755).is_err(),
                "O04 gate registration rejects altered, historical and executable main material",
            )?;
            let o05 = g04_main_prior(&physical, 0o644)?;
            let mut changed_g04 = physical.clone();
            changed_g04[0] ^= 1;
            need(
                g04_main_prior(&changed_g04, 0o644).is_err()
                    && g04_main_prior(&o05, 0o644).is_err()
                    && g04_main_prior(&physical, 0o755).is_err(),
                "G04 registration rejects altered, historical and executable main material",
            )?;
            let current = o05_main_prior(&o05, 0o644)?;
            let mut changed_o05 = o05.clone();
            changed_o05[0] ^= 1;
            need(
                o05_main_prior(&changed_o05, 0o644).is_err()
                    && o05_main_prior(&current, 0o644).is_err()
                    && o05_main_prior(&o05, 0o755).is_err(),
                "O05 registration rejects altered, historical and executable main material",
            )?;
            let opened = w10_main_prior(&current, 0o644)?;
            let mut changed_w10 = current.clone();
            changed_w10[0] ^= 1;
            need(
                w10_main_prior(&changed_w10, 0o644).is_err()
                    && w10_main_prior(&opened, 0o644).is_err()
                    && w10_main_prior(&current, 0o755).is_err(),
                "W10 registration rejects altered, historical and executable main material",
            )?;
            let w09 = readiness_main_prior(&opened, 0o644)?;
            let mut changed_readiness = opened.clone();
            changed_readiness[0] ^= 1;
            need(
                readiness_main_prior(&changed_readiness, 0o644).is_err()
                    && readiness_main_prior(&w09, 0o644).is_err()
                    && readiness_main_prior(&opened, 0o755).is_err(),
                "O04 readiness rejects altered, historical and executable main material",
            )?;
            let opened = w09;
            let physical = w09_main_prior(&opened, 0o644)?;
            let mut changed_w09 = opened.clone();
            changed_w09[0] ^= 1;
            need(
                w09_main_prior(&changed_w09, 0o644).is_err()
                    && w09_main_prior(&physical, 0o644).is_err()
                    && w09_main_prior(&opened, 0o755).is_err(),
                "W09 registration rejects altered, historical and executable main material",
            )?;
            let current = t07_main_prior(&physical, 0o644)?;
            let mut changed_t07 = physical.clone();
            changed_t07[0] ^= 1;
            need(
                t07_main_prior(&changed_t07, 0o644).is_err()
                    && t07_main_prior(&current, 0o644).is_err()
                    && t07_main_prior(&physical, 0o755).is_err(),
                "T07 registration rejects altered, historical and executable main material",
            )?;
            let serial = snapshot_batch_prior(&current, 0o644)?;
            let mut changed_snapshot = current.clone();
            changed_snapshot[0] ^= 1;
            need(
                snapshot_batch_prior(&changed_snapshot, 0o644).is_err()
                    && snapshot_batch_prior(&serial, 0o644).is_err()
                    && snapshot_batch_prior(&current, 0o755).is_err(),
                "snapshot batching rejects altered, historical and executable main material",
            )?;
            let current = serial;
            let prior = qualification_prior(&current, 0o644)?;
            let mut changed = current.clone();
            changed[0] ^= 1;
            need(
                qualification_prior(&changed, 0o644).is_err()
                    && qualification_prior(&prior, 0o644).is_err()
                    && qualification_prior(&current, 0o755).is_err(),
                "O02 registration rejects altered and historical main material",
            )?;
            prior
        };
        let row = &doc["rows"][index];
        let prior = historical_frame(pin.path, &actual, 0o644)?;
        let git = Command::new("git")
            .args(["show", &format!("{BASE}:{}", pin.path)])
            .current_dir(root)
            .output()
            .map_err(|e| e.to_string())?;
        let tree = Command::new("git")
            .args(["ls-tree", BASE, "--", pin.path])
            .current_dir(root)
            .output()
            .map_err(|e| e.to_string())?;
        need(
            git.status.success()
                && git.stdout == prior
                && tree.status.success()
                && tree.stdout
                    == format!("100644 blob {}\t{}\n", pin.prior_blob, pin.path).as_bytes(),
            "exact predecessor Git bytes/mode/blob",
        )?;
        need(
            historical_frame(pin.path, &prior, 0o644).is_err(),
            "historical predecessor rejected as current",
        )?;
        for mode in [0o600, 0o755, 0o4644] {
            need(
                historical_frame(pin.path, &actual, mode).is_err(),
                "wrong source mode rejected",
            )?;
        }
        for mutation in 0..4 {
            let mut bad = actual.clone();
            match mutation {
                0 => {
                    bad[0] ^= 1;
                }
                1 => {
                    bad.push(b'\n');
                }
                2 => {
                    bad.pop();
                }
                _ => {
                    bad.splice(0..0, b"unexpected".iter().copied());
                }
            }
            need(
                historical_frame(pin.path, &bad, 0o644).is_err(),
                "changed/truncated/appended current rejected",
            )?;
        }
        let mut shift = 0usize;
        for edit in row["edits"].as_array().ok_or("O02 control spans")? {
            let at = edit["at"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("O02 control offset")?;
            let inserted = edit["insert_utf8"]
                .as_str()
                .ok_or("O02 control insertion")?
                .as_bytes();
            let start = at.checked_add(shift).ok_or("O02 control shift")?;
            let end = start.checked_add(inserted.len()).ok_or("O02 control end")?;
            let mut missing = actual.clone();
            missing.drain(start..end);
            need(
                historical_frame(pin.path, &missing, 0o644).is_err(),
                "missing physical insertion rejected",
            )?;
            let mut duplicate = actual.clone();
            duplicate.splice(start..start, inserted.iter().copied());
            need(
                historical_frame(pin.path, &duplicate, 0o644).is_err(),
                "duplicate physical insertion rejected",
            )?;
            let mut changed = actual.clone();
            changed[start] ^= 1;
            need(
                historical_frame(pin.path, &changed, 0o644).is_err(),
                "changed physical insertion rejected",
            )?;
            shift = shift
                .checked_add(inserted.len())
                .ok_or("O02 control cumulative shift")?;
        }
        for mutation in 0..6 {
            let mut bad = row.clone();
            let edits = bad["edits"].as_array_mut().ok_or("O02 control edits")?;
            match mutation {
                0 => {
                    edits.pop();
                }
                1 => {
                    edits.push(edits[0].clone());
                }
                2 => {
                    edits.swap(0, 1);
                }
                3 => {
                    edits[0]["at"] = json!(usize::MAX);
                }
                4 => {
                    edits[0]["insert_utf8"] = json!("changed");
                }
                _ => {
                    edits[0]["at"] = json!(edits[0]["at"].as_u64().ok_or("O02 offset")? + 1);
                }
            }
            need(
                inverse(pin, &bad, &actual, 0o644).is_err(),
                "missing/duplicate/reordered/moved/changed/overflow span rejected",
            )?;
        }
        for key in ["prior_git_blob", "prior", "current", "path"] {
            let mut bad = row.clone();
            bad[key] = json!("changed");
            need(
                inverse(pin, &bad, &actual, 0o644).is_err(),
                "changed inverse authority rejected",
            )?;
        }
    }
    for mutation in 0..6 {
        let mut bad = doc.clone();
        match mutation {
            0 => {
                bad["rows"].as_array_mut().ok_or("O02 rows")?.pop();
            }
            1 => {
                let row = bad["rows"][0].clone();
                bad["rows"].as_array_mut().ok_or("O02 rows")?.push(row);
            }
            2 => {
                bad["rows"].as_array_mut().ok_or("O02 rows")?.swap(0, 1);
            }
            3 => {
                bad["baseline"] = json!("changed");
            }
            4 => {
                bad["rows"][0]["path"] = json!("unowned");
            }
            _ => {
                bad["unexpected"] = json!(true);
            }
        }
        need(scope(&bad).is_err(), "closed scope mutation rejected")?;
    }
    need(
        historical_frame("unowned", b"", 0o644).is_err(),
        "unowned path rejected",
    )
}

// Separate one-path catalog frame; the main/lock capsule remains closed to two paths.
pub(crate) const GATES_PATH: &str = "docs/rust-rewrite/ci/gates.json";
const GATES_CAPSULE_PATH: &str = "docs/rust-rewrite/o02/UPSTREAM_CONTRACTS_GATES_SUCCESSOR.json";
const GATES_RAW: &[u8] = include_bytes!("UPSTREAM_CONTRACTS_GATES_SUCCESSOR.json");
const GATES_SHA: &str = "007d933a6e2d4b758a83078d35c4650035ff1a8433ccb2ac5519fa4301a2f58a";
const GATES_SCOPE: &str = "Only the upstream-contracts.yml:live-contracts catalog entry changes to the bounded native O02 successor; reconstruct exact accepted gates bytes before unchanged DNSpython source custody. Historical qualification remains unchanged.";
const GATES_PIN: Pin = Pin {
    path: GATES_PATH,
    current_bytes: 177321,
    current_sha: "4fe646332b6291b68f9423dffd4cfb5939c07cbf5988895c0577c20170fe6708",
    prior_bytes: 176465,
    prior_sha: "45c7f9f39791ee75c3e6d91f6da1ecca2e213ed29080dea13f853511dd0c655e",
    prior_blob: "a436239ec26a7af5de3c255e0824802dfc6f3787",
};
fn gates_row_scope(row: &Value) -> Result<()> {
    need(
        keys(
            row,
            &["path", "current", "prior", "prior_git_blob", "edits"],
        ) && row["path"] == GATES_PATH
            && row["current"]
                == json!({"bytes":GATES_PIN.current_bytes,"sha256":GATES_PIN.current_sha,"mode":"0644"})
            && row["prior"]
                == json!({"bytes":GATES_PIN.prior_bytes,"sha256":GATES_PIN.prior_sha,"mode":"0644"})
            && row["prior_git_blob"] == GATES_PIN.prior_blob
            && row["edits"]
                .as_array()
                .is_some_and(|edits| edits.len() == 7),
        "closed catalog path/material/blob/seven-edit row",
    )
}
fn gates_scope(doc: &Value) -> Result<()> {
    need(
        keys(doc, &["schema", "baseline", "scope", "row"])
            && doc["schema"] == "O02_UPSTREAM_CONTRACTS_GATES_SUCCESSOR_V1"
            && doc["baseline"] == BASE
            && doc["scope"] == GATES_SCOPE,
        "closed one-path catalog capsule",
    )?;
    gates_row_scope(&doc["row"])
}
fn gates_decode(raw: &[u8]) -> Result<Value> {
    need(
        raw == GATES_RAW && digest(raw) == GATES_SHA,
        "compiled catalog capsule bytes/hash",
    )?;
    let doc: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    gates_scope(&doc)?;
    Ok(doc)
}
fn gates_inverse(row: &Value, current: &[u8], mode: u32) -> Result<Vec<u8>> {
    gates_row_scope(row)?;
    need(
        mode == 0o644
            && current.len() == GATES_PIN.current_bytes
            && digest(current) == GATES_PIN.current_sha,
        "exact physical catalog bytes/hash/mode",
    )?;
    let edits = row["edits"].as_array().ok_or("O02 catalog edits")?;
    let mut prior = Vec::with_capacity(GATES_PIN.prior_bytes);
    let (mut old_cursor, mut cursor) = (0usize, 0usize);
    let mut previous = None;
    for edit in edits {
        need(
            keys(edit, &["at", "remove_utf8", "insert_utf8"]),
            "closed catalog span fields",
        )?;
        let at = edit["at"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("O02 catalog offset")?;
        let remove = edit["remove_utf8"]
            .as_str()
            .ok_or("O02 catalog prior span")?
            .as_bytes();
        let insert = edit["insert_utf8"]
            .as_str()
            .ok_or("O02 catalog current span")?
            .as_bytes();
        need(
            remove != insert && previous.is_none_or(|old| at > old),
            "nonvacuous ordered unique catalog spans",
        )?;
        let unchanged = at
            .checked_sub(old_cursor)
            .ok_or("O02 catalog overlapping spans")?;
        let end = cursor
            .checked_add(unchanged)
            .ok_or("O02 catalog prefix overflow")?;
        prior.extend_from_slice(
            current
                .get(cursor..end)
                .ok_or("O02 catalog prefix outside source")?,
        );
        let next = end
            .checked_add(insert.len())
            .ok_or("O02 catalog insertion overflow")?;
        need(
            current.get(end..next) == Some(insert),
            "exact current catalog span",
        )?;
        prior.extend_from_slice(remove);
        old_cursor = at
            .checked_add(remove.len())
            .ok_or("O02 catalog prior offset overflow")?;
        cursor = next;
        previous = Some(at);
    }
    prior.extend_from_slice(
        current
            .get(cursor..)
            .ok_or("O02 catalog suffix outside source")?,
    );
    need(
        prior.len() == GATES_PIN.prior_bytes && digest(&prior) == GATES_PIN.prior_sha,
        "exact accepted catalog predecessor bytes/hash",
    )?;
    let mut forward = Vec::with_capacity(current.len());
    let mut cursor = 0usize;
    for edit in edits {
        let at = edit["at"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("O02 catalog forward offset")?;
        let remove = edit["remove_utf8"]
            .as_str()
            .ok_or("O02 catalog forward prior span")?
            .as_bytes();
        let end = at
            .checked_add(remove.len())
            .ok_or("O02 catalog forward overflow")?;
        need(
            prior.get(at..end) == Some(remove),
            "exact predecessor catalog span",
        )?;
        forward.extend_from_slice(
            prior
                .get(cursor..at)
                .ok_or("O02 catalog ordered forward prefix")?,
        );
        forward.extend_from_slice(
            edit["insert_utf8"]
                .as_str()
                .ok_or("O02 catalog forward insertion")?
                .as_bytes(),
        );
        cursor = end;
    }
    forward.extend_from_slice(prior.get(cursor..).ok_or("O02 catalog forward suffix")?);
    need(
        forward == current,
        "complete catalog forward reconstruction",
    )?;
    Ok(prior)
}
/// Pure exact catalog projection. Callers retain physical read and supplied-buffer checks.
pub(crate) fn gates_frame(current: &[u8], mode: u32) -> Result<Vec<u8>> {
    let doc = gates_decode(GATES_RAW)?;
    gates_inverse(&doc["row"], current, mode)
}
pub(crate) fn gates_current_at(physical_root: &Path, proof_root: &Path) -> Result<Vec<u8>> {
    let capsule = physical(physical_root, GATES_CAPSULE_PATH, GATES_RAW.len())?;
    let doc = gates_decode(&capsule)?;
    let current = physical(physical_root, GATES_PATH, GATES_PIN.current_bytes)?;
    let prior = gates_inverse(&doc["row"], &current, 0o644)?;
    let git = Command::new("git")
        .args(["show", &format!("{BASE}:{GATES_PATH}")])
        .current_dir(proof_root)
        .output()
        .map_err(|e| e.to_string())?;
    let tree = Command::new("git")
        .args(["ls-tree", BASE, "--", GATES_PATH])
        .current_dir(proof_root)
        .output()
        .map_err(|e| e.to_string())?;
    need(
        git.status.success()
            && git.stdout == prior
            && tree.status.success()
            && tree.stdout
                == format!("100644 blob {}\t{GATES_PATH}\n", GATES_PIN.prior_blob).as_bytes(),
        "exact accepted catalog Git bytes/mode/blob",
    )?;
    Ok(current)
}
pub(crate) fn gates_controls(root: &Path) -> Result<()> {
    #[cfg(test)]
    gates_physical_controls(root)?;
    let doc = gates_decode(GATES_RAW)?;
    let row = &doc["row"];
    let current = gates_current_at(root, root)?;
    let prior = gates_frame(&current, 0o644)?;
    need(
        gates_frame(&prior, 0o644).is_err(),
        "stale accepted catalog cannot be current",
    )?;
    need(
        gates_decode(&[GATES_RAW, b" "].concat()).is_err(),
        "altered catalog capsule rejected",
    )?;
    for mode in [0o600, 0o755, 0o4644] {
        need(
            gates_frame(&current, mode).is_err(),
            "wrong catalog mode rejected",
        )?;
    }
    for mutation in 0..4 {
        let mut bad = current.clone();
        match mutation {
            0 => {
                bad[0] ^= 1;
            }
            1 => {
                bad.push(b'\n');
            }
            2 => {
                bad.pop();
            }
            _ => {
                bad.splice(0..0, b"unexpected".iter().copied());
            }
        }
        need(
            gates_frame(&bad, 0o644).is_err(),
            "changed/truncated/appended physical catalog rejected",
        )?;
    }
    for mutation in 0..9 {
        let mut bad = row.clone();
        let edits = bad["edits"]
            .as_array_mut()
            .ok_or("O02 catalog control edits")?;
        match mutation {
            0 => {
                edits.pop();
            }
            1 => {
                edits.push(edits[0].clone());
            }
            2 => {
                edits.swap(0, 1);
            }
            3 => {
                edits[0]["at"] = json!(usize::MAX);
            }
            4 => {
                edits[0]["insert_utf8"] = json!("changed");
            }
            5 => {
                edits[0]["remove_utf8"] = json!("changed");
            }
            6 => {
                edits[0]["at"] = json!(
                    edits[0]["at"]
                        .as_u64()
                        .ok_or("O02 catalog control offset")?
                        + 1
                );
            }
            7 => {
                edits[1] = edits[0].clone();
            }
            _ => {
                edits[0]["unexpected"] = json!(true);
            }
        }
        need(
            gates_inverse(&bad, &current, 0o644).is_err(),
            "missing/duplicate/reordered/moved/changed/malformed catalog span rejected",
        )?;
    }
    for key in ["prior_git_blob", "prior", "current", "path"] {
        let mut bad = row.clone();
        bad[key] = json!("changed");
        need(
            gates_inverse(&bad, &current, 0o644).is_err(),
            "changed catalog authority rejected",
        )?;
    }
    for key in ["schema", "baseline", "scope"] {
        let mut bad = doc.clone();
        bad[key] = json!("changed");
        need(
            gates_scope(&bad).is_err(),
            "changed catalog capsule header rejected",
        )?;
    }
    Ok(())
}

#[cfg(test)]
fn gates_physical_controls(proof_root: &Path) -> Result<()> {
    #[cfg(not(unix))]
    let _ = proof_root;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        struct Owned(std::path::PathBuf);
        impl Drop for Owned {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let (temp, from_runner_temp) = match std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .or_else(|| std::env::var_os("TMPDIR"))
        {
            Some(temp) => (temp, false),
            None if std::env::var_os("GITHUB_ACTIONS").as_deref()
                == Some(std::ffi::OsStr::new("true")) =>
            {
                (
                    std::env::var_os("RUNNER_TEMP")
                        .ok_or("GitHub Actions physical controls require RUNNER_TEMP")?,
                    true,
                )
            }
            None => {
                return Err(
                    "O02 physical controls require an explicitly configured temporary root".into(),
                );
            }
        };
        let temp_root = Path::new(&temp);
        need(
            temp_root.is_absolute(),
            "absolute configured temporary root",
        )?;
        if from_runner_temp {
            let metadata = fs::symlink_metadata(temp_root).map_err(|e| e.to_string())?;
            need(
                metadata.file_type().is_dir() && !metadata.file_type().is_symlink(),
                "GitHub Actions RUNNER_TEMP is an existing non-symlink directory",
            )?;
            let resolved = fs::canonicalize(temp_root).map_err(|e| e.to_string())?;
            need(
                resolved == temp_root,
                "GitHub Actions RUNNER_TEMP canonical path",
            )?;
            let checkout = fs::canonicalize(proof_root).map_err(|e| e.to_string())?;
            need(
                !resolved.starts_with(checkout),
                "GitHub Actions RUNNER_TEMP outside checkout",
            )?;
        }
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let owned =
            Owned(Path::new(&temp).join(format!("ssx-o02-gates-{}-{suffix}", std::process::id())));
        fs::create_dir(&owned.0).map_err(|e| e.to_string())?;
        let source = gates_current_at(proof_root, proof_root)?;
        for (path, bytes) in [
            (GATES_CAPSULE_PATH, GATES_RAW),
            (GATES_PATH, source.as_slice()),
        ] {
            let full = owned.0.join(path);
            fs::create_dir_all(full.parent().ok_or("O02 fixture parent")?)
                .map_err(|e| e.to_string())?;
            fs::write(&full, bytes).map_err(|e| e.to_string())?;
            fs::set_permissions(full, fs::Permissions::from_mode(0o644))
                .map_err(|e| e.to_string())?;
        }
        let current = gates_current_at(&owned.0, proof_root)?;
        let prior = gates_frame(&current, 0o644)?;
        let full = owned.0.join(GATES_PATH);
        fs::write(&full, &prior).map_err(|e| e.to_string())?;
        need(
            gates_current_at(&owned.0, proof_root).is_err(),
            "stale physical catalog rejected",
        )?;
        fs::write(&full, &current).map_err(|e| e.to_string())?;
        fs::set_permissions(&full, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        need(
            gates_current_at(&owned.0, proof_root).is_err(),
            "wrong physical catalog mode rejected",
        )?;
        fs::set_permissions(&full, fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
        let mut changed = current.clone();
        changed[0] ^= 1;
        fs::write(&full, &changed).map_err(|e| e.to_string())?;
        need(
            gates_current_at(&owned.0, proof_root).is_err(),
            "same-size physical catalog edit rejected",
        )?;
        changed.push(b'\n');
        fs::write(&full, &changed).map_err(|e| e.to_string())?;
        need(
            gates_current_at(&owned.0, proof_root).is_err(),
            "oversized physical catalog rejected",
        )?;
        fs::remove_file(&full).map_err(|e| e.to_string())?;
        need(
            gates_current_at(&owned.0, proof_root).is_err(),
            "missing physical catalog rejected",
        )?;
        fs::create_dir(&full).map_err(|e| e.to_string())?;
        need(
            gates_current_at(&owned.0, proof_root).is_err(),
            "directory catalog rejected",
        )?;
        fs::remove_dir(&full).map_err(|e| e.to_string())?;
        symlink(proof_root.join(GATES_PATH), &full).map_err(|e| e.to_string())?;
        need(
            gates_current_at(&owned.0, proof_root).is_err(),
            "symlink catalog rejected",
        )?;
        fs::remove_file(&full).map_err(|e| e.to_string())?;
        fs::write(&full, &current).map_err(|e| e.to_string())?;
        fs::set_permissions(&full, fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
        gates_current_at(&owned.0, proof_root)?;
        let capsule = owned.0.join(GATES_CAPSULE_PATH);
        let mut changed_capsule = GATES_RAW.to_vec();
        changed_capsule.push(b' ');
        fs::write(&capsule, changed_capsule).map_err(|e| e.to_string())?;
        need(
            gates_current_at(&owned.0, proof_root).is_err(),
            "changed physical catalog capsule rejected",
        )?;
        fs::write(&capsule, GATES_RAW).map_err(|e| e.to_string())?;
        gates_current_at(&owned.0, proof_root)?;
        let catalog_dir = full.parent().ok_or("O02 catalog parent")?;
        fs::remove_file(&full).map_err(|e| e.to_string())?;
        fs::remove_dir(catalog_dir).map_err(|e| e.to_string())?;
        let shadow = owned.0.join("catalog-shadow");
        fs::create_dir(&shadow).map_err(|e| e.to_string())?;
        fs::write(shadow.join("gates.json"), &current).map_err(|e| e.to_string())?;
        symlink(&shadow, catalog_dir).map_err(|e| e.to_string())?;
        need(
            gates_current_at(&owned.0, proof_root).is_err(),
            "symlink catalog ancestor rejected",
        )?;
    }
    Ok(())
}
