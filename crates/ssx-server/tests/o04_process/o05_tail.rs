//! Packaged search through private Brave and OpenAlex peers with startup routing.
use super::*;
use serde_json::json;
use ssx_application::policy::{ScopeProposal, SearchSurface};
use ssx_domain::SearchRequest;
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{sync::oneshot, task::JoinHandle};

#[path = "../../src/native_search.rs"]
#[allow(dead_code)]
mod native_search;

const KEY: &str = "o05-synthetic-brave-startup";
const BRAVE_PATH: &str = "/res/v1/web/search";
const OPENALEX_PATH: &str = "/scholarly";
const STARTUP: [(&str, &str); 3] = [
    ("ROUTING_MAX_ENGINES_PER_INTENT", "5"),
    ("ROUTING_MAX_COST_CLASS", "free"),
    ("ROUTING_COVERAGE_TARGET", "2"),
];
const CHANGED: [(&str, &str); 3] = [
    ("ROUTING_MAX_ENGINES_PER_INTENT", "1"),
    ("ROUTING_MAX_COST_CLASS", "paid"),
    ("ROUTING_COVERAGE_TARGET", "0"),
];
const DATE_FILTER: &str = "from_publication_date:2024-02-29,to_publication_date:2024-02-29";
const WIRE_DATE_FILTER: &str =
    "from_publication_date%3A2024-02-29%2Cto_publication_date%3A2024-02-29";
const DATES: &str = r#"{"results":[{"id":"https://openalex.org/W0","publication_date":"2024-02-28"},{"id":"https://openalex.org/W1","publication_date":"2024-02-29"},{"id":"https://openalex.org/W2","publication_date":"2024-03-01"},{"id":"https://openalex.org/W3","publication_date":null},{"id":"https://openalex.org/W4","publication_date":"bad"}]}"#;
const OPENALEX: &str = r#"{"results":[{"id":"https://openalex.org/W5","title":"O05 OpenAlex budget","publication_date":"2024-02-29"}]}"#;
const BRAVE: &str = r#"{"web":{"results":[{"url":"https://example.invalid/brave-o05","title":"O05 Brave peer","description":"Private fixture"}]}}"#;

fn answer(listener: TcpListener) -> Vec<Value> {
    let mut observed = Vec::new();
    for (engine, query, body) in [
        ("openalex", "climate", DATES),
        ("brave", "brave-credential", BRAVE),
        ("openalex", "budget-before", OPENALEX),
        ("openalex", "budget-after", OPENALEX),
        ("brave", "budget-restarted", BRAVE),
    ] {
        let (line, headers, mut stream) = public_adapters::read_request(&listener);
        let mut parts = line.split_whitespace();
        assert_eq!(parts.next(), Some("GET"));
        let (path, querystring) = parts.next().unwrap().split_once('?').unwrap();
        let params = querystring.split('&').collect::<Vec<_>>();
        let (wanted_path, query_key) = match engine {
            "openalex" => ("/scholarly/works", "search"),
            _ => (BRAVE_PATH, "q"),
        };
        assert_eq!(path, wanted_path);
        assert!(params.contains(&format!("{query_key}={query}").as_str()));
        let filters = params
            .iter()
            .filter_map(|field| field.strip_prefix("filter="))
            .collect::<Vec<_>>();
        let matching_credential =
            public_adapters::header(&headers, "x-subscription-token") == Some(KEY);
        assert_eq!(
            matching_credential,
            engine == "brave",
            "wrong credential presence"
        );
        if engine == "openalex" {
            assert!(public_adapters::header(&headers, "x-subscription-token").is_none());
        }
        assert!(
            !line.contains(KEY),
            "credential appeared in the request target"
        );
        if query == "climate" {
            assert_eq!(filters, [WIRE_DATE_FILTER]);
        } else {
            assert!(filters.is_empty());
        }
        observed.push(json!({
            "engine":engine,"query":query,"path":path,
            "filter":filters.first().map(|_| DATE_FILTER),"matching_credential":matching_credential
        }));
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
    observed
}

fn spawn(config: &Path, socket: &Path, upstream: SocketAddr) -> (Process, SocketAddr) {
    let mut command = public_adapters::command(Path::new(SERVER), config, socket, upstream);
    command.args(["--engine", "openalex", "--engine", "brave"]);
    command.env("ENGINE_BRAVE_API_KEY", KEY);
    packaged_loopback::verify_config(
        &[
            ("openalex", upstream, OPENALEX_PATH),
            ("brave", upstream, BRAVE_PATH),
        ],
        &command,
    )
    .unwrap();
    start_fixture_process(command, "address")
}

fn budget_fields(resolver: &ssx_application::scope::ScopeResolver) -> Value {
    let budget = resolver.budget.as_ref().unwrap();
    json!([
        budget.max_engines,
        budget.max_cost_class,
        budget.coverage_target
    ])
}

fn public_response(address: SocketAddr, target: &str) -> String {
    let (status, body) = http_get(address, target);
    assert!(
        !body.contains(KEY),
        "public response exposed the synthetic key"
    );
    assert_eq!(status, 200);
    body
}

fn budget_response(address: SocketAddr, query: &str, first_start: bool) -> Value {
    let body = public_response(address, &format!("/search?q={query}&categories=general"));
    let coverage = body.contains("selected 1 engines below the coverage target of 2");
    let openalex = body.contains("O05 OpenAlex budget");
    let brave = body.contains("O05 Brave peer");
    assert_eq!(
        (coverage, openalex, brave),
        (first_start, first_start, !first_start)
    );
    json!({"status":200,"coverage_warning":coverage,"engine":if openalex{"openalex"}else{"brave"}})
}

struct InProcessServer {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<native_search::Result<()>>,
}

impl InProcessServer {
    async fn start(composition: native_search::Composition) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(composition.serve(listener, async {
            let _ = stopped.await;
        }));
        Self {
            address,
            stop,
            task,
        }
    }

    async fn request(&self, query: &'static str, original: bool) -> Value {
        let address = self.address;
        tokio::task::spawn_blocking(move || budget_response(address, query, original))
            .await
            .unwrap()
    }

    async fn stop(self) {
        self.stop.send(()).unwrap();
        tokio::time::timeout(PROCESS_TIMEOUT, self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(TcpStream::connect_timeout(&self.address, IO_TIMEOUT).is_err());
    }
}

async fn application_context(
    service: &ssx_infra::search::SearchService,
    proposal: &ScopeProposal,
) -> Value {
    let scope = service.preview_scope(proposal).await.unwrap().scope;
    json!({"engines":scope.selected_engines,
        "coverage_warning":scope.warnings.iter().any(|warning| warning.contains("below the coverage target of 2"))})
}

async fn routing_budget(config: &Path, socket: &Path) -> Value {
    let engine_names = || vec!["openalex".into(), "brave".into()];
    let source = Mutex::new(BTreeMap::from([
        (
            "SLOPSEARX_CONFIG".to_string(),
            config.to_str().unwrap().to_owned(),
        ),
        (
            "VALKEY_URL".to_string(),
            format!("unix://{}", socket.display()),
        ),
        ("ENGINE_BRAVE_API_KEY".to_string(), KEY.into()),
    ]));
    source
        .lock()
        .unwrap()
        .extend(STARTUP.map(|(key, value)| (key.into(), value.into())));
    let reads = AtomicUsize::new(0);
    let composition = native_search::Startup::capture(engine_names(), || {
        reads.fetch_add(1, Ordering::Relaxed);
        source.lock().unwrap().clone()
    })
    .await
    .unwrap()
    .compose()
    .await
    .unwrap();
    let startup = budget_fields(&composition.runtime.policy.resolver);
    assert_eq!(startup, json!([5, "free", 2]));
    let catalog = composition.runtime.policy.catalog.clone();
    let configuration = composition.runtime.config.clone();
    let service = composition.state.search.clone();
    let mut proposal = ScopeProposal::generic(SearchRequest {
        query: "routing-context".into(),
        categories: Some(vec!["general".into()]),
        ..Default::default()
    });
    proposal.surface = SearchSurface::Http;

    let original = InProcessServer::start(composition).await;
    let before = original.request("budget-before", true).await;
    let context_before = application_context(&service, &proposal).await;
    assert_eq!(
        context_before,
        json!({"engines":["openalex"],"coverage_warning":true})
    );

    source
        .lock()
        .unwrap()
        .extend(CHANGED.map(|(key, value)| (key.into(), value.into())));
    let after = original.request("budget-after", true).await;
    let context_after = application_context(&service, &proposal).await;
    assert_eq!(before, after);
    assert_eq!(context_before, context_after);
    let source_reads = reads.load(Ordering::Relaxed);
    assert_eq!(
        source_reads, 1,
        "the running app must not reread startup inputs"
    );

    // Demonstrate the result if the original service incorrectly resolved the
    // changed source again against its still-current catalog.
    let live = ssx_server::project_resolver(&configuration, &source.lock().unwrap()).unwrap();
    let live_scope = live.resolve(&proposal.request, &catalog);
    assert_eq!(live_scope.selected_engines, ["brave"]);
    assert!(
        live_scope
            .warnings
            .iter()
            .all(|warning| !warning.contains("coverage target"))
    );
    original.stop().await;

    let restarted =
        native_search::Startup::capture(engine_names(), || source.lock().unwrap().clone())
            .await
            .unwrap()
            .compose()
            .await
            .unwrap();
    let changed = budget_fields(&restarted.runtime.policy.resolver);
    assert_eq!(changed, json!([1, "paid", 0]));
    let context_restart = application_context(&restarted.state.search, &proposal).await;
    assert_eq!(
        context_restart,
        json!({"engines":["brave"],"coverage_warning":false})
    );
    let restarted = InProcessServer::start(restarted).await;
    let restart = restarted.request("budget-restarted", false).await;
    restarted.stop().await;

    json!({"startup":startup,"changed":changed,"before":before,"after":after,"restart":restart,
        "context_before":context_before,"context_after":context_after,"context_restart":context_restart,
        "live_reresolve_engines":live_scope.selected_engines,"source_reads":source_reads,"in_process_joins":2})
}

#[test]
#[ignore = "O05 requires the guarded no-Python runner"]
fn packaged_startup_credential_budget_and_publication_dates() {
    packaged_loopback::verify_current_isolation().unwrap();
    let scratch = Scratch::create();
    let (_valkey, socket) = private_valkey(&scratch.0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let upstream = listener.local_addr().unwrap();
    let config_path = scratch.0.join("config.yml");
    let configuration = json!({
            "enable_suggestions":false,
            "engines":{
                "brave":{"enabled":true,"base_url":format!("http://{upstream}{BRAVE_PATH}"),"categories":["general"],"max_results":1},
                "openalex":{"enabled":true,"base_url":format!("http://{upstream}{OPENALEX_PATH}"),"categories":["general"],"max_results":5}
            },
    });
    packaged_loopback::verify_bindings(
        &configuration,
        &[
            ("openalex", upstream, OPENALEX_PATH),
            ("brave", upstream, BRAVE_PATH),
        ],
    )
    .unwrap();
    fs::write(&config_path, configuration.to_string()).unwrap();

    let responses = thread::spawn(move || answer(listener));
    let (mut original, address) = spawn(&config_path, &socket, upstream);
    let body: Value = serde_json::from_str(&public_response(
        address,
        "/search?q=climate&engines=openalex&format=json&date_from=2024-02-29&date_to=2024-02-29",
    ))
    .unwrap();
    let dates = body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["publishedDate"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(dates, ["2024-02-29"]);
    assert_eq!(body["results"][0]["url"], "https://openalex.org/W1");
    assert_eq!(body["meta"]["engine_status"]["openalex"]["status"], "ok");
    assert_eq!(body["meta"]["date_filter"]["status"], "enforced");

    let brave: Value = serde_json::from_str(&public_response(
        address,
        "/search?q=brave-credential&engines=brave&format=json",
    ))
    .unwrap();
    assert_eq!(brave["meta"]["engine_status"]["brave"]["status"], "ok");
    assert_eq!(brave["results"][0]["title"], "O05 Brave peer");
    public_response(address, "/config");
    public_response(address, "/health");

    stop_server(&mut original, address);
    let mut budget = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(routing_budget(&config_path, &socket));
    let observed = responses.join().unwrap();
    budget["outbound"] = json!(&observed[2..]);

    println!(
        "O05_PACKAGED_TAIL {}",
        json!({
            "date":{"status":200,"published_dates":dates,"engine_status":"ok","enforcement":"enforced",
                "input_dates":["2024-02-28","2024-02-29","2024-03-01",null,"bad"],"outbound":observed[0]},
            "credential":{"status":200,"engine_status":"ok","public_output_redacted":true,"outbound":observed[1]},
            "budget":budget,
            "server_binary":SERVER,"graceful_joins":1
        })
    );
}
