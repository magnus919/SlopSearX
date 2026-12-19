//! Preflight for packaged search fixtures that use real adapter transports.
use std::{
    fs,
    io::ErrorKind,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    path::Path,
    time::Duration,
};

/// Fixture files use the JSON subset of YAML. The expected targets come from
/// sockets that the harness owns, and the explicit child environment must
/// keep the YAML targets authoritative.
pub fn verify_config(
    expected: &[(&str, SocketAddr, &str)],
    command: &std::process::Command,
) -> Result<(), String> {
    let mut config = None;
    let verify_engine = |engine: &str| {
        if expected.iter().any(|(name, _, _)| *name == engine) {
            Ok(())
        } else {
            Err(format!(
                "packaged fixture has no owned endpoint for selected engine {engine}"
            ))
        }
    };
    for (key, value) in command.get_envs() {
        if key == "MCP_NATIVE_ENGINES"
            && let Some(value) = value
        {
            for engine in value
                .to_str()
                .ok_or("invalid packaged fixture engine selection")?
                .split(',')
            {
                verify_engine(engine.trim())?;
            }
        }
        if key == "SLOPSEARX_CONFIG" {
            config = value.map(Path::new);
        }
        let key = key.to_string_lossy().to_ascii_uppercase();
        if value.is_some() && key.starts_with("ENGINE_") && key.ends_with("_BASE_URL") {
            return Err("packaged fixture refuses provider base URL overrides".into());
        }
    }
    let mut args = command.get_args();
    while let Some(arg) = args.next() {
        let argument = arg.to_string_lossy();
        if argument == "--engine" {
            let engine = args
                .next()
                .and_then(std::ffi::OsStr::to_str)
                .ok_or("missing packaged fixture engine argument")?;
            verify_engine(engine)?;
        } else if let Some(engine) = argument.strip_prefix("--engine=") {
            verify_engine(engine)?;
        }
    }
    let config = config
        .filter(|path| path.is_absolute())
        .ok_or("packaged fixture requires its explicit YAML config path")?;
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(config).map_err(|error| error.to_string())?)
            .map_err(|error| format!("invalid packaged fixture YAML: {error}"))?;
    verify_bindings(&value, expected)
}

pub fn verify_bindings(
    value: &serde_json::Value,
    expected: &[(&str, SocketAddr, &str)],
) -> Result<(), String> {
    if value
        .get("enable_suggestions")
        .is_some_and(|enabled| enabled.as_bool() != Some(false))
    {
        return Err("packaged adapter fixture requires suggestions to stay off".into());
    }
    for &(engine, endpoint, path) in expected {
        if !endpoint.ip().is_loopback() || endpoint.port() == 0 {
            return Err(format!(
                "packaged fixture has no owned loopback endpoint for {engine}"
            ));
        }
        let expected_url = format!("http://{endpoint}{path}");
        if value["engines"][engine]["base_url"].as_str() != Some(expected_url.as_str()) {
            return Err(format!(
                "packaged fixture YAML has no matching loopback URL for {engine}"
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn loopback_namespace() -> bool {
    let Ok(devices) = fs::read_to_string("/proc/net/dev") else {
        return false;
    };
    let interfaces = devices
        .lines()
        .skip(2)
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim()));
    let Ok(routes) = fs::read_to_string("/proc/net/route") else {
        return false;
    };
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return false;
    };
    interfaces.eq(["lo"])
        && routes
            .lines()
            .skip(1)
            .all(|line| line.split_whitespace().next() == Some("lo"))
        && ["CapEff:", "CapPrm:", "CapAmb:"].iter().all(|field| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(*field))
                .is_some_and(|value| value.trim() == "0000000000000000")
        })
}

fn require_egress_denial() -> Result<(), String> {
    // Reserved documentation addresses, including the IPv4 address used by
    // F04. A refused connection or timeout cannot prove network isolation.
    let probes = [
        SocketAddr::from((Ipv4Addr::new(203, 0, 113, 1), 9)),
        SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9)),
    ];
    for probe in probes {
        let denied = TcpStream::connect_timeout(&probe, Duration::from_millis(250))
            .err()
            .is_some_and(|error| {
                error.kind() == ErrorKind::PermissionDenied
                    || cfg!(target_os = "linux") && error.kind() == ErrorKind::NetworkUnreachable
            });
        if !denied {
            return Err(
                "packaged provider fixture requires verified loopback-only networking".into(),
            );
        }
    }
    Ok(())
}

/// Audit an already sandboxed process before it or its children can use transport.
pub fn verify_current_isolation() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if !loopback_namespace() {
        return Err("packaged fixture requires a private loopback network namespace".into());
    }
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|error| format!("packaged fixture could not bind private loopback: {error}"))?;
    let local = listener.local_addr().map_err(|error| error.to_string())?;
    TcpStream::connect_timeout(&local, Duration::from_millis(250))
        .map_err(|error| format!("packaged fixture requires active private loopback: {error}"))?;
    require_egress_denial()
}

/// Return true in the outer Linux harness after the exact case has passed in
/// a private namespace. An environment marker can only prevent recursion.
pub fn run_isolated(case: &str) -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    if !loopback_namespace() {
        if std::env::var_os("SLOPSEARX_PACKAGED_LOOPBACK_CHILD").is_some() {
            return Err("packaged fixture child did not enter its loopback namespace".into());
        }
        return run_linux_isolated(case).map(|()| true);
    }
    let _ = case;
    verify_current_isolation()?;
    Ok(false)
}

#[cfg(target_os = "linux")]
fn run_linux_isolated(case: &str) -> Result<(), String> {
    let parent = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
        .or_else(|| std::env::var_os("RUNNER_TEMP"))
        .ok_or("packaged fixture requires an explicit private scratch root")?;
    let parent = Path::new(&parent);
    if !parent.is_absolute() || parent.canonicalize().ok().as_deref() != Some(parent) {
        return Err("packaged fixture requires a canonical absolute scratch root".into());
    }
    // Only the child's mount namespace sees this short path. Files remain
    // in the owned host scratch, even when its runner path is deeply nested.
    let mount = Path::new("/tmp");
    let valkey_socket = mount.join("ssx-t06-00000000000000000000000000000000/s.sock");
    if valkey_socket.as_os_str().as_encoded_bytes().len() >= 104 {
        return Err("packaged fixture mount exceeds the private Valkey socket path bound".into());
    }
    let scratch = parent.join(format!("ssx-adapter-{}", std::process::id()));
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&scratch)
        .map_err(|error| error.to_string())?;
    let result = (|| {
        let binary = std::env::current_exe().map_err(|error| error.to_string())?;
        let output = std::process::Command::new("/usr/bin/timeout")
            .args([
                "--kill-after=2s",
                "120s",
                "/usr/bin/bwrap",
                "--unshare-user",
                "--unshare-net",
                "--unshare-pid",
                "--disable-userns",
                "--cap-drop",
                "ALL",
                "--new-session",
                "--die-with-parent",
                "--ro-bind",
                "/",
                "/",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--bind",
            ])
            .arg(&scratch)
            .arg(mount)
            .arg("--")
            .arg(binary)
            .args(["--exact", case, "--show-output", "--test-threads=1"])
            .env("SLOPSEARX_PACKAGED_LOOPBACK_CHILD", "1")
            .env("SLOPSEARX_TEST_TEMP_ROOT", mount)
            .env("TMPDIR", mount)
            .env("TMP", mount)
            .env("TEMP", mount)
            .output()
            .map_err(|error| error.to_string())?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success()
            || !stdout
                .lines()
                .any(|line| line == format!("test {case} ... ok"))
        {
            return Err(format!(
                "isolated packaged fixture {case} failed: {}\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr),
            ));
        }
        for line in stdout
            .lines()
            .filter(|line| line.starts_with("W03_") || line.starts_with("W09_"))
        {
            println!("{line}");
        }
        Ok(())
    })();
    let cleanup = fs::remove_dir_all(&scratch).map_err(|error| error.to_string());
    result.and(cleanup)
}
