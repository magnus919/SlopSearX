//! Real A07–A09 requests through the installed O04 HTTP process.
use super::{
    IO_TIMEOUT, PROCESS_TIMEOUT, Scratch, bounded_output, http_get, private_valkey,
    start_fixture_process, stop_server,
};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Write},
    net::{SocketAddr, TcpListener},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Case {
    engine: &'static str,
    title: &'static str,
    replies: &'static [(&'static str, &'static str)],
}

const CASES: &[Case] = &[
    Case {
        engine: "clinicaltrials",
        title: "Study of heart disease prevention",
        replies: &[(
            "/clinicaltrials?",
            include_str!("../../../../docs/rust-rewrite/a07/fixtures/clinicaltrials-success.json"),
        )],
    },
    Case {
        engine: "europepmc",
        title: "Shared Clinical and Immunological Features",
        replies: &[(
            "/europepmc/search?",
            include_str!("../../../../docs/rust-rewrite/a07/fixtures/europepmc-preprints.json"),
        )],
    },
    Case {
        engine: "pubmed",
        title: "COVID-19 vaccine efficacy",
        replies: &[
            (
                "/pubmed/esearch.fcgi?db=pubmed&term=aspirin&retmax=1&",
                r#"{"esearchresult":{"idlist":["12345"],"count":"2"}}"#,
            ),
            (
                "/pubmed/esummary.fcgi?db=pubmed&id=12345&",
                include_str!("../../../../docs/rust-rewrite/a07/fixtures/pubmed-summary.json"),
            ),
        ],
    },
    Case {
        engine: "pubchem",
        title: "aspirin",
        replies: &[
            (
                "/pubchem/compound/name/aspirin/cids/JSON",
                include_str!("../../../../docs/rust-rewrite/a07/fixtures/pubchem-search.json"),
            ),
            (
                "/pubchem/compound/cid/",
                include_str!("../../../../docs/rust-rewrite/a07/fixtures/pubchem-detail.json"),
            ),
        ],
    },
    Case {
        engine: "uniprot",
        title: "Cellular tumor antigen p53",
        replies: &[(
            "/uniprot?",
            include_str!("../../../../docs/rust-rewrite/a07/fixtures/uniprot-success.json"),
        )],
    },
    Case {
        engine: "edgar",
        title: "Fixture Company",
        replies: &[(
            "/edgar?",
            r#"{"hits":{"hits":[{"_source":{"cik":"8","adsh":"0000000008-24-000001","display_names":["Fixture Company"],"form_type":"10-K","filed_at":"2024-01-01"},"_score":2}]}}"#,
        )],
    },
    Case {
        engine: "fred",
        title: "Fixture Series",
        replies: &[(
            "/fred?",
            r#"{"seriess":[{"id":"O04SERIES","title":"Fixture Series","units":"Units"}]}"#,
        )],
    },
    Case {
        engine: "openfda",
        title: "Fixture Label",
        replies: &[(
            "/openfda?",
            r#"{"results":[{"set_id":"fixture-label","openfda":{"brand_name":["Fixture Label"]}}]}"#,
        )],
    },
    Case {
        engine: "oyez",
        title: "Fixture Case",
        replies: &[(
            "/oyez/cases?",
            r#"[{"name":"Fixture Case","href":"https://api.oyez.org/cases/2024/23-101"}]"#,
        )],
    },
    Case {
        engine: "openlibrary",
        title: "O04 Fixture Book",
        replies: &[(
            "/openlibrary?",
            r#"{"docs":[{"key":"/works/OL1W","title":"O04 Fixture Book","cover_i":7}]}"#,
        )],
    },
    Case {
        engine: "musicbrainz",
        title: "O04 Fixture Artist",
        replies: &[(
            "/musicbrainz/artist/?",
            r#"{"artists":[{"id":"artist-1","name":"O04 Fixture Artist"}]}"#,
        )],
    },
    Case {
        engine: "tmdb",
        title: "O04 Fixture Movie",
        replies: &[(
            "/tmdb?",
            r#"{"results":[{"media_type":"movie","id":42,"title":"O04 Fixture Movie","vote_average":7.5}]}"#,
        )],
    },
    Case {
        engine: "nominatim",
        title: "O04 Fixture Place",
        replies: &[(
            "/nominatim?",
            r#"[{"display_name":"O04 Fixture Place","osm_type":"node","osm_id":2}]"#,
        )],
    },
    Case {
        engine: "internetarchive",
        title: "O04 Fixture Archive",
        replies: &[(
            "/internetarchive/advancedsearch.php?",
            r#"{"response":{"docs":[{"identifier":"fixture-archive","title":"O04 Fixture Archive"}]}}"#,
        )],
    },
];

const FRED_KEY: &str = "o04-private-fred";
const TMDB_KEY: &str = "o04-private-tmdb";

fn answer(listener: TcpListener) {
    for case in CASES {
        for &(target, body) in case.replies {
            let end = Instant::now() + PROCESS_TIMEOUT;
            let mut stream = loop {
                assert!(Instant::now() < end, "missing request for {target}");
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("loopback fixture accept failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
            stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
            let mut reader = BufReader::new(&stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert!(
                request.starts_with(&format!("GET {target}")),
                "expected private fixture target {target}, received {request:?}"
            );
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                headers.push_str(&line);
            }
            if case.engine == "fred" {
                assert!(request.contains(&format!("api_key={FRED_KEY}")));
            }
            if case.engine == "tmdb" {
                assert!(headers.lines().any(|line| {
                    line.split_once(':').is_some_and(|(name, value)| {
                        name.eq_ignore_ascii_case("authorization")
                            && value.trim() == format!("Bearer {TMDB_KEY}")
                    })
                }));
                assert!(!request.contains(TMDB_KEY));
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    }
    assert!(matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));
}

fn command(executable: &Path, config: &Path, socket: &Path, fixture: SocketAddr) -> Command {
    let mut process = Command::new(executable);
    process
        .args(["--listen", "127.0.0.1:0"])
        .env_clear()
        .env("SLOPSEARX_CONFIG", config)
        .env("VALKEY_URL", format!("unix://{}", socket.display()))
        // Any misdirected outbound request reaches this private socket, which
        // accepts exact fixture requests and implements no forwarding.
        .env("HTTP_PROXY", format!("http://{fixture}"))
        .env("HTTPS_PROXY", format!("http://{fixture}"))
        .env("NO_PROXY", "127.0.0.1");
    process
}

fn search(address: SocketAddr, engine: &str, expected_status: u16) -> Value {
    let (status, body) = http_get(
        address,
        &format!("/search?q=aspirin&engines={engine}&format=json"),
    );
    assert_eq!(status, expected_status, "{engine}: {body}");
    assert!(!body.contains(FRED_KEY) && !body.contains(TMDB_KEY));
    serde_json::from_str(&body).unwrap()
}

pub(super) fn qualify(scratch: &Scratch, executable: &Path) {
    let fixture_dir = scratch.0.join("adapters");
    fs::create_dir(&fixture_dir).unwrap();
    let (_store, socket) = private_valkey(&fixture_dir);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let fixture = listener.local_addr().unwrap();
    let config = fixture_dir.join("config.yml");
    let paths: Vec<_> = CASES
        .iter()
        .map(|case| format!("/{}", case.engine))
        .collect();
    let endpoints: Vec<_> = CASES
        .iter()
        .zip(&paths)
        .map(|(case, path)| (case.engine, fixture, path.as_str()))
        .collect();
    let mut engines = serde_json::Map::new();
    for &(engine, endpoint, path) in &endpoints {
        engines.insert(
            engine.to_owned(),
            serde_json::json!({
                "base_url": format!("http://{endpoint}{path}"),
                "timeout_ms": 4000,
                "max_results": 1,
            }),
        );
    }
    fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({"engines": engines})).unwrap(),
    )
    .unwrap();

    for engine in ["europepmc", "internetarchive"] {
        let mut refused = command(executable, &config, &socket, fixture);
        refused
            .args(["--engine", engine])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        super::packaged_loopback::verify_config(&endpoints, &refused).unwrap();
        let refused = bounded_output(&mut refused);
        assert!(!refused.status.success(), "{engine} must remain disabled");
        assert!(
            String::from_utf8_lossy(&refused.stderr)
                .contains("native search cannot select an adapter disabled by configuration")
        );
    }
    let mut no_keys = command(executable, &config, &socket, fixture);
    no_keys.args(["--engine", "fred", "--engine", "tmdb"]);
    super::packaged_loopback::verify_config(&endpoints, &no_keys).unwrap();
    let (mut server, address) = start_fixture_process(no_keys, "address");
    for engine in ["fred", "tmdb"] {
        let output = search(address, engine, 503);
        assert_eq!(output["results"], serde_json::json!([]));
        assert_eq!(output["meta"]["engine_status"][engine]["status"], "error");
    }
    let (status, body) = http_get(address, "/search?q=aspirin&format=json");
    assert_eq!(status, 503, "{body}");
    let unscoped: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        unscoped["unresponsive_engines"],
        serde_json::json!([["all", "no engines available"]])
    );
    stop_server(&mut server, address);
    assert!(matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));

    let worker = thread::spawn(move || answer(listener));
    let mut authorized = command(executable, &config, &socket, fixture);
    for case in CASES {
        authorized.args(["--engine", case.engine]);
    }
    authorized
        .env("ENGINE_EUROPEPMC_ENABLED", "true")
        .env("ENGINE_INTERNETARCHIVE_ENABLED", "true")
        .env("ENGINE_FRED_API_KEY", FRED_KEY)
        .env("ENGINE_TMDB_API_KEY", TMDB_KEY);
    super::packaged_loopback::verify_config(&endpoints, &authorized).unwrap();
    let (mut server, address) = start_fixture_process(authorized, "address");
    for case in CASES {
        let output = search(address, case.engine, 200);
        assert_eq!(output["number_of_results"], 1, "{output}");
        assert_eq!(output["results"][0]["engine"], case.engine, "{output}");
        assert_eq!(output["meta"]["engine_status"][case.engine]["status"], "ok");
        let first = output["results"][0]["title"].as_str().unwrap_or_default();
        assert!(
            first.contains(case.title),
            "{} returned {output}",
            case.engine
        );
    }
    let (status, page) = http_get(address, "/search?q=aspirin&engines=openlibrary");
    assert_eq!(status, 200);
    assert!(page.contains("O04 Fixture Book"), "{page}");
    stop_server(&mut server, address);
    worker.join().unwrap();
}
