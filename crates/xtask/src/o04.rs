//! Join the protected runtime partition's already-executed packaged process evidence.
use crate::{Result, command, source_snapshot};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
};

pub(super) const SCOPE: &str = "packaged HTTP, Jev, MCP and worker process evidence on private fixtures; archive, OCI, signing and rollout qualification are separate";
const EVIDENCE: &str = "target/rust-evidence";
const RUNTIME: &str = "target/rust-evidence/partitions/runtime";
const HTTP_CASE: &str = "packaged_native_search_uses_valkey_wikipedia_and_joins_on_sigterm";
const JEV_CASE: &str = "jev::packaged_jev_routes_reranks_and_drains_with_private_tls";
const MCP_CASE: &str = "actual_authenticated_http_preview_execute_followup_replay_and_completion";
const WORKER_CASE: &str = "packaged_research_worker_completes_provisioned_job_and_joins_on_sigterm";
const MCP_W03_ARGS: &[&str] = &[
    "TZ=America/New_York",
    "cargo",
    "test",
    "--locked",
    "-p",
    "ssx-mcp",
    "--test",
    "w03",
    "--",
    "--test-threads=1",
    "--show-output",
];
const WORKER_W03_ARGS: &[&str] = &[
    "test",
    "--locked",
    "-p",
    "ssx-worker",
    "--test",
    "o04_process",
    "--",
    WORKER_CASE,
    "--exact",
    "--test-threads=1",
    "--show-output",
];
const W09_CATALOG_CASE: &str =
    "behavior_ledger_maps_every_f01_capability_to_an_existing_transport_case";
const JSON_LIMIT: u64 = 64 * 1024 * 1024;
const BINARY_LIMIT: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpReceipt {
    source: String,
    arch: String,
    server_sha256: String,
    test_sha256: String,
    atom_sha256: String,
    html_sha256: String,
    valkey_sha256: String,
    log_sha256: String,
    test: String,
    status: String,
}

fn sha256(raw: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(raw);
    finish_sha256(digest)
}

fn finish_sha256(digest: Sha256) -> String {
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn regular(path: &Path, limit: u64) -> Result<File> {
    let invalid = || {
        format!(
            "O04 missing, aliased or out-of-bounds input: {}",
            path.display()
        )
    };
    if path.canonicalize().map_err(|_| invalid())? != path {
        return Err(invalid());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|_| invalid())?;
    let metadata = file.metadata().map_err(|_| invalid())?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > limit {
        return Err(invalid());
    }
    Ok(file)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    regular(path, JSON_LIMIT)?
        .take(JSON_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("O04 read {}: {error}", path.display()))?;
    if bytes.len() as u64 > JSON_LIMIT {
        return Err("O04 evidence grew past its size limit".into());
    }
    Ok(bytes)
}

fn parse<T: serde::de::DeserializeOwned>(raw: &[u8], name: &str) -> Result<T> {
    serde_json::from_slice(raw).map_err(|error| format!("O04 {name}: {error}"))
}

fn executable(path: &Path) -> Result<String> {
    let mut file = regular(path, BINARY_LIMIT)?;
    let before = file.metadata().map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if before.permissions().mode() & 0o111 == 0 {
            return Err("O04 witness is not executable".into());
        }
    }
    let mut digest = Sha256::new();
    let mut bytes = 0;
    let mut bounded = (&mut file).take(BINARY_LIMIT + 1);
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = bounded
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        digest.update(&buffer[..count]);
    }
    let after = fs::metadata(path).map_err(|error| error.to_string())?;
    if bytes != before.len()
        || bytes > BINARY_LIMIT
        || after.modified().ok() != before.modified().ok()
    {
        return Err("O04 executable changed during verification".into());
    }
    Ok(finish_sha256(digest))
}

fn only<T>(mut values: impl Iterator<Item = T>, name: &str) -> Result<T> {
    let value = values.next().ok_or_else(|| format!("O04 missing {name}"))?;
    if values.next().is_some() {
        return Err(format!("O04 duplicate {name}"));
    }
    Ok(value)
}

fn success(stdout: &str, case: &str) -> Result<()> {
    let witness = format!("test {case} ... ok");
    only(stdout.lines().filter(|line| *line == witness), &witness).map(|_| ())
}

fn compiler_path(raw: &[u8], name: &str, kind: &str) -> Result<PathBuf> {
    let mut paths = Vec::new();
    for line in raw
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let item: Value = parse(line, "HTTP compiler artifact")?;
        if item["reason"] == "compiler-artifact"
            && item["target"]["name"] == name
            && item["target"]["kind"] == json!([kind])
            && let Some(path) = item["executable"].as_str()
        {
            paths.push(PathBuf::from(path));
        }
    }
    only(paths.into_iter(), name)
}

fn harness_path(debug: &Path, path: &Path, harness: &str) -> Result<()> {
    let prefix = format!("{harness}-");
    let suffix = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(&prefix));
    if path.parent() != Some(debug.join("deps").as_path())
        || !suffix.is_some_and(|suffix| {
            suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    {
        return Err(format!("O04 unexpected {harness} Cargo harness path"));
    }
    Ok(())
}

struct HttpProof<'a> {
    source: &'a str,
    arch: &'a str,
    server: &'a str,
    harness: &'a str,
    atom: &'a str,
    html: &'a str,
    valkey: &'a str,
}

fn http_receipt(receipt: &HttpReceipt, proof: &HttpProof, case: &str, log: &[u8]) -> Result<()> {
    let log_sha = sha256(log);
    for (field, actual, expected) in [
        ("source", receipt.source.as_str(), proof.source),
        ("architecture", receipt.arch.as_str(), proof.arch),
        ("status", receipt.status.as_str(), "passed"),
        ("test case", receipt.test.as_str(), case),
        (
            "server executable",
            receipt.server_sha256.as_str(),
            proof.server,
        ),
        (
            "test executable",
            receipt.test_sha256.as_str(),
            proof.harness,
        ),
        (
            "Atom parser executable",
            receipt.atom_sha256.as_str(),
            proof.atom,
        ),
        (
            "HTML parser executable",
            receipt.html_sha256.as_str(),
            proof.html,
        ),
        (
            "Valkey executable",
            receipt.valkey_sha256.as_str(),
            proof.valkey,
        ),
        ("test log", receipt.log_sha256.as_str(), log_sha.as_str()),
    ] {
        if actual != expected {
            return Err(format!("O04 {case} {field} mismatch"));
        }
    }
    let stdout = std::str::from_utf8(log).map_err(|error| error.to_string())?;
    success(stdout, case)?;
    if case == JEV_CASE {
        only(
            stdout
                .lines()
                .filter(|line| *line == "O04_INSTALLED_JEV_ROUTING_RERANKING_COMPLETE"),
            "Jev runtime completion",
        )?;
    }
    Ok(())
}

fn qualified<'a>(
    receipt: &'a Value,
    plan: &str,
    head: &str,
    sources: &[Value],
    toolchain: &str,
) -> Result<&'a [Value]> {
    if receipt["schema_version"] != 1
        || receipt["plan_id"] != plan
        || receipt["status"] != "passed"
        || receipt["source"]["head"] != head
        || receipt["source"]["working_tree"] != ""
        || receipt["source"]["diff"] != ""
        || receipt["source"]["files"].as_array().map(Vec::as_slice) != Some(sources)
        || receipt["toolchain"] != toolchain
    {
        return Err(format!(
            "O04 requires passing {plan} evidence for the same clean source and toolchain"
        ));
    }
    receipt["commands"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("O04 {plan} command evidence missing"))
}

fn w03_output<'a>(
    commands: &'a [Value],
    case: &str,
    program: &str,
    args: &[&str],
) -> Result<&'a str> {
    let args = json!(args);
    let row = only(
        commands
            .iter()
            .filter(|row| row["program"] == program && row["args"] == args),
        case,
    )?;
    if row["exit_code"] != 0 {
        return Err(format!("O04 {case} did not exit successfully"));
    }
    let stdout = row["stdout"].as_str().ok_or("O04 W03 stdout missing")?;
    success(stdout, case)?;
    Ok(stdout)
}

fn w03_binaries(
    debug: &Path,
    stdout: &str,
    binary: &str,
    suite: &str,
    marker: &str,
) -> Result<Value> {
    let bin_prefix = format!("{marker}_BINARY=");
    let harness_prefix = format!("{marker}_HARNESS=");
    let binary_path = Path::new(only(
        stdout
            .lines()
            .filter_map(|line| line.strip_prefix(&bin_prefix)),
        &bin_prefix,
    )?);
    let harness = Path::new(only(
        stdout
            .lines()
            .filter_map(|line| line.strip_prefix(&harness_prefix)),
        &harness_prefix,
    )?);
    if binary_path != debug.join(binary) {
        return Err(format!("O04 unexpected {binary} launch path"));
    }
    harness_path(debug, harness, suite)?;
    Ok(
        json!({"binary": binary,"binary_sha256": executable(binary_path)?,
        "harness": harness.file_name().and_then(|name| name.to_str()).ok_or("O04 harness filename missing")?, "harness_sha256": executable(harness)?,
        "stdout_sha256": sha256(stdout.as_bytes())}),
    )
}

fn env_value(name: &str) -> Result<String> {
    std::env::var(name).map_err(|_| format!("O04 required environment missing: {name}"))
}

pub(super) fn check(root: &Path, records: &mut Vec<Value>) -> Result<()> {
    let identity: Value = parse(
        &read(&root.join(RUNTIME).join("identity.json"))?,
        "runtime partition identity",
    )?;
    let source = command(root, "git", &["rev-parse", "HEAD"], records)?;
    let source = source.trim();
    let tree = command(root, "git", &["rev-parse", "HEAD^{tree}"], records)?;
    let status = command(
        root,
        "git",
        &["status", "--porcelain=v1", "--untracked-files=all"],
        records,
    )?;
    let arch = match std::env::consts::ARCH {
        "x86_64" => "X64",
        "aarch64" => "ARM64",
        _ => return Err("O04 architecture is unsupported".into()),
    };
    let target = format!("{}-unknown-linux-gnu", std::env::consts::ARCH);
    let run = env_value("GITHUB_RUN_ID")?;
    let attempt = env_value("GITHUB_RUN_ATTEMPT")?;
    if !cfg!(target_os = "linux")
        || !status.is_empty()
        || identity["partition"] != "runtime"
        || identity["source_revision"] != source
        || env_value("GITHUB_SHA")? != source
        || identity["runner_arch"] != arch
        || identity["target"] != target
        || identity["run_id"] != run
        || identity["run_attempt"] != attempt
        || [&run, &attempt]
            .iter()
            .any(|value| value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(
            "O04 requires this Linux runtime partition, clean source, target and workflow attempt"
                .into(),
        );
    }
    let toolchain = command(root, "rustc", &["--version", "--verbose"], records)?;
    let sources = source_snapshot(root, records)?;
    let debug = root.join("target/debug");
    let valkey = executable(Path::new(&env_value("SLOPSEARX_TEST_VALKEY_SERVER")?))?;
    if valkey != env_value("SLOPSEARX_TEST_VALKEY_SERVER_SHA256")? {
        return Err("O04 Valkey executable differs from the pinned workflow input".into());
    }
    let raw = read(&root.join(RUNTIME).join("O04-process-build.jsonl"))?;
    let harness = compiler_path(&raw, "o04_process", "test")?;
    harness_path(&debug, &harness, "o04_process")?;
    let server = compiler_path(&raw, "ssx-server", "bin")?;
    if server != debug.join("ssx-server") {
        return Err("O04 unexpected HTTP server launch path".into());
    }
    let launch_dir =
        PathBuf::from(env_value("RUNNER_TEMP")?).join(format!("ssx-o04-launch-{run}-{attempt}"));
    let saved_hash = |path: &Path| {
        let name = path
            .file_name()
            .ok_or("O04 compiler executable name missing")?;
        executable(&launch_dir.join(name))
    };
    let proof = HttpProof {
        source,
        arch,
        server: &saved_hash(&server)?,
        harness: &saved_hash(&harness)?,
        atom: &saved_hash(&debug.join("ssx-atom-parser"))?,
        html: &saved_hash(&debug.join("ssx-html-parser"))?,
        valkey: &valkey,
    };
    let mut http = Vec::new();
    for (name, case) in [("O04-process", HTTP_CASE), ("O04-jev-process", JEV_CASE)] {
        let receipt = read(&root.join(RUNTIME).join(format!("{name}.json")))?;
        let log = read(&root.join(RUNTIME).join(format!("{name}.log")))?;
        http_receipt(&parse(&receipt, name)?, &proof, case, &log)?;
        http.push(json!({"test":case,"receipt_sha256":sha256(&receipt),"log_sha256":sha256(&log)}));
    }
    let load = |plan: &str| read(&root.join(EVIDENCE).join(format!("{plan}.json")));
    let w03 = load("W03")?;
    let w03_value: Value = parse(&w03, "W03")?;
    let w03_commands = qualified(&w03_value, "W03", source, &sources, &toolchain)?;
    let mcp = w03_output(w03_commands, MCP_CASE, "env", MCP_W03_ARGS)?;
    only(
        mcp.lines()
            .filter(|line| *line == "W09_INSTALLED_MCP_COMPLETE"),
        "installed MCP completion",
    )?;
    let mcp = w03_binaries(&debug, mcp, "ssx-mcp", "w03", "W09_O04_MCP")?;
    let worker = w03_output(w03_commands, WORKER_CASE, "cargo", WORKER_W03_ARGS)?;
    let worker = w03_binaries(
        &debug,
        worker,
        "ssx-worker",
        "o04_process",
        "W03_O04_WORKER",
    )?;
    let w09 = load("W09")?;
    let w09_value: Value = parse(&w09, "W09")?;
    let w09_commands = qualified(&w09_value, "W09", source, &sources, &toolchain)?;
    let reuse = only(
        w09_commands
            .iter()
            .filter(|row| row["reused_qualification"] == "T01"),
        "W09 T01 reuse record",
    )?;
    let t01 = load("T01")?;
    if reuse["path"] != "target/rust-evidence/T01.json"
        || reuse["source_head"] != source
        || reuse["sha256"] != sha256(&t01)
        || !reuse["completed_cases"].as_array().is_some_and(|cases| {
            [W09_CATALOG_CASE, MCP_CASE].iter().all(|case| {
                cases
                    .iter()
                    .filter(|row| row.as_str() == Some(*case))
                    .count()
                    == 1
            })
        })
    {
        return Err("O04 W09 catalog and exact T01 evidence binding missing".into());
    }
    records.push(json!({"role":"o04-protected-runtime", "source":source,"tree":tree.trim(),"partition":identity,
        "compiler_artifacts_sha256":sha256(&raw),"http":http,"http_binary_sha256":proof.server,
        "http_harness_sha256":proof.harness,"atom_sha256":proof.atom,"html_sha256":proof.html,
        "valkey_sha256":valkey,"mcp":mcp,"worker":worker,"w03_sha256":sha256(&w03),
        "w09_sha256":sha256(&w09),"t01_sha256":sha256(&t01)}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn produces_canonical_sha256_for_complete_and_streamed_inputs() {
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256(b"abc"), expected);
        let mut digest = Sha256::new();
        digest.update(b"a");
        digest.update(b"bc");
        assert_eq!(finish_sha256(digest), expected);
    }

    #[test]
    fn http_receipt_requires_exact_artifacts_and_observed_jev_completion() {
        let log = format!("test {JEV_CASE} ... ok\nO04_INSTALLED_JEV_ROUTING_RERANKING_COMPLETE\n");
        let baseline = json!({"source":"head","arch":"X64","status":"passed","test":JEV_CASE,
            "server_sha256":"server","test_sha256":"harness","atom_sha256":"atom","html_sha256":"html",
            "valkey_sha256":"valkey","log_sha256":sha256(log.as_bytes())});
        let proof = HttpProof {
            source: "head",
            arch: "X64",
            server: "server",
            harness: "harness",
            atom: "atom",
            html: "html",
            valkey: "valkey",
        };
        let verify = |value, stdout: &str| {
            http_receipt(
                &serde_json::from_value(value).unwrap(),
                &proof,
                JEV_CASE,
                stdout.as_bytes(),
            )
        };
        assert!(verify(baseline.clone(), &log).is_ok());
        for field in [
            "source",
            "arch",
            "test_sha256",
            "server_sha256",
            "atom_sha256",
            "html_sha256",
            "valkey_sha256",
            "log_sha256",
            "test",
            "status",
        ] {
            let mut changed = baseline.clone();
            changed[field] = json!("forged");
            assert!(verify(changed, &log).is_err(), "accepted forged {field}");
        }
        for forged_log in [format!("test {JEV_CASE} ... ok\n"), format!("{log}{log}")] {
            let mut changed = baseline.clone();
            changed["log_sha256"] = json!(sha256(forged_log.as_bytes()));
            assert!(verify(changed, &forged_log).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn saved_executable_changed_after_launch_is_rejected() {
        use std::os::unix::fs::PermissionsExt;

        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let directory = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("ssx-o04-executable-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let scratch = Scratch(directory);
        let server = scratch.0.join("ssx-server");
        fs::write(&server, b"expected runnable image bytes").unwrap();
        fs::set_permissions(&server, fs::Permissions::from_mode(0o755)).unwrap();
        let expected = executable(&server).unwrap();
        let log = format!("test {HTTP_CASE} ... ok\n");
        let receipt: HttpReceipt = serde_json::from_value(json!({"source":"head","arch":"X64","status":"passed","test":HTTP_CASE,
            "server_sha256":expected,"test_sha256":"harness","atom_sha256":"atom","html_sha256":"html",
            "valkey_sha256":"valkey","log_sha256":sha256(log.as_bytes())})).unwrap();
        fn proof(server: &str) -> HttpProof<'_> {
            HttpProof {
                source: "head",
                arch: "X64",
                server,
                harness: "harness",
                atom: "atom",
                html: "html",
                valkey: "valkey",
            }
        }
        assert!(http_receipt(&receipt, &proof(&expected), HTTP_CASE, log.as_bytes()).is_ok());
        fs::write(&server, b"replaced runnable image bytes").unwrap();
        let changed = executable(&server).unwrap();
        assert_eq!(
            http_receipt(&receipt, &proof(&changed), HTTP_CASE, log.as_bytes()).unwrap_err(),
            format!("O04 {HTTP_CASE} server executable mismatch")
        );
    }

    #[test]
    fn installed_worker_must_come_from_exact_successful_w03_command() {
        let baseline = json!({"program":"cargo","args":["test","--locked","-p","ssx-worker","--test","o04_process","--",WORKER_CASE,"--exact","--test-threads=1","--show-output"],
            "exit_code":0,"stdout":format!("test {WORKER_CASE} ... ok\n")});
        fn accepts(rows: &[Value]) -> bool {
            w03_output(rows, WORKER_CASE, "cargo", WORKER_W03_ARGS).is_ok()
        }
        assert!(accepts(std::slice::from_ref(&baseline)));
        assert!(!accepts(&[]));
        assert!(!accepts(&[baseline.clone(), baseline.clone()]));
        for (field, value) in [
            ("exit_code", json!(101)),
            ("stdout", json!("test unavailable ... ignored\n")),
            ("args", json!(["--list"])),
        ] {
            let mut changed = baseline.clone();
            changed[field] = value;
            assert!(!accepts(&[changed]));
        }
        let mut wrapped = baseline;
        wrapped["program"] = json!("env");
        let args = ["TZ=America/New_York", "cargo"]
            .into_iter()
            .chain(WORKER_W03_ARGS.iter().copied())
            .collect::<Vec<_>>();
        wrapped["args"] = json!(args);
        assert!(!accepts(&[wrapped]));
    }

    #[test]
    fn source_and_toolchain_must_match_the_protected_checkout() {
        let sources = vec![json!({"path":"src.rs", "git_blob":"expected"})];
        let baseline = json!({"schema_version":1,"plan_id":"W03","status":"passed","source":{
            "head":"current","working_tree":"","diff":"","files":sources},"toolchain":"pinned","commands":[]});
        assert!(qualified(&baseline, "W03", "current", &sources, "pinned").is_ok());
        assert!(qualified(&baseline, "W03", "stale", &sources, "pinned").is_err());
        assert!(qualified(&baseline, "W03", "current", &[], "pinned").is_err());
        assert!(qualified(&baseline, "W03", "current", &sources, "other").is_err());
        let mut dirty = baseline;
        dirty["source"]["working_tree"] = json!(" M src.rs");
        assert!(qualified(&dirty, "W03", "current", &sources, "pinned").is_err());
    }
}
