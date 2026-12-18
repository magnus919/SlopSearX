//! A checkpoint/restart fixture with a private Unix socket and no TCP listener.
use sha2::{Digest, Sha256};
use ssx_infra::valkey::Valkey;
use std::{
    ffi::OsString,
    fs, io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt as _, FileTypeExt as _, PermissionsExt as _},
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const SOCKET_LIMIT: usize = 104;
const START_LIMIT: Duration = Duration::from_secs(4);
const CHECKPOINT_NAME: &str = "checkpoint.rdb";
pub const CHECKPOINT_MAX_BYTES: usize = 64 * 1024;

fn checkpoint_bytes(bytes: &[u8]) -> bool {
    bytes.len() <= CHECKPOINT_MAX_BYTES
        && (bytes.starts_with(b"REDIS") || bytes.starts_with(b"VALKEY"))
}

pub fn checkpoint_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub struct Binary(PathBuf);

impl Binary {
    pub fn pinned() -> Self {
        let path = PathBuf::from(std::env::var_os("SLOPSEARX_TEST_VALKEY_SERVER").unwrap());
        assert!(path.is_absolute());
        let metadata = fs::symlink_metadata(&path).unwrap();
        assert!(metadata.is_file() && metadata.permissions().mode() & 0o111 != 0);
        let expected = std::env::var("SLOPSEARX_TEST_VALKEY_SERVER_SHA256").unwrap();
        assert_eq!(sha256(&fs::read(&path).unwrap()), expected);
        let version = Command::new(&path).arg("--version").output().unwrap();
        assert!(version.status.success());
        assert!(version.stdout.starts_with(b"Valkey server v=8.1.10 "));
        Self(path)
    }
}

fn registered_temp_root(explicit: Option<OsString>) -> Result<PathBuf, &'static str> {
    let configured = explicit
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("SLOPSEARX_TEST_TEMP_ROOT must be explicitly set to an absolute directory")?;
    let root = configured
        .canonicalize()
        .map_err(|_| "registered temp root is unavailable")?;
    if !root.is_dir() {
        return Err("registered temp root is not a directory");
    }
    #[cfg(target_os = "macos")]
    if !root.starts_with("/Volumes/tank01/magnus/rust-builds/slopsearx") {
        return Err("registered temp root must be on Tank");
    }
    Ok(root)
}

pub struct Store<'a> {
    binary: &'a Binary,
    directory: PathBuf,
    owner: Option<Child>,
}

impl<'a> Store<'a> {
    pub fn start(binary: &'a Binary, checkpoint: Option<&[u8]>) -> Self {
        let root = registered_temp_root(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT"))
            .expect("G04 requires an explicit registered private Valkey temp root");
        let mut random = [0; 8];
        aws_lc_rs::rand::fill(&mut random).unwrap();
        let name: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let directory = root.join(format!("g4-{name}"));
        assert!(directory.join("s.sock").as_os_str().as_bytes().len() < SOCKET_LIMIT);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let mut store = Self {
            binary,
            directory,
            owner: None,
        };
        if let Some(bytes) = checkpoint {
            assert!(checkpoint_bytes(bytes));
            fs::write(store.directory.join(CHECKPOINT_NAME), bytes).unwrap();
        }
        store.launch();
        store
    }

    pub fn socket(&self) -> PathBuf {
        self.directory.join("s.sock")
    }

    fn url(&self) -> String {
        format!("unix://{}", self.socket().display())
    }

    pub fn launch(&mut self) {
        assert!(self.owner.is_none());
        match fs::symlink_metadata(self.socket()) {
            Ok(metadata) => {
                assert!(metadata.file_type().is_socket());
                fs::remove_file(self.socket()).unwrap();
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => panic!("inspect the private Valkey socket: {error}"),
        }
        self.owner = Some(
            Command::new(&self.binary.0)
                .args([
                    "--port",
                    "0",
                    "--bind",
                    "127.0.0.1",
                    "--daemonize",
                    "no",
                    "--save",
                    "",
                    "--appendonly",
                    "no",
                    "--unixsocketperm",
                    "700",
                    "--dbfilename",
                    CHECKPOINT_NAME,
                    "--dir",
                ])
                .arg(&self.directory)
                .arg("--unixsocket")
                .arg(self.socket())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let until = Instant::now() + START_LIMIT;
        loop {
            assert!(
                self.owner.as_mut().unwrap().try_wait().unwrap().is_none(),
                "private Valkey exited at startup"
            );
            if self
                .client()
                .get_connection_with_timeout(Duration::from_millis(100))
                .is_ok()
            {
                return;
            }
            assert!(Instant::now() < until, "private Valkey startup deadline");
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn stop(&mut self) {
        self.reap().expect("private Valkey process retirement");
        assert!(
            self.client()
                .get_connection_with_timeout(Duration::from_millis(100))
                .is_err()
        );
    }

    fn reap(&mut self) -> io::Result<()> {
        if let Some(owner) = self.owner.as_mut() {
            if owner.try_wait()?.is_none() {
                owner.kill()?;
                owner.wait()?;
            }
            self.owner.take();
        }
        Ok(())
    }

    fn client(&self) -> redis::Client {
        redis::Client::open(self.url()).unwrap()
    }

    pub fn connection(&self) -> redis::Connection {
        self.client()
            .get_connection_with_timeout(Duration::from_millis(300))
            .unwrap()
    }

    pub fn native(&self) -> Arc<Valkey> {
        Arc::new(Valkey::new(&self.url(), Duration::from_millis(500)).unwrap())
    }

    pub fn checkpoint(&self) -> Vec<u8> {
        assert_eq!(query::<String>(&mut self.connection(), "SAVE"), "OK");
        let path = self.directory.join(CHECKPOINT_NAME);
        let metadata = fs::symlink_metadata(&path).unwrap();
        assert!(metadata.is_file() && metadata.len() <= CHECKPOINT_MAX_BYTES as u64);
        let bytes = fs::read(path).unwrap();
        assert!(checkpoint_bytes(&bytes));
        bytes
    }

    pub fn run_id(&self) -> String {
        let info: String = redis::cmd("INFO")
            .arg("server")
            .query(&mut self.connection())
            .unwrap();
        info.lines()
            .find_map(|line| line.strip_prefix("run_id:"))
            .unwrap()
            .to_owned()
    }
}

impl Drop for Store<'_> {
    fn drop(&mut self) {
        let result = self
            .reap()
            .and_then(|()| fs::remove_dir_all(&self.directory));
        if let Err(error) = result {
            if thread::panicking() {
                eprintln!("G04 private Valkey cleanup failed: {error}");
            } else {
                panic!("G04 private Valkey cleanup failed: {error}");
            }
        }
    }
}

pub fn query<T: redis::FromRedisValue>(connection: &mut redis::Connection, name: &str) -> T {
    redis::cmd(name).query(connection).unwrap()
}

pub fn server_ms(connection: &mut redis::Connection) -> i64 {
    let (s, us): (i64, i64) = query(connection, "TIME");
    s * 1000 + us / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_explicit_absolute_fixture_root() {
        assert!(registered_temp_root(None).is_err());
        assert!(registered_temp_root(Some("relative/fixture".into())).is_err());
    }
}
