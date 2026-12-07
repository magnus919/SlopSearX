//! Finite F09/W03 inventory adapter of the immutable Page reader.
//! Original reader SHA256 dc8621c347075fc5662925e3f4561d7fdc6b0f4ae4bafe4e793860c5e93a8bfe at 8721d7ec46901c6935c3cfc8adc2f959cde2ed69.
//! Copied body retains all original33-row inverse checks; only authenticated F09 inputs project.
//! Finite source-only T02 f7 -> accepted-main integration proof; no original execution.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{path::Path, process::Command};
#[allow(
    clippy::duplicate_mod,
    reason = "Independent source gates include the same std-only bounded reader"
)]
#[path = "../../t08a/bounded_source_reader.rs"]
mod bounded_source_reader;
const MAX_PHYSICAL_SOURCE_BYTES: u64 = 1_048_576;
#[path = "yaml-break-successor-v1.rs"]
mod yaml_break;
type Result<T> = std::result::Result<T, String>;
const CAPSULE: &str = "docs/rust-rewrite/t02/source-amendments/current-main-two-source-v2.json";
const CAPSULE_SHA: &str = "6297b5145efd8e1761b7198ac7c0bfe1a3d854f0a34baf1b4fdb35576f056a30";
const COVERAGE_SHA: &str = "5ce1ab45a2e2006daa03ebf4a4fcd9ed62d9d59b8490ddc8f5eb82b19fc37f28";
const PR: &str = "f7cb4ad1e6d8a72b053cf09cfffb29cc607d9827";
const MAIN: &str = "51fda0f70e2051e145478783ca9c32e1f4de9596";
struct Binding {
    path: &'static str,
    baseline_blob: &'static str,
    archive: &'static str,
    old_sha256: &'static str,
    old_bytes: usize,
    current_sha256: &'static str,
    current_bytes: usize,
    current_blob: &'static str,
}
const BINDINGS: [Binding; 2] = [
    Binding {
        path: "crates/ssx-infra/src/search.rs",
        baseline_blob: "2f34a38467884895319ac7837c72a04708aee73b",
        archive: "docs/rust-rewrite/t02/source-amendments/f7cb4ad1/crates/ssx-infra/src/search.rs",
        old_sha256: "e5b4047c9a8b4a965eea97f643f8dcdec9bdd7c19b42b2e3a2f6f74a65746c6a",
        old_bytes: 83421,
        current_sha256: "a1b310e2ef8692c96109bfd780c0e37d7e50692231e11eceb48e05860e0b5927",
        current_bytes: 86610,
        current_blob: "f4ad63519cc8d62136dda49db3ad8087c6f7b5ea",
    },
    Binding {
        path: "Cargo.lock",
        baseline_blob: "6246845bf0e379123b31aba5fba3bab79415be2e",
        archive: "docs/rust-rewrite/t02/source-amendments/f7cb4ad1/Cargo.lock",
        old_sha256: "5633a2999f932cc1e91a451c3bc6b6ff68baa9d9fcbe68f8b5d5dfbae3fb8a35",
        old_bytes: 87455,
        current_sha256: "96e9a7760d163fc5ea2afa23033e58cfb7e59d0f2d93f66d8847ef352e0b765d",
        current_bytes: 87558,
        current_blob: "ec42b15cc6bd863230688af502921fd3f0947778",
    },
];
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    offset: usize,
    delete: String,
    insert: String,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Transition {
    path: String,
    baseline_commit: String,
    baseline_blob: String,
    archive: String,
    old_sha256: String,
    old_bytes: usize,
    current_sha256: String,
    current_bytes: usize,
    mode: u32,
    edits: Vec<Edit>,
    current_blob: String,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Capsule {
    schema_version: u64,
    kind: String,
    coverage_sha256: String,
    baseline_pr: String,
    incoming_main: String,
    qualification: String,
    transitions: Vec<Transition>,
}
#[derive(Clone)]
struct Material {
    bytes: Vec<u8>,
    mode: u32,
}
#[derive(Clone)]
struct Inputs {
    archive: Material,
    current: Material,
    git_archive: Vec<u8>,
    git_tree: String,
    current_blob: String,
}
fn need(ok: bool, why: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(why.into()) }
}
fn sha(raw: &[u8]) -> String {
    Sha256::digest(raw)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn permission_bits(raw: u32) -> u32 {
    raw & 0o7777
}
fn read_physical(root: &Path, path: &str) -> Result<Material> {
    #[cfg(unix)]
    let (actual, mode) = bounded_source_reader::bounded_read(root, path, MAX_PHYSICAL_SOURCE_BYTES)
        .map_err(|e| format!("{path}:{e}"))?;
    #[cfg(not(unix))]
    return Err("T02 source mode proof requires Unix".into());
    #[cfg(unix)]
    {
        Ok(Material {
            bytes: actual,
            mode,
        })
    }
}
fn read(root: &Path, path: &str) -> Result<Material> {
    let mut material = read_physical(root, path)?;
    if PAGE_CHAINED.contains(&path) {
        material.bytes = page_original(root, path)?.ok_or("missing chained page material")?;
    }
    Ok(material)
}
fn decode(raw: &[u8], pin: &str) -> Result<Capsule> {
    need(sha(raw) == pin, "T02 successor capsule digest")?;
    let c: Capsule = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    need(
        c.schema_version == 1
            && c.kind == "T02_CURRENT_MAIN_TWO_SOURCE_SUCCESSOR_V2"
            && c.coverage_sha256 == COVERAGE_SHA
            && c.baseline_pr == PR
            && c.incoming_main == MAIN
            && c.qualification == "SOURCE_ONLY_CURRENT_MAIN_INTEGRATION_NATIVE_PENDING",
        "T02 successor header",
    )?;
    need(
        c.transitions.len() == BINDINGS.len(),
        "T02 successor closed scope",
    )?;
    for (t, b) in c.transitions.iter().zip(&BINDINGS) {
        need(
            t.path == b.path
                && t.baseline_commit == PR
                && t.baseline_blob == b.baseline_blob
                && t.archive == b.archive
                && t.old_sha256 == b.old_sha256
                && t.old_bytes == b.old_bytes
                && t.current_sha256 == b.current_sha256
                && t.current_bytes == b.current_bytes
                && t.current_blob == b.current_blob
                && t.mode == 0o644,
            "T02 successor exact binding",
        )?;
    }
    Ok(c)
}
fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    if let ["hash-object", "--", path] = args
        && PAGE_CHAINED.contains(path)
    {
        page_original(root, path)?.ok_or("missing chained page material")?;
        return git(root, &["rev-parse", &format!("{PAGE_BASE}:{path}")]);
    }
    let result = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| e.to_string())?;
    need(result.status.success(), "T02 source Git proof command")?;
    Ok(result.stdout)
}
fn collect(
    c: &Capsule,
    mut load: impl FnMut(&str) -> Result<Material>,
    mut git_proof: impl FnMut(&Transition) -> Result<(Vec<u8>, String, String)>,
) -> Result<Vec<Inputs>> {
    c.transitions
        .iter()
        .map(|t| {
            let archive = load(&t.archive)?;
            let current = load(&t.path)?;
            let (git_archive, git_tree, current_blob) = git_proof(t)?;
            Ok(Inputs {
                archive,
                current,
                git_archive,
                git_tree,
                current_blob,
            })
        })
        .collect()
}
// These are the frozen T02 parent-frame operands. Physical joint identity is
// proved first; the projected Git blob is never evidence of the physical file.
fn load_inputs(root: &Path, c: &Capsule) -> Result<Vec<Inputs>> {
    collect(
        c,
        |p| {
            let mut material = read(root, p)?;
            if BINDINGS.iter().any(|binding| binding.path == p) {
                material.bytes = crate::a13::a06_source_successor::w07_t02_joint::parent(
                    root,
                    p,
                    &read_physical(root, p)?.bytes,
                    crate::a13::a06_source_successor::w07_t02_joint::Parent::T02,
                )?;
            }
            Ok(material)
        },
        |t| {
            let old = git(root, &["cat-file", "blob", &t.baseline_blob])?;
            let tree = String::from_utf8(git(root, &["ls-tree", PR, "--", &t.path])?)
                .map_err(|e| e.to_string())?;
            let parent_blob = crate::a13::a06_source_successor::w07_t02_joint::parent_git_blob(
                root,
                &t.path,
                &read_physical(root, &t.path)?.bytes,
                crate::a13::a06_source_successor::w07_t02_joint::Parent::T02,
            )?;
            let proved_parent_blob_line = format!("{parent_blob}\n");
            Ok((old, tree, proved_parent_blob_line))
        },
    )
}
fn reconstruct(old: &[u8], edits: &[Edit]) -> Result<Vec<u8>> {
    let text = std::str::from_utf8(old).map_err(|e| e.to_string())?;
    need(!edits.is_empty(), "T02 successor edits missing")?;
    let mut cursor = 0;
    let mut previous = None;
    let mut out = Vec::new();
    for e in edits {
        let end = e
            .offset
            .checked_add(e.delete.len())
            .ok_or("T02 edit overflow")?;
        need(
            e.offset >= cursor
                && previous.is_none_or(|p| e.offset > p)
                && end <= old.len()
                && text.is_char_boundary(e.offset)
                && text.is_char_boundary(end),
            "T02 edit order or boundary",
        )?;
        need(
            !e.delete.is_empty() || !e.insert.is_empty(),
            "T02 empty edit",
        )?;
        need(
            old[e.offset..end] == *e.delete.as_bytes(),
            "T02 edit preimage",
        )?;
        out.extend_from_slice(&old[cursor..e.offset]);
        out.extend_from_slice(e.insert.as_bytes());
        cursor = end;
        previous = Some(e.offset);
    }
    out.extend_from_slice(&old[cursor..]);
    Ok(out)
}
fn verify_materials(c: &Capsule, items: &[Inputs]) -> Result<()> {
    need(items.len() == BINDINGS.len(), "T02 material scope")?;
    for (t, m) in c.transitions.iter().zip(items) {
        need(
            m.archive.mode == 0o644 && m.current.mode == 0o644,
            "T02 material mode",
        )?;
        need(
            m.archive.bytes.len() == t.old_bytes && sha(&m.archive.bytes) == t.old_sha256,
            "T02 archive identity",
        )?;
        need(
            m.git_archive == m.archive.bytes
                && m.git_tree == format!("100644 blob {}\t{}\n", t.baseline_blob, t.path),
            "T02 historical Git identity",
        )?;
        let rebuilt = reconstruct(&m.archive.bytes, &t.edits)?;
        need(rebuilt == m.current.bytes, "T02 reconstruction differs")?;
        need(
            m.current.bytes.len() == t.current_bytes
                && sha(&m.current.bytes) == t.current_sha256
                && m.current_blob == format!("{}\n", t.current_blob),
            "T02 current identity",
        )?;
    }
    Ok(())
}
/// None is reserved for the other forty-one artifacts; a selected failure never falls through.
pub(super) fn verify(root: &Path, path: &str, old_sha: &str, coverage: &str) -> Option<Result<()>> {
    if let Some(result) = yaml_break::verify(root, path, old_sha, coverage) {
        return Some(result);
    }
    let b = BINDINGS.iter().find(|b| b.path == path)?;
    Some((|| {
        need(
            coverage == COVERAGE_SHA && old_sha == b.old_sha256,
            "T02 exact caller",
        )?;
        let raw = read(root, CAPSULE)?;
        need(raw.mode == 0o644, "T02 capsule mode")?;
        let c = decode(&raw.bytes, CAPSULE_SHA)?;
        verify_materials(&c, &load_inputs(root, &c)?)
    })())
}
/// Mandatory production gate controls, also called by the existing unit identity.
pub(super) fn controls(root: &Path) -> Result<()> {
    page_controls(root)?;
    yaml_break::controls(root)?;
    let raw = read(root, CAPSULE)?;
    need(raw.mode == 0o644, "T02 capsule mode")?;
    let c = decode(&raw.bytes, CAPSULE_SHA)?;
    let good = load_inputs(root, &c)?;
    verify_materials(&c, &good)?;
    for (index, transition) in c.transitions.iter().enumerate() {
        let physical = read_physical(root, &transition.path)?;
        need(
            physical.bytes != good[index].current.bytes,
            "T02 physical joint and parent operands were conflated",
        )?;
        need(
            crate::a13::a06_source_successor::w07_t02_joint::parent(
                root,
                &transition.path,
                &good[index].current.bytes,
                crate::a13::a06_source_successor::w07_t02_joint::Parent::T02,
            )
            .is_err(),
            "T02 parent bytes accepted as physical joint current",
        )?;
        need(
            crate::a13::a06_source_successor::w07_t02_joint::parent_git_blob(
                root,
                &transition.path,
                &good[index].current.bytes,
                crate::a13::a06_source_successor::w07_t02_joint::Parent::T02,
            )
            .is_err(),
            "T02 parent supplied as physical joint Git witness",
        )?;
        let mut wrong = good.clone();
        wrong[index].current.bytes = physical.bytes;
        need(
            verify_materials(&c, &wrong).is_err(),
            "T02 physical bytes accepted in projected parent slot",
        )?;
        // This negative needs the physical blob, not git()'s exact page projection.
        let physical_blob = String::from_utf8(git(
            root,
            &["hash-object", "--no-filters", "--", &transition.path],
        )?)
        .map_err(|e| e.to_string())?;
        need(
            physical_blob != good[index].current_blob,
            "T02 physical Git negative must differ from the proved parent",
        )?;
        let mut wrong = good.clone();
        wrong[index].current_blob = physical_blob;
        need(
            verify_materials(&c, &wrong).is_err(),
            "T02 physical Git blob accepted in projected parent slot",
        )?;
    }
    for b in &BINDINGS {
        need(
            verify(root, b.path, b.old_sha256, COVERAGE_SHA).is_some_and(|r| r.is_ok()),
            "T02 current positive",
        )?;
        need(
            verify(root, b.path, "wrong", COVERAGE_SHA).is_some_and(|r| r.is_err()),
            "T02 wrong caller pin accepted",
        )?;
        need(
            verify(root, b.path, b.old_sha256, "wrong").is_some_and(|r| r.is_err()),
            "T02 wrong caller container accepted",
        )?;
    }
    need(
        verify(root, "crates/ssx-infra/src/http.rs", "wrong", COVERAGE_SHA).is_none(),
        "T02 unlisted route selected",
    )?;
    need(
        decode(&raw.bytes, "wrong").is_err(),
        "T02 missing digest control",
    )?;
    for index in 0..good.len() {
        for mode in [0o600, permission_bits(0o104644)] {
            need(mode != 0o644, "T02 special mode extraction")?;
            let mut bad = good.clone();
            bad[index].current.mode = mode;
            need(
                verify_materials(&c, &bad).is_err(),
                "T02 current mode accepted",
            )?;
            let mut bad = good.clone();
            bad[index].archive.mode = mode;
            need(
                verify_materials(&c, &bad).is_err(),
                "T02 archive mode accepted",
            )?;
        }
        let mut bad = good.clone();
        bad[index].archive.bytes[0] ^= 1;
        need(
            verify_materials(&c, &bad).is_err(),
            "T02 altered archive accepted",
        )?;
        let mut bad = good.clone();
        bad[index].archive = bad[index].current.clone();
        need(
            verify_materials(&c, &bad).is_err(),
            "T02 current as old accepted",
        )?;
        let mut bad = good.clone();
        bad[index].git_tree = "wrong tree entry\n".into();
        need(
            verify_materials(&c, &bad).is_err(),
            "T02 wrong baseline tree accepted",
        )?;
        let mut bad = good.clone();
        bad[index].current = bad[index].archive.clone();
        need(
            verify_materials(&c, &bad).is_err(),
            "T02 old as current accepted",
        )?;
        let mut bad = good.clone();
        bad[index].git_archive[0] ^= 1;
        need(
            verify_materials(&c, &bad).is_err(),
            "T02 wrong Git archive accepted",
        )?;
        let mut bad = good.clone();
        bad[index].current_blob = "wrong\n".into();
        need(
            verify_materials(&c, &bad).is_err(),
            "T02 wrong current Git blob accepted",
        )?;
        let mut bad = good.clone();
        bad[index].current.bytes.push(b'x');
        need(
            verify_materials(&c, &bad).is_err(),
            "T02 unrelated current change accepted",
        )?;
        for missing in [&c.transitions[index].archive, &c.transitions[index].path] {
            let loaded = collect(
                &c,
                |p| {
                    if p == missing.as_str() {
                        return Err("intentional missing material".into());
                    }
                    for (t, m) in c.transitions.iter().zip(&good) {
                        if p == t.path {
                            return Ok(m.current.clone());
                        }
                        if p == t.archive {
                            return Ok(m.archive.clone());
                        }
                    }
                    Err("unlisted control material".into())
                },
                |t| {
                    let i = c
                        .transitions
                        .iter()
                        .position(|row| row.path == t.path)
                        .ok_or("missing control row")?;
                    Ok((
                        good[i].git_archive.clone(),
                        good[i].git_tree.clone(),
                        good[i].current_blob.clone(),
                    ))
                },
            );
            need(loaded.is_err(), "T02 missing material accepted")?;
        }
    }
    let original: serde_json::Value =
        serde_json::from_slice(&raw.bytes).map_err(|e| e.to_string())?;
    // Rehash test-only mutated capsules so these reach the structural guards.
    let rehashed = |v: &serde_json::Value| -> Result<Capsule> {
        let bytes = serde_json::to_vec(v).map_err(|e| e.to_string())?;
        decode(&bytes, &sha(&bytes))
    };
    for case in 0..15 {
        let mut v = original.clone();
        match case {
            0 => {
                v["transitions"].as_array_mut().ok_or("control rows")?.pop();
            }
            1 => {
                let r = v["transitions"][0].clone();
                v["transitions"]
                    .as_array_mut()
                    .ok_or("control rows")?
                    .push(r);
            }
            2 => v["transitions"]
                .as_array_mut()
                .ok_or("control rows")?
                .swap(0, 1),
            3 => v["transitions"][0]["path"] = "unlisted".into(),
            4 => v["transitions"][0]["archive"] = "unlisted".into(),
            5 => v["transitions"][0]["baseline_blob"] = "wrong".into(),
            6 => v["transitions"][0]["current_sha256"] = "wrong".into(),
            7 => v["transitions"][0]["mode"] = 0o4644.into(),
            8 => v["coverage_sha256"] = "wrong".into(),
            9 => v["unexpected"] = true.into(),
            10 => v["transitions"][0]["baseline_commit"] = MAIN.into(),
            11 => v["transitions"][0]["old_sha256"] = "wrong".into(),
            12 => v["transitions"][0]["old_bytes"] = 0.into(),
            13 => v["transitions"][0]["current_blob"] = "wrong".into(),
            _ => v["kind"] = "wrong".into(),
        }
        need(
            rehashed(&v).is_err(),
            "T02 rehashed binding mutation accepted",
        )?;
    }
    // A current afterimage plus a matching rehashed payload is not a new permitted source.
    let mut third = original.clone();
    let mut changed_lock = good[1].current.bytes.clone();
    changed_lock.extend_from_slice(
        b"\n[[package]]\nname = \"unlisted-third-package\"\nversion = \"1.0.0\"\n",
    );
    third["transitions"][1]["current_sha256"] = sha(&changed_lock).into();
    third["transitions"][1]["current_bytes"] = changed_lock.len().into();
    need(
        rehashed(&third).is_err(),
        "T02 rehashed third package accepted",
    )?;
    for index in 0..BINDINGS.len() {
        for case in 0..5 {
            let mut v = original.clone();
            let edits = v["transitions"][index]["edits"]
                .as_array_mut()
                .ok_or("control edits")?;
            match case {
                0 => { edits.pop(); },
                1 => { let e = edits[0].clone(); edits.insert(1,e); },
                2 => edits.swap(0,1),
                3 => edits[0]["delete"] = "wrong preimage".into(),
                _ => edits.push(serde_json::json!({"offset":good[index].archive.bytes.len(),"delete":"","insert":"x"})),
            }
            let mutated = rehashed(&v)?;
            need(
                verify_materials(&mutated, &good).is_err(),
                "T02 rehashed edit mutation accepted",
            )?;
        }
    }
    println!(
        "T02_CURRENT_MAIN_SOURCE_SUCCESSOR_CONTROLS two:archives:git:ordered-edits:modes:closed-caller"
    );
    Ok(())
}

// #1049 is a finite source successor. The original 43 coverage rows and all
// previous inverse controls remain immutable. Only these five current callers
// may project their exactly proved e127 preimage into the historical checks.
const PAGE_BASE: &str = "e12744511013bd05370173e777daaef471bf9527";
const PAGE_CAPSULE: &str = "docs/rust-rewrite/t02/source-amendments/lossless-page-1049-v1.json";
const PAGE_CAPSULE_SHA: &str = "dfd7494b0ee42ac6a9ca702020640aaf65454b6a57f99991ae761c571dd96fcf";
const PAGE_INTERSECTIONS: [&str; 5] = [
    "crates/ssx-http/src/html.rs",
    "crates/ssx-http/src/native.rs",
    "crates/ssx-http/tests/t02_http.rs",
    "crates/ssx-infra/src/search.rs",
    "docs/rust-rewrite/t02/README.md",
];
const PAGE_CHAINED: [&str; 2] = [
    "crates/ssx-http/tests/t02_http.rs",
    "crates/ssx-infra/src/search.rs",
];
// #984 adds one source-bound F14 service/cache test. Authenticate that exact
// current successor, then project only its insertion back to the frozen Page
// afterimage so the immutable historical inverse remains meaningful.
const PAGE_F14_PATH: &str = "crates/ssx-infra/tests/f14.rs";
const PAGE_F14_CURRENT_SHA: &str =
    "8fa5e5ca8b688cd95f5bc3f5afe0195d4baa1d2190899d7567c473d16efdabb3";
const PAGE_F14_CURRENT_BYTES: usize = 103478;
const PAGE_F14_INSERT_OFFSET: usize = 16813;
const PAGE_F14_INSERT_BYTES: usize = 10188;
const PAGE_F14_INSERT_SHA: &str =
    "e0f3b0c96faa1c724b058e44e1cfe8b2480712bf7ca0ed5ab73833781506f76e";
const PAGE_F14_AFTERIMAGE_SHA: &str =
    "60ef4b5004492170be2f9ff8328b50fc56eb02ea1e7676548165e8bb8c8198e2";
const PAGE_F14_AFTERIMAGE_BYTES: usize = 93290;
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct PageRow {
    path: String,
    before_sha256: String,
    before_bytes: usize,
    before_blob: String,
    after_sha256: String,
    after_bytes: usize,
    mode: u32,
    inverse: Vec<Edit>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PageCapsule {
    schema_version: u64,
    kind: String,
    base: String,
    qualification: String,
    coverage_sha256: String,
    rows: Vec<PageRow>,
}
fn page_capsule(root: &Path) -> Result<PageCapsule> {
    let _ = f09_parents(root)?;
    let (raw, _) =
        bounded_source_reader::bounded_read(root, PAGE_CAPSULE, MAX_PHYSICAL_SOURCE_BYTES)?;
    need(sha(&raw) == PAGE_CAPSULE_SHA, "page capsule exact digest")?;
    let c: PageCapsule = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    need(
        c.schema_version == 1
            && c.kind == "T02_LOSSLESS_PAGE_1049_SOURCE_SUCCESSOR"
            && c.base == PAGE_BASE
            && c.coverage_sha256 == COVERAGE_SHA
            && c.qualification == "CURRENT_SOURCE_ONLY_NATIVE_GATE_PENDING"
            && c.rows.len() == 33,
        "page finite causal inventory",
    )?;
    need(
        c.rows.windows(2).all(|w| w[0].path < w[1].path),
        "page rows unique ordered",
    )?;
    need(
        PAGE_INTERSECTIONS
            .iter()
            .all(|p| c.rows.iter().any(|r| r.path == *p)),
        "page original five intersections",
    )?;
    Ok(c)
}
fn page_inverse(row: &PageRow, current: &[u8]) -> Result<Vec<u8>> {
    need(
        row.mode == 0o644 && current.len() == row.after_bytes && sha(current) == row.after_sha256,
        "page exact current whole-file proof",
    )?;
    let before = reconstruct(current, &row.inverse)?;
    need(
        before.len() == row.before_bytes && sha(&before) == row.before_sha256,
        "page exact prior whole-file inverse",
    )?;
    Ok(before)
}
fn page_f14_current(path: &str, current: &[u8]) -> Result<Vec<u8>> {
    need(path == PAGE_F14_PATH, "closed page/F14 caller")?;
    need(
        current.len() == PAGE_F14_CURRENT_BYTES && sha(current) == PAGE_F14_CURRENT_SHA,
        "page/F14 exact current OpenAlex source successor",
    )?;
    let end = PAGE_F14_INSERT_OFFSET + PAGE_F14_INSERT_BYTES;
    let inserted = current
        .get(PAGE_F14_INSERT_OFFSET..end)
        .ok_or("page/F14 inserted region outside current bytes")?;
    need(
        sha(inserted) == PAGE_F14_INSERT_SHA,
        "page/F14 exact #984 insertion",
    )?;
    let mut projected = Vec::with_capacity(PAGE_F14_AFTERIMAGE_BYTES);
    projected.extend_from_slice(
        current
            .get(..PAGE_F14_INSERT_OFFSET)
            .ok_or("page/F14 prefix outside current bytes")?,
    );
    projected.extend_from_slice(
        current
            .get(end..)
            .ok_or("page/F14 suffix outside current bytes")?,
    );
    need(
        projected.len() == PAGE_F14_AFTERIMAGE_BYTES && sha(&projected) == PAGE_F14_AFTERIMAGE_SHA,
        "page/F14 exact frozen afterimage",
    )?;
    Ok(projected)
}
fn page_row(root: &Path, row: &PageRow) -> Result<Vec<u8>> {
    let physical = read_physical(root, &row.path)?;
    let current = physical.bytes;
    let mode = physical.mode;
    need(mode == row.mode, "page exact source mode")?;
    let current = if row.path == F09_PATHS[0] {
        f09_parent(root, &current)?
    } else if row.path == "crates/ssx-infra/src/search.rs" {
        crate::a13::a06_source_successor::w07_t02_joint::page_current(root, &row.path, &current)?
    } else if crate::a13::a06_source_successor::w07_t02_joint::t03_source_successor::owns(&row.path)
    {
        crate::a13::a06_source_successor::w07_t02_joint::t03_source_successor::prior(
            root, &row.path, &current,
        )?
    } else if row.path == crate::a13::a06_source_successor::native_search::A09_REPLAY {
        crate::a13::a06_source_successor::native_search::a09_replay_page_current(&current)?
    } else if row.path == "crates/ssx-infra/tests/a11_replay.rs" {
        crate::a13::a06_source_successor::native_search::a11_replay_page_current(&current)?
    } else if row.path == "crates/ssx-infra/tests/a10_factories.rs" {
        crate::a13::a06_source_successor::native_search::a10_clock_current(
            root, &row.path, &current,
        )?
    } else if row.path == "crates/ssx-infra/tests/a12_security.rs" {
        crate::a13::a06_source_successor::native_search::a12_readiness_current(
            root, &row.path, &current,
        )?
    } else if row.path == PAGE_F14_PATH {
        page_f14_current(&row.path, &current)?
    } else {
        current
    };
    let before = page_inverse(row, &current)?;
    need(
        git(root, &["show", &format!("{PAGE_BASE}:{}", row.path)])? == before,
        "page retained actual e127 source bytes",
    )?;
    need(
        String::from_utf8(git(
            root,
            &["rev-parse", &format!("{PAGE_BASE}:{}", row.path)],
        )?)
        .map_err(|e| e.to_string())?
        .trim()
            == row.before_blob,
        "page actual baseline blob",
    )?;
    Ok(before)
}
pub(super) fn page_original(root: &Path, path: &str) -> Result<Option<Vec<u8>>> {
    if !PAGE_INTERSECTIONS.contains(&path) {
        return Ok(None);
    }
    let c = page_capsule(root)?;
    let row = c
        .rows
        .iter()
        .find(|r| r.path == path)
        .ok_or("page caller row missing")?;
    page_row(root, row).map(Some)
}
fn page_controls(root: &Path) -> Result<()> {
    crate::a13::a06_source_successor::w07_t02_joint::t03_source_successor::controls(root)?;
    crate::a13::a06_source_successor::native_search::a10_clock_controls(root)?;
    f09_controls(root)?;
    let c = page_capsule(root)?;
    for row in &c.rows {
        page_row(root, row)?;
        let current = read_physical(root, &row.path)?.bytes;
        let current = if row.path == F09_PATHS[0] {
            f09_parent(root, &current)?
        } else if row.path == "crates/ssx-infra/src/search.rs" {
            need(
                page_inverse(row, &current).is_err(),
                "merged search is not the frozen page afterimage",
            )?;
            crate::a13::a06_source_successor::w07_t02_joint::page_current(
                root, &row.path, &current,
            )?
        } else if crate::a13::a06_source_successor::w07_t02_joint::t03_source_successor::owns(
            &row.path,
        ) {
            crate::a13::a06_source_successor::w07_t02_joint::t03_source_successor::prior(
                root, &row.path, &current,
            )?
        } else if row.path == crate::a13::a06_source_successor::native_search::A09_REPLAY {
            let projected =
                crate::a13::a06_source_successor::native_search::a09_replay_page_current(&current)?;
            need(
                crate::a13::a06_source_successor::native_search::a09_replay_page_current(
                    &projected,
                )
                .is_err(),
                "A09 frozen Page afterimage accepted as physical current",
            )?;
            projected
        } else if row.path == "crates/ssx-infra/tests/a11_replay.rs" {
            need(
                page_inverse(row, &current).is_err(),
                "A11 replay successor is not a frozen Page afterimage",
            )?;
            crate::a13::a06_source_successor::native_search::a11_replay_page_current(&current)?
        } else if row.path == "crates/ssx-infra/tests/a10_factories.rs" {
            need(
                page_inverse(row, &current).is_err(),
                "A10 clock successor is not a frozen Page afterimage",
            )?;
            crate::a13::a06_source_successor::native_search::a10_clock_current(
                root, &row.path, &current,
            )?
        } else if row.path == "crates/ssx-infra/tests/a12_security.rs" {
            need(
                page_inverse(row, &current).is_err(),
                "A12 readiness successor is not a frozen Page afterimage",
            )?;
            crate::a13::a06_source_successor::native_search::a12_readiness_current(
                root, &row.path, &current,
            )?
        } else if row.path == PAGE_F14_PATH {
            let projected = page_f14_current(&row.path, &current)?;
            need(
                page_f14_current(&row.path, &projected).is_err(),
                "F14 frozen Page afterimage accepted as physical current",
            )?;
            let mut changed = current.clone();
            changed[PAGE_F14_INSERT_OFFSET] ^= 1;
            need(
                page_f14_current(&row.path, &changed).is_err(),
                "F14 unlisted source change accepted",
            )?;
            page_f14_current(&row.path, &current)?
        } else {
            current
        };
        page_inverse(row, &current)?;
        let mut changed = current.clone();
        changed.push(b' ');
        need(
            page_inverse(row, &changed).is_err(),
            "page source weakening/removal accepted",
        )?;
        let mut omitted = row.clone();
        omitted.inverse.clear();
        need(
            page_inverse(&omitted, &current).is_err(),
            "page inverse omission accepted",
        )?;
        let mut altered = row.clone();
        altered.inverse[0].insert.push(' ');
        need(
            page_inverse(&altered, &current).is_err(),
            "page inverse changed prior assertion accepted",
        )?;
        let mut removed = row.clone();
        removed.inverse.pop();
        need(
            page_inverse(&removed, &current).is_err(),
            "page inverse removal accepted",
        )?;
    }
    Ok(())
}

// Finite Page F09 inventory composition. The original reader/capsule stay
// physically unchanged; both changed physical files authenticate before any
// original Page endpoint is projected. No historical execution is asserted.
const F09_COMPOSITION: &str =
    "docs/rust-rewrite/t02/source-amendments/f09-inventory-composition-v1.json";
const F09_COMPOSITION_SHA: &str =
    "1cc8761a128b40ad7a9a84edb3bdd824d2665395d3a6f0ed014faa7fbe777c70";
const F09_BASE: &str = "8721d7ec46901c6935c3cfc8adc2f959cde2ed69";
const F09_PATHS: [&str; 2] = [
    "crates/ssx-application/tests/f09.rs",
    "crates/xtask/src/f09.rs",
];
const F09_FROZEN: [(&str, &str); 3] = [
    (
        "docs/rust-rewrite/t02/source-amendments/current-main-two-source-v2.rs",
        "dc8621c347075fc5662925e3f4561d7fdc6b0f4ae4bafe4e793860c5e93a8bfe",
    ),
    (
        "docs/rust-rewrite/t02/source-amendments/lossless-page-1049-v1.json",
        "dfd7494b0ee42ac6a9ca702020640aaf65454b6a57f99991ae761c571dd96fcf",
    ),
    (
        "docs/rust-rewrite/w03/native-tests.json",
        "db4337dbdafb35edebe3f980b4ca9a795e9bd456d8daabb68f3cc771b94df5eb",
    ),
];
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct F09Row {
    path: String,
    prior_sha256: String,
    prior_bytes: usize,
    prior_blob: String,
    current_sha256: String,
    current_bytes: usize,
    mode: u32,
    inverse: Vec<Edit>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct F09Frozen {
    path: String,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct F09Composition {
    schema_version: u64,
    kind: String,
    baseline: String,
    qualification: String,
    rows: Vec<F09Row>,
    frozen_predecessors: Vec<F09Frozen>,
}
fn f09_decode(raw: &[u8], expected: &str) -> Result<F09Composition> {
    need(sha(raw) == expected, "F09 composition exact capsule")?;
    let c: F09Composition = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    need(
        c.schema_version == 1
            && c.kind == "PAGE_F09_W03_INVENTORY_COMPOSITION_V1"
            && c.baseline == F09_BASE
            && c.qualification == "SOURCE_ONLY_UNEXECUTED_INVENTORY_COMPOSITION"
            && c.rows.iter().map(|row| row.path.as_str()).eq(F09_PATHS)
            && c.frozen_predecessors
                .iter()
                .map(|f| (f.path.as_str(), f.sha256.as_str()))
                .eq(F09_FROZEN),
        "F09 composition closed paths and original endpoints",
    )?;
    Ok(c)
}
fn f09_regular(root: &Path, path: &str) -> Result<Material> {
    need(
        F09_PATHS.contains(&path)
            || path == F09_COMPOSITION
            || F09_FROZEN.iter().any(|(p, _)| *p == path),
        "F09 composition unlisted physical path",
    )?;
    #[cfg(unix)]
    {
        let (bytes, raw_mode) =
            bounded_source_reader::bounded_read(root, path, MAX_PHYSICAL_SOURCE_BYTES)?;
        let mode = permission_bits(raw_mode);
        need(mode == 0o644, "F09 composition exact mode")?;
        Ok(Material { bytes, mode })
    }
    #[cfg(not(unix))]
    {
        Err("F09 composition source mode requires Unix".into())
    }
}
fn f09_load(root: &Path) -> Result<F09Composition> {
    let raw = f09_regular(root, F09_COMPOSITION)?;
    let c = f09_decode(&raw.bytes, F09_COMPOSITION_SHA)?;
    for frozen in &c.frozen_predecessors {
        let material = f09_regular(root, &frozen.path)?;
        need(
            sha(&material.bytes) == frozen.sha256,
            "F09 original reader/capsule/inventory changed",
        )?;
        need(
            git(root, &["show", &format!("{F09_BASE}:{}", frozen.path)])? == material.bytes,
            "F09 immutable predecessor Git bytes differ",
        )?;
    }
    Ok(c)
}
fn f09_inverse(row: &F09Row, current: &Material) -> Result<Vec<u8>> {
    need(
        row.mode == 0o644
            && current.mode == row.mode
            && current.bytes.len() == row.current_bytes
            && sha(&current.bytes) == row.current_sha256,
        "F09 exact changed physical endpoint",
    )?;
    let prior = reconstruct(&current.bytes, &row.inverse)?;
    need(
        prior.len() == row.prior_bytes && sha(&prior) == row.prior_sha256,
        "F09 exact original endpoint",
    )?;
    Ok(prior)
}
fn f09_parents(root: &Path) -> Result<Vec<Vec<u8>>> {
    let c = f09_load(root)?;
    c.rows
        .iter()
        .map(|row| {
            let prior = f09_inverse(row, &f09_regular(root, &row.path)?)?;
            need(
                git(root, &["show", &format!("{F09_BASE}:{}", row.path)])? == prior
                    && git(root, &["ls-tree", F09_BASE, "--", &row.path])?
                        == format!("100644 blob {}\t{}\n", row.prior_blob, row.path).as_bytes(),
                "F09 exact original Git bytes/mode/blob differ",
            )?;
            Ok(prior)
        })
        .collect()
}
fn f09_parent(root: &Path, supplied: &[u8]) -> Result<Vec<u8>> {
    let physical = f09_regular(root, F09_PATHS[0])?;
    need(
        supplied == physical.bytes,
        "F09 supplied buffer differs from physical source",
    )?;
    f09_parents(root)?
        .into_iter()
        .next()
        .ok_or_else(|| "F09 original endpoint absent".into())
}
/// Called by both real W03 and T02 gates; controls use the production decoder,
/// exact endpoint verifier and original ordered inverse implementation.
pub(super) fn f09_controls(root: &Path) -> Result<()> {
    let c = f09_load(root)?;
    let parents = f09_parents(root)?;
    let raw = f09_regular(root, F09_COMPOSITION)?.bytes;
    let value: serde_json::Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    let mut tampered = raw.clone();
    tampered.push(b' ');
    need(
        f09_decode(&tampered, F09_COMPOSITION_SHA).is_err(),
        "F09 changed capsule accepted",
    )?;
    let mut missing = value.clone();
    missing["rows"]
        .as_array_mut()
        .ok_or("F09 control rows")?
        .pop();
    let mut extra = value.clone();
    extra["rows"]
        .as_array_mut()
        .ok_or("F09 control rows")?
        .push(value["rows"][0].clone());
    let mut duplicate = value.clone();
    duplicate["rows"][1] = value["rows"][0].clone();
    let mut unlisted = value.clone();
    unlisted["rows"][0]["path"] =
        serde_json::Value::String("crates/ssx-application/src/policy.rs".into());
    for bad in [missing, extra, duplicate, unlisted] {
        let bad = serde_json::to_vec(&bad).map_err(|e| e.to_string())?;
        // Structural rejection is independent of the outer immutable hash.
        // Production f09_load always uses F09_COMPOSITION_SHA, never this value.
        need(
            f09_decode(&bad, &sha(&bad)).is_err(),
            "F09 open path inventory accepted",
        )?;
    }
    need(
        f09_regular(root, "../unlisted").is_err(),
        "F09 unlisted path admitted",
    )?;
    for (row, prior) in c.rows.iter().zip(parents) {
        let current = f09_regular(root, &row.path)?;
        need(
            f09_inverse(row, &current)? == prior,
            "F09 original endpoint differs",
        )?;
        let mut changed = current.clone();
        changed.bytes[0] ^= 1;
        need(
            f09_inverse(row, &changed).is_err(),
            "F09 changed byte admitted",
        )?;
        let mut extra = current.clone();
        extra.bytes.push(b' ');
        need(f09_inverse(row, &extra).is_err(), "F09 extra byte admitted")?;
        let mut missing = current.clone();
        missing.bytes.pop();
        need(
            f09_inverse(row, &missing).is_err(),
            "F09 missing byte admitted",
        )?;
        let mut mode = current.clone();
        mode.mode = 0o755;
        need(f09_inverse(row, &mode).is_err(), "F09 wrong mode admitted")?;
        let old = Material {
            bytes: prior,
            mode: 0o644,
        };
        need(
            f09_inverse(row, &old).is_err(),
            "F09 prior accepted as current",
        )?;
        let mut omitted = row.clone();
        omitted.inverse.clear();
        need(
            f09_inverse(&omitted, &current).is_err(),
            "F09 omitted inverse admitted",
        )?;
        let mut altered = row.clone();
        altered.inverse[0].insert.push(' ');
        need(
            f09_inverse(&altered, &current).is_err(),
            "F09 altered inverse admitted",
        )?;
    }
    println!(
        "PAGE_F09_INVENTORY_COMPOSITION_CONTROLS exact:two:git:inverse:missing:extra:tamper:modes"
    );
    Ok(())
}

#[cfg(test)]
mod bounded_page_read_tests {
    use super::*;

    #[test]
    fn physical_page_reads_are_bounded_independently_of_projected_size() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let capsule = page_capsule(&root).unwrap();
        let mut larger_physical_rows = 0;
        for row in &capsule.rows {
            let physical = read_physical(&root, &row.path).unwrap();
            if physical.bytes.len() > row.after_bytes {
                larger_physical_rows += 1;
                assert!(
                    page_row(&root, row).is_ok(),
                    "physical page source: {}",
                    row.path
                );
            }
        }
        assert!(
            larger_physical_rows > 0,
            "fixture has rows whose physical source exceeds projected size"
        );

        for path in PAGE_CHAINED {
            let physical = read_physical(&root, path).unwrap();
            let projected = read(&root, path).unwrap();
            assert_ne!(
                physical.bytes, projected.bytes,
                "projection remains distinct for {path}"
            );
            assert_eq!(
                projected.bytes,
                page_original(&root, path).unwrap().unwrap()
            );
        }
    }
}
