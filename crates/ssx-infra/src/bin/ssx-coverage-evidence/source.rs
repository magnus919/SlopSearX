//! Independent source custody for the O03 receipt.
use super::custody::{Mode, directory, hash_file, read};
use crate::coverage_evidence_contract::{portable_source_path, sha256_hex, valid_sha256};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
};

type Result<T> = std::result::Result<T, String>;

const MAX_GIT_OUTPUT: u64 = 4 * 1024 * 1024;
const MAX_SOURCE_FILE: u64 = 64 * 1024 * 1024;
const MAX_SOURCE_TOTAL: u64 = 768 * 1024 * 1024;
const MAX_SOURCE_FILES: usize = 20_000;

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
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.ignoreStat=false",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn output(mut command: Command, limit: u64) -> Result<Vec<u8>> {
    let mut child = command
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "cannot start source custody command")?;
    let mut data = Vec::new();
    let read = child
        .stdout
        .take()
        .ok_or("source custody stdout unavailable")?
        .take(limit + 1)
        .read_to_end(&mut data);
    if read.is_err() || data.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        return Err("source custody command output invalid or over limit".into());
    }
    if !child.wait().map_err(|error| error.to_string())?.success() {
        return Err("source custody command failed".into());
    }
    Ok(data)
}

fn exact_output(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = git(root);
    command.args(args);
    output(command, MAX_GIT_OUTPUT)
}

fn validate_checkout(root: &Path, expected: &str) -> Result<()> {
    directory(root)?;
    directory(&root.join(".git"))?;
    let config = root.join(".git/config");
    read(&config, Mode::Source(0o644), 64 * 1024)?;
    let keys = exact_output(
        root,
        &[
            "config",
            "--no-includes",
            "--file",
            ".git/config",
            "--list",
            "--name-only",
            "-z",
        ],
    )?;
    for key in keys.split(|&byte| byte == 0) {
        let key = std::str::from_utf8(key)
            .map_err(|_| "source Git configuration key is not UTF-8")?
            .to_ascii_lowercase();
        if key.starts_with("include.")
            || key.starts_with("includeif.")
            || key.starts_with("filter.")
            || key == "core.worktree"
            || key == "extensions.worktreeconfig"
        {
            return Err(
                "source Git configuration uses unsupported includes, filters, or worktree".into(),
            );
        }
    }
    if exact_output(root, &["rev-parse", "HEAD"])?.strip_suffix(b"\n") != Some(expected.as_bytes())
        || !exact_output(
            root,
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        )?
        .is_empty()
    {
        return Err("source revision differs or checkout is dirty".into());
    }
    let tracked = exact_output(root, &["ls-files", "-v", "-z"])?;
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

fn listed_tree(root: &Path, revision: &str) -> Result<Vec<Blob>> {
    let tree = exact_output(root, &["ls-tree", "-r", "-z", "--full-tree", revision])?;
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

fn blob_digest(
    input: &mut impl Write,
    output: &mut impl BufRead,
    blob: &Blob,
) -> Result<(String, u64)> {
    writeln!(input, "{}", blob.git_oid).map_err(|error| error.to_string())?;
    let mut line = String::new();
    (&mut *output)
        .take(512)
        .read_line(&mut line)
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
            .map_err(|error| error.to_string())?;
        if count == 0 {
            return Err("source Git object was truncated".into());
        }
        digest.update(&buffer[..count]);
    }
    let mut newline = [0];
    output
        .read_exact(&mut newline)
        .map_err(|error| error.to_string())?;
    if newline != [b'\n'] {
        return Err("source Git object delimiter invalid".into());
    }
    Ok((format!("{:x}", digest.finalize()), size))
}

pub(super) fn measure(root: &Path, revision: &str) -> Result<Value> {
    validate_checkout(root, revision)?;
    let blobs = listed_tree(root, revision)?;
    let mut process = git(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "cannot start source Git object reader")?;
    let result = (|| {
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
        for blob in blobs {
            let (observed, size) = blob_digest(&mut input, &mut output, &blob)?;
            total += size;
            if total > MAX_SOURCE_TOTAL {
                return Err("source Git tree exceeds byte limit".into());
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
        Ok(json!({
            "git_commit":revision,
            "dirty":false,
            "tree_sha256":format!("{:x}",tree.finalize()),
            "files":files,
        }))
    })();
    if result.is_err() {
        let _ = process.kill();
    }
    let status = process.wait().map_err(|error| error.to_string())?;
    let measured = result?;
    if !status.success() {
        return Err("source Git object reader exited unsuccessfully".into());
    }
    validate_checkout(root, revision)?;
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
