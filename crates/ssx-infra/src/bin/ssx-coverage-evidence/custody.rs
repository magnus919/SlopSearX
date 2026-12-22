use nix::{
    errno::Errno,
    fcntl::{OFlag, open, openat},
    sys::statvfs::{FsFlags, fstatvfs},
    unistd::{UnlinkatFlags, geteuid, unlinkat},
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::{ErrorKind, Read, Write},
    os::{fd::AsFd, unix::fs::MetadataExt},
    path::{Component, Path},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, String>;

const OPEN: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC)
    .union(OFlag::O_NONBLOCK);

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Source(u32),
    Private,
    PrivateBytes,
    Image,
}

fn check_mode(metadata: &Metadata, mode: Mode, limit: u64) -> Result<()> {
    let bits = metadata.mode() & 0o7777;
    let uid = geteuid().as_raw();
    let allowed = match mode {
        Mode::Source(expected) => {
            (bits == expected || bits == expected & 0o700) && metadata.uid() == uid
        }
        Mode::Private | Mode::PrivateBytes => bits == 0o600 && metadata.uid() == uid,
        Mode::Image => {
            (metadata.uid() == uid || metadata.uid() == 0)
                && bits & 0o7022 == 0
                && bits & 0o111 != 0
        }
    };
    if !metadata.is_file()
        || metadata.len() > limit
        || (!matches!(mode, Mode::Source(_) | Mode::PrivateBytes) && metadata.len() == 0)
        || !allowed
    {
        return Err("evidence file ownership, mode, kind, or size invalid".into());
    }
    Ok(())
}

pub(super) fn identity(m: &Metadata) -> (u64, u64, u32, u32, u64, i64, i64, i64, i64) {
    (
        m.dev(),
        m.ino(),
        m.mode(),
        m.uid(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}

pub(super) fn io_at(phase: &str, error: std::io::Error) -> String {
    match error.raw_os_error() {
        Some(errno) => format!("{phase}: {:?} (os error {errno})", error.kind()),
        None => format!("{phase}: {:?}", error.kind()),
    }
}

pub(super) fn readonly_mount(file: &impl AsFd) -> Result<FsFlags> {
    let flags = fstatvfs(file)
        .map_err(|error| format!("operator mount inspection failed: {error}"))?
        .flags();
    if !flags.contains(FsFlags::ST_RDONLY) {
        return Err("operator executable path requires read-only mounts".into());
    }
    Ok(flags)
}

pub(super) fn directory(path: &Path) -> Result<File> {
    walk_directory(path, false)
}

fn walk_directory(path: &Path, operator_path: bool) -> Result<File> {
    let mut components = path.components();
    if components.next() != Some(Component::RootDir) {
        return Err("evidence directory must be absolute".into());
    }
    let flags = OPEN.union(OFlag::O_DIRECTORY);
    let no_create = nix::sys::stat::Mode::empty();
    let mut fd = open(Path::new("/"), flags, no_create)
        .map_err(|error| format!("evidence root directory open failed: {error}"))?;
    if operator_path {
        readonly_mount(&fd)?;
    }
    let mut canonical = std::path::PathBuf::from("/");
    for component in components {
        let Component::Normal(name) = component else {
            return Err("evidence directory must use a canonical absolute path".into());
        };
        fd = openat(&fd, name, flags, no_create)
            .map_err(|error| format!("evidence ancestor directory open failed: {error}"))?;
        if operator_path {
            readonly_mount(&fd)?;
        }
        canonical.push(name);
    }
    if canonical.as_os_str() != path.as_os_str() {
        return Err("evidence directory must use a canonical absolute path".into());
    }
    Ok(File::from(fd))
}

pub(super) fn private_directory(path: &Path) -> Result<File> {
    let fd = directory(path)?;
    let metadata = fd
        .metadata()
        .map_err(|error| io_at("evidence directory metadata failed", error))?;
    if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o7777 != 0o700 {
        return Err("evidence directory ownership or mode invalid".into());
    }
    Ok(fd)
}

fn open_file(path: &Path, mode: Mode, limit: u64) -> Result<(File, Metadata)> {
    let parent = path.parent().ok_or("evidence file has no parent")?;
    let name = path.file_name().ok_or("evidence filename missing")?;
    if parent.join(name).as_os_str() != path.as_os_str() {
        return Err("evidence file must use a canonical absolute path".into());
    }
    let image = matches!(mode, Mode::Image);
    let dir = walk_directory(parent, image)?;
    let entry = nix::sys::stat::fstatat(&dir, name, nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW)
        .map_err(|_| "evidence file unavailable")?;
    let file = File::from(
        openat(&dir, name, OPEN, nix::sys::stat::Mode::empty())
            .map_err(|_| "evidence file open failed")?,
    );
    let opened = file
        .metadata()
        .map_err(|error| io_at("evidence opened file metadata failed", error))?;
    if (opened.dev(), opened.ino(), opened.mode(), opened.uid())
        != (entry.st_dev, entry.st_ino, entry.st_mode, entry.st_uid)
    {
        return Err("evidence file changed while opening".into());
    }
    check_mode(&opened, mode, limit)?;
    if image && readonly_mount(&file)?.contains(FsFlags::ST_NOEXEC) {
        return Err("operator executable mount does not allow execution".into());
    }
    Ok((file, opened))
}

pub(super) fn read(path: &Path, mode: Mode, limit: usize) -> Result<Vec<u8>> {
    let (mut file, opened) = open_file(path, mode, limit as u64)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io_at("evidence file read failed", error))?;
    if bytes.len() as u64 != opened.len()
        || identity(
            &file
                .metadata()
                .map_err(|error| io_at("evidence stable file metadata failed", error))?,
        ) != identity(&opened)
    {
        return Err("evidence file changed during read".into());
    }
    Ok(bytes)
}

pub(super) fn pinned(path: &Path, expected: &str, mode: Mode, limit: usize) -> Result<Vec<u8>> {
    let bytes = read(path, mode, limit)?;
    if crate::coverage_evidence_contract::sha256_hex(&bytes) != expected {
        return Err("evidence digest mismatch".into());
    }
    Ok(bytes)
}

pub(super) fn digest_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn hash_file(path: &Path, mode: Mode, limit: u64) -> Result<(String, u64)> {
    let (mut file, opened) = open_file(path, mode, limit)?;
    hash_opened(&mut file, &opened, limit)
}

pub(super) fn hash_opened(file: &mut File, opened: &Metadata, limit: u64) -> Result<(String, u64)> {
    let mut digest = Sha256::new();
    let mut remaining = (&mut *file).take(limit + 1);
    let mut buffer = [0; 64 * 1024];
    loop {
        let size = remaining
            .read(&mut buffer)
            .map_err(|error| io_at("evidence file hashing read failed", error))?;
        if size == 0 {
            break;
        }
        digest.update(&buffer[..size]);
    }
    let size = limit + 1 - remaining.limit();
    if size != opened.len()
        || identity(
            &file
                .metadata()
                .map_err(|error| io_at("evidence stable file metadata failed", error))?,
        ) != identity(opened)
    {
        return Err("evidence file changed during hashing".into());
    }
    Ok((digest_hex(digest.finalize().as_slice()), size))
}

// The output directory is single-use and private. Publishing the bundle
// manifest last keeps interrupted runs distinguishable from sealed bundles.
pub(super) fn write_new(root: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let directory = private_directory(root)?;
    let mut file = File::from(
        openat(
            &directory,
            name,
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .map_err(|error| format!("evidence output file create failed: {error}"))?,
    );
    file.write_all(bytes)
        .map_err(|error| io_at("evidence output write failed", error))?;
    file.sync_all()
        .map_err(|error| io_at("evidence output sync failed", error))?;
    directory
        .sync_all()
        .map_err(|error| io_at("evidence output directory sync failed", error))
}

fn rename_receipt_noreplace(directory: &File, staging: &str, name: &str) -> nix::Result<()> {
    #[cfg(target_env = "gnu")]
    {
        use nix::fcntl::{RenameFlags, renameat2};
        renameat2(
            directory,
            staging,
            directory,
            name,
            RenameFlags::RENAME_NOREPLACE,
        )
    }
    #[cfg(not(target_env = "gnu"))]
    {
        use nix::{NixPath, libc};
        use std::os::fd::AsRawFd;
        staging.with_nix_path(|staging| {
            name.with_nix_path(|name| {
                let fd = directory.as_raw_fd();
                // Both NixPath closures retain their NUL-terminated strings through the syscall.
                let result = unsafe {
                    libc::syscall(
                        libc::SYS_renameat2,
                        fd,
                        staging.as_ptr(),
                        fd,
                        name.as_ptr(),
                        libc::RENAME_NOREPLACE,
                    )
                };
                Errno::result(result).map(|_| ())
            })
        })??
    }
}

// A receipt name is visible only after its complete contents have been synced.
pub(super) fn publish_receipt(root: &Path, name: &str, bytes: &[u8]) -> Result<bool> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let directory = private_directory(root)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let staging = format!(
        ".pending-{name}-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let mut file = File::from(
        openat(
            &directory,
            staging.as_str(),
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .map_err(|error| format!("evidence receipt staging create failed: {error}"))?,
    );
    let result = (|| {
        file.write_all(bytes)
            .map_err(|error| io_at("evidence receipt staging write failed", error))?;
        file.sync_all()
            .map_err(|error| io_at("evidence receipt staging sync failed", error))?;
        match rename_receipt_noreplace(&directory, &staging, name) {
            Ok(()) => Ok(true),
            Err(Errno::EEXIST) => Ok(false),
            Err(error) => Err(format!("evidence receipt publication failed: {error}")),
        }
    })();
    if !matches!(result, Ok(true)) {
        let cleanup = unlinkat(&directory, staging.as_str(), UnlinkatFlags::NoRemoveDir);
        if result.is_ok() {
            cleanup.map_err(|error| format!("evidence receipt staging cleanup failed: {error}"))?;
        }
    }
    let published = result?;
    directory
        .sync_all()
        .map_err(|error| io_at("evidence receipt directory sync failed", error))?;
    Ok(published)
}

fn retained_publication(path: &Path, bytes: &[u8], cap: usize) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_at("evidence publication destination unavailable", error)),
        Ok(_) if read(path, Mode::Private, cap)? == bytes => Ok(true),
        Ok(_) => Err("conflicting retained evidence publication".into()),
    }
}

pub(super) fn check_publication(path: &Path, bytes: &[u8], cap: usize) -> Result<()> {
    retained_publication(path, bytes, cap).map(|_| ())
}

pub(super) fn publish_exact(root: &Path, name: &str, bytes: &[u8], cap: usize) -> Result<()> {
    let path = root.join(name);
    let directory = private_directory(root)?;
    if retained_publication(&path, bytes, cap)? {
        return directory
            .sync_all()
            .map_err(|error| io_at("evidence receipt directory sync failed", error));
    }
    if !publish_receipt(root, name, bytes)? && read(&path, Mode::Private, cap)? != bytes {
        return Err("conflicting retained evidence publication".into());
    }
    Ok(())
}

pub(super) fn ensure_private_output(path: &Path) -> Result<()> {
    let parent = path.parent().ok_or("output has no parent")?;
    let name = path.file_name().ok_or("output has no filename")?;
    if parent.join(name).as_os_str() != path.as_os_str() {
        return Err("output must use a canonical absolute path".into());
    }
    let parent = private_directory(parent)?;
    match nix::sys::stat::mkdirat(&parent, name, nix::sys::stat::Mode::S_IRWXU) {
        Ok(()) | Err(Errno::EEXIST) => {}
        Err(error) => return Err(format!("evidence output directory create failed: {error}")),
    }
    private_directory(path)?;
    parent
        .sync_all()
        .map_err(|error| io_at("evidence output parent sync failed", error))
}

pub(super) fn fresh_output(path: &Path) -> Result<()> {
    let parent = path.parent().ok_or("output has no parent")?;
    let name = path.file_name().ok_or("output has no filename")?;
    if parent.join(name).as_os_str() != path.as_os_str() {
        return Err("output must use a canonical absolute path".into());
    }
    let parent = private_directory(parent)?;
    nix::sys::stat::mkdirat(&parent, name, nix::sys::stat::Mode::S_IRWXU)
        .map_err(|error| format!("evidence output directory create failed: {error}"))?;
    parent
        .sync_all()
        .map_err(|error| io_at("evidence output parent sync failed", error))
}

pub(super) fn open_image(path: &Path, limit: u64) -> Result<(File, Metadata)> {
    open_file(path, Mode::Image, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::DirBuilderExt, sync::Barrier, thread};

    #[test]
    fn exact_retained_publication_does_not_need_a_staging_file() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("o08-retained-{}-{nonce}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        // A 255-byte Linux filename is valid, but the same name with the staging
        // prefix and suffix exceeds NAME_MAX.
        let name = "r".repeat(255);
        let raw = b"synthetic-receipt";
        write_new(&root, &name, raw).unwrap();
        assert!(publish_receipt(&root, &name, raw).is_err());
        publish_exact(&root, &name, raw, 128).unwrap();
        assert!(publish_exact(&root, &name, b"conflict", 128).is_err());
        assert_eq!(read(&root.join(&name), Mode::Private, 128).unwrap(), raw);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn simultaneous_synced_receipts_publish_one_stable_inode() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("o08-receipt-{}-{nonce}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let raw = b"synthetic-receipt";
        for stage in ["stage-one", "stage-two"] {
            write_new(&root, stage, raw).unwrap();
        }
        let final_path = root.join("receipt.json");
        assert!(!final_path.exists());
        let directory = private_directory(&root).unwrap();
        let ready = Barrier::new(2);
        let published = Barrier::new(2);
        thread::scope(|scope| {
            let publish = |staging: &'static str| {
                ready.wait();
                let result = rename_receipt_noreplace(&directory, staging, "receipt.json");
                published.wait();
                if result == Err(Errno::EEXIST) {
                    unlinkat(&directory, staging, UnlinkatFlags::NoRemoveDir).unwrap();
                }
                assert_eq!(read(&final_path, Mode::Private, 128).unwrap(), raw);
                result
            };
            let first = scope.spawn(move || publish("stage-one"));
            let second = scope.spawn(move || publish("stage-two"));
            let results = [first.join().unwrap(), second.join().unwrap()];
            assert!(results.contains(&Ok(())));
            assert!(results.contains(&Err(Errno::EEXIST)));
        });
        let before = fs::metadata(&final_path).unwrap();
        assert!(!publish_receipt(&root, "receipt.json", raw).unwrap());
        let after = fs::metadata(&final_path).unwrap();
        assert_eq!(identity(&before), identity(&after));
        fs::remove_dir_all(root).unwrap();
    }
}
