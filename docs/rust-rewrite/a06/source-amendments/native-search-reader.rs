//! The existing sealed fcac -> a1b search transition, shared by A06 and T06.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, process::Command};
#[allow(
    clippy::duplicate_mod,
    reason = "Independent proof roots share this exact inverse"
)]
#[path = "../../a11/replay-scheduling-source.rs"]
mod a11_replay_source;
#[allow(
    clippy::duplicate_mod,
    reason = "Independent source gates include the same std-only bounded reader"
)]
#[path = "../../t08a/bounded_source_reader.rs"]
mod bounded_source_reader;
type Result<T> = std::result::Result<T, String>;
pub(crate) const SOURCE: &str = "crates/ssx-infra/src/search.rs";
const OLD: &str = "fcac2929eb6637960d5e1086c321f0eac62fc0f8446cf73f22d6b43406137b12";
const CURRENT: &str = "a1b310e2ef8692c96109bfd780c0e37d7e50692231e11eceb48e05860e0b5927";
const CAPSULE: &str = "docs/rust-rewrite/a06/source-amendments/post-a06-generation-v1.json";
const CAPSULE_SHA: &str = "3ff125fdcbca12bf6312ef875a613360319fdd11349fd2524a0fb932f31979cd";
const ARCHIVE: &str = "docs/rust-rewrite/a06/source-amendments/post-a06-233/search.rs.frozen";
const COMMIT: &str = "233c7934f9e2da5c2e94f0c1213945335d786502";
const BLOB: &str = "793b3a7edbbddead1866f72f97cc3bf5c789f9e7";
fn need(ok: bool, why: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(format!("T06 exact search successor: {why}"))
    }
}
fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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
    git_tree: Vec<u8>,
}
fn read(root: &Path, path: &str) -> Result<Material> {
    #[cfg(unix)]
    let (bytes, mode) = bounded_source_reader::bounded_read(root, path, 1048576)
        .map_err(|e| format!("{path}: {e}"))?;
    #[cfg(not(unix))]
    return Err("T06 source mode proof requires Unix".into());
    #[cfg(unix)]
    Ok(Material { bytes, mode })
}
fn row(raw: &[u8]) -> Result<Value> {
    need(
        raw.len() == 126027 && digest(raw) == CAPSULE_SHA,
        "sealed existing capsule",
    )?;
    let doc: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    need(
        doc["schema"] == "T02_POST_A06_CLOSED_GENERATION_V1"
            && doc["source_parent"] == COMMIT
            && doc["continuation_head"] == "4de0d641ea6e80b398f2cc12b46b2c818608bbac"
            && doc["rows"].as_array().map(Vec::len) == Some(24)
            && doc["callers"].as_array().map(Vec::len) == Some(77),
        "closed capsule membership",
    )?;
    let rows: Vec<_> = doc["rows"]
        .as_array()
        .ok_or("search rows absent")?
        .iter()
        .filter(|r| r["previous"]["path"] == SOURCE && r["previous"]["sha256"] == OLD)
        .collect();
    need(rows.len() == 1, "one exact historical search tuple")?;
    Ok(rows[0].clone())
}
fn reconstruct(prior: &[u8], edits: &Value) -> Result<Vec<u8>> {
    need(
        edits.as_array().is_some_and(|v| v.len() == 6),
        "six literal search edits",
    )?;
    ordered_edits(prior, edits)
}
fn ordered_edits(prior: &[u8], edits: &Value) -> Result<Vec<u8>> {
    let edits = edits.as_array().ok_or("search edits absent")?;
    need(!edits.is_empty(), "literal edits absent")?;
    let mut out = Vec::new();
    let mut end = 0;
    let mut previous = None;
    for e in edits {
        let at = e["at"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or("search edit offset")?;
        let remove = e["remove_utf8"]
            .as_str()
            .ok_or("search edit preimage")?
            .as_bytes();
        let insert = e["insert_utf8"]
            .as_str()
            .ok_or("search edit insertion")?
            .as_bytes();
        let next = at.checked_add(remove.len()).ok_or("search edit overflow")?;
        need(
            at >= end
                && previous.is_none_or(|p| at > p)
                && next <= prior.len()
                && prior[at..next] == *remove
                && (!remove.is_empty() || !insert.is_empty()),
            "ordered literal edit preimages",
        )?;
        out.extend_from_slice(&prior[end..at]);
        out.extend_from_slice(insert);
        end = next;
        previous = Some(at);
    }
    out.extend_from_slice(&prior[end..]);
    Ok(out)
}
fn proof(row: &Value, m: &Inputs) -> Result<()> {
    need(
        row["previous"] == json!({"path":SOURCE,"sha256":OLD,"bytes":86121,"mode":"0644"})
            && row["archive"] == json!({"path":ARCHIVE,"sha256":OLD,"bytes":86121,"mode":"0644"})
            && row["current"]
                == json!({"path":SOURCE,"sha256":CURRENT,"bytes":86610,"mode":"0644"})
            && row["source_commit"] == COMMIT
            && row["source_blob"] == BLOB,
        "exact transition operands",
    )?;
    need(
        m.archive.mode == 0o644 && m.current.mode == 0o644,
        "exact archive/current modes",
    )?;
    need(
        m.archive.bytes.len() == 86121
            && digest(&m.archive.bytes) == OLD
            && m.current.bytes.len() == 86610
            && digest(&m.current.bytes) == CURRENT,
        "exact archive/current bytes",
    )?;
    need(
        m.git_archive == m.archive.bytes
            && m.git_tree == format!("100644 blob {BLOB}\t{SOURCE}\n").as_bytes(),
        "historical Git bytes/tree/blob",
    )?;
    need(
        reconstruct(&m.archive.bytes, &row["edits"])? == m.current.bytes,
        "exact current reconstruction",
    )
}
fn load(root: &Path) -> Result<(Value, Inputs)> {
    let raw = read(root, CAPSULE)?;
    need(raw.mode == 0o644, "capsule mode")?;
    let row = row(&raw.bytes)?;
    let git = |args: &[&str]| -> Result<Vec<u8>> {
        let out = Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .map_err(|e| e.to_string())?;
        need(out.status.success(), "Git proof command")?;
        Ok(out.stdout)
    };
    let current = read(root, SOURCE)?;
    let mut m = Inputs {
        archive: read(root, ARCHIVE)?,
        current,
        git_archive: git(&["show", &format!("{COMMIT}:{SOURCE}")])?,
        git_tree: git(&["ls-tree", COMMIT, "--", SOURCE])?,
    };
    if let Some(prior) = page_prior(root, &row["current"], Some(&m.current.bytes))? {
        m.current.bytes = prior;
    }
    proof(&row, &m)?;
    Ok((row, m))
}
/// Used by the original post-A06 historical route after its sealed tuple selection.
pub(crate) fn materials_for_row(root: &Path, expected: &Value) -> Result<(Vec<u8>, Vec<u8>)> {
    let (sealed, m) = load(root)?;
    need(expected == &sealed, "exact supplied transition row")?;
    Ok((m.archive.bytes, m.current.bytes))
}
/// Only this exact T06 historical operand can use the existing physical successor.
pub(crate) fn verify(root: &Path, path: &str, expected: &str, supplied: &[u8]) -> Result<()> {
    need(path == SOURCE && expected == OLD, "exact historical caller")?;
    let raw = read(root, CAPSULE)?;
    need(raw.mode == 0o644, "capsule mode")?;
    let selected = row(&raw.bytes)?;
    let prior = page_prior(root, &selected["current"], Some(supplied))?
        .ok_or("selected search page successor missing")?;
    let (_, current) = materials_for_row(root, &selected)?;
    need(
        prior == current,
        "authenticated supplied predecessor matches sealed search proof",
    )
}
/// Additive controls called by the existing T06 identities, without new test names.
#[cfg(test)]
pub(crate) fn controls(root: &Path) -> Result<()> {
    page_controls(root)?;
    super::w07_t02_joint::controls(root)?;
    let (r, good) = load(root)?;
    let physical = read(root, SOURCE)?;
    verify(root, SOURCE, OLD, &physical.bytes)?;
    need(
        verify(root, SOURCE, OLD, &good.current.bytes).is_err(),
        "e127 proof predecessor supplied as physical current",
    )?;
    need(
        verify(root, "Cargo.lock", OLD, &good.current.bytes).is_err(),
        "wrong path accepted",
    )?;
    need(
        verify(root, SOURCE, CURRENT, &good.current.bytes).is_err(),
        "current hash as historical caller accepted",
    )?;
    need(
        verify(root, SOURCE, "wrong", &good.current.bytes).is_err(),
        "unknown caller accepted",
    )?;
    need(
        verify(root, SOURCE, OLD, &good.archive.bytes).is_err(),
        "historical material as current accepted",
    )?;
    need(row(b"{}").is_err(), "unsealed capsule accepted")?;
    for mode in [0o600, 0o4644] {
        let mut bad = good.clone();
        bad.current.mode = mode;
        need(proof(&r, &bad).is_err(), "current mode accepted")?;
        let mut bad = good.clone();
        bad.archive.mode = mode;
        need(proof(&r, &bad).is_err(), "archive mode accepted")?;
    }
    let mut bad = good.clone();
    bad.current.bytes[0] ^= 1;
    need(proof(&r, &bad).is_err(), "changed current accepted")?;
    let mut bad = good.clone();
    bad.archive.bytes[0] ^= 1;
    need(proof(&r, &bad).is_err(), "changed archive accepted")?;
    let mut bad = good.clone();
    bad.git_archive[0] ^= 1;
    need(proof(&r, &bad).is_err(), "changed Git bytes accepted")?;
    let mut bad = good.clone();
    bad.git_tree[0] ^= 1;
    need(proof(&r, &bad).is_err(), "changed Git mode/blob accepted")?;
    let mut altered_row = r.clone();
    altered_row["source_blob"] = json!("wrong blob");
    need(
        materials_for_row(root, &altered_row).is_err(),
        "altered supplied transition row accepted",
    )?;
    let mut bad = r.clone();
    bad["current"]["sha256"] = json!(OLD);
    need(proof(&bad, &good).is_err(), "changed transition accepted")?;
    let mut bad = r.clone();
    bad["edits"][0]["remove_utf8"] = json!("wrong preimage");
    need(proof(&bad, &good).is_err(), "changed preimage accepted")?;
    let mut bad = r.clone();
    bad["edits"][0]["insert_utf8"] = json!("wrong insertion");
    need(proof(&bad, &good).is_err(), "changed insertion accepted")?;
    let mut bad = r.clone();
    bad["edits"].as_array_mut().unwrap().swap(0, 1);
    need(proof(&bad, &good).is_err(), "unordered edits accepted")?;
    let mut bad = r.clone();
    bad["edits"].as_array_mut().unwrap().pop();
    need(proof(&bad, &good).is_err(), "missing edit accepted")?;
    Ok(())
}

// Eleven explicit operands: existing frames, five closed A13 sources, and
// the two audited shared/artifact transition operands.
// They are selected only after their existing historical
// callers have been authenticated. Reuse the one accepted 33-path page capsule;
// never broaden the generic A06 read_exact or reinterpret an archive as physical.
const PAGE_CAPSULE: &str = "docs/rust-rewrite/t02/source-amendments/lossless-page-1049-v1.json";
const PAGE_SHA: &str = "dfd7494b0ee42ac6a9ca702020640aaf65454b6a57f99991ae761c571dd96fcf";
const PAGE_BASE: &str = "e12744511013bd05370173e777daaef471bf9527";
const PAGE_OPERANDS: &[(&str, &str, usize)] = &[
    (SOURCE, CURRENT, 86610),
    (
        "crates/ssx-infra/tests/a13_dehashed.rs",
        "54f41684a2f7534c581bee17f562af4d6d97eacc81766d6433c2d2a998c22ed6",
        65083,
    ),
    (
        "crates/ssx-infra/tests/a08_factories.rs",
        "c0978ad1eb426b73043d82ec9691e06f12bd636829d1adbe9275953708185259",
        29122,
    ),
    (
        "crates/ssx-infra/tests/a09_factories.rs",
        "a23c6ac515cd06ca31147041d8b49e9bc0f0ca41686c0385033e1d58d6b66df7",
        37495,
    ),
    (
        "crates/ssx-domain/src/records.rs",
        "5e08c70c9adb8dc1f12562d560191ccf7b262edca73c6e6154057620e353d5bc",
        11011,
    ),
    (
        "docs/rust-rewrite/CASE_STUDY.md",
        "da92206b79b788b468fc8c0ab3b19f68fe6747d86b4f73af7d01ec362ff47a39",
        21096,
    ),
    (
        "crates/ssx-infra/tests/a13_hibp.rs",
        "0bb58e68252f427dc501c3eb996d8f6ed01d254edbfad8a06deb87346a46486c",
        20344,
    ),
    (
        "crates/ssx-infra/tests/a13_intelx.rs",
        "d1bcceec580af8f236e8cfb24bb68e3f5587c7c0bab4acb3eb5fb426a26bbb27",
        24217,
    ),
    (
        "crates/ssx-infra/src/adapters/vulnerability_tests.rs",
        "71c351bb896af5091fc0c79d50b823438456d39a05e5ad30321ce3853cc98d3f",
        36757,
    ),
    (
        "crates/ssx-infra/tests/a09_catalog_media.rs",
        "e25e5b9e756e5143cb5570f6a811bafb451122a7343a7f7a5b81d4fa8415ec43",
        12926,
    ),
    (
        "crates/ssx-infra/tests/a07_biomedical.rs",
        "f50dad891fe6f16e2b2363536a4c0c4cfd48c932ee7229730af50de8649e514b",
        34801,
    ),
    (
        "crates/ssx-infra/tests/a08_regulatory.rs",
        "64ca51a260c2d106e63f65aae06c4a912050ab2d8814958b69816ffae4e81254",
        12831,
    ),
    (
        "crates/ssx-infra/tests/a12_security.rs",
        "ee1339e68e04241029c78e17711fbff5b1a7b2e6033f5f6816de80bf46ef87ec",
        60225,
    ),
    (
        "crates/ssx-infra/src/adapters/jobs.rs",
        "93a7d5007dd782ec0f5fc3c79470f592fd02789b717864c1ebe6de9cc7b1844b",
        118691,
    ),
    (
        "crates/ssx-infra/src/adapters/a07_matrix_replay.rs",
        "1b84793a369ccbfe1eb3251fd653f65efd8570f7186e625436071faf3cdac14c",
        12214,
    ),
    (
        "crates/ssx-infra/tests/support/a07_source_replay.rs",
        "f44fa9e3ac288e63bedfad3f41e6f3bc40a0182e35024a45ce3fa3c4311da04a",
        9170,
    ),
    (
        "crates/ssx-infra/tests/a05_html.rs",
        "f362f6cc76018afcda82558650861916e7a3430988bf2b8b82c63bdf03aea700",
        30114,
    ),
    (
        "crates/ssx-infra/tests/a10_factories.rs",
        "05f4012759dd89bd3394081bc88d3f4b33d2fcfd17d6796bdd738cc382e4ba55",
        24508,
    ),
    (
        "crates/ssx-infra/tests/a11_factories.rs",
        "89add53e565a9d02c37b3b148fbf659f629e528ad8d51111f0f217196b4b630f",
        37305,
    ),
    (
        "crates/ssx-infra/tests/a11_replay.rs",
        "bd28a553076fad86c66b2f57837beee381842fbe40976354eb905215e7fe0897",
        23066,
    ),
];
fn page_document(root: &Path) -> Result<Value> {
    let raw = read(root, PAGE_CAPSULE)?;
    need(
        raw.mode == 0o644 && digest(&raw.bytes) == PAGE_SHA,
        "exact shared page capsule mode/hash",
    )?;
    let doc: Value = serde_json::from_slice(&raw.bytes).map_err(|e| e.to_string())?;
    need(
        doc["schema_version"] == 1
            && doc["kind"] == "T02_LOSSLESS_PAGE_1049_SOURCE_SUCCESSOR"
            && doc["base"] == PAGE_BASE
            && doc["rows"].as_array().is_some_and(|r| r.len() == 33),
        "closed shared page capsule membership",
    )?;
    Ok(doc)
}
fn page_payload(row: &Value, physical: &Material) -> Result<Vec<u8>> {
    need(
        physical.mode == 0o644
            && row["mode"] == 420
            && row["after_bytes"].as_u64() == Some(physical.bytes.len() as u64)
            && row["after_sha256"] == digest(&physical.bytes),
        "exact physical page afterimage",
    )?;
    let inverse = row["inverse"]
        .as_array()
        .ok_or("page inverse missing")?
        .iter()
        .map(|e| json!({"at":e["offset"],"remove_utf8":e["delete"],"insert_utf8":e["insert"]}))
        .collect::<Vec<_>>();
    let prior = ordered_edits(&physical.bytes, &json!(inverse))?;
    need(
        row["before_bytes"].as_u64() == Some(prior.len() as u64)
            && row["before_sha256"] == digest(&prior),
        "exact e127 page inverse",
    )?;
    Ok(prior)
}
// Test-only closed-admission clock successor. Authenticate the physical source
// before recovering the unchanged Page afterimage and its historical inverse.
const A10_CLOCK_PATH: &str = "crates/ssx-infra/tests/a10_factories.rs";
const A10_CLOCK_CAPSULE: &str = "docs/rust-rewrite/a10/admission-clock-successor-v1.json";
const A10_CLOCK_SHA: &str = "93cc50f1f3154e45e33ee1245037a6566f339a1cf6d97b01e19638dffcf88702";
fn a10_clock_decode(raw: &Material) -> Result<Value> {
    need(
        raw.mode == 0o644 && raw.bytes.len() == 1514 && digest(&raw.bytes) == A10_CLOCK_SHA,
        "A10 clock capsule identity/mode",
    )?;
    serde_json::from_slice(&raw.bytes).map_err(|e| e.to_string())
}
fn a10_clock_document(root: &Path) -> Result<Value> {
    a10_clock_decode(&read(root, A10_CLOCK_CAPSULE)?)
}
fn a10_clock_payload(doc: &Value, physical: &Material) -> Result<Material> {
    need(
        doc.as_object().is_some_and(|fields| fields.len() == 10)
            && doc["schema_version"] == 1
            && doc["kind"] == "A10_CLOSED_ADMISSION_CLOCK_SOURCE_SUCCESSOR"
            && doc["baseline"] == "9111f7d5c7a4d243544fd51fa11d34c93a12546e"
            && doc["path"] == A10_CLOCK_PATH
            && doc["mode"] == "0644"
            && doc["before_sha256"]
                == "8d00e116b3871b1397bdfc5ec4fdd6ba6662fd417b7b394787de80354ddf3335"
            && doc["after_sha256"]
                == "efad66ae0085fa4f5ae39b5100eec5fe27a4c8155c17d8f23e9434651d5b8ab5"
            && doc["before_bytes"] == 24574
            && doc["after_bytes"] == 24784,
        "A10 clock closed source tuple",
    )?;
    need(
        physical.mode == 0o644
            && physical.bytes.len() == 24784
            && digest(&physical.bytes)
                == "efad66ae0085fa4f5ae39b5100eec5fe27a4c8155c17d8f23e9434651d5b8ab5",
        "A10 clock current physical identity",
    )?;
    let current = std::str::from_utf8(&physical.bytes).map_err(|e| e.to_string())?;
    let edits = doc["edits"].as_array().ok_or("A10 clock edits absent")?;
    need(edits.len() == 2, "A10 clock exact two source spans")?;
    let mut prior = current.to_owned();
    for edit in edits.iter().rev() {
        let before = edit["before"].as_str().ok_or("A10 clock before absent")?;
        let after = edit["after"].as_str().ok_or("A10 clock after absent")?;
        need(
            edit.as_object().is_some_and(|fields| fields.len() == 2)
                && !before.is_empty()
                && !after.is_empty()
                && before != after
                && prior.matches(after).count() == 1,
            "A10 clock exact successor span",
        )?;
        prior = prior.replacen(after, before, 1);
    }
    need(
        prior.len() == 24574
            && digest(prior.as_bytes())
                == "8d00e116b3871b1397bdfc5ec4fdd6ba6662fd417b7b394787de80354ddf3335",
        "A10 clock exact Page afterimage",
    )?;
    let mut forward = prior.clone();
    for edit in edits {
        let before = edit["before"].as_str().ok_or("A10 clock before absent")?;
        let after = edit["after"].as_str().ok_or("A10 clock after absent")?;
        need(
            forward.matches(before).count() == 1,
            "A10 clock unique forward span",
        )?;
        forward = forward.replacen(before, after, 1);
    }
    need(
        forward.as_bytes() == physical.bytes.as_slice(),
        "A10 clock full forward reconstruction",
    )?;
    Ok(Material {
        bytes: prior.into_bytes(),
        mode: physical.mode,
    })
}
/// Shared A06/T02 projection: supplied bytes must be the actual current source.
pub(crate) fn a10_clock_current(root: &Path, path: &str, supplied: &[u8]) -> Result<Vec<u8>> {
    need(path == A10_CLOCK_PATH, "A10 clock unowned projection path")?;
    let actual = read(root, path)?;
    need(
        actual.bytes == supplied,
        "A10 clock supplied physical identity",
    )?;
    Ok(a10_clock_payload(&a10_clock_document(root)?, &actual)?.bytes)
}
fn a10_clock_prior(root: &Path, physical: Material) -> Result<Material> {
    Ok(Material {
        bytes: a10_clock_current(root, A10_CLOCK_PATH, &physical.bytes)?,
        mode: physical.mode,
    })
}
pub(crate) fn a10_clock_controls(root: &Path) -> Result<()> {
    let doc = a10_clock_document(root)?;
    let actual = read(root, A10_CLOCK_PATH)?;
    let prior = a10_clock_payload(&doc, &actual)?;
    need(
        a10_clock_current(root, A10_CLOCK_PATH, &actual.bytes)? == prior.bytes,
        "A10 clock actual shared projection",
    )?;
    need(
        a10_clock_current(root, A10_CLOCK_PATH, &prior.bytes).is_err(),
        "A10 clock rejects old supplied bytes",
    )?;
    need(
        a10_clock_current(root, "Cargo.lock", &actual.bytes).is_err(),
        "A10 clock rejects unowned path",
    )?;
    need(
        a10_clock_payload(&doc, &prior).is_err(),
        "A10 clock old source is not current",
    )?;
    let capsule = read(root, A10_CLOCK_CAPSULE)?;
    for mode in [0o600, 0o755, 0o4644] {
        let mut bad = capsule.clone();
        bad.mode = mode;
        need(
            a10_clock_decode(&bad).is_err(),
            "A10 clock changed capsule mode accepted",
        )?;
    }
    let mut capsule = capsule;
    capsule.bytes.push(b' ');
    need(
        a10_clock_decode(&capsule).is_err(),
        "A10 clock changed capsule accepted",
    )?;
    for field in [
        "schema_version",
        "kind",
        "baseline",
        "path",
        "mode",
        "before_sha256",
        "after_sha256",
        "before_bytes",
        "after_bytes",
    ] {
        let mut bad = doc.clone();
        bad[field] = json!("wrong");
        need(
            a10_clock_payload(&bad, &actual).is_err(),
            "A10 clock changed tuple accepted",
        )?;
    }
    for mutation in 0..4 {
        let mut bad = doc.clone();
        match mutation {
            0 => {
                bad["edits"].as_array_mut().unwrap().pop();
            }
            1 => {
                let edit = bad["edits"][0].clone();
                bad["edits"].as_array_mut().unwrap().push(edit);
            }
            2 => bad["edits"][0]["after"] = json!("changed source span"),
            _ => bad["edits"][0]["before"] = json!("changed predecessor span"),
        }
        need(
            a10_clock_payload(&bad, &actual).is_err(),
            "A10 clock missing/duplicate/changed edit accepted",
        )?;
    }
    for mode in [0o600, 0o755, 0o4644] {
        let mut bad = actual.clone();
        bad.mode = mode;
        need(
            a10_clock_payload(&doc, &bad).is_err(),
            "A10 clock changed source mode accepted",
        )?;
    }
    let current = std::str::from_utf8(&actual.bytes).map_err(|e| e.to_string())?;
    for edit in doc["edits"].as_array().unwrap() {
        let after = edit["after"]
            .as_str()
            .ok_or("A10 clock control span absent")?;
        for bytes in [
            current.replacen(after, "", 1).into_bytes(),
            format!("{current}{after}").into_bytes(),
            current.replacen(after, "changed body", 1).into_bytes(),
        ] {
            let bad = Material {
                bytes,
                mode: actual.mode,
            };
            need(
                a10_clock_payload(&doc, &bad).is_err(),
                "A10 clock missing/duplicate/changed source accepted",
            )?;
        }
    }
    Ok(())
}
// Test-only readiness successor. Physical source admission precedes the
// unchanged Page inverse; the two original test identities remain intact.
const A12_READINESS_PATH: &str = "crates/ssx-infra/tests/a12_security.rs";
fn a12_readiness_document(root: &Path) -> Result<Value> {
    let capsule = read(
        root,
        "docs/rust-rewrite/a12/readiness-clock-successor-v1.json",
    )?;
    need(
        capsule.mode == 0o644
            && digest(&capsule.bytes)
                == "a1370bb9517e102f9cba3da06875a45c0a108b2bed3f361b5310be6b0b78dfae",
        "A12 readiness capsule identity",
    )?;
    serde_json::from_slice(&capsule.bytes).map_err(|e| e.to_string())
}
fn a12_readiness_payload(doc: &Value, physical: &Material) -> Result<Material> {
    need(
        doc["path"] == A12_READINESS_PATH
            && doc["before_sha256"]
                == "8a4a5543bac835042288ace42f7abe1b9be923c21df97fcf267b2f843a096ec9"
            && doc["after_sha256"]
                == "485213883050542a5d4d3d388ff0a0cd7a6f08d022f0747c31cbb70ffb1ec499"
            && doc["before_bytes"] == 60291
            && doc["after_bytes"] == 63526,
        "A12 readiness closed source tuple",
    )?;
    need(
        physical.mode == 0o644
            && physical.bytes.len() == 63526
            && digest(&physical.bytes)
                == "485213883050542a5d4d3d388ff0a0cd7a6f08d022f0747c31cbb70ffb1ec499",
        "A12 readiness current physical identity",
    )?;
    let current = std::str::from_utf8(&physical.bytes).map_err(|e| e.to_string())?;
    let mut prior = current.to_owned();
    let edits = doc["edits"]
        .as_array()
        .ok_or("A12 readiness edits absent")?;
    need(edits.len() == 2, "A12 readiness exact two test bodies")?;
    for edit in edits.iter().rev() {
        let after = edit["after"].as_str().ok_or("A12 readiness after absent")?;
        let before = edit["before"]
            .as_str()
            .ok_or("A12 readiness before absent")?;
        need(
            !after.is_empty() && !before.is_empty() && prior.matches(after).count() == 1,
            "A12 readiness exact successor span",
        )?;
        prior = prior.replacen(after, before, 1);
    }
    need(
        prior.len() == 60291
            && digest(prior.as_bytes())
                == "8a4a5543bac835042288ace42f7abe1b9be923c21df97fcf267b2f843a096ec9",
        "A12 readiness exact Page predecessor",
    )?;
    let mut forward = prior.clone();
    for edit in edits {
        let before = edit["before"]
            .as_str()
            .ok_or("A12 readiness before absent")?;
        let after = edit["after"].as_str().ok_or("A12 readiness after absent")?;
        need(
            forward.matches(before).count() == 1,
            "A12 readiness unique forward span",
        )?;
        forward = forward.replacen(before, after, 1);
    }
    need(
        forward.as_bytes() == physical.bytes.as_slice(),
        "A12 readiness full forward reconstruction",
    )?;
    Ok(Material {
        bytes: prior.into_bytes(),
        mode: physical.mode,
    })
}
/// One current-admission projection shared by the active A06/A12 and T02 Page readers.
/// Frozen Page operands are returned only after authenticating actual physical bytes.
pub(crate) fn a12_readiness_current(root: &Path, path: &str, supplied: &[u8]) -> Result<Vec<u8>> {
    need(
        path == A12_READINESS_PATH,
        "A12 readiness unowned projection path",
    )?;
    let actual = read(root, path)?;
    need(
        actual.bytes == supplied,
        "A12 readiness supplied physical identity",
    )?;
    Ok(a12_readiness_payload(&a12_readiness_document(root)?, &actual)?.bytes)
}
fn a12_readiness_prior(root: &Path, physical: Material) -> Result<Material> {
    Ok(Material {
        bytes: a12_readiness_current(root, A12_READINESS_PATH, &physical.bytes)?,
        mode: physical.mode,
    })
}
fn a12_readiness_controls(root: &Path) -> Result<()> {
    let doc = a12_readiness_document(root)?;
    let actual = read(root, A12_READINESS_PATH)?;
    let prior = a12_readiness_payload(&doc, &actual)?;
    need(
        a12_readiness_current(root, A12_READINESS_PATH, &actual.bytes)? == prior.bytes,
        "A12 readiness actual shared projection",
    )?;
    need(
        a12_readiness_current(root, A12_READINESS_PATH, &prior.bytes).is_err(),
        "A12 readiness shared projection rejects old supplied bytes",
    )?;
    need(
        a12_readiness_current(root, "Cargo.lock", &actual.bytes).is_err(),
        "A12 readiness shared projection rejects unowned path",
    )?;
    need(
        a12_readiness_payload(&doc, &prior).is_err(),
        "A12 readiness old source is not current",
    )?;
    for mutation in 0..3 {
        let mut bad = doc.clone();
        match mutation {
            0 => {
                bad["edits"].as_array_mut().unwrap().pop();
            }
            1 => {
                let edit = bad["edits"][0].clone();
                bad["edits"].as_array_mut().unwrap().push(edit);
            }
            _ => bad["edits"][0]["after"] = json!("changed test body"),
        }
        need(
            a12_readiness_payload(&bad, &actual).is_err(),
            "A12 readiness missing/duplicate/changed edit accepted",
        )?;
    }
    let after = doc["edits"][0]["after"]
        .as_str()
        .ok_or("A12 readiness test body absent")?;
    let text = std::str::from_utf8(&actual.bytes).map_err(|e| e.to_string())?;
    for bytes in [
        text.replacen(after, "", 1).into_bytes(),
        format!("{text}{after}").into_bytes(),
        text.replacen(after, "changed body", 1).into_bytes(),
    ] {
        let bad = Material {
            bytes,
            mode: actual.mode,
        };
        need(
            a12_readiness_payload(&doc, &bad).is_err(),
            "A12 readiness missing/duplicate/changed source accepted",
        )?;
    }
    Ok(())
}
pub(crate) const A09_REPLAY: &str = "crates/ssx-infra/tests/a09_catalog_media.rs";

pub(crate) fn a09_replay_page_current(physical: &[u8]) -> Result<Vec<u8>> {
    a11_replay_source::a09_replay_prior(physical)
}

fn a09_replay_prior(physical: Material) -> Result<Material> {
    Ok(Material {
        bytes: a09_replay_page_current(&physical.bytes)?,
        mode: physical.mode,
    })
}

pub(crate) fn a11_replay_page_current(physical: &[u8]) -> Result<Vec<u8>> {
    a11_replay_source::prior(a11_replay_source::REPLAY, physical)
}

fn a11_replay_prior(physical: Material) -> Result<Material> {
    need(physical.mode == 0o644, "A11 current replay mode")?;
    Ok(Material {
        bytes: a11_replay_page_current(&physical.bytes)?,
        mode: physical.mode,
    })
}

/// Recover only these twenty exact e127 proof operands from authenticated physical
/// page successors. A supplied buffer is always compared to physical bytes first.
pub(crate) fn page_prior(
    root: &Path,
    expected: &Value,
    supplied: Option<&[u8]>,
) -> Result<Option<Vec<u8>>> {
    let path = expected["path"].as_str().ok_or("page caller path absent")?;
    let Some((_, pin, len)) = PAGE_OPERANDS.iter().find(|r| r.0 == path) else {
        return Ok(None);
    };
    need(
        *expected == json!({"path":path,"sha256":pin,"bytes":len,"mode":"0644"}),
        "exact e127 page caller tuple",
    )?;
    let physical = read(root, path)?;
    if let Some(supplied) = supplied {
        need(
            supplied == physical.bytes,
            "page supplied physical identity",
        )?;
    }
    let doc = page_document(root)?;
    let rows = doc["rows"]
        .as_array()
        .ok_or("page rows absent")?
        .iter()
        .filter(|r| r["path"] == path)
        .collect::<Vec<_>>();
    need(rows.len() == 1, "one exact page source row")?;
    let r = rows[0];
    need(
        r["before_sha256"] == *pin && r["before_bytes"] == *len,
        "page predecessor matches selected historical operand",
    )?;
    let physical = if path == SOURCE {
        Material {
            bytes: super::w07_t02_joint::page_current(root, path, &physical.bytes)?,
            mode: physical.mode,
        }
    } else if path == A09_REPLAY {
        a09_replay_prior(physical)?
    } else if path == a11_replay_source::REPLAY {
        a11_replay_prior(physical)?
    } else if path == A10_CLOCK_PATH {
        a10_clock_prior(root, physical)?
    } else if path == "crates/ssx-infra/tests/a12_security.rs" {
        a12_readiness_prior(root, physical)?
    } else {
        physical
    };
    let prior = page_payload(r, &physical)?;
    for (args, wanted) in [
        (
            vec!["show".to_owned(), format!("{PAGE_BASE}:{path}")],
            prior.clone(),
        ),
        (
            vec![
                "ls-tree".to_owned(),
                PAGE_BASE.to_owned(),
                "--".to_owned(),
                path.to_owned(),
            ],
            format!(
                "100644 blob {}\t{path}\n",
                r["before_blob"].as_str().ok_or("page source blob absent")?
            )
            .into_bytes(),
        ),
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .map_err(|e| e.to_string())?;
        need(
            out.status.success() && out.stdout == wanted,
            "page exact e127 Git material",
        )?;
    }
    Ok(Some(prior))
}
/// Same existing test identities exercise actual physical/new-to-e127 and legacy
/// reconstructions separately, including wrong caller/mode/edit/supplied buffers.
pub(crate) fn page_controls(root: &Path) -> Result<()> {
    a10_clock_controls(root)?;
    a12_readiness_controls(root)?;
    let doc = page_document(root)?;
    for &(path, pin, len) in PAGE_OPERANDS {
        let expected = json!({"path":path,"sha256":pin,"bytes":len,"mode":"0644"});
        let physical = read(root, path)?;
        let prior = page_prior(root, &expected, Some(&physical.bytes))?
            .ok_or("page control not selected")?;
        need(
            digest(&prior) == pin && prior.len() == len,
            "page caller positive",
        )?;
        need(
            page_prior(root, &expected, Some(&prior)).is_err(),
            "e127 accepted as physical page source",
        )?;
        let r = doc["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["path"] == path)
            .unwrap();
        for field in ["path", "sha256", "bytes", "mode"] {
            let mut bad = expected.clone();
            bad[field] = json!("wrong");
            if field == "path" {
                need(
                    page_prior(root, &bad, None)?.is_none(),
                    "unlisted page source selected",
                )?;
            } else {
                need(
                    page_prior(root, &bad, None).is_err(),
                    "altered page caller accepted",
                )?;
            }
        }
        let physical = if path == SOURCE {
            Material {
                bytes: super::w07_t02_joint::page_current(root, path, &physical.bytes)?,
                mode: physical.mode,
            }
        } else if path == A09_REPLAY {
            a09_replay_prior(physical)?
        } else if path == a11_replay_source::REPLAY {
            a11_replay_prior(physical)?
        } else if path == A10_CLOCK_PATH {
            a10_clock_prior(root, physical)?
        } else if path == A12_READINESS_PATH {
            a12_readiness_prior(root, physical)?
        } else {
            physical
        };
        page_payload(r, &physical)?;
        for mode in [0o600, 0o755, 0o4644] {
            let mut bad = physical.clone();
            bad.mode = mode;
            need(
                page_payload(r, &bad).is_err(),
                "altered physical page mode accepted",
            )?;
        }
        let mut bad = physical.clone();
        bad.bytes.push(b' ');
        need(
            page_payload(r, &bad).is_err(),
            "unlisted physical page change accepted",
        )?;
        let old = Material {
            bytes: prior,
            mode: 0o644,
        };
        need(
            page_payload(r, &old).is_err(),
            "historical page operand accepted as physical",
        )?;
        for mutation in 0..3 {
            let mut bad = r.clone();
            match mutation {
                0 => bad["inverse"] = json!([]),
                1 => {
                    bad["inverse"].as_array_mut().unwrap().pop();
                }
                _ => bad["inverse"][0]["insert"] = json!("wrong"),
            }
            need(
                page_payload(&bad, &physical).is_err(),
                "altered page inverse accepted",
            )?;
        }
    }
    let sealed = page_scoped_predecessor(root)?;
    let archive = read(root, sealed["scoped_historical"]["path"].as_str().unwrap())?;
    need(archive.mode == 0o644, "scoped historical archive mode")?;
    let caller = json!({"current":sealed["current"],"historical191":sealed["scoped_historical"],"edits":scoped_byte_edits(&sealed["scoped_edits"])?});
    let next = page_scoped(root, &caller, &archive.bytes)?;
    let physical = read(root, "crates/ssx-infra/tests/a13_dehashed.rs")?;
    need(
        next["current"]["sha256"] == digest(&physical.bytes)
            && next["current"] != caller["current"],
        "scoped actual physical advancement",
    )?;
    for field in ["current", "historical191", "edits"] {
        let mut bad = caller.clone();
        bad[field] = json!(null);
        if field == "current" {
            need(
                page_scoped(root, &bad, &archive.bytes)? == bad,
                "unselected scoped caller changed",
            )?;
        } else {
            need(
                page_scoped(root, &bad, &archive.bytes).is_err(),
                "altered scoped predecessor accepted",
            )?;
        }
    }
    let mut old_as_physical = next.clone();
    old_as_physical["current"] = caller["current"].clone();
    need(
        page_scoped(root, &old_as_physical, &archive.bytes).is_err(),
        "composed edits presented as original scoped predecessor",
    )?;
    Ok(())
}

fn page_scoped_predecessor(root: &Path) -> Result<Value> {
    let raw = read(root, CAPSULE)?;
    need(raw.mode == 0o644, "scoped predecessor capsule mode")?;
    row(&raw.bytes)?; // authenticates the existing 24/77 capsule, unchanged.
    let doc: Value = serde_json::from_slice(&raw.bytes).map_err(|e| e.to_string())?;
    let matches = doc["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            r["current"]["path"] == "crates/ssx-infra/tests/a13_dehashed.rs"
                && r["scoped_historical"].is_object()
        })
        .collect::<Vec<_>>();
    need(matches.len() == 1, "one exact DeHashed scoped predecessor")?;
    Ok(matches[0].clone())
}
fn scoped_byte_edits(edits: &Value) -> Result<Value> {
    Ok(json!(edits.as_array().ok_or("scoped predecessor edits absent")?.iter().map(|e| {
        Ok(json!({"at":e["at"],"remove":e["remove_utf8"].as_str().ok_or("scoped remove absent")?.as_bytes(),
            "insert":e["insert_utf8"].as_str().ok_or("scoped insert absent")?.as_bytes()}))
    }).collect::<Result<Vec<Value>>>()?))
}
/// Advance only the already-selected DeHashed scoped row. Both historical
/// relations are proved first; the A04 reader still consumes actual physical
/// current bytes and a current tuple fixed by the existing page capsule.
pub(crate) fn page_scoped(root: &Path, caller: &Value, historical: &[u8]) -> Result<Value> {
    const PATH: &str = "crates/ssx-infra/tests/a13_dehashed.rs";
    if caller["current"]["path"] != PATH {
        return Ok(caller.clone());
    }
    let sealed = page_scoped_predecessor(root)?;
    need(
        caller["current"] == sealed["current"]
            && caller["historical191"] == sealed["scoped_historical"]
            && caller["edits"] == scoped_byte_edits(&sealed["scoped_edits"])?
            && sealed["scoped_historical"]["bytes"].as_u64() == Some(historical.len() as u64)
            && sealed["scoped_historical"]["sha256"] == digest(historical),
        "exact authenticated scoped predecessor caller",
    )?;
    let physical = read(root, PATH)?;
    let prior = page_prior(root, &caller["current"], Some(&physical.bytes))?
        .ok_or("scoped page successor absent")?;
    need(
        ordered_edits(historical, &sealed["scoped_edits"])? == prior,
        "original historical-to-e127 scoped relation",
    )?;
    let old_text = std::str::from_utf8(historical).map_err(|e| e.to_string())?;
    let new_text = std::str::from_utf8(&physical.bytes).map_err(|e| e.to_string())?;
    let mut prefix = historical
        .iter()
        .zip(&physical.bytes)
        .take_while(|(a, b)| a == b)
        .count();
    while !old_text.is_char_boundary(prefix) || !new_text.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let mut suffix = historical[prefix..]
        .iter()
        .rev()
        .zip(physical.bytes[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !old_text.is_char_boundary(historical.len() - suffix)
        || !new_text.is_char_boundary(physical.bytes.len() - suffix)
    {
        suffix -= 1;
    }
    let literal = json!([{"at":prefix,"remove_utf8":&old_text[prefix..historical.len()-suffix],
        "insert_utf8":&new_text[prefix..physical.bytes.len()-suffix]}]);
    need(
        ordered_edits(historical, &literal)? == physical.bytes,
        "composed scoped physical relation",
    )?;
    let doc = page_document(root)?;
    let page = doc["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == PATH)
        .unwrap();
    let mut next = caller.clone();
    next["current"] = json!({"path":PATH,"sha256":page["after_sha256"],"bytes":page["after_bytes"],"mode":"0644"});
    next["edits"] = scoped_byte_edits(&literal)?;
    need(
        next["current"]["sha256"] == digest(&physical.bytes)
            && next["current"]["bytes"].as_u64() == Some(physical.bytes.len() as u64),
        "scoped current equals sealed physical page tuple",
    )?;
    Ok(next)
}
