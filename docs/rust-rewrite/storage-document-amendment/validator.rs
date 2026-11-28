//! Exact original/current binding for two reviewed storage-policy documents.
//! Coverage files and the historical A13 code-amendment chain stay immutable.
use sha2::{Digest, Sha256};

struct Binding {
    path: &'static str,
    before: &'static str,
    after: &'static str,
    archive_path: &'static str,
}
const BINDINGS: &[Binding] = &[
    Binding {
        path: "AGENTS.md",
        before: "d710c84ebad4582dc607cc3bdb806a5a5253259e4cabd5c515f51e55c3588af8",
        after: "7d681485699a897464cf248d22fa83bd81e7b85d96a0163f6c9dabc019f988f6",
        archive_path: "docs/rust-rewrite/storage-document-amendment/AGENTS.before.md",
    },
    Binding {
        path: "CONTRIBUTING.md",
        before: "2df6be141a3b06c662a4062af79eb074248ea70f297a7bf4c65432c10feba681",
        after: "5526fb36792e2e14c7fab4f476b557c63e3d9e8aaab324078152d732e9dd3016",
        archive_path: "docs/rust-rewrite/storage-document-amendment/CONTRIBUTING.before.md",
    },
];
fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
pub fn is_path(path: &str) -> bool {
    BINDINGS.iter().any(|binding| binding.path == path)
}
pub fn verify_historical(
    path: &str,
    original: &str,
    original_bytes: Option<usize>,
    current: &[u8],
    archive: &[u8],
) -> Result<(), String> {
    let binding = BINDINGS
        .iter()
        .find(|binding| binding.path == path)
        .ok_or("Unreviewed storage document path")?;
    if original != binding.before
        || digest(archive) != binding.before
        || original_bytes.is_some_and(|bytes| bytes != archive.len())
    {
        return Err("Storage document original/archive binding differs".into());
    }
    if digest(current) != binding.after {
        return Err("Reviewed storage document successor differs".into());
    }
    Ok(())
}

// The old d710 -> accepted504 relation remains above, explicitly historical.
// Live AGENTS bytes must instead reconstruct the one reviewed next successor.
const AGENTS_SUCCESSOR_SHA256: &str =
    "f88d4d259df22ac0f140bb42549157dd7e536346e55943efcfb305ea85d72e6e";
const ACCEPTED_AGENTS: &[u8] = include_bytes!("AGENTS.accepted-504.md.frozen");
const AGENTS_SUCCESSOR: &[u8] = include_bytes!("agents-successor-v2.json");
pub fn verify_successor(
    path: &str,
    expected_baseline: &str,
    baseline: &[u8],
    current: &[u8],
    raw: &[u8],
) -> Result<(), String> {
    if path != "AGENTS.md" || expected_baseline != BINDINGS[0].after {
        return Err("Unreviewed AGENTS successor caller".into());
    }
    if digest(raw) != AGENTS_SUCCESSOR_SHA256 {
        return Err("AGENTS successor capsule differs".into());
    }
    let doc: serde_json::Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    if doc["kind"] != "SLOPSEARX_STORAGE_AGENTS_SUCCESSOR_V2"
        || doc["source_path"] != path
        || doc["baseline"]["path"] != path
        || doc["current"]["path"] != path
        || doc["archive"]["source_path"] != path
        || doc["archive"]["path"]
            != "docs/rust-rewrite/storage-document-amendment/AGENTS.accepted-504.md.frozen"
        || doc["baseline"]["sha256"] != expected_baseline
        || doc["archive"]["sha256"] != expected_baseline
        || digest(baseline) != expected_baseline
        || doc["baseline"]["bytes"].as_u64() != Some(baseline.len() as u64)
        || doc["archive"]["bytes"].as_u64() != Some(baseline.len() as u64)
    {
        return Err("AGENTS accepted504 archive/caller differs".into());
    }
    if doc["current"]["sha256"] != digest(current)
        || doc["current"]["bytes"].as_u64() != Some(current.len() as u64)
    {
        return Err("AGENTS actual current bytes differ".into());
    }
    let edits = doc["edits"]
        .as_array()
        .ok_or("AGENTS finite edits absent")?;
    if edits.is_empty() {
        return Err("AGENTS finite edits empty".into());
    }
    let mut rebuilt = Vec::new();
    let mut cursor = 0;
    for edit in edits {
        let at = edit["at"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or("AGENTS edit offset invalid")?;
        let remove = edit["remove_utf8"]
            .as_str()
            .ok_or("AGENTS edit preimage absent")?
            .as_bytes();
        let insert = edit["insert_utf8"]
            .as_str()
            .ok_or("AGENTS edit insertion absent")?
            .as_bytes();
        let end = at.checked_add(remove.len()).ok_or("AGENTS edit overflow")?;
        if at < cursor || end > baseline.len() || baseline.get(at..end) != Some(remove) {
            return Err("AGENTS finite edit preimage/order differs".into());
        }
        rebuilt.extend_from_slice(&baseline[cursor..at]);
        rebuilt.extend_from_slice(insert);
        cursor = end;
    }
    rebuilt.extend_from_slice(&baseline[cursor..]);
    if rebuilt != current {
        return Err("AGENTS reconstructed successor differs".into());
    }
    Ok(())
}
const INTEGRATION_AGENTS_SHA256: &str =
    "78fdfad55988041ae0ddd2d618b7e43e076e752f30b33d8705e569c8972c723d";
const INTEGRATION_AGENTS_EDITS: &[(usize, usize, &str)] = &[(2338, 800, "")];

const INTEGRATION_CONTRIBUTING_SHA256: &str =
    "badcb46f75d81c85da2445d5ec8175d20c46c0172b71bfd0d8bd19382d62f094";
const INTEGRATION_CONTRIBUTING_EDITS: &[(usize, usize, &str)] = &[
    (876, 277, ""),
    (
        1835,
        410,
        "Documentation-only experiment PRs are automatically merged without code review,\nCI, or pre-commit; follow the scope verification and signed `[skip ci]` commit\nprocedure in the experiment guide. Implementation or mixed PRs retain the normal\nchecks and review requirements. For experiment-loop implementation PRs authored\nunder magnus919, the maintainer authorizes merging after all applicable CI passes\nand a positive Droid review, or a recorded substantive runner review if Droid\n",
    ),
];

// Preserve the original storage-policy proofs when the live guides evolve.
pub(super) fn integration_predecessor(path: &str, current: &[u8]) -> Result<Vec<u8>, String> {
    let (expected, edits) = match path {
        "AGENTS.md" => (INTEGRATION_AGENTS_SHA256, INTEGRATION_AGENTS_EDITS),
        "CONTRIBUTING.md" => (
            INTEGRATION_CONTRIBUTING_SHA256,
            INTEGRATION_CONTRIBUTING_EDITS,
        ),
        _ => return Err("Unreviewed integration document path".into()),
    };
    if digest(current) != expected {
        return Err("Integration document bytes differ".into());
    }
    let mut predecessor = current.to_vec();
    for &(start, length, prior) in edits.iter().rev() {
        predecessor.splice(start..start + length, prior.bytes());
    }
    Ok(predecessor)
}

pub fn verify(
    path: &str,
    original: &str,
    original_bytes: Option<usize>,
    current: &[u8],
    archive: &[u8],
) -> Result<(), String> {
    let predecessor = integration_predecessor(path, current)?;
    if path != "AGENTS.md" {
        return verify_historical(path, original, original_bytes, &predecessor, archive);
    }
    verify_historical(path, original, original_bytes, ACCEPTED_AGENTS, archive)?;
    verify_successor(
        path,
        BINDINGS[0].after,
        ACCEPTED_AGENTS,
        &predecessor,
        AGENTS_SUCCESSOR,
    )
}

pub fn archive_path(path: &str) -> Result<&'static str, String> {
    BINDINGS
        .iter()
        .find(|binding| binding.path == path)
        .map(|binding| binding.archive_path)
        .ok_or_else(|| "Unreviewed storage document path".into())
}
