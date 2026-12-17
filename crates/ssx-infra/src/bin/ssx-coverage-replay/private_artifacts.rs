//! Bounded private stage artifact reads without following a file symlink.
use super::transport::{digest as sha256, is_digest};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    path::Path,
};

pub(super) fn private_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let metadata =
            fs::symlink_metadata(path).map_err(|_| "answer handoff directory unavailable")?;
        if metadata.file_type().is_symlink()
            || !metadata.is_dir()
            || metadata.permissions().mode() & 0o7777 != 0o700
            || metadata.uid() != nix::unistd::geteuid().as_raw()
        {
            return Err("answer handoff directory unsafe".into());
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err("answer handoff private checks unsupported on this platform".into())
    }
}

pub(super) fn read_pinned_file(
    path: &Path,
    pin: &str,
    limit: usize,
    private: bool,
) -> Result<Vec<u8>, String> {
    if !is_digest(pin) || path.as_os_str().is_empty() {
        return Err("answer stage input pin invalid".into());
    }
    let bytes = read_private_file(path, limit, private)?;
    if sha256(&bytes) != pin {
        return Err("answer stage input digest or size invalid".into());
    }
    Ok(bytes)
}

pub(super) fn read_private_file(
    path: &Path,
    limit: usize,
    private: bool,
) -> Result<Vec<u8>, String> {
    if path.as_os_str().is_empty() {
        return Err("answer stage input unavailable".into());
    }
    let before = fs::symlink_metadata(path).map_err(|_| "answer stage input unavailable")?;
    if before.file_type().is_symlink() || !before.is_file() || before.len() > limit as u64 {
        return Err("answer stage input file type or size invalid".into());
    }
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if before.permissions().mode() & 0o7777 != 0o600
            || before.uid() != nix::unistd::geteuid().as_raw()
        {
            return Err("answer stage private input ownership or mode invalid".into());
        }
    }
    #[cfg(not(unix))]
    if private {
        return Err("answer stage private file checks unsupported on this platform".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .custom_flags((nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK).bits());
    }
    let file = options
        .open(path)
        .map_err(|_| "answer stage input open failed")?;
    let opened = file
        .metadata()
        .map_err(|_| "answer stage input unavailable")?;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(unix)]
    if (opened.dev(), opened.ino()) != (before.dev(), before.ino()) {
        return Err("answer stage input changed while opening".into());
    }
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if opened.permissions().mode() & 0o7777 != 0o600
            || opened.uid() != nix::unistd::geteuid().as_raw()
        {
            return Err("answer stage private input ownership or mode invalid".into());
        }
    }
    if !opened.is_file() || opened.len() > limit as u64 {
        return Err("answer stage input file type or size invalid".into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "answer stage input read failed")?;
    if bytes.len() > limit {
        return Err("answer stage input digest or size invalid".into());
    }
    Ok(bytes)
}
