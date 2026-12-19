//! All Valkey writes go to an instance this process launched in a private directory.
use super::{Failure, Result, hash};
use nix::{fcntl::OFlag, unistd::Uid};
use redis::Connection;
use std::{
    ffi::OsStr,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const CHECKPOINT_LIMIT: usize = 8 * 1024 * 1024;
pub const CAPSULE_LIMIT: usize = 16 * 1024 * 1024;
const EXECUTABLE_LIMIT: usize = 128 * 1024 * 1024;
const COMMAND_BUDGET: Duration = Duration::from_secs(3);

fn owned(metadata: &fs::Metadata, permissions: u32) -> bool {
    metadata.uid() == Uid::effective().as_raw() && metadata.mode() & 0o7777 == permissions
}

pub struct Workspace(PathBuf);

impl Workspace {
    pub fn open(path: PathBuf) -> Result<Self> {
        let metadata = fs::symlink_metadata(&path).map_err(|_| Failure("workspace_unavailable"))?;
        if !path.is_absolute()
            || !metadata.is_dir()
            || !owned(&metadata, 0o700)
            || fs::canonicalize(&path).ok().as_ref() != Some(&path)
        {
            return Err(Failure("workspace_not_private"));
        }
        Ok(Self(path))
    }

    pub fn file(&self, name: &OsStr) -> Result<PathBuf> {
        let mut components = Path::new(name).components();
        if !matches!(components.next(), Some(Component::Normal(value)) if value == name)
            || components.next().is_some()
            || name.as_bytes().len() > 160
        {
            return Err(Failure("invalid_artifact_name"));
        }
        Ok(self.0.join(name))
    }

    pub fn read(&self, name: &OsStr, limit: usize) -> Result<Vec<u8>> {
        regular(&self.file(name)?, limit, true)
    }

    pub fn sync_directory(&self) -> Result<()> {
        File::open(&self.0)
            .and_then(|directory| directory.sync_all())
            .map_err(|_| Failure("output_sync_uncertain"))
    }

    /// The output becomes visible only after the complete file reaches storage.
    /// A competing command can publish only once; the caller verifies its result.
    pub fn publish(&self, name: &OsStr, bytes: &[u8]) -> Result<bool> {
        let destination = self.file(name)?;
        let stage = OwnedDirectory::create(&self.0)?;
        let temporary = stage.path.join("artifact");
        write_private(&temporary, bytes)?;
        match fs::hard_link(&temporary, destination) {
            Ok(()) => {
                self.sync_directory()?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(_) => Err(Failure("output_not_published")),
        }
    }
}

fn regular(path: &Path, limit: usize, private: bool) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Failure("missing_artifact")
            } else {
                Failure("artifact_unavailable")
            }
        })?;
    let before = file
        .metadata()
        .map_err(|_| Failure("artifact_unavailable"))?;
    if !before.is_file()
        || before.len() == 0
        || before.len() > limit as u64
        || (private && !owned(&before, 0o600))
    {
        return Err(Failure("artifact_mode_or_size"));
    }
    let mut data = Vec::new();
    (&file)
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| Failure("artifact_unavailable"))?;
    let after = file
        .metadata()
        .map_err(|_| Failure("artifact_unavailable"))?;
    let named = fs::symlink_metadata(path).map_err(|_| Failure("artifact_changed"))?;
    if data.len() as u64 != before.len()
        || identity(&before) != identity(&after)
        || identity(&after) != identity(&named)
    {
        return Err(Failure("artifact_changed"));
    }
    Ok(data)
}

fn identity(metadata: &fs::Metadata) -> (u64, u64, u64, i64, i64, i64, i64, u32, u32) {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
        metadata.mode(),
        metadata.uid(),
    )
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| Failure("private_write_failed"))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| Failure("private_write_failed"))
}

pub fn check_checkpoint(raw: &[u8]) -> Result<()> {
    if raw.len() < 16
        || raw.len() > CHECKPOINT_LIMIT
        || !(raw.starts_with(b"REDIS") || raw.starts_with(b"VALKEY"))
    {
        return Err(Failure("invalid_checkpoint"));
    }
    Ok(())
}

struct OwnedDirectory {
    path: PathBuf,
    device: u64,
    inode: u64,
    preserve: bool,
}

impl OwnedDirectory {
    fn create(root: &Path) -> Result<Self> {
        let mut suffix = [0_u8; 8];
        aws_lc_rs::rand::fill(&mut suffix).map_err(|_| Failure("scratch_unavailable"))?;
        let suffix: String = suffix.iter().map(|value| format!("{value:02x}")).collect();
        let path = root.join(suffix);
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| Failure("scratch_unavailable"))?;
        let metadata = fs::symlink_metadata(&path).map_err(|_| Failure("scratch_unavailable"))?;
        Ok(Self {
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
            preserve: false,
        })
    }
}

impl Drop for OwnedDirectory {
    fn drop(&mut self) {
        if !self.preserve
            && fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
                metadata.is_dir()
                    && owned(&metadata, 0o700)
                    && metadata.dev() == self.device
                    && metadata.ino() == self.inode
            })
        {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub struct ValkeyBinary {
    directory: OwnedDirectory,
    expected: String,
}

impl ValkeyBinary {
    pub fn open(workspace: &Workspace, path: &Path, expected: &str) -> Result<Self> {
        if !path.is_absolute() || fs::canonicalize(path).as_deref().ok() != Some(path) {
            return Err(Failure("invalid_valkey_binary"));
        }
        let bytes = regular(path, EXECUTABLE_LIMIT, false)?;
        if hash(&bytes) != expected {
            return Err(Failure("valkey_digest_mismatch"));
        }

        // Run the verified bytes from private custody, even if the supplied
        // installer path is replaced during the operation.
        let directory = OwnedDirectory::create(&workspace.0)?;
        let executable = directory.path.join("valkey");
        write_private(&executable, &bytes)?;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o500))
            .map_err(|_| Failure("private_executable_unavailable"))?;
        Ok(Self {
            directory,
            expected: expected.to_owned(),
        })
    }

    fn path(&self) -> PathBuf {
        self.directory.path.join("valkey")
    }

    pub fn verify(&self) -> Result<()> {
        if hash(&regular(&self.path(), EXECUTABLE_LIMIT, false)?) != self.expected {
            return Err(Failure("valkey_digest_mismatch"));
        }
        Ok(())
    }
}

pub struct Store {
    directory: OwnedDirectory,
    child: Child,
}

impl Store {
    pub fn start(workspace: &Workspace, binary: &ValkeyBinary, raw: &[u8]) -> Result<Self> {
        check_checkpoint(raw)?;
        let directory = OwnedDirectory::create(&workspace.0)?;
        let socket = directory.path.join("s");
        if socket.as_os_str().as_bytes().len() >= 104 {
            return Err(Failure("socket_path_too_long"));
        }
        write_private(&directory.path.join("state.rdb"), raw)?;
        let child = Command::new(binary.path())
            .env_clear()
            .args([
                "--port",
                "0",
                "--bind",
                "127.0.0.1",
                "--daemonize",
                "no",
                "--databases",
                "1",
                "--save",
                "",
                "--appendonly",
                "no",
                "--maxmemory",
                "64mb",
                "--maxmemory-policy",
                "noeviction",
                "--unixsocketperm",
                "700",
                "--dbfilename",
                "state.rdb",
                "--dir",
            ])
            .arg(&directory.path)
            .arg("--unixsocket")
            .arg(socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Failure("private_store_start_failed"))?;
        let mut store = Self { directory, child };
        let started = Instant::now();
        loop {
            if started.elapsed() >= Duration::from_secs(5)
                || store
                    .child
                    .try_wait()
                    .map_err(|_| Failure("private_store_unavailable"))?
                    .is_some()
            {
                return Err(Failure("private_store_start_failed"));
            }
            if let Ok(mut connection) = store.connection() {
                let info: String = redis::cmd("INFO")
                    .arg("server")
                    .query(&mut connection)
                    .map_err(|_| Failure("private_store_identity"))?;
                let child = format!("process_id:{}", store.child.id());
                if !info.lines().any(|line| line == child)
                    || !info.lines().any(|line| line == "valkey_version:8.1.10")
                    || !info.lines().any(|line| line == "tcp_port:0")
                {
                    return Err(Failure("private_store_identity"));
                }
                let functions: Vec<redis::Value> = redis::cmd("FUNCTION")
                    .arg("LIST")
                    .query(&mut connection)
                    .map_err(|_| Failure("private_store_identity"))?;
                if !functions.is_empty() {
                    return Err(Failure("unsupported_checkpoint_functions"));
                }
                return Ok(store);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn connection(&self) -> Result<Connection> {
        let socket = self.directory.path.join("s");
        let metadata =
            fs::symlink_metadata(&socket).map_err(|_| Failure("private_store_unavailable"))?;
        if !metadata.file_type().is_socket() || !owned(&metadata, 0o700) {
            return Err(Failure("private_store_identity"));
        }
        let connection = redis::Client::open(redis::ConnectionAddr::Unix(socket))
            .and_then(|client| client.get_connection_with_timeout(Duration::from_millis(200)))
            .map_err(|_| Failure("private_store_unavailable"))?;
        connection
            .set_read_timeout(Some(COMMAND_BUDGET))
            .map_err(|_| Failure("private_store_unavailable"))?;
        connection
            .set_write_timeout(Some(COMMAND_BUDGET))
            .map_err(|_| Failure("private_store_unavailable"))?;
        Ok(connection)
    }

    pub fn checkpoint(&self, connection: &mut Connection) -> Result<Vec<u8>> {
        redis::cmd("SAVE")
            .query::<()>(connection)
            .map_err(|_| Failure("checkpoint_save_failed"))?;
        // Valkey controls the file mode within this owned 0700 directory.
        let raw = regular(
            &self.directory.path.join("state.rdb"),
            CHECKPOINT_LIMIT,
            false,
        )?;
        check_checkpoint(&raw)?;
        Ok(raw)
    }

    pub fn stop(mut self) -> Result<()> {
        self.join()
    }

    fn join(&mut self) -> Result<()> {
        let cleanup = (|| -> io::Result<()> {
            if self.child.try_wait()?.is_none() {
                match self.child.kill() {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::InvalidInput => {}
                    Err(error) => return Err(error),
                }
                self.child.wait()?;
            }
            Ok(())
        })();
        if cleanup.is_err() {
            self.directory.preserve = true;
            return Err(Failure("private_store_exit_unconfirmed"));
        }
        Ok(())
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.join();
    }
}
