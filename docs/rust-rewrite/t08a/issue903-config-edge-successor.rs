//! Exact T08 dependency and source successor edges; historical endpoints remain fixed.
#[allow(
    clippy::duplicate_mod,
    reason = "Independent proof roots share this exact inverse"
)]
#[path = "../a11/replay-scheduling-source.rs"]
mod a11_replay_source;
#[allow(
    clippy::duplicate_mod,
    reason = "Independent proof roots share the stateless exact-byte inverse"
)]
#[path = "rmcp-source-afterimage.rs"]
mod source_afterimage;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{path::Path, process::Command};
type Result<T> = std::result::Result<T, String>;
const BASE: &str = "7d904b9d46f4c4ba8c59dc1ba09828f9e7ea204d";
const CAPSULE: &[u8] = include_bytes!("issue903-config-edge-successor-v1.json");
const CAPSULE_SHA: &str = "35d67057cfc0ce960706f5b19ca473116d9ae2eac2f2a5e0c6d4466363f554c6";
const MAX_PHYSICAL_BYTES: u64 = 1_048_576;
// The gateway codec adds two edges to packages already present in Cargo.lock.
const T07_LOCK_BYTES: usize = 96228;
const T07_LOCK_SHA: &str = "d6ae7d6cfee09ca6cfdbffa6faaa7eb955d38d6de38b7d8d7c858c2491b2019f";
const GATEWAY_LOCK_BYTES: usize = 96107;
const GATEWAY_LOCK_SHA: &str = "e779fa77be4df46c9ec3005ce81fdf0c0c54319c252e8f055ca72f45506e7409";
const INSTALLED_GATEWAY_LOCK_BYTES: usize = 96154;
const INSTALLED_GATEWAY_LOCK_SHA: &str =
    "7685919743252d3b8642944fb494f81df2636af3e17a5b58b1767abf1b5e4b0d";
const INSTALLED_GATEWAY_LOCK_SOURCE: &str =
    include_str!("t07-installed-gateway-lock-afterimage.json");
const INSTALLED_GATEWAY_LOCK_SOURCE_SHA: &str =
    "6bc7592a2536777555b2976e51a133bf0cbf7a8f0da15788761110e888013d87";
const GATEWAY_LOCK_SOURCE: &str = include_str!("t07-gateway-reqwest-lock-afterimage.json");
const GATEWAY_LOCK_SOURCE_SHA: &str =
    "bbacc3197f28c25a837ea7a9e75af95eea1d7fdc40f5fdab69cf56bc76b62d90";
const GATEWAY_WORKSPACE_SOURCE: &str = include_str!("t07-gateway-workspace-afterimage.json");
const GATEWAY_WORKSPACE_SHA: &str =
    "8861f11c390df344505a3a4f13453514f4d61036311aec9db8c0d4c38cba6b1f";
const GATEWAY_MCP_SOURCE: &str = include_str!("t07-gateway-mcp-afterimage.json");
const GATEWAY_MCP_SHA: &str = "85fedc8fa655401a1899115274963b6b3f526f2e03ca5928e838b28ebdc2cc58";
const OAUTH_LOCK_SOURCE: &str = include_str!("t07-gateway-oauth-lock-afterimage.json");
const OAUTH_LOCK_SOURCE_SHA: &str =
    "9a129a5b09562ae193e757f2f2992fb0f9d4ad23bb969ba11e3b18f908753dd8";
const PIN_PROJECT_LITE_LOCK_SOURCE: &str = include_str!("pin-project-lite-lock-afterimage.json");
const PIN_PROJECT_LITE_LOCK_SOURCE_SHA: &str =
    "40e5896532229607fd45611c17400aba8ec4917222d287a5eb7e0eeb0daacf1c";
const PIN_PROJECT_LITE_LOCK_SHA: &str =
    "3ab49b0cd99b183e05d37fb25897dd96b844981ec1fdbb05f7639f7dd21362ef";
// RUSTSEC-2026-0649 and RUSTSEC-2026-0650 update the physical workspace and lock.
const SERDE_JSON_SOURCE: &str = include_str!("serde-json-security-afterimage.json");
const SERDE_JSON_SOURCE_SHA: &str =
    "fdc6d43e5fdac464169dddac5b9eb77c1c461ea30665f952bea06a67e246fc58";
const SERDE_JSON_LOCK_BYTES: usize = 101640;
const SERDE_JSON_LOCK_SHA: &str =
    "f9c2b54c1dc6bb9a6a4c21d5ce9244396cba302f9752b2575832cc605b43d864";
// Project the current serde family past its yanked 1.0.229 predecessor.
const SERDE_YANK_SOURCE: &str = include_str!("serde-yank-afterimage.json");
const SERDE_YANK_SOURCE_SHA: &str =
    "fb7219733070d93c7b34e7f4015577e2f938649e841cb9c2f6874f476fc3f9da";
const SERDE_YANK_LOCK_BYTES: usize = 101640;
const SERDE_YANK_LOCK_SHA: &str =
    "e9ce038493984cc7609a537138848a96bd234dad236cfa92c24d3c0540123493";
// T03 adds only the developer PNG decoder and its one new registry dependency.
const T03_PNG_TOOL_BASE: &str = "2f4db5c235ff043aa525c6ada28a2a4ccd73c6c9";
const T03_PNG_TOOL_SOURCE: &[u8] = include_bytes!("t03-png-tool-afterimage-v1.json");
const T03_PNG_TOOL_SHA: &str = "4ef767881e758abee4ac170cb0c643aa8abc472038331ec0136097b6e7396d47";
const T03_PNG_PATHS: [(&str, usize); 2] = [("Cargo.lock", 3), ("crates/xtask/Cargo.toml", 1)];
const WORKER_LOCK_SOURCE: &str = include_str!("o04-research-worker-lock-afterimage.json");
const WORKER_LOCK_SOURCE_SHA: &str =
    "4470e64d378afb0dc246ae6a7510c844b11d8713653ef6812b674c749fad1b5c";
const WORKER_LOCK_BYTES: usize = 101640;
const WORKER_LOCK_SHA: &str = "839eefe11154ec56a5c189fdfe428a7d7dd9905c4687067b6a65587bb772c09f";
const OAUTH_LOCK_BYTES: usize = 101588;
const OAUTH_LOCK_SHA: &str = "5aec5f07b1143105a5100447e16d1696f15515e1524b9d9feb55683dcc8c035b";
const OAUTH_MCP_SOURCE: &str = include_str!("t07-gateway-oauth-mcp-afterimage.json");
const OAUTH_MCP_SHA: &str = "0d5fc70fe07b34019f0a0aeffd9843bafd1c5e5ea831a922f89e55b00ad9764f";
const T07_IDNA_EDGE: usize = 70349;
const T07_TEXT_EDGE: usize = 70373;
const T03_READER_PATH: &str = "docs/rust-rewrite/t03/source-successor-v1.rs";
const BRAVE_NEWS_T03_READER_SOURCE: &str = include_str!("brave-news-t03-reader-afterimage.json");
const BRAVE_NEWS_T03_READER_SHA: &str =
    "1d1b35eb1128f128579e9763ceed72445b9830cff7dc660e504ccc259e1b25de";
const O05_RESEARCH_T03_READER_SOURCE: &str =
    include_str!("o05-research-t03-reader-afterimage.json");
const O05_RESEARCH_T03_READER_SHA: &str =
    "724e32de6860936c247b3084c14ee46ec2edd686b79648a6a51609065c6d952e";
const O04_RELEASE_T03_READER_SOURCE: &str = include_str!("o04-release-t03-reader-afterimage.json");
const O04_RELEASE_T03_READER_SHA: &str =
    "188cf265d204f4c8cee9288b7e933bc002bc4a810f6832b4a7e1a7e04c26bf65";
const O04_T03_READER_SOURCE: &str = include_str!("o04-credentialed-search-reader-afterimage.json");
const O04_T03_READER_SHA: &str = "9bcc84ccd044bb70604dcb61d58a55585e64ec009dbd879ab783ea6298951c56";
const W10_FINAL_T03_READER_SOURCE: &str = include_str!("w10-final-t03-reader-afterimage.json");
const W10_FINAL_T03_READER_SHA: &str =
    "d6a8dd7e12884e03483d4ed49d20f7fcf7d99a2eeed29310b68ca2d8045c1cea";
const W10_COMPOSE_T03_READER_SOURCE: &str = include_str!("w10-compose-t03-reader-afterimage.json");
const W10_COMPOSE_T03_READER_SHA: &str =
    "e8ae200e9f79a43345216efd8aa7223d950c7e0aa61e1f3ccea03913a6853122";
const W10_RESEARCH_T03_READER_SOURCE: &str =
    include_str!("w10-research-t03-reader-afterimage.json");
const W10_RESEARCH_T03_READER_SHA: &str =
    "b1f762b09ac2ffa865a0f7c9af55cd6ce384022635126b18d6e7e7c47f1628fd";
const W10_ACK_T03_READER_SOURCE: &str = include_str!("w10-ack-t03-reader-afterimage.json");
const W10_ACK_T03_READER_SHA: &str =
    "f43c4ee7b84a2c61aeb1b618255a83d8c400d90b034e8599e7114c5c8690efe2";
const W10_INDEX_T03_READER_SOURCE: &str = include_str!("w10-index-t03-reader-afterimage.json");
const W10_INDEX_T03_READER_SHA: &str =
    "30834bb87e2c2ead1bcbf54a57c1c1e5b05aa15c001437be75f3f5dc1a41ba4e";
const W10_T03_READER_SOURCE: &str = include_str!("w10-t03-reader-afterimage.json");
const W10_T03_READER_SHA: &str = "54c295a0276f41f36fce676afc2c1b9da0f25a44107f4f9daa09b4ffe7ae33c2";
const T09_T03_READER_SOURCE: &str = include_str!("t09-t03-reader-afterimage.json");
const T09_T03_READER_SHA: &str = "e4113304ad4054a298f51cf2fabccd1749b2c423560c4e3c7bff9928fa4a5d39";

const O07_INFRA_SOURCE: &str = include_str!("o07-collection-lease-infra-afterimage.json");
const O07_INFRA_SHA: &str = "9d66ff217e6b3b4ddd4c275c6ae7bfe80c209422b8272d36d4f34f7b1c31a6d6";

const O07_CLOCK_INFRA_SOURCE: &str = include_str!("o07-collection-clock-infra-afterimage.json");
const O07_CLOCK_INFRA_SHA: &str =
    "2a63337a4ff87ae12c69d8fec57c68c20b6ee75ecf6e99223d69bbd0259a8a21";

const O07_SAVED_INFRA_SOURCE: &str = include_str!("o07-saved-package-infra-afterimage.json");
const O07_SAVED_INFRA_SHA: &str =
    "d2b35a53c4957d117e3b58b02b2ca4a02170fbb526a1d4d9b9beaa651238d43c";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capsule {
    schema: String,
    baseline_commit: String,
    rows: Vec<Row>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    path: String,
    prior: Prior,
    current: Current,
    edits: Vec<Edit>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prior {
    bytes: usize,
    sha256: String,
    mode: String,
    git_blob: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Current {
    bytes: usize,
    sha256: String,
    mode: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    offset: usize,
    remove_utf8: String,
    insert_utf8: String,
}
fn need(ok: bool, reason: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(format!("T08 issue903 config successor: {reason}"))
    }
}
fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn capsule() -> Result<Capsule> {
    need(sha(CAPSULE) == CAPSULE_SHA, "compiled capsule digest")?;
    let capsule: Capsule = serde_json::from_slice(CAPSULE).map_err(|e| e.to_string())?;
    need(
        capsule.schema == "ISSUE903_CONFIG_EDGE_SUCCESSOR_V1"
            && capsule.baseline_commit == BASE
            && capsule.rows.len() == 10
            && capsule.rows[0].path == "Cargo.lock"
            && capsule.rows[1].path == "crates/ssx-cli-check/Cargo.toml"
            && capsule.rows[2].path == "crates/ssx-mcp/Cargo.toml"
            && capsule.rows[3].path
                == "docs/rust-rewrite/a06/source-amendments/native-search-reader.rs"
            && capsule.rows[4].path == "docs/rust-rewrite/a06/source-amendments/w07-t02-joint.rs"
            && capsule.rows[5].path == "docs/rust-rewrite/t03/source-successor-v1.rs"
            && capsule.rows[6].path == "crates/ssx-infra/Cargo.toml"
            && capsule.rows[7].path
                == "docs/rust-rewrite/a06/source-amendments/shared-successor.rs"
            && capsule.rows[8].path == "crates/xtask/src/w07.rs"
            && capsule.rows[9].path == "crates/xtask/Cargo.toml",
        "closed ten-path capsule identity/order",
    )?;
    for row in &capsule.rows {
        need(
            row.prior.mode == "0644" && row.current.mode == "0644" && !row.edits.is_empty(),
            "closed prior/current mode, size, and change spans",
        )?;
    }
    Ok(capsule)
}
fn t03_png_tool_capsule() -> Result<Capsule> {
    need(
        sha(T03_PNG_TOOL_SOURCE) == T03_PNG_TOOL_SHA,
        "compiled T03 PNG tool afterimage digest",
    )?;
    let capsule: Capsule =
        serde_json::from_slice(T03_PNG_TOOL_SOURCE).map_err(|error| error.to_string())?;
    need(
        capsule.schema == "T03_PNG_TOOL_AFTERIMAGE_V1"
            && capsule.baseline_commit == T03_PNG_TOOL_BASE
            && capsule.rows.len() == T03_PNG_PATHS.len(),
        "closed T03 PNG tool afterimage identity",
    )?;
    for (row, (path, edit_count)) in capsule.rows.iter().zip(T03_PNG_PATHS) {
        need(
            row.path == path
                && row.prior.mode == "0644"
                && row.current.mode == "0644"
                && row.edits.len() == edit_count
                && row
                    .edits
                    .iter()
                    .all(|edit| edit.remove_utf8.is_empty() && !edit.insert_utf8.is_empty()),
            "closed add-only T03 PNG lock and xtask manifest scope",
        )?;
    }
    let lock = &capsule.rows[0];
    need(
        lock.prior.bytes == SERDE_YANK_LOCK_BYTES && lock.prior.sha256 == SERDE_YANK_LOCK_SHA,
        "T03 PNG tool lock connects to the exact serde-yank predecessor",
    )?;
    Ok(capsule)
}

fn t03_png_tool_prior(path: &str, current: &[u8]) -> Result<Vec<u8>> {
    let capsule = t03_png_tool_capsule()?;
    let row = capsule
        .rows
        .iter()
        .find(|row| row.path == path)
        .ok_or("unowned T03 PNG tool source path")?;
    project_spans(row, current)
}

#[allow(
    dead_code,
    reason = "W07/O02 use this authority; independent source gates also include this module"
)]
pub(crate) fn current_lock_identity() -> Result<(usize, String)> {
    let capsule = capsule()?;
    let row = capsule
        .rows
        .into_iter()
        .next()
        .ok_or("missing Cargo.lock row")?;
    need(
        row.current.bytes == 96206
            && row.current.sha256
                == "5f4d339df70efcfa71a6ad6d878d4078c6250cd1a54279c8716123f2276e0c99",
        "T07 lock predecessor identity",
    )?;
    need(
        sha(OAUTH_LOCK_SOURCE.as_bytes()) == OAUTH_LOCK_SOURCE_SHA,
        "T07 installed OAuth lock receipt identity",
    )?;
    need(
        sha(PIN_PROJECT_LITE_LOCK_SOURCE.as_bytes()) == PIN_PROJECT_LITE_LOCK_SOURCE_SHA,
        "pin-project-lite lock receipt identity",
    )?;
    need(
        sha(WORKER_LOCK_SOURCE.as_bytes()) == WORKER_LOCK_SOURCE_SHA,
        "O04 research worker lock receipt identity",
    )?;
    need(
        sha(SERDE_JSON_SOURCE.as_bytes()) == SERDE_JSON_SOURCE_SHA,
        "serde_json security source receipt identity",
    )?;
    need(
        sha(SERDE_YANK_SOURCE.as_bytes()) == SERDE_YANK_SOURCE_SHA,
        "serde yank source receipt identity",
    )?;
    let png = t03_png_tool_capsule()?;
    let lock = &png.rows[0].current;
    Ok((lock.bytes, lock.sha256.clone()))
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| error.to_string())?;
    need(output.status.success(), "prior Git identity command")?;
    Ok(output.stdout)
}
#[allow(
    dead_code,
    reason = "Used by source-composition gates; the standalone checker also compiles this shared module"
)]
pub(crate) fn owns(path: &str) -> bool {
    matches!(
        path,
        "docs/rust-rewrite/a06/source-amendments/native-search-reader.rs"
            | "docs/rust-rewrite/a06/source-amendments/w07-t02-joint.rs"
            | "docs/rust-rewrite/t03/source-successor-v1.rs"
            | "docs/rust-rewrite/a06/source-amendments/shared-successor.rs"
            | "crates/xtask/src/w07.rs"
    )
}
fn serde_json_security_prior(path: &str, current: &[u8]) -> Result<Vec<u8>> {
    source_afterimage::runtime_prior(
        SERDE_JSON_SOURCE,
        SERDE_JSON_SOURCE_SHA,
        path,
        current,
        0o644,
    )?
    .ok_or_else(|| "unowned serde_json security source".into())
}

fn serde_yank_prior(path: &str, current: &[u8]) -> Result<Vec<u8>> {
    source_afterimage::runtime_prior(
        SERDE_YANK_SOURCE,
        SERDE_YANK_SOURCE_SHA,
        path,
        current,
        0o644,
    )?
    .ok_or_else(|| "unowned serde yank source".into())
}

fn t07_codec_lock_prior(current: &[u8]) -> Result<Vec<u8>> {
    let preceding = t03_png_tool_prior("Cargo.lock", current)?;
    let preceding = serde_yank_prior("Cargo.lock", &preceding)?;
    need(
        preceding.len() == SERDE_JSON_LOCK_BYTES && sha(&preceding) == SERDE_JSON_LOCK_SHA,
        "serde yank lock predecessor identity",
    )?;
    let preceding = serde_json_security_prior("Cargo.lock", &preceding)?;
    need(
        preceding.len() == WORKER_LOCK_BYTES && sha(&preceding) == WORKER_LOCK_SHA,
        "serde_json security lock predecessor identity",
    )?;
    let worker_prior = source_afterimage::prior(
        WORKER_LOCK_SOURCE,
        WORKER_LOCK_SOURCE_SHA,
        "Cargo.lock",
        &preceding,
        0o644,
    )?;
    need(
        worker_prior.len() == OAUTH_LOCK_BYTES && sha(&worker_prior) == PIN_PROJECT_LITE_LOCK_SHA,
        "O04 research worker lock predecessor identity",
    )?;
    let oauth_lock = source_afterimage::prior(
        PIN_PROJECT_LITE_LOCK_SOURCE,
        PIN_PROJECT_LITE_LOCK_SOURCE_SHA,
        "Cargo.lock",
        &worker_prior,
        0o644,
    )?;
    need(
        oauth_lock.len() == OAUTH_LOCK_BYTES && sha(&oauth_lock) == OAUTH_LOCK_SHA,
        "pin-project-lite lock predecessor identity",
    )?;
    let installed_gateway_lock = source_afterimage::prior(
        OAUTH_LOCK_SOURCE,
        OAUTH_LOCK_SOURCE_SHA,
        "Cargo.lock",
        &oauth_lock,
        0o644,
    )?;
    need(
        installed_gateway_lock.len() == INSTALLED_GATEWAY_LOCK_BYTES
            && sha(&installed_gateway_lock) == INSTALLED_GATEWAY_LOCK_SHA,
        "T07 installed OAuth lock predecessor identity",
    )?;
    let exact_target_lock = source_afterimage::prior(
        INSTALLED_GATEWAY_LOCK_SOURCE,
        INSTALLED_GATEWAY_LOCK_SOURCE_SHA,
        "Cargo.lock",
        &installed_gateway_lock,
        0o644,
    )?;
    need(
        exact_target_lock.len() == GATEWAY_LOCK_BYTES
            && sha(&exact_target_lock) == GATEWAY_LOCK_SHA,
        "T07 installed gateway lock predecessor identity",
    )?;
    let previous = source_afterimage::prior(
        GATEWAY_LOCK_SOURCE,
        GATEWAY_LOCK_SOURCE_SHA,
        "Cargo.lock",
        &exact_target_lock,
        0o644,
    )?;
    let current = previous.as_slice();
    need(
        current.len() == T07_LOCK_BYTES && sha(current) == T07_LOCK_SHA,
        "T07 exact current lock identity",
    )?;
    const IDNA: &[u8] = b" \"idna\",\n";
    const TEXT: &[u8] = b" \"ssx-json\",\n";
    let idna_end = T07_IDNA_EDGE + IDNA.len();
    let text_end = T07_TEXT_EDGE + TEXT.len();
    need(
        current.get(T07_IDNA_EDGE..idna_end) == Some(IDNA)
            && current.get(T07_TEXT_EDGE..text_end) == Some(TEXT),
        "T07 exact codec edges",
    )?;
    Ok([
        &current[..T07_IDNA_EDGE],
        &current[idna_end..T07_TEXT_EDGE],
        &current[text_end..],
    ]
    .concat())
}

#[allow(
    dead_code,
    reason = "The standalone shared custody reader owns workspace manifest replay"
)]
pub(crate) fn gateway_workspace_prior(current: &[u8]) -> Result<Vec<u8>> {
    let preceding = serde_yank_prior("Cargo.toml", current)?;
    let preceding = serde_json_security_prior("Cargo.toml", &preceding)?;
    source_afterimage::prior(
        GATEWAY_WORKSPACE_SOURCE,
        GATEWAY_WORKSPACE_SHA,
        "Cargo.toml",
        &preceding,
        0o644,
    )
}

fn project_row(row: &Row, current: &[u8]) -> Result<Vec<u8>> {
    let lock_prior = (row.path == "Cargo.lock")
        .then(|| t07_codec_lock_prior(current))
        .transpose()?;
    let current = lock_prior.as_deref().unwrap_or(current);
    let preceding = match row.path.as_str() {
        "crates/xtask/Cargo.toml" => Some(t03_png_tool_prior(&row.path, current)?),
        "crates/ssx-infra/Cargo.toml" => {
            let clock_manifest = source_afterimage::prior(
                O07_SAVED_INFRA_SOURCE,
                O07_SAVED_INFRA_SHA,
                &row.path,
                current,
                0o644,
            )?;
            let lease_manifest = source_afterimage::prior(
                O07_CLOCK_INFRA_SOURCE,
                O07_CLOCK_INFRA_SHA,
                &row.path,
                &clock_manifest,
                0o644,
            )?;
            Some(source_afterimage::prior(
                O07_INFRA_SOURCE,
                O07_INFRA_SHA,
                &row.path,
                &lease_manifest,
                0o644,
            )?)
        }
        "crates/ssx-mcp/Cargo.toml" => {
            let gateway_manifest = source_afterimage::prior(
                OAUTH_MCP_SOURCE,
                OAUTH_MCP_SHA,
                &row.path,
                current,
                0o644,
            )?;
            Some(source_afterimage::prior(
                GATEWAY_MCP_SOURCE,
                GATEWAY_MCP_SHA,
                &row.path,
                &gateway_manifest,
                0o644,
            )?)
        }
        a11_replay_source::NATIVE_READER | a11_replay_source::SHARED_READER => {
            Some(a11_replay_source::prior(&row.path, current)?)
        }
        T03_READER_PATH => {
            let pre_brave_news = source_afterimage::prior(
                BRAVE_NEWS_T03_READER_SOURCE,
                BRAVE_NEWS_T03_READER_SHA,
                &row.path,
                current,
                0o644,
            )?;
            let pre_o05 = source_afterimage::prior(
                O05_RESEARCH_T03_READER_SOURCE,
                O05_RESEARCH_T03_READER_SHA,
                &row.path,
                &pre_brave_news,
                0o644,
            )?;
            let pre_release = source_afterimage::prior(
                O04_RELEASE_T03_READER_SOURCE,
                O04_RELEASE_T03_READER_SHA,
                &row.path,
                &pre_o05,
                0o644,
            )?;
            let pre_o04 = source_afterimage::prior(
                O04_T03_READER_SOURCE,
                O04_T03_READER_SHA,
                &row.path,
                &pre_release,
                0o644,
            )?;
            let compose_console = source_afterimage::prior(
                W10_FINAL_T03_READER_SOURCE,
                W10_FINAL_T03_READER_SHA,
                &row.path,
                &pre_o04,
                0o644,
            )?;
            let research_console = source_afterimage::prior(
                W10_COMPOSE_T03_READER_SOURCE,
                W10_COMPOSE_T03_READER_SHA,
                &row.path,
                &compose_console,
                0o644,
            )?;
            let ack_console = source_afterimage::prior(
                W10_RESEARCH_T03_READER_SOURCE,
                W10_RESEARCH_T03_READER_SHA,
                &row.path,
                &research_console,
                0o644,
            )?;
            let index_console = source_afterimage::prior(
                W10_ACK_T03_READER_SOURCE,
                W10_ACK_T03_READER_SHA,
                &row.path,
                &ack_console,
                0o644,
            )?;
            let saved_console = source_afterimage::prior(
                W10_INDEX_T03_READER_SOURCE,
                W10_INDEX_T03_READER_SHA,
                &row.path,
                &index_console,
                0o644,
            )?;
            let t09 = source_afterimage::prior(
                W10_T03_READER_SOURCE,
                W10_T03_READER_SHA,
                &row.path,
                &saved_console,
                0o644,
            )?;
            Some(source_afterimage::prior(
                T09_T03_READER_SOURCE,
                T09_T03_READER_SHA,
                &row.path,
                &t09,
                0o644,
            )?)
        }
        _ => None,
    };
    project_spans(row, preceding.as_deref().unwrap_or(current))
}

fn project_spans(row: &Row, current: &[u8]) -> Result<Vec<u8>> {
    need(
        current.len() == row.current.bytes,
        &format!("opened current byte length for {}", row.path),
    )?;
    need(
        sha(current) == row.current.sha256,
        &format!("opened current digest for {}", row.path),
    )?;
    let mut prior = Vec::new();
    let mut current_cursor = 0usize;
    let mut prior_cursor = 0usize;
    for edit in &row.edits {
        let remove = edit.remove_utf8.as_bytes();
        let insert = edit.insert_utf8.as_bytes();
        let unchanged = edit
            .offset
            .checked_sub(prior_cursor)
            .ok_or("successor edit order")?;
        let current_end = current_cursor
            .checked_add(unchanged)
            .ok_or("successor current cursor overflow")?;
        prior.extend_from_slice(
            current
                .get(current_cursor..current_end)
                .ok_or("successor unchanged current span")?,
        );
        let inserted_end = current_end
            .checked_add(insert.len())
            .ok_or("successor inserted span overflow")?;
        need(
            current.get(current_end..inserted_end) == Some(insert),
            "exact dependency/source insertion span",
        )?;
        prior.extend_from_slice(remove);
        current_cursor = inserted_end;
        prior_cursor = edit
            .offset
            .checked_add(remove.len())
            .ok_or("successor prior cursor overflow")?;
    }
    prior.extend_from_slice(
        current
            .get(current_cursor..)
            .ok_or("successor current suffix")?,
    );
    need(
        prior.len() == row.prior.bytes && sha(&prior) == row.prior.sha256,
        "exact projected prior bytes",
    )?;
    let mut forward = Vec::new();
    let mut prior_cursor = 0usize;
    let mut current_cursor = 0usize;
    for edit in &row.edits {
        let remove = edit.remove_utf8.as_bytes();
        let insert = edit.insert_utf8.as_bytes();
        let unchanged = edit
            .offset
            .checked_sub(prior_cursor)
            .ok_or("successor forward edit order")?;
        let prior_end = prior_cursor
            .checked_add(unchanged)
            .ok_or("successor prior span overflow")?;
        forward.extend_from_slice(
            prior
                .get(prior_cursor..prior_end)
                .ok_or("successor prior unchanged span")?,
        );
        let removed_end = prior_end
            .checked_add(remove.len())
            .ok_or("successor removed span overflow")?;
        need(
            prior.get(prior_end..removed_end) == Some(remove),
            "exact predecessor source span",
        )?;
        forward.extend_from_slice(insert);
        current_cursor = current_cursor
            .checked_add(unchanged)
            .and_then(|cursor| cursor.checked_add(insert.len()))
            .ok_or("successor current cursor overflow")?;
        prior_cursor = removed_end;
    }
    forward.extend_from_slice(prior.get(prior_cursor..).ok_or("successor prior suffix")?);
    need(
        current_cursor <= current.len() && forward == current,
        "full forward reconstruction",
    )?;
    Ok(prior)
}
/// Pure byte projection for source-frame controls; physical callers use `prior`.
#[allow(
    dead_code,
    reason = "Used by source-composition gates; the standalone checker also compiles this shared module"
)]
pub(crate) fn project_current(path: &str, current: &[u8]) -> Result<Vec<u8>> {
    let capsule = capsule()?;
    let row = capsule
        .rows
        .iter()
        .find(|row| row.path == path)
        .ok_or("unowned issue903 config path")?;
    project_row(row, current)
}

/// Reverse exact current source spans after the caller's bounded read.
pub(crate) fn prior(root: &Path, path: &str, current: &[u8], mode: u32) -> Result<Vec<u8>> {
    let capsule = capsule()?;
    let row = capsule
        .rows
        .iter()
        .find(|row| row.path == path)
        .ok_or("unowned issue903 config path")?;
    #[cfg(unix)]
    need(mode == 0o644, "opened Unix current mode")?;
    #[cfg(windows)]
    {
        need(mode == 0, "Windows handle has no Unix mode bits")?;
        let index = git(root, &["ls-files", "--stage", "--", path])?;
        let index = std::str::from_utf8(&index).map_err(|error| error.to_string())?;
        let entries: Vec<_> = index.lines().collect();
        need(
            entries.len() == 1
                && entries[0].starts_with("100644 ")
                && entries[0].ends_with(&format!(" 0\t{path}")),
            "Windows stage-zero index mode",
        )?;
    }
    #[cfg(not(any(unix, windows)))]
    need(false, "opened source mode proof requires Unix or Windows")?;
    let projected_prior = project_row(row, current)?;
    let git_prior = git(root, &["show", &format!("{BASE}:{path}")])?;
    let tree = git(root, &["ls-tree", BASE, "--", path])?;
    need(
        git_prior == projected_prior
            && tree == format!("100644 blob {}\t{path}\n", row.prior.git_blob).as_bytes(),
        "exact baseline Git bytes/mode/blob",
    )?;
    Ok(projected_prior)
}
fn t03_png_tool_controls(root: &Path) -> Result<()> {
    let capsule = t03_png_tool_capsule()?;
    for row in &capsule.rows {
        let path = row.path.as_str();
        let (physical, mode) =
            super::bounded_source_reader::bounded_read(root, path, row.current.bytes as u64)?;
        #[cfg(unix)]
        need(mode == 0o644, "T03 PNG tool opened Unix mode")?;
        #[cfg(not(unix))]
        let _ = mode; // The ordinary prior() controls also exercise Windows stage-zero mode.
        let preceding = t03_png_tool_prior(path, &physical)?;
        let git_prior = git(root, &["show", &format!("{T03_PNG_TOOL_BASE}:{path}")])?;
        let tree = git(root, &["ls-tree", T03_PNG_TOOL_BASE, "--", path])?;
        need(
            preceding == git_prior
                && tree == format!("100644 blob {}\t{path}\n", row.prior.git_blob).into_bytes(),
            "T03 PNG tool exact predecessor Git bytes/mode/blob",
        )?;
        need(
            t03_png_tool_prior(path, &preceding).is_err(),
            "historical T03 PNG tool bytes cannot act as current",
        )?;
        let mut inserted = 0;
        for edit in &row.edits {
            let mut modified = physical.clone();
            let changed = edit
                .insert_utf8
                .bytes()
                .position(|byte| byte.is_ascii_digit())
                .or_else(|| {
                    edit.insert_utf8
                        .bytes()
                        .position(|byte| byte.is_ascii_alphabetic())
                })
                .ok_or("T03 PNG tool mutation requires dependency text")?;
            modified[edit.offset + inserted + changed] ^= 1;
            need(
                t03_png_tool_prior(path, &modified).is_err(),
                "changed T03 PNG tool dependency insertion rejected",
            )?;
            inserted += edit.insert_utf8.len();
        }
        let mut unrelated = physical;
        let unrelated_byte = if path == "Cargo.lock" {
            // Alter the lockfile comment so the unrelated mutation remains valid TOML.
            unrelated
                .iter()
                .position(|byte| byte.is_ascii_alphabetic())
                .ok_or("T03 PNG tool lock comment absent")?
        } else {
            0
        };
        unrelated[unrelated_byte] ^= 1;
        need(
            t03_png_tool_prior(path, &unrelated).is_err(),
            "unrelated T03 PNG tool source drift rejected",
        )?;
    }
    Ok(())
}

/// Positive and adversarial controls over the finite config successor.
pub(crate) fn controls(root: &Path) -> Result<()> {
    t03_png_tool_controls(root)?;
    let capsule = capsule()?;
    for row in &capsule.rows {
        let (current, mode) =
            super::bounded_source_reader::bounded_read(root, &row.path, MAX_PHYSICAL_BYTES)?;
        let projected_prior = prior(root, &row.path, &current, mode)?;
        need(
            projected_prior.len() == row.prior.bytes && sha(&projected_prior) == row.prior.sha256,
            "positive projection control",
        )?;
        need(
            prior(root, &row.path, &current, 0o600).is_err(),
            "wrong opened mode rejected",
        )?;
        let mut altered = current.clone();
        altered[0] ^= 1;
        need(
            prior(root, &row.path, &altered, mode).is_err(),
            "altered current bytes rejected",
        )?;
        need(
            prior(root, &format!("{} ", row.path), &current, mode).is_err(),
            "unowned path rejected",
        )?;
    }
    need(
        capsule.rows[0].edits.len() == 9
            && capsule.rows[0].edits[4].offset == 67341
            && capsule.rows[0].edits[4].remove_utf8.is_empty()
            && capsule.rows[0].edits[4].insert_utf8 == " \"serde\",\n"
            && capsule.rows[0].edits[5].offset == 68937
            && capsule.rows[0].edits[5].remove_utf8.is_empty()
            && capsule.rows[0].edits[5].insert_utf8 == " \"nix\",\n"
            && capsule.rows[0].edits[6].offset == 69483
            && capsule.rows[0].edits[6].remove_utf8.is_empty()
            && capsule.rows[0].edits[6].insert_utf8 == " \"nix\",\n"
            && capsule.rows[1].edits.len() == 2
            && capsule.rows[1].edits[0].offset == 205
            && capsule.rows[1].edits[0].remove_utf8.is_empty()
            && capsule.rows[1].edits[0].insert_utf8 == "serde.workspace = true\n"
            && capsule.rows[1].edits[1].offset == 616
            && capsule.rows[1].edits[1].remove_utf8 == "features = [\"signal\"]\n"
            && capsule.rows[1].edits[1].insert_utf8 == "features = [\"signal\", \"fs\"]\n"
            && capsule.rows[2].edits.len() == 1
            && capsule.rows[2].edits[0].remove_utf8.is_empty()
            && capsule.rows[2].edits[0].insert_utf8
                == "\n[target.'cfg(unix)'.dev-dependencies.nix]\nversion = \"=0.31.3\"\nfeatures = [\"fs\"]\n"
            && !capsule.rows[3].edits.is_empty()
            && capsule.rows[4].edits.len() >= 2
            && !capsule.rows[5].edits.is_empty()
            && capsule.rows[6].edits.len() == 1
            && capsule.rows[6].edits[0].offset == capsule.rows[6].prior.bytes
            && capsule.rows[6].edits[0].insert_utf8
                == "\n[target.'cfg(unix)'.dev-dependencies.nix]\nversion = \"=0.31.3\"\nfeatures = [\"fs\"]\n"
            && !capsule.rows[7].edits.is_empty()
            && !capsule.rows[8].edits.is_empty()
            && capsule.rows[9].edits.len() == 1
            && capsule.rows[9].edits[0].remove_utf8 == "features = [\"signal\"]\n"
            && capsule.rows[9].edits[0].insert_utf8 == "features = [\"signal\", \"fs\"]\n",
        "finite dependency and source successor spans",
    )?;
    Ok(())
}
