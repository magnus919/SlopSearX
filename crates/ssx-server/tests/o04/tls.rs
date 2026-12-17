use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

pub(super) fn generate_fixture_certificates(directory: &Path, dns_names: &[&str]) {
    let names = dns_names
        .iter()
        .map(|name| format!("DNS:{name}"))
        .collect::<Vec<_>>()
        .join(",");
    let subject = format!("/CN={}", dns_names[0]);
    fs::write(
        directory.join("tls-extensions"),
        format!("subjectAltName={names}\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n"),
    )
    .unwrap();
    openssl(
        directory,
        &[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=O04 loopback fixture CA",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
        ],
    );
    openssl(
        directory,
        &[
            "req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", &subject, "-keyout",
            "leaf.key", "-out", "leaf.req",
        ],
    );
    openssl(
        directory,
        &[
            "x509",
            "-req",
            "-in",
            "leaf.req",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-set_serial",
            "1",
            "-days",
            "1",
            "-extfile",
            "tls-extensions",
            "-out",
            "leaf.pem",
        ],
    );
}

fn openssl(directory: &Path, args: &[&str]) {
    let output = super::bounded_output(
        Command::new("openssl")
            .env_clear()
            .args(args)
            .current_dir(directory)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    );
    assert!(
        output.status.success(),
        "OpenSSL fixture command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
