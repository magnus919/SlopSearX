//! Verify the exact byte inventory of a legacy saved collection and capture package.

use super::transport::{digest, is_digest};
use nix::{
    NixPath,
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{FileStat, Mode, SFlag, fstat, fstatat},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

const MAX_FILE_BYTES: u64 = 64_000_000;
const MAX_SIDECAR_BYTES: u64 = 2_000_000;
const PLAN_NAME: &str = "acquisition-plan.json";
pub(super) const DIRECTORY_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);
const FILE_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK)
    .union(OFlag::O_CLOEXEC);

// Field order is part of the Python package digest, which uses sorted JSON keys.
#[derive(Serialize)]
struct FileRow {
    bytes: u64,
    name: String,
    sha256: String,
    tree: &'static str,
}

fn identity_matches(first: &FileStat, second: &FileStat) -> bool {
    (first.st_dev, first.st_ino, first.st_mode, first.st_size)
        == (second.st_dev, second.st_ino, second.st_mode, second.st_size)
}

pub(super) fn directory_stat(dir: &Dir) -> Result<FileStat, String> {
    let info = fstat(dir).map_err(|error| error.to_string())?;
    if info.st_mode & 0o7777 != 0o700 {
        return Err("saved corpus directory must have mode 0700".into());
    }
    Ok(info)
}

pub(super) fn entry_stat<P: NixPath + ?Sized>(dir: &Dir, entry: &P) -> Result<FileStat, String> {
    fstatat(dir, entry, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|error| error.to_string())
}

pub(super) fn read_private<P: NixPath + ?Sized>(
    dir: &Dir,
    entry: &P,
    expected: &FileStat,
    limit: u64,
    mut accept: impl FnMut(&[u8]),
) -> Result<u64, String> {
    let expected_bytes =
        u64::try_from(expected.st_size).map_err(|_| "saved corpus file length is invalid")?;
    if SFlag::from_bits_truncate(expected.st_mode) & SFlag::S_IFMT != SFlag::S_IFREG
        || expected.st_mode & 0o7777 != 0o600
        || expected_bytes > limit
    {
        return Err(
            "saved corpus file must be regular, mode 0600 and within the byte limit".into(),
        );
    }
    let fd = openat(dir, entry, FILE_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    if !identity_matches(expected, &fstat(&fd).map_err(|error| error.to_string())?) {
        return Err("saved corpus file changed before reading".into());
    }
    let file = File::from(fd);
    let mut limited = (&file).take(limit + 1);
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = limited
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        accept(&buffer[..count]);
    }
    if limit + 1 - limited.limit() != expected_bytes
        || !identity_matches(expected, &fstat(&file).map_err(|error| error.to_string())?)
        || !identity_matches(expected, &entry_stat(dir, entry)?)
    {
        return Err("saved corpus file changed while reading".into());
    }
    Ok(expected_bytes)
}

fn collect(
    dir: &mut Dir,
    prefix: &str,
    tree: &'static str,
    rows: &mut Vec<FileRow>,
) -> Result<(), String> {
    let entries = dir
        .iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.file_name();
        let name = entry
            .to_str()
            .map_err(|_| "saved corpus entry name is not UTF-8")?;
        if name == "." || name == ".." {
            continue;
        }
        let relative = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let info = entry_stat(dir, entry)?;
        match SFlag::from_bits_truncate(info.st_mode) & SFlag::S_IFMT {
            SFlag::S_IFDIR => {
                let mut child = Dir::openat(&*dir, entry, DIRECTORY_FLAGS, Mode::empty())
                    .map_err(|error| error.to_string())?;
                let opened = directory_stat(&child)?;
                if !identity_matches(&info, &opened) {
                    return Err("saved corpus directory changed before reading".into());
                }
                collect(&mut child, &relative, tree, rows)?;
                if !identity_matches(&opened, &entry_stat(dir, entry)?) {
                    return Err("saved corpus directory changed while reading".into());
                }
            }
            SFlag::S_IFREG => {
                let mut sha = Sha256::new();
                let bytes =
                    read_private(dir, entry, &info, MAX_FILE_BYTES, |chunk| sha.update(chunk))?;
                rows.push(FileRow {
                    bytes,
                    name: relative,
                    sha256: sha
                        .finalize()
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect(),
                    tree,
                });
            }
            _ => return Err("saved corpus contains a symlink or non-regular file".into()),
        }
    }
    Ok(())
}

fn tree_rows(path: &Path, tree: &'static str) -> Result<Vec<FileRow>, String> {
    let mut root =
        Dir::open(path, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    let opened = directory_stat(&root)?;
    let mut rows = Vec::new();
    collect(&mut root, "", tree, &mut rows)?;
    let current =
        Dir::open(path, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    if !identity_matches(&opened, &directory_stat(&current)?) {
        return Err("saved corpus package root changed while reading".into());
    }
    rows.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    Ok(rows)
}

fn verify(collection: &Path, capture: &Path, expected: &str) -> Result<Vec<FileRow>, String> {
    if !is_digest(expected) {
        return Err("invalid saved corpus package SHA-256 pin".into());
    }
    let mut rows = tree_rows(collection, "collection")?;
    rows.extend(tree_rows(capture, "capture")?);
    let mut encoded = serde_json::to_vec(&rows).map_err(|error| error.to_string())?;
    encoded.push(b'\n');
    if digest(&encoded) != expected {
        return Err("saved corpus package digest mismatch".into());
    }
    Ok(rows)
}

pub(super) struct PlanPin<'a> {
    pub(super) sha256: &'a str,
    pub(super) sidecar: Option<&'a Path>,
}

fn read_material(parent: &Path, name: &std::ffi::OsStr) -> Result<Option<Vec<u8>>, String> {
    let dir =
        Dir::open(parent, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    let entry = match fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(entry) => entry,
        Err(Errno::ENOENT) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let mut bytes = Vec::new();
    read_private(&dir, name, &entry, MAX_SIDECAR_BYTES, |chunk| {
        bytes.extend_from_slice(chunk);
    })?;
    Ok(Some(bytes))
}

fn read_sidecar(collection: &Path, capture: &Path, sidecar: &Path) -> Result<Vec<u8>, String> {
    if !sidecar.is_absolute() {
        return Err("saved corpus sidecar must be an absolute file path".into());
    }
    let name = sidecar
        .file_name()
        .ok_or("saved corpus sidecar has no name")?;
    let parent = sidecar
        .parent()
        .ok_or("saved corpus sidecar has no parent")?
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let normalized = parent.join(name);
    for root in [collection, capture] {
        if normalized.starts_with(root.canonicalize().map_err(|error| error.to_string())?) {
            return Err("saved corpus sidecar must be outside both package trees".into());
        }
    }
    read_material(&parent, name)?.ok_or_else(|| "saved corpus sidecar file unavailable".into())
}

pub(super) struct RunnerSourcePin<'a> {
    pub(super) sha256: &'a str,
    pub(super) sidecar: &'a Path,
}

fn verify_runner_source(
    collection: &Path,
    capture: &Path,
    pin: RunnerSourcePin<'_>,
) -> Result<serde_json::Value, String> {
    if !is_digest(pin.sha256) {
        return Err("invalid saved corpus historical runner source SHA-256 pin".into());
    }
    let bytes = read_sidecar(collection, capture, pin.sidecar)?;
    if digest(&bytes) != pin.sha256 {
        return Err("saved corpus historical runner source digest mismatch".into());
    }
    Ok(serde_json::json!({"sha256": pin.sha256, "bytes": bytes.len(), "executed": false}))
}

fn verify_plan(
    collection: &Path,
    capture: &Path,
    rows: &[FileRow],
    pin: PlanPin<'_>,
) -> Result<serde_json::Value, String> {
    if !is_digest(pin.sha256) {
        return Err("invalid saved corpus acquisition plan SHA-256 pin".into());
    }
    let archived = rows
        .iter()
        .find(|row| row.tree == "collection" && row.name == PLAN_NAME);
    let embedded = read_material(collection, std::ffi::OsStr::new(PLAN_NAME))?;
    match (archived, embedded.as_deref()) {
        (None, None) => {}
        (Some(row), Some(bytes)) if row.sha256 == digest(bytes) => {}
        _ => return Err("saved corpus embedded plan changed after package verification".into()),
    }
    let (bytes, source) = if let Some(sidecar) = pin.sidecar {
        let bytes = read_sidecar(collection, capture, sidecar)?;
        if embedded.as_ref().is_some_and(|plan| *plan != bytes) {
            return Err(
                "saved corpus plan sidecar conflicts with the verified embedded plan".into(),
            );
        }
        (bytes, "sidecar")
    } else {
        let bytes = embedded.ok_or("saved corpus has no embedded acquisition plan")?;
        (bytes, "embedded")
    };
    if digest(&bytes) != pin.sha256 {
        return Err("saved corpus acquisition plan digest mismatch".into());
    }
    Ok(serde_json::json!({"sha256": pin.sha256, "bytes": bytes.len(), "source": source}))
}

pub(super) fn cli(
    collection: &Path,
    capture: &Path,
    expected: &str,
    plan: Option<PlanPin<'_>>,
    runner_source: Option<RunnerSourcePin<'_>>,
) -> Result<(), String> {
    let rows = verify(collection, capture, expected)?;
    let verified_plan = plan
        .map(|pin| verify_plan(collection, capture, &rows, pin))
        .transpose()?;
    let verified_runner_source = runner_source
        .map(|pin| verify_runner_source(collection, capture, pin))
        .transpose()?;
    let receipt = serde_json::json!({
        "schema": "slopsearx-saved-corpus-package-verification/1",
        "package_sha256": expected,
        "files": rows,
        "acquisition_plan": verified_plan,
        "historical_runner_source": verified_runner_source,
        "current_search_calls": 0,
        "current_capture_calls": 0,
    });
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &receipt).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, DirBuilder, OpenOptions},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    const PACKAGE: &str = "8a04a2947da3301e38281cb4e34a692e8c33a5577bba80d3495f4c9bb8ec6268";

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn create_directory(path: &Path) {
        DirBuilder::new().mode(0o700).create(path).unwrap();
    }

    fn file(path: &Path, contents: &[u8]) -> File {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        output.write_all(contents).unwrap();
        output
    }

    fn fixture() -> (Scratch, PathBuf, PathBuf) {
        static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
        let temp = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = Scratch(temp.join(format!(
            "ssx-saved-package-{}-{nonce}-{sequence}",
            std::process::id()
        )));
        let collection = root.0.join("collection");
        let capture = root.0.join("capture");
        for dir in [&root.0, &collection, &capture, &collection.join("a")] {
            create_directory(dir);
        }
        file(&collection.join("a/first"), b"evidence");
        file(&collection.join("é\t.json"), b"");
        file(&collection.join("a.json"), b"pool\n");
        file(&capture.join("inventory.json"), b"{}\n");
        (root, collection, capture)
    }

    #[test]
    fn saved_package_matches_legacy_digest_and_rejects_altered_bytes() {
        let (_root, collection, capture) = fixture();
        let rows = verify(&collection, &capture, PACKAGE).unwrap();
        let names: Vec<_> = rows
            .iter()
            .map(|row| (row.tree, row.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("collection", "a.json"),
                ("collection", "a/first"),
                ("collection", "é\t.json"),
                ("capture", "inventory.json"),
            ]
        );
        let path = collection.join("a/first");
        fs::write(&path, b"modified").unwrap();
        assert_eq!(
            verify(&collection, &capture, PACKAGE).err().as_deref(),
            Some("saved corpus package digest mismatch"),
        );
        assert_eq!(fs::read(path).unwrap(), b"modified");
    }

    #[test]
    fn saved_package_rejects_links_nonprivate_files_and_oversized_entries() {
        let (root, collection, capture) = fixture();
        let outside = root.0.join("outside");
        file(&outside, b"outside");
        let link = collection.join("link");
        symlink(&outside, &link).unwrap();
        assert_eq!(
            verify(&collection, &capture, PACKAGE).err().as_deref(),
            Some("saved corpus contains a symlink or non-regular file"),
        );
        fs::remove_file(&link).unwrap();
        let linked_root = root.0.join("linked-root");
        symlink(&collection, &linked_root).unwrap();
        assert!(verify(&linked_root, &capture, PACKAGE).is_err());

        let path = capture.join("inventory.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(verify(&collection, &capture, PACKAGE).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let oversize = collection.join("oversize");
        file(&oversize, b"").set_len(MAX_FILE_BYTES + 1).unwrap();
        assert!(verify(&collection, &capture, PACKAGE).is_err());
        fs::remove_file(&oversize).unwrap();
        assert!(verify(&collection, &capture, PACKAGE).is_ok());
    }

    #[test]
    fn saved_plan_requires_the_registered_bytes_and_explicit_sidecar_location() {
        let (root, collection, capture) = fixture();
        let rows = verify(&collection, &capture, PACKAGE).unwrap();
        let contents = b"{\"registered\":true}\n";
        let sha256 = digest(contents);
        let sidecar = root.0.join("plan.json");
        file(&sidecar, contents);
        let pin = |location| PlanPin {
            sha256: &sha256,
            sidecar: location,
        };

        let accepted = verify_plan(&collection, &capture, &rows, pin(Some(&sidecar))).unwrap();
        assert_eq!(accepted["source"], "sidecar");
        assert_eq!(accepted["sha256"], sha256);
        assert!(verify_plan(&collection, &capture, &rows, pin(None)).is_err());
        assert!(
            verify_plan(
                &collection,
                &capture,
                &rows,
                pin(Some(Path::new("plan.json")))
            )
            .is_err()
        );

        let inside = capture.join("inventory.json");
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&inside))).is_err());
        let link = root.0.join("link.json");
        symlink(&sidecar, &link).unwrap();
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&link))).is_err());

        let embedded = collection.join(PLAN_NAME);
        create_directory(&embedded);
        let rows_with_directory = verify(&collection, &capture, PACKAGE).unwrap();
        assert!(
            verify_plan(
                &collection,
                &capture,
                &rows_with_directory,
                pin(Some(&sidecar))
            )
            .is_err()
        );
        fs::remove_dir(&embedded).unwrap();
        file(&embedded, contents);
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&sidecar))).is_err());
        let rows = tree_rows(&collection, "collection").unwrap();
        let accepted = verify_plan(&collection, &capture, &rows, pin(None)).unwrap();
        assert_eq!(accepted["source"], "embedded");
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&sidecar))).is_ok());

        fs::write(&sidecar, b"changed").unwrap();
        assert_eq!(
            verify_plan(&collection, &capture, &rows, pin(Some(&sidecar)))
                .err()
                .as_deref(),
            Some("saved corpus plan sidecar conflicts with the verified embedded plan"),
        );
        fs::write(&embedded, b"changed").unwrap();
        assert!(verify_plan(&collection, &capture, &rows, pin(None)).is_err());
        fs::write(&sidecar, contents).unwrap();
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&sidecar))).is_err());
    }

    #[test]
    fn saved_runner_source_must_be_explicitly_pinned_and_outside_the_package() {
        let (root, collection, capture) = fixture();
        let source = b"raise RuntimeError('historical source is receipt material')";
        let sha256 = digest(source);
        let path = root.0.join("historical-runner.py");
        file(&path, source);
        let pin = |sidecar| RunnerSourcePin {
            sha256: &sha256,
            sidecar,
        };
        let witness = verify_runner_source(&collection, &capture, pin(&path)).unwrap();
        assert_eq!(
            witness,
            serde_json::json!({
                "sha256": sha256, "bytes": source.len(), "executed": false,
            })
        );

        let embedded = collection.join("embedded.py");
        file(&embedded, source);
        assert!(verify_runner_source(&collection, &capture, pin(&embedded)).is_err());
        let link = root.0.join("linked-source.py");
        symlink(&path, &link).unwrap();
        assert!(verify_runner_source(&collection, &capture, pin(&link)).is_err());

        fs::write(&path, b"changed source").unwrap();
        assert_eq!(
            verify_runner_source(&collection, &capture, pin(&path))
                .err()
                .as_deref(),
            Some("saved corpus historical runner source digest mismatch"),
        );
    }
}
