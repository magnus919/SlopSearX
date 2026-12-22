//! Real installed O04 HTTP adapter requests and credential isolation.
use super::{
    IO_TIMEOUT, PROCESS_TIMEOUT, Scratch, bounded_output, http_get, private_valkey,
    start_fixture_process, stop_server,
};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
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
        engine: "brave",
        title: "Private Brave fixture",
        replies: &[(
            "/res/v1/web/search?q=aspirin&count=1&safesearch=off",
            r#"{"web":{"results":[{"title":"Private Brave fixture","url":"https://example.invalid/brave"}]}}"#,
        )],
    },
    Case {
        engine: "reddit",
        title: "Private Reddit fixture",
        replies: &[(
            "/reddit/search?q=aspirin&limit=1&",
            r#"{"data":{"children":[{"data":{"title":"Private Reddit fixture","url":"https://example.invalid/reddit","permalink":"/r/fixture/1"}}]}}"#,
        )],
    },
    Case {
        engine: "stackexchange",
        title: "Private Stack Exchange fixture",
        replies: &[(
            "/stackexchange/search?order=desc&sort=relevance&intitle=aspirin&site=stackoverflow&pagesize=1",
            r#"{"items":[{"title":"Private Stack Exchange fixture","link":"https://example.invalid/stackexchange","score":5}]}"#,
        )],
    },
    Case {
        engine: "hackernews",
        title: "Private Hacker News fixture",
        replies: &[(
            "/hackernews?query=aspirin&hitsPerPage=1&tags=story",
            r#"{"hits":[{"objectID":"1","title":"Private Hacker News fixture","url":"https://example.invalid/hackernews"}]}"#,
        )],
    },
    Case {
        engine: "huggingface",
        title: "fixture/private-model",
        replies: &[(
            "/huggingface/models?search=aspirin&limit=1",
            r#"[{"modelId":"fixture/private-model","description":"Private model fixture"}]"#,
        )],
    },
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
const BRAVE_KEY: &str = "o04-private-brave";
const REDDIT_KEY: &str = "o04-private-reddit";
const ROTATED_REDDIT_KEY: &str = "o04-rotated-reddit";
const GITHUB_KEY: &str = "o04-private-github";
const ROTATED_GITHUB_KEY: &str = "o04-rotated-github";
const STACKEXCHANGE_KEY: &str = "o04-private-stackexchange";
const HF_KEY: &str = "o04-private-huggingface";
const SEMANTIC_KEY: &str = "o04-private-semantic";
const ROTATED_SEMANTIC_KEY: &str = "o04-rotated-semantic";

pub(super) fn read_request(listener: &TcpListener) -> (String, String, TcpStream) {
    let end = Instant::now() + PROCESS_TIMEOUT;
    let stream = loop {
        assert!(Instant::now() < end, "missing private provider request");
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
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line);
    }
    if let Some(length) = header(&headers, "content-length") {
        let length: usize = length.parse().expect("fixture request content length");
        assert!(length <= 4096, "fixture request body is too large");
        reader.read_exact(&mut vec![0; length]).unwrap();
    }
    (request, headers, stream)
}

pub(super) fn header<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().find_map(|line| {
        let (actual, value) = line.split_once(':')?;
        actual.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn reply(mut stream: TcpStream, status: &str, body: &str) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn answer(listener: TcpListener) {
    for case in CASES {
        for &(target, body) in case.replies {
            let (request, headers, stream) = read_request(&listener);
            assert!(
                request.starts_with(&format!("GET {target}")),
                "unexpected private fixture request for {}",
                case.engine,
            );
            let credential = match case.engine {
                "brave" => Some(("x-subscription-token", BRAVE_KEY.to_owned())),
                "reddit" => Some(("authorization", format!("Bearer {REDDIT_KEY}"))),
                "stackexchange" => Some(("x-api-key", STACKEXCHANGE_KEY.to_owned())),
                "huggingface" => Some(("authorization", format!("Bearer {HF_KEY}"))),
                "tmdb" => Some(("authorization", format!("Bearer {TMDB_KEY}"))),
                _ => None,
            };
            if let Some((name, value)) = credential {
                assert!(header(&headers, name) == Some(value.as_str()));
                assert!(!request.contains(value.rsplit(' ').next().unwrap()));
            }
            if case.engine == "fred" {
                assert!(request.contains(&format!("api_key={FRED_KEY}")));
            }
            if case.engine == "hackernews" {
                assert!(header(&headers, "authorization").is_none());
            }
            reply(stream, "200 OK", body);
        }
    }
    for path in ["/res/v1/news/search?", "/res/v1/web/search?"] {
        let (request, headers, stream) = read_request(&listener);
        assert!(request.starts_with(&format!("GET {path}")), "{request}");
        assert_eq!(header(&headers, "x-subscription-token"), Some(BRAVE_KEY));
        let body = if path.contains("/news/") {
            r#"{"results":[{"title":"Private news fixture","url":"https://example.invalid/news"}]}"#
        } else {
            CASES[0].replies[0].1
        };
        reply(stream, "200 OK", body);
    }
    assert!(matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));
}

fn assert_no_keys(body: &str) {
    assert!(
        [
            FRED_KEY,
            TMDB_KEY,
            BRAVE_KEY,
            REDDIT_KEY,
            ROTATED_REDDIT_KEY,
            GITHUB_KEY,
            ROTATED_GITHUB_KEY,
            STACKEXCHANGE_KEY,
            HF_KEY,
            SEMANTIC_KEY,
            ROTATED_SEMANTIC_KEY,
        ]
        .into_iter()
        .all(|key| !body.contains(key)),
        "response exposed a synthetic provider key"
    );
}

pub(super) fn command(
    executable: &Path,
    config: &Path,
    socket: &Path,
    fixture: SocketAddr,
) -> Command {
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
    assert_no_keys(&body);
    assert_eq!(status, expected_status, "{engine}: {body}");
    serde_json::from_str(&body).unwrap()
}

fn brave_news(address: SocketAddr) -> Value {
    let (status, body) = http_get(
        address,
        "/search?q=aspirin&engines=brave&categories=news&format=json",
    );
    assert_no_keys(&body);
    assert_eq!(status, 200, "{body}");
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
        serde_json::to_vec(&serde_json::json!({"engines": engines, "enable_suggestions": false}))
            .unwrap(),
    )
    .unwrap();

    assert!(
        super::packaged_loopback::verify_bindings(
            &serde_json::json!({"enable_suggestions": true}),
            &[],
        )
        .is_err()
    );

    for engine in ["europepmc", "internetarchive", "hackernews"] {
        let mut refused = command(executable, &config, &socket, fixture);
        refused
            .args(["--engine", engine])
            .env("ENGINE_HACKERNEWS_ENABLED", "false")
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
    no_keys.args(["--engine", "fred", "--engine", "tmdb", "--engine", "brave"]);
    super::packaged_loopback::verify_config(&endpoints, &no_keys).unwrap();
    let (mut server, address) = start_fixture_process(no_keys, "address");
    for engine in ["fred", "tmdb", "brave"] {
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
        .env("ENGINE_TMDB_API_KEY", TMDB_KEY)
        .env("ENGINE_BRAVE_API_KEY", BRAVE_KEY)
        .env("ENGINE_REDDIT_API_KEY", REDDIT_KEY)
        .env("ENGINE_STACKEXCHANGE_API_KEY", STACKEXCHANGE_KEY)
        .env("HF_TOKEN", HF_KEY);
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
    let response = brave_news(address);
    assert_eq!(response["results"][0]["title"], "Private news fixture");
    assert_eq!(response["results"][0]["category"], "news");
    let (status, page) = http_get(address, "/search?q=aspirin&engines=openlibrary");
    assert_eq!(status, 200);
    assert!(page.contains("O04 Fixture Book"), "{page}");
    assert_no_keys(&page);
    let (status, page) = http_get(address, "/search?q=aspirin&engines=hackernews");
    assert_eq!(status, 200);
    assert!(page.contains("Private Hacker News fixture"), "{page}");
    assert_no_keys(&page);
    let (status, discovery) = http_get(address, "/config");
    assert_eq!(status, 200);
    assert_no_keys(&discovery);
    let discovery: Value = serde_json::from_str(&discovery).unwrap();
    let active: std::collections::BTreeSet<_> = discovery["engines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        active,
        CASES
            .iter()
            .map(|case| case.engine)
            .collect::<std::collections::BTreeSet<_>>(),
    );
    stop_server(&mut server, address);
    let mut opt_out = command(executable, &config, &socket, fixture);
    opt_out
        .args(["--engine", "brave"])
        .env("ENGINE_BRAVE_API_KEY", BRAVE_KEY)
        .env("FEATURE_BRAVE_CATEGORY_ROUTING", "0");
    super::packaged_loopback::verify_config(&endpoints, &opt_out).unwrap();
    let (mut server, address) = start_fixture_process(opt_out, "address");
    let response = brave_news(address);
    assert_eq!(response["results"][0]["title"], "Private Brave fixture");
    assert_eq!(response["results"][0]["category"], "general");
    stop_server(&mut server, address);
    worker.join().unwrap();
    for (engine, subdir) in [("reddit", "r"), ("github", "g")] {
        let dir = scratch.0.join(subdir);
        fs::create_dir(&dir).unwrap();
        qualify_credential_rotation(&dir, executable, engine);
    }
}

pub(super) fn qualify_credential_rotation(dir: &Path, executable: &Path, engine: &'static str) {
    // Keep each provider's cache and per-client quota separate from the other scenarios.
    let (_store, socket) = private_valkey(dir);
    let (key_var, first_key, rotated_key, anonymous_path, authenticated_path) = match engine {
        "reddit" => (
            "ENGINE_REDDIT_API_KEY",
            REDDIT_KEY,
            ROTATED_REDDIT_KEY,
            "/reddit/search.json",
            "/reddit/search",
        ),
        "github" => (
            "ENGINE_GITHUB_API_KEY",
            GITHUB_KEY,
            ROTATED_GITHUB_KEY,
            "/github/search/repositories",
            "/github/search/repositories",
        ),
        "semanticscholar" => (
            "ENGINE_SEMANTICSCHOLAR_API_KEY",
            SEMANTIC_KEY,
            ROTATED_SEMANTIC_KEY,
            "/semanticscholar",
            "/semanticscholar",
        ),
        _ => panic!("no credential rotation fixture for {engine}"),
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let provider = listener.local_addr().unwrap();
    let config = dir.join(format!("{engine}-rotation.yml"));
    let base_path = format!("/{engine}");
    fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({
            "engines": {(engine): {"base_url": format!("http://{provider}{base_path}")}},
            "enable_suggestions": false
        }))
        .unwrap(),
    )
    .unwrap();
    let variants = [
        (None, Some("public/fixture")),
        (Some(first_key), Some("private/first-fixture")),
        (Some(rotated_key), Some("private/rotated-fixture")),
        (Some(rotated_key), None),
    ];
    let upstream = thread::spawn(move || {
        for (key, title) in variants {
            let (request, headers, stream) = read_request(&listener);
            let path = if key.is_some() {
                authenticated_path
            } else {
                anonymous_path
            };
            let (query_parameter, auth_name) = if engine == "semanticscholar" {
                ("query", "x-api-key")
            } else {
                ("q", "authorization")
            };
            assert!(
                request.starts_with(&format!("GET {path}?{query_parameter}=permission-audit&"))
            );
            let expected_header = key.map(|key| {
                if engine == "semanticscholar" {
                    key.to_owned()
                } else {
                    format!("Bearer {key}")
                }
            });
            assert!(header(&headers, auth_name) == expected_header.as_deref());
            assert_no_keys(&request);
            if let Some(title) = title {
                let body = if engine == "github" {
                    serde_json::json!({"items": [{
                        "full_name": title, "html_url": "https://example.invalid/github-rotation",
                    }]})
                } else if engine == "semanticscholar" {
                    serde_json::json!({"data": [{
                        "paperId": "rotation-paper", "title": title,
                        "url": "https://example.invalid/semantic-rotation",
                        "abstract": "Private fixture", "authors": []
                    }]})
                } else {
                    serde_json::json!({"data": {"children": [{"data": {
                        "title": title, "url": "https://example.invalid/reddit-rotation",
                        "permalink": "/r/fixture/2"
                    }}]}})
                };
                reply(stream, "200 OK", &body.to_string());
            } else {
                reply(stream, "401 Unauthorized", "{}");
            }
        }
        // Keep the fixture bound during the final anonymous cache read.
        listener
    });
    let run = |key: Option<&str>, expected: Option<&str>, cached: bool| {
        let mut process = command(executable, &config, &socket, provider);
        process.args(["--engine", engine]);
        if let Some(key) = key {
            process.env(key_var, key);
        }
        super::packaged_loopback::verify_config(&[(engine, provider, &base_path)], &process)
            .unwrap();
        let (mut server, address) = start_fixture_process(process, "address");
        let (status, body) = http_get(
            address,
            &format!("/search?q=permission-audit&engines={engine}&format=json"),
        );
        assert_no_keys(&body);
        let expected_status = if expected.is_some() { 200 } else { 503 };
        assert_eq!(
            status, expected_status,
            "{engine} rotation response: {body}"
        );
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["meta"]["cached"], cached);
        if let Some(title) = expected {
            assert_eq!(value["results"][0]["title"], title);
        } else {
            assert_eq!(value["results"], serde_json::json!([]));
            let classified = if engine == "semanticscholar" {
                "error"
            } else {
                "unavailable"
            };
            assert_eq!(value["meta"]["engine_status"][engine]["status"], classified);
        }
        stop_server(&mut server, address);
    };
    for (key, expected) in variants {
        run(key, expected, false);
    }
    let listener = upstream.join().unwrap();
    run(None, Some("public/fixture"), true);
    assert!(matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));
}
