//! Installed HTTP checks for company-scoped jobs and scholarly parsing.
use super::public_adapters::{command, header, qualify_credential_rotation, read_request};
use super::{
    SERVER, Scratch, bounded_output, http_get, private_valkey, start_fixture_process, stop_server,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{ErrorKind, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Stdio,
    thread,
};

const JOB_QUERY: &str = "Engineer+at+Acme";
struct Case {
    engine: &'static str,
    query: &'static str,
    request_line: &'static str,
    title: &'static str,
    body: &'static str,
}

const CASES: &[Case] = &[
    Case {
        engine: "ashby",
        query: JOB_QUERY,
        request_line: "POST /ashby/acme/api/non-user-graphql HTTP/1.1",
        title: "Packaged Ashby Engineer",
        body: r#"{"data":{"jobBoard":{"jobPostings":[{"id":"job-ashby","title":"Packaged Ashby Engineer","locationName":"Remote"}]}}}"#,
    },
    Case {
        engine: "greenhouse",
        query: JOB_QUERY,
        request_line: "GET /greenhouse/acme/jobs?content=true HTTP/1.1",
        title: "Packaged Greenhouse Engineer",
        body: r#"{"jobs":[{"id":123,"title":"Packaged Greenhouse Engineer","absolute_url":"https://example.invalid/greenhouse","offices":[{"name":"Remote"}]}]}"#,
    },
    Case {
        engine: "lever",
        query: JOB_QUERY,
        request_line: "GET /lever/acme?mode=json HTTP/1.1",
        title: "Packaged Lever Engineer",
        body: r#"[{"id":"lever-1","text":"Packaged Lever Engineer","categories":{"location":"Remote"},"hostedUrl":"https://example.invalid/lever"}]"#,
    },
    Case {
        engine: "arxiv",
        query: "fixture",
        request_line: "GET /arxiv?search_query=all%3Afixture&",
        title: "Packaged Atom paper",
        body: r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><id>https://arxiv.org/abs/2301.00001</id><updated>2025-01-01T00:00:00Z</updated><published>2025-01-01T00:00:00Z</published><title>Packaged Atom paper</title><summary>Private fixture abstract</summary><author><name>Fixture Author</name></author></entry></feed>"#,
    },
];

pub(super) fn qualify(scratch: &Scratch, executable: &Path) {
    let dir = scratch.0.join("j");
    fs::create_dir(&dir).unwrap();
    let (_store, socket) = private_valkey(&dir);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let provider = listener.local_addr().unwrap();
    let config = dir.join("config.yml");
    let paths: Vec<_> = CASES
        .iter()
        .map(|case| format!("/{}", case.engine))
        .collect();
    let endpoints: Vec<_> = CASES
        .iter()
        .zip(&paths)
        .map(|(case, path)| (case.engine, provider, path.as_str()))
        .collect();
    let engines: serde_json::Map<_, _> = endpoints
        .iter()
        .map(|&(engine, address, path)| {
            (
                engine.to_owned(),
                json!({"base_url":format!("http://{address}{path}"),"max_results":1}),
            )
        })
        .collect();
    fs::write(
        &config,
        serde_json::to_vec(&json!({"engines": engines})).unwrap(),
    )
    .unwrap();

    let check_refusal = |engine, error: &str, disabled| {
        let mut child = command(executable, &config, &socket, provider);
        child
            .args(["--engine", engine])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if disabled {
            child.env("ENGINE_ASHBY_ENABLED", "false");
        }
        super::packaged_loopback::verify_config(&endpoints, &child).unwrap();
        let rejected = bounded_output(&mut child);
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains(error));
    };
    check_refusal(
        "ashby",
        "native search cannot select an adapter disabled by configuration",
        true,
    );
    let helper_name = format!("ssx-atom-parser{}", std::env::consts::EXE_SUFFIX);
    let helper = executable.with_file_name(&helper_name);
    assert!(!helper.exists());
    check_refusal("arxiv", "requires the packaged Atom parser helper", false);
    let packaged_helper = Path::new(SERVER).with_file_name(helper_name);
    fs::copy(&packaged_helper, &helper).expect("copy real packaged Atom helper");
    let original_permissions = fs::metadata(&helper).unwrap().permissions();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o600)).unwrap();
    check_refusal("arxiv", "Atom parser helper is not executable", false);
    fs::set_permissions(&helper, original_permissions).unwrap();

    let upstream = thread::spawn(move || {
        for case in CASES {
            let (request, headers, mut stream) = read_request(&listener);
            let Case {
                engine,
                request_line,
                body,
                ..
            } = *case;
            assert!(request.starts_with(request_line), "{engine}: {request}");
            assert!(header(&headers, "authorization").is_none(), "{engine}");
            let content_type = if engine == "arxiv" {
                "application/atom+xml"
            } else {
                "application/json"
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        assert!(matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));
    });
    let mut process = command(executable, &config, &socket, provider);
    for case in CASES {
        process.args(["--engine", case.engine]);
    }
    super::packaged_loopback::verify_config(&endpoints, &process).unwrap();
    let (mut server, address) = start_fixture_process(process, "address");
    let (status, body) = http_get(address, "/search?q=Engineer&engines=ashby&format=json");
    assert_eq!(status, 503, "{body}");
    let denied: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(denied["results"], json!([]));

    for &Case {
        engine,
        query,
        title,
        ..
    } in CASES
    {
        let (status, body) = http_get(
            address,
            &format!("/search?q={query}&engines={engine}&format=json"),
        );
        assert_eq!(status, 200, "{engine}: {body}");
        let response: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(response["number_of_results"], 1, "{response}");
        assert_eq!(response["results"][0]["title"], title, "{response}");
        assert_eq!(response["results"][0]["engine"], engine, "{response}");
    }
    let (status, page) = http_get(address, "/search?q=fixture&engines=arxiv");
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("Packaged Atom paper"), "{page}");
    stop_server(&mut server, address);
    upstream.join().unwrap();

    let semantic = scratch.0.join("s");
    fs::create_dir(&semantic).unwrap();
    qualify_credential_rotation(&semantic, executable, "semanticscholar");
}
