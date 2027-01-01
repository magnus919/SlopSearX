//! Independent source custody for the O03 receipt.
use super::custody::{Mode, digest_hex, directory, hash_file, read};
use crate::coverage_evidence_contract::{portable_source_path, sha256_hex, valid_sha256};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::{error::Elapsed, timeout},
};

type Result<T> = std::result::Result<T, String>;

const MAX_GIT_OUTPUT: u64 = 4 * 1024 * 1024;
const MAX_SOURCE_FILE: u64 = 64 * 1024 * 1024;
const MAX_SOURCE_TOTAL: u64 = 768 * 1024 * 1024;
const MAX_SOURCE_FILES: usize = 20_000;
const GIT_METADATA_TIMEOUT: Duration = Duration::from_secs(15);
const GIT_BATCH_TIMEOUT: Duration = Duration::from_secs(120);
const GIT_REAP_TIMEOUT: Duration = Duration::from_secs(3);

fn git(root: &Path) -> Command {
    let mut command = Command::new("/usr/bin/git");
    command
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PROTOCOL_FROM_USER", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "--no-pager",
            "--no-replace-objects",
            "-c",
            "protocol.allow=never",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.ignoreStat=false",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

async fn complete_git<T>(
    child: &mut Child,
    result: std::result::Result<Result<T>, Elapsed>,
    timeout_message: &str,
) -> Result<T> {
    let error = match result {
        Ok(Ok(value)) => return Ok(value),
        Ok(Err(error)) => error,
        Err(_) => timeout_message.to_owned(),
    };
    let _ = child.start_kill();
    if !matches!(timeout(GIT_REAP_TIMEOUT, child.wait()).await, Ok(Ok(_))) {
        return Err(format!(
            "{error}; source Git process did not reap within its cleanup window"
        ));
    }
    Err(error)
}

async fn output(mut command: Command, limit: u64, input: Option<Vec<u8>>) -> Result<Vec<u8>> {
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "cannot start source custody command")?;
    let completed = timeout(GIT_METADATA_TIMEOUT, async {
        let mut stdout = child
            .stdout
            .take()
            .ok_or("source custody stdout unavailable")?
            .take(limit + 1);
        let stdin = child.stdin.take();
        let write = async move {
            if let Some(input) = input {
                stdin
                    .ok_or("source custody stdin unavailable")?
                    .write_all(&input)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            Ok::<_, String>(())
        };
        let read = async {
            let mut data = Vec::new();
            stdout
                .read_to_end(&mut data)
                .await
                .map_err(|error| error.to_string())?;
            if data.len() as u64 > limit {
                return Err("source custody command output exceeds its byte limit".into());
            }
            Ok::<_, String>(data)
        };
        let (_, data) = tokio::try_join!(write, read)?;
        if !child
            .wait()
            .await
            .map_err(|error| error.to_string())?
            .success()
        {
            return Err("source custody command failed".into());
        }
        Ok(data)
    })
    .await;
    complete_git(
        &mut child,
        completed,
        "source Git metadata command timed out",
    )
    .await
}

async fn exact_output(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = git(root);
    command.args(args);
    output(command, MAX_GIT_OUTPUT, None).await
}

fn require_absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(format!(
            "source Git metadata indirection unsupported: {}",
            path.file_name()
                .ok_or("Git metadata filename missing")?
                .to_string_lossy()
        )),
        Err(error) => Err(error.to_string()),
    }
}

async fn parsed_config(path: &Path, names_only: bool) -> Result<Vec<u8>> {
    // Parse only bytes from the bounded, opened config. No checkout discovery,
    // include expansion or object reads can precede this check.
    let config = read(path, Mode::Source(0o644), 64 * 1024)?;
    let mut command = git(Path::new("/"));
    command.args(["config", "--no-includes", "--file", "-", "--list", "-z"]);
    if names_only {
        command.arg("--name-only");
    }
    output(command, 64 * 1024, Some(config)).await
}

async fn validate_inactive_worktree_config(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
        Ok(_) => {}
    }
    // Git can leave this file after sparse-checkout disable removes all
    // sparse state and the caller disables the worktreeConfig extension.
    const SETTINGS: &[&str] = &[
        "core.sparsecheckout",
        "core.sparsecheckoutcone",
        "index.sparse",
    ];
    const INVALID: &str =
        "inactive source Git worktree config must contain each disabled sparse setting once";
    let raw = parsed_config(path, false).await?;
    let text = std::str::from_utf8(&raw).map_err(|_| INVALID)?;
    let mut seen = BTreeSet::new();
    for entry in text.split_terminator('\0') {
        let (key, value) = entry.split_once('\n').ok_or(INVALID)?;
        let key = key.to_ascii_lowercase();
        if !SETTINGS.contains(&key.as_str()) || value != "false" || !seen.insert(key) {
            return Err(INVALID.into());
        }
    }
    if seen.len() != SETTINGS.len() {
        return Err(INVALID.into());
    }
    Ok(())
}

async fn validate_config(root: &Path) -> Result<()> {
    directory(root)?;
    let git_dir = root.join(".git");
    directory(&git_dir)?;
    for name in ["commondir", "gitdir"] {
        require_absent(&git_dir.join(name))?;
    }
    let keys = parsed_config(&git_dir.join("config"), true).await?;
    for key in keys.split(|&byte| byte == 0) {
        let key = std::str::from_utf8(key)
            .map_err(|_| "source Git configuration key is not UTF-8")?
            .to_ascii_lowercase();
        if key == "extensions.partialclone"
            || (key.starts_with("remote.")
                && (key.ends_with(".promisor") || key.ends_with(".partialclonefilter")))
        {
            return Err("source Git partial clone or promisor config unsupported".into());
        }
        if key == "extensions.worktreeconfig" {
            return Err("source Git worktree config extension unsupported".into());
        }
        if key.starts_with("include.")
            || key.starts_with("includeif.")
            || key.starts_with("filter.")
            || key == "core.worktree"
        {
            return Err(
                "source Git configuration uses unsupported includes, filters, or worktree".into(),
            );
        }
    }
    validate_inactive_worktree_config(&git_dir.join("config.worktree")).await?;
    let objects = git_dir.join("objects");
    directory(&objects)?;
    let info = objects.join("info");
    if fs::symlink_metadata(&info).is_ok() {
        directory(&info)?;
    }
    require_absent(&info.join("alternates"))?;
    require_absent(&info.join("http-alternates"))?;
    Ok(())
}

async fn validate_checkout(root: &Path, expected: &str) -> Result<()> {
    validate_config(root).await?;
    if exact_output(root, &["rev-parse", "HEAD"])
        .await?
        .strip_suffix(b"\n")
        != Some(expected.as_bytes())
        || !exact_output(
            root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=all",
            ],
        )
        .await?
        .is_empty()
    {
        return Err("source revision differs or checkout is dirty".into());
    }
    let tracked = exact_output(root, &["ls-files", "-v", "-z"]).await?;
    if tracked
        .strip_suffix(&[0])
        .ok_or("source checkout has no tracked entries")?
        .split(|&byte| byte == 0)
        .any(|entry| !entry.starts_with(b"H "))
    {
        return Err("source checkout contains hidden or unmerged entries".into());
    }
    Ok(())
}

struct Blob {
    path: String,
    git_oid: String,
    mode: u32,
}

async fn listed_tree(root: &Path, revision: &str) -> Result<Vec<Blob>> {
    let tree = exact_output(root, &["ls-tree", "-r", "-z", "--full-tree", revision]).await?;
    let text = std::str::from_utf8(&tree).map_err(|_| "source tree paths are not UTF-8")?;
    let mut blobs = Vec::new();
    for entry in text.split_terminator('\0') {
        let (header, path) = entry
            .split_once('\t')
            .ok_or("source Git tree entry malformed")?;
        let mut fields = header.split(' ');
        let mode = match fields.next() {
            Some("100644") => 0o644,
            Some("100755") => 0o755,
            _ => return Err("source Git tree includes unsupported symlink or file mode".into()),
        };
        if fields.next() != Some("blob") {
            return Err("source Git tree entry is not a blob".into());
        }
        let oid = fields.next().ok_or("source Git blob missing")?;
        if oid.len() != 40
            || !oid
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || fields.next().is_some()
            || !portable_source_path(path)
        {
            return Err("source Git blob identity or path invalid".into());
        }
        blobs.push(Blob {
            path: path.to_owned(),
            git_oid: oid.to_owned(),
            mode,
        });
    }
    blobs.sort_by(|left, right| left.path.cmp(&right.path));
    if blobs.is_empty()
        || blobs.len() > MAX_SOURCE_FILES
        || blobs.windows(2).any(|pair| pair[0].path == pair[1].path)
    {
        return Err("source Git tree is empty, too large, or ambiguous".into());
    }
    Ok(blobs)
}

async fn request_blob(input: &mut (impl AsyncWrite + Unpin), blob: &Blob) -> Result<()> {
    input
        .write_all(format!("{}\n", blob.git_oid).as_bytes())
        .await
        .map_err(|error| error.to_string())
}

async fn blob_digest(
    output: &mut (impl AsyncBufRead + Unpin),
    blob: &Blob,
) -> Result<(String, u64)> {
    let mut line = String::new();
    (&mut *output)
        .take(512)
        .read_line(&mut line)
        .await
        .map_err(|error| error.to_string())?;
    let line = line
        .strip_suffix('\n')
        .ok_or("source Git object header too large or incomplete")?;
    let mut fields = line.split(' ');
    if fields.next() != Some(blob.git_oid.as_str()) || fields.next() != Some("blob") {
        return Err("source Git object differs from expected tree blob".into());
    }
    let size: u64 = fields
        .next()
        .and_then(|raw| raw.parse().ok())
        .filter(|&size| size <= MAX_SOURCE_FILE)
        .ok_or("source Git object has invalid size")?;
    if fields.next().is_some() {
        return Err("source Git object header malformed".into());
    }
    let mut digest = Sha256::new();
    let mut content = (&mut *output).take(size);
    let mut buffer = [0; 64 * 1024];
    while content.limit() != 0 {
        let count = content
            .read(&mut buffer)
            .await
            .map_err(|error| error.to_string())?;
        if count == 0 {
            return Err("source Git object was truncated".into());
        }
        digest.update(&buffer[..count]);
    }
    let mut newline = [0];
    output
        .read_exact(&mut newline)
        .await
        .map_err(|error| error.to_string())?;
    if newline != *b"\n" {
        return Err("source Git object delimiter invalid".into());
    }
    Ok((digest_hex(digest.finalize().as_slice()), size))
}

pub(super) async fn measure(root: &Path, revision: &str) -> Result<Value> {
    validate_checkout(root, revision).await?;
    let blobs = listed_tree(root, revision).await?;
    let mut process = git(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "cannot start source Git object reader")?;
    let completed = timeout(GIT_BATCH_TIMEOUT, async {
        let mut input = process.stdin.take().ok_or("source Git input unavailable")?;
        let mut output = BufReader::new(
            process
                .stdout
                .take()
                .ok_or("source Git output unavailable")?,
        );
        let mut files = Vec::with_capacity(blobs.len());
        let mut total = 0;
        let mut tree = Sha256::new();
        tree.update(b"slopsearx-o08-tracked-tree/1\0");
        let mut blobs = blobs.into_iter().peekable();
        if let Some(blob) = blobs.peek() {
            request_blob(&mut input, blob).await?;
        }
        while let Some(blob) = blobs.next() {
            let (observed, size) = blob_digest(&mut output, &blob).await?;
            total += size;
            if total > MAX_SOURCE_TOTAL {
                return Err("source Git tree exceeds byte limit".into());
            }
            // Only prefetch one OID so the request pipe cannot fill while Git is blocked on output.
            if let Some(next) = blobs.peek() {
                request_blob(&mut input, next).await?;
            }
            let actual = hash_file(
                &root.join(&blob.path),
                Mode::Source(blob.mode),
                MAX_SOURCE_FILE,
            )?;
            if actual != (observed.clone(), size) {
                return Err("physical source bytes differ from tracked Git object".into());
            }
            let row = json!({"path":blob.path,"git_blob":blob.git_oid,"sha256":observed});
            tree.update(blob.mode.to_be_bytes());
            tree.update(serde_json::to_vec(&row).map_err(|error| error.to_string())?);
            tree.update(b"\n");
            files.push(row);
        }
        drop(input);
        drop(output);
        if !process
            .wait()
            .await
            .map_err(|error| error.to_string())?
            .success()
        {
            return Err("source Git object reader exited unsuccessfully".into());
        }
        Ok(json!({
            "git_commit":revision,
            "dirty":false,
            "tree_sha256":digest_hex(tree.finalize().as_slice()),
            "files":files,
        }))
    })
    .await;
    let measured =
        complete_git(&mut process, completed, "source Git object batch timed out").await?;
    validate_checkout(root, revision).await?;
    Ok(measured)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Build {
    pub(super) schema: String,
    pub(super) source_revision: String,
    pub(super) binary_target: String,
    pub(super) binary_sha256: String,
    pub(super) binary_bytes: u64,
    pub(super) rustc: String,
    pub(super) cargo: String,
    pub(super) target: String,
    pub(super) lockfile_sha256: String,
    pub(super) locked: bool,
}

impl Build {
    pub(super) fn toolchain(&self, root: &Path, revision: &str) -> Result<Value> {
        let lock = read(
            &root.join("Cargo.lock"),
            Mode::Source(0o644),
            2 * 1024 * 1024,
        )?;
        let expected_target = match std::env::consts::ARCH {
            "x86_64" => "x86_64-unknown-linux-gnu",
            "aarch64" => "aarch64-unknown-linux-gnu",
            _ => return Err("unsupported O07 receipt build target".into()),
        };
        if self.schema != "slopsearx-o08-locked-build/1"
            || self.binary_target != "ssx-coverage-replay"
            || self.source_revision != revision
            || !self.locked
            || self.target != expected_target
            || !self.rustc.starts_with("rustc ")
            || !self.cargo.starts_with("cargo ")
            || !valid_sha256(&self.binary_sha256)
            || self.lockfile_sha256 != sha256_hex(&lock)
        {
            return Err("locked native build identity or Cargo.lock binding invalid".into());
        }
        Ok(json!({
            "rustc":self.rustc,
            "cargo":self.cargo,
            "target":self.target,
            "lockfile_sha256":self.lockfile_sha256,
        }))
    }
}
