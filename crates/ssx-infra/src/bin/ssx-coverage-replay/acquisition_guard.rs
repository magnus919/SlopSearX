//! Physical request controls for the registered acquisition transport.
#[cfg(all(unix, any(target_os = "linux", test)))]
use super::{
    acquisition_archive::request_digest,
    acquisition_wire::{AcquisitionWire, Failure as WireFailure},
    frozen_request_ledger::CapturedExchange,
};
use super::{
    acquisition_archive::{AcquisitionArchive, TerminalAttempt},
    transport::{Engine, credential_name, digest},
};
use reqwest::{Method, header};
use serde::Serialize;
use ssx_infra::http::{Error, ExchangeFuture, Request, Response, Transport};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Mutex as AsyncMutex, time::Instant};
use url::Url;

pub(super) type StageTimeBudget = Arc<dyn Fn() -> Result<Duration, &'static str> + Send + Sync>;

const REQUEST_MATERIAL_LIMIT: usize = 64_000_000;
pub(super) const RESPONSE_LIMIT: usize = 2_000_000;
pub(super) const STAGE_TRANSFER_LIMIT: usize =
    super::acquisition::STAGE_CAP * (REQUEST_MATERIAL_LIMIT + RESPONSE_LIMIT);

pub(super) struct StageTrafficBudget {
    remaining: Mutex<StageTrafficRemaining>,
}

struct StageTrafficRemaining {
    requests: usize,
    bytes: usize,
}

struct ResponseReservation<'a> {
    budget: &'a StageTrafficBudget,
}

impl StageTrafficBudget {
    pub(super) fn registered() -> Self {
        Self {
            remaining: Mutex::new(StageTrafficRemaining {
                requests: super::acquisition::STAGE_CAP,
                bytes: STAGE_TRANSFER_LIMIT,
            }),
        }
    }

    pub(super) fn admitted_requests(&self) -> usize {
        super::acquisition::STAGE_CAP
            - self
                .remaining
                .lock()
                .expect("acquisition traffic mutex")
                .requests
    }

    fn reserve(
        &self,
        request_bytes: usize,
    ) -> Result<ResponseReservation<'_>, (&'static str, Error)> {
        let mut remaining = self.remaining.lock().expect("acquisition traffic mutex");
        if remaining.requests == 0 {
            return Err(("stage_request_cap", Error::RequestLimit));
        }
        let required = request_bytes + RESPONSE_LIMIT;
        if required > remaining.bytes {
            return Err(("stage_transfer_cap", Error::WireBodyLimit));
        }
        remaining.requests -= 1;
        remaining.bytes -= required;
        Ok(ResponseReservation { budget: self })
    }
}

impl ResponseReservation<'_> {
    fn complete(self, response_bytes: usize) {
        // A timeout or cancellation can hide bytes already received. Only
        // return space when the bounded transport reports a complete body.
        self.budget
            .remaining
            .lock()
            .expect("acquisition traffic mutex")
            .bytes += RESPONSE_LIMIT - response_bytes;
    }
}

pub(super) struct Endpoint {
    pub(super) engine: Engine,
    pub(super) base_url: &'static str,
    host: &'static str,
    path: &'static str,
}

impl Endpoint {
    pub(super) fn registered(name: &str) -> Result<Self, String> {
        let (engine, base_url, host, path) = match name {
            "github" => (
                Engine::Github,
                "https://api.github.com",
                "api.github.com",
                "/search/repositories",
            ),
            "arxiv" => (
                Engine::Arxiv,
                "https://export.arxiv.org/api/query",
                "export.arxiv.org",
                "/api/query",
            ),
            "openalex" => (
                Engine::Openalex,
                "https://api.openalex.org",
                "api.openalex.org",
                "/works",
            ),
            "wikipedia" => (
                Engine::Wikipedia,
                "https://en.wikipedia.org/w/api.php",
                "en.wikipedia.org",
                "/w/api.php",
            ),
            _ => return Err("unsupported registered acquisition engine".into()),
        };
        Ok(Self {
            engine,
            base_url,
            host,
            path,
        })
    }

    fn permits_url(&self, url: &Url) -> bool {
        url.scheme() == "https"
            && url.host_str() == Some(self.host)
            && url.port_or_known_default() == Some(443)
            && url.path() == self.path
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && !url.query_pairs().any(|(name, _)| credential_name(&name))
    }

    fn permits_redirect(&self, request_url: &Url, response: &Response) -> bool {
        self.engine == Engine::Arxiv
            && response
                .headers
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|location| request_url.join(location).ok())
                .is_some_and(|target| self.permits_url(&target))
    }
}

#[derive(Default)]
pub(super) struct DispatchState {
    pub(super) admitted: u8,
    pub(super) budget_denied: u8,
    pub(super) stage_budget_denied: u8,
    pub(super) policy_denied: u8,
    pub(super) attempts: Vec<Observation>,
    pub(super) first_rate_limit: Option<RateLimitedAttempt>,
    pub(super) authentication_failed: bool,
    last_dispatch: Option<Instant>,
}

impl DispatchState {
    pub(super) fn transport_integrity_failed(&self) -> bool {
        self.attempts.iter().any(|attempt| {
            matches!(
                attempt.outcome,
                "unexpected_method"
                    | "unexpected_endpoint"
                    | "credential_or_host_header_forbidden"
                    | "request_material_cap"
                    | "request_body_forbidden"
                    | "per_engine_request_cap"
                    | "stage_request_cap"
                    | "stage_transfer_cap"
                    | "response_body_cap"
                    | "redirect_not_allowed"
                    | "archive_write_failed_before_dispatch"
                    | "archive_write_failed_after_dispatch"
            )
        })
    }
}

pub(super) struct RateLimitedAttempt {
    pub(super) archive_slot: Option<usize>,
}

#[derive(Serialize)]
pub(super) struct Observation {
    dispatched: bool,
    outcome: &'static str,
    response_bytes: usize,
}

struct Attempt<'a> {
    owner: &'a GuardedTransport,
    deadline: Instant,
    index: usize,
    dispatched: bool,
    outcome: Option<&'static str>,
    response_bytes: usize,
    response_status: Option<u16>,
    response_sha256: Option<String>,
    archive_slot: Option<usize>,
    #[cfg(all(unix, any(target_os = "linux", test)))]
    live_slot: Option<CapturedExchange>,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        #[cfg(all(unix, any(target_os = "linux", test)))]
        if let Some(slot) = &self.live_slot {
            let wire = slot.wire();
            self.dispatched = wire.dispatched;
            self.response_status = wire.response.as_ref().map(|head| head.status.as_u16());
            self.response_bytes = wire.observed_bytes;
        }
        let outcome = self.outcome.unwrap_or_else(|| {
            match (self.dispatched, Instant::now() >= self.deadline) {
                (true, true) => "request_timeout",
                (false, true) => "request_deadline_before_dispatch",
                (true, false) => "cancelled_after_dispatch",
                (false, false) => "cancelled_before_dispatch",
            }
        });
        #[cfg(all(unix, any(target_os = "linux", test)))]
        let outcome = match self.live_slot.take() {
            Some(slot) => match slot.finish(Some(outcome)) {
                Ok(_) => outcome,
                Err(_) => "archive_write_failed_after_dispatch",
            },
            None => outcome,
        };
        if let Some(sequence) = self.archive_slot
            && let Some((archive, _)) = &self.owner.archive
        {
            // An unwritten terminal slot keeps the stage index unpublished.
            let _ = archive.finish(
                sequence,
                TerminalAttempt {
                    dispatched: self.dispatched,
                    outcome,
                    response_status: self.response_status,
                    response_bytes: self.response_bytes,
                    response_sha256: self.response_sha256.take(),
                },
            );
        }
        let mut state = self.owner.state.lock().expect("acquisition state mutex");
        if self.dispatched && self.response_status == Some(429) && state.first_rate_limit.is_none()
        {
            state.first_rate_limit = Some(RateLimitedAttempt {
                archive_slot: self.archive_slot,
            });
        }
        state.authentication_failed |= self.dispatched && self.response_status == Some(401);
        state.attempts[self.index] = Observation {
            dispatched: self.dispatched,
            outcome,
            response_bytes: self.response_bytes,
        };
    }
}

enum Backend {
    Replay(Arc<dyn Transport>),
    #[cfg(all(unix, any(target_os = "linux", test)))]
    Live(Arc<LiveCapture>, String),
}

#[cfg(all(unix, any(target_os = "linux", test)))]
pub(super) struct LiveCapture {
    directory: std::os::fd::OwnedFd,
    slots: std::sync::atomic::AtomicUsize,
    dispatched: std::sync::atomic::AtomicUsize,
    wire: AcquisitionWire,
    stage_start: Instant,
    traffic: Arc<StageTrafficBudget>,
    window: StageTimeBudget,
}

#[cfg(all(unix, any(target_os = "linux", test)))]
impl LiveCapture {
    #[cfg(test)]
    pub(super) fn open(
        root: &std::path::Path,
        wire: AcquisitionWire,
        stage_start: Instant,
        window: StageTimeBudget,
    ) -> Result<Self, String> {
        use super::saved_package::DIRECTORY_FLAGS;
        use nix::{fcntl::open, sys::stat::Mode};

        let directory =
            open(root, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
        Self::from_directory(&directory, wire, stage_start, window)
    }

    pub(super) fn from_directory(
        directory: &impl std::os::fd::AsFd,
        wire: AcquisitionWire,
        stage_start: Instant,
        window: StageTimeBudget,
    ) -> Result<Self, String> {
        let stat = nix::sys::stat::fstat(directory).map_err(|error| error.to_string())?;
        let kind =
            nix::sys::stat::SFlag::from_bits_truncate(stat.st_mode) & nix::sys::stat::SFlag::S_IFMT;
        if stat.st_mode & 0o7777 != 0o700 || kind != nix::sys::stat::SFlag::S_IFDIR {
            return Err("frozen acquisition directory must have mode 0700".into());
        }
        let directory = directory
            .as_fd()
            .try_clone_to_owned()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            directory,
            slots: std::sync::atomic::AtomicUsize::new(0),
            dispatched: std::sync::atomic::AtomicUsize::new(0),
            wire,
            stage_start,
            traffic: Arc::new(StageTrafficBudget::registered()),
            window,
        })
    }

    pub(super) fn stage_offset_us(&self) -> Result<u64, String> {
        u64::try_from(self.stage_start.elapsed().as_micros())
            .map_err(|_| "native operation offset exceeds its representation".into())
    }

    pub(super) fn inventory_counts(&self) -> (usize, usize) {
        (
            self.slots.load(std::sync::atomic::Ordering::Relaxed),
            self.dispatched.load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    fn start(
        &self,
        operation: &str,
        engine: Engine,
        request: &Request,
        request_bytes: usize,
        request_timeout: Duration,
    ) -> Result<CapturedExchange, String> {
        use std::sync::atomic::Ordering::Relaxed;

        let index = self
            .slots
            .try_update(Relaxed, Relaxed, |used| {
                (used < super::acquisition::STAGE_CAP).then(|| used + 1)
            })
            .map_err(|_| "frozen acquisition request archive limit exceeded")?;
        let sequence = index + 1;
        CapturedExchange::start(
            &self.directory,
            sequence,
            serde_json::json!({
                "schema": super::frozen_request_ledger::RECEIPT_SCHEMA,
                "sequence": sequence,
                "operation_id": operation,
                "engine": engine,
                "method": request.method.as_str(),
                "host": request.url.host_str(),
                "path": request.url.path(),
                "request_sha256": request_digest(request),
                "request_bytes": request_bytes,
                "timeout_seconds": request_timeout.as_secs_f64(),
                "status": "attempted",
            }),
        )
    }
}

pub(super) struct GuardedTransport {
    pub(super) state: Mutex<DispatchState>,
    pub(super) max_requests: u8,
    endpoint: Endpoint,
    backend: Backend,
    pacing: Duration,
    request_timeout: Duration,
    operation_deadline: Instant,
    serial: AsyncMutex<()>,
    stage_window: Option<StageTimeBudget>,
    stage_traffic: Option<Arc<StageTrafficBudget>>,
    archive: Option<(Arc<AcquisitionArchive>, String)>,
}

impl GuardedTransport {
    pub(super) fn new(
        endpoint: Endpoint,
        inner: Arc<dyn Transport>,
        max_requests: u8,
        pacing: Duration,
        request_timeout: Duration,
        operation_deadline: Instant,
    ) -> Self {
        Self::with_backend(
            endpoint,
            Backend::Replay(inner),
            max_requests,
            pacing,
            request_timeout,
            operation_deadline,
        )
    }

    #[cfg(all(unix, any(target_os = "linux", test)))]
    pub(super) fn for_live(
        endpoint: Endpoint,
        capture: Arc<LiveCapture>,
        operation: String,
        max_requests: u8,
        pacing: Duration,
        request_timeout: Duration,
        operation_deadline: Instant,
    ) -> Self {
        let window = capture.window.clone();
        let traffic = capture.traffic.clone();
        Self::with_backend(
            endpoint,
            Backend::Live(capture, operation),
            max_requests,
            pacing,
            request_timeout,
            operation_deadline,
        )
        .with_stage_window(Some(window))
        .with_stage_traffic(Some(traffic))
    }

    fn with_backend(
        endpoint: Endpoint,
        backend: Backend,
        max_requests: u8,
        pacing: Duration,
        request_timeout: Duration,
        operation_deadline: Instant,
    ) -> Self {
        Self {
            state: Mutex::default(),
            max_requests,
            endpoint,
            backend,
            pacing,
            request_timeout,
            operation_deadline,
            serial: AsyncMutex::new(()),
            stage_window: None,
            stage_traffic: None,
            archive: None,
        }
    }

    pub(super) fn with_stage_window(mut self, window: Option<StageTimeBudget>) -> Self {
        self.stage_window = window;
        self
    }

    pub(super) fn with_stage_traffic(mut self, traffic: Option<Arc<StageTrafficBudget>>) -> Self {
        self.stage_traffic = traffic;
        self
    }

    pub(super) fn with_archive(
        mut self,
        archive: Option<&Arc<AcquisitionArchive>>,
        operation: &str,
    ) -> Self {
        self.archive = archive.map(|archive| (archive.clone(), operation.to_owned()));
        self
    }

    fn record_dispatch(&self, at: Instant) {
        let mut state = self.state.lock().expect("acquisition state mutex");
        state.admitted += 1;
        state.last_dispatch = Some(at);
    }

    #[cfg(all(unix, any(target_os = "linux", test)))]
    async fn live_exchange(
        &self,
        capture: &LiveCapture,
        request: Request,
        deadline: Instant,
        attempt: &mut Attempt<'_>,
    ) -> Result<Response, Error> {
        let url = request.url;
        let mut physical = reqwest::Request::new(request.method, url.clone());
        *physical.headers_mut() = request.headers;
        let slot = attempt
            .live_slot
            .as_mut()
            .expect("live request receipt slot");
        attempt.archive_slot = Some(slot.sequence());
        slot.exchange(
            &capture.wire,
            physical,
            deadline,
            capture.stage_start,
            |at| {
                self.record_dispatch(at);
                capture
                    .dispatched
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            },
        )
        .await
        .map_err(|_| Error::InvalidRequest)?;
        let wire = slot.wire();
        attempt.dispatched = wire.dispatched;
        attempt.response_bytes = wire.observed_bytes;
        attempt.response_status = wire.response.as_ref().map(|head| head.status.as_u16());
        if let Some(failure) = &wire.failure {
            let (outcome, error) = match failure {
                WireFailure::Deadline if wire.dispatched => ("request_timeout", Error::Deadline),
                WireFailure::Deadline => ("request_deadline_before_dispatch", Error::Deadline),
                WireFailure::Limit => ("response_body_cap", Error::WireBodyLimit),
                WireFailure::Connect | WireFailure::Stream => ("transport_error", Error::Network),
            };
            attempt.outcome = Some(outcome);
            return Err(error);
        }
        let head = wire.response.as_ref().ok_or(Error::InvalidResponse)?;
        let mut response = Response {
            status: head.status.as_u16(),
            url: head.url.clone(),
            headers: head.headers.clone(),
            body: Vec::new(),
        };
        if (300..400).contains(&response.status) && !self.endpoint.permits_redirect(&url, &response)
        {
            attempt.outcome = Some("redirect_not_allowed");
            return Err(Error::InvalidResponse);
        }
        let slot = attempt.live_slot.take().expect("live request receipt slot");
        let result = slot.finish(None).map_err(|_| {
            attempt.outcome = Some("archive_write_failed_after_dispatch");
            Error::InvalidResponse
        })?;
        response.body = result.raw;
        Ok(response)
    }

    fn request_bytes(&self, request: &Request) -> Result<usize, (&'static str, Error)> {
        if request.method != Method::GET {
            return Err(("unexpected_method", Error::InvalidRequest));
        }
        if !self.endpoint.permits_url(&request.url) {
            return Err(("unexpected_endpoint", Error::InvalidRequest));
        }
        if request.headers.keys().any(|name| {
            credential_name(name.as_str()) || name == header::COOKIE || name == header::HOST
        }) {
            return Err(("credential_or_host_header_forbidden", Error::InvalidRequest));
        }
        // method, URL, direct headers and content, separated by three NUL bytes.
        let header_bytes =
            request
                .headers
                .iter()
                .enumerate()
                .fold(0_usize, |length, (i, (name, value))| {
                    length
                        .saturating_add(name.as_str().len())
                        .saturating_add(value.as_bytes().len())
                        .saturating_add(1 + usize::from(i > 0))
                });
        let size = request
            .url
            .as_str()
            .len()
            .saturating_add(header_bytes)
            .saturating_add(request.body.len())
            .saturating_add(6);
        if size > REQUEST_MATERIAL_LIMIT {
            return Err(("request_material_cap", Error::RequestBodyLimit));
        }
        if !request.body.is_empty() {
            return Err(("request_body_forbidden", Error::InvalidRequest));
        }
        Ok(size)
    }
}

impl Transport for GuardedTransport {
    fn exchange(&self, request: Request) -> ExchangeFuture<'_> {
        Box::pin(async move {
            #[cfg(all(unix, any(target_os = "linux", test)))]
            let request = match &self.backend {
                Backend::Live(_, _) => {
                    let mut request = request;
                    request
                        .headers
                        .entry(header::ACCEPT_ENCODING)
                        .or_insert(header::HeaderValue::from_static("gzip, deflate"));
                    request
                }
                Backend::Replay(_) => request,
            };
            let deadline = (Instant::now() + self.request_timeout).min(self.operation_deadline);
            let index = {
                let mut state = self.state.lock().expect("acquisition state mutex");
                let index = state.attempts.len();
                state.attempts.push(Observation {
                    dispatched: false,
                    outcome: "pending",
                    response_bytes: 0,
                });
                index
            };
            let mut attempt = Attempt {
                owner: self,
                deadline,
                index,
                dispatched: false,
                outcome: None,
                response_bytes: 0,
                response_status: None,
                response_sha256: None,
                archive_slot: None,
                #[cfg(all(unix, any(target_os = "linux", test)))]
                live_slot: None,
            };
            let request_bytes = self.request_bytes(&request).map_err(|(reason, error)| {
                let mut state = self.state.lock().expect("acquisition state mutex");
                state.policy_denied = state.policy_denied.saturating_add(1);
                attempt.outcome = Some(reason);
                error
            })?;
            let _serial = tokio::time::timeout_at(deadline, self.serial.lock())
                .await
                .map_err(|_| Error::Deadline)?;
            let earliest = {
                let mut state = self.state.lock().expect("acquisition state mutex");
                if state.admitted >= self.max_requests {
                    state.budget_denied = state.budget_denied.saturating_add(1);
                    attempt.outcome = Some("per_engine_request_cap");
                    return Err(Error::RequestLimit);
                }
                state.last_dispatch.map(|previous| previous + self.pacing)
            };
            if let Some(at) = earliest.filter(|&at| at > Instant::now()) {
                tokio::time::sleep_until(at.min(deadline)).await;
            }
            let deadline = match self.stage_window.as_ref().map(|remaining| remaining()) {
                Some(Ok(remaining)) => {
                    let Some(stage_deadline) = Instant::now().checked_add(remaining) else {
                        attempt.outcome = Some("stage_dispatch_window_closed");
                        return Err(Error::Deadline);
                    };
                    deadline.min(stage_deadline)
                }
                Some(Err(_)) => {
                    attempt.outcome = Some("stage_dispatch_window_closed");
                    return Err(Error::Deadline);
                }
                None => deadline,
            };
            attempt.deadline = deadline;
            if let Some((archive, operation)) = &self.archive {
                attempt.archive_slot = Some(
                    archive
                        .start(operation, self.endpoint.engine, &request, request_bytes)
                        .map_err(|_| {
                            attempt.outcome = Some("archive_write_failed_before_dispatch");
                            Error::InvalidRequest
                        })?,
                );
            }
            #[cfg(all(unix, any(target_os = "linux", test)))]
            if let Backend::Live(capture, operation) = &self.backend {
                attempt.live_slot = Some(
                    capture
                        .start(
                            operation,
                            self.endpoint.engine,
                            &request,
                            request_bytes,
                            self.request_timeout,
                        )
                        .map_err(|_| {
                            attempt.outcome = Some("archive_write_failed_before_dispatch");
                            Error::InvalidRequest
                        })?,
                );
            }
            let at = Instant::now();
            if at >= deadline {
                attempt.outcome = Some("request_deadline_before_dispatch");
                return Err(Error::Deadline);
            }
            let response_reservation = self
                .stage_traffic
                .as_deref()
                .map(|traffic| traffic.reserve(request_bytes))
                .transpose()
                .map_err(|(reason, error)| {
                    let mut state = self.state.lock().expect("acquisition state mutex");
                    state.stage_budget_denied = state.stage_budget_denied.saturating_add(1);
                    attempt.outcome = Some(reason);
                    error
                })?;
            let url = request.url.clone();
            let response = match &self.backend {
                Backend::Replay(inner) => {
                    self.record_dispatch(at);
                    attempt.dispatched = true;
                    match tokio::time::timeout_at(deadline, inner.exchange(request)).await {
                        Ok(Ok(response)) if Instant::now() < deadline => response,
                        Ok(Err(Error::Deadline)) | Err(_) | Ok(Ok(_)) => {
                            attempt.outcome = Some("request_timeout");
                            return Err(Error::Deadline);
                        }
                        Ok(Err(error)) => {
                            attempt.outcome = Some("transport_error");
                            return Err(error);
                        }
                    }
                }
                #[cfg(all(unix, any(target_os = "linux", test)))]
                Backend::Live(capture, _) => {
                    self.live_exchange(capture, request, deadline, &mut attempt)
                        .await?
                }
            };
            attempt.response_bytes = response.body.len();
            attempt.response_status = Some(response.status);
            if response.body.len() > RESPONSE_LIMIT {
                attempt.outcome = Some("response_body_cap");
                return Err(Error::WireBodyLimit);
            }
            if attempt.archive_slot.is_some() {
                attempt.response_sha256 = Some(digest(&response.body));
            }
            if let Some(reservation) = response_reservation {
                reservation.complete(response.body.len());
            }
            if (300..400).contains(&response.status)
                && !self.endpoint.permits_redirect(&url, &response)
            {
                attempt.outcome = Some("redirect_not_allowed");
                return Err(Error::InvalidResponse);
            }
            attempt.outcome = Some("complete");
            Ok(response)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(unix)]
    #[tokio::test]
    async fn guarded_live_dispatch_seals_the_frozen_receipt_before_returning() {
        use crate::{
            frozen_pools::{document, tests::scratch, write_once},
            frozen_request_ledger::index_in_directory,
            owned_wire,
            saved_package::DIRECTORY_FLAGS,
        };
        use nix::{dir::Dir, sys::stat::Mode};
        use std::{fs::DirBuilder, os::unix::fs::DirBuilderExt};
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        let root = scratch();
        DirBuilder::new().mode(0o700).create(&root.0).unwrap();
        let manifest = document(&serde_json::json!({
            "stage_uuid": "7a52c9ff-8b36-4af7-a005-625cb5689bec"
        }))
        .unwrap();
        write_once(&root.0.join("acquisition-manifest.json"), &manifest).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let loopback = Url::parse(&format!(
            "http://{}/w/api.php",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let client = owned_wire::client_builder()
            .https_only(false)
            .build()
            .unwrap();
        let capture = Arc::new(
            LiveCapture::open(
                &root.0,
                AcquisitionWire::with_test_client(client, RESPONSE_LIMIT)
                    .with_test_loopback(loopback),
                Instant::now(),
                Arc::new(|| Ok(Duration::from_secs(5))),
            )
            .unwrap(),
        );
        let guard = GuardedTransport::for_live(
            Endpoint::registered("wikipedia").unwrap(),
            capture.clone(),
            "research-1".into(),
            1,
            Duration::ZERO,
            Duration::from_secs(3),
            Instant::now() + Duration::from_secs(8),
        );
        let wrong = Request::get("https://example.test/w/api.php").unwrap();
        assert_eq!(
            guard.exchange(wrong).await.unwrap_err(),
            Error::InvalidRequest
        );
        assert_eq!(capture.traffic.admitted_requests(), 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            while !raw.ends_with(b"\r\n\r\n") {
                raw.push(stream.read_u8().await.unwrap());
                assert!(raw.len() < 4096);
            }
            let text = std::str::from_utf8(&raw).unwrap();
            assert!(text.starts_with("GET /w/api.php HTTP/1.1\r\n"));
            assert!(text.contains("accept-encoding: gzip, deflate"));
            stream
                .write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 4\r\n\r\nslow")
                .await
                .unwrap();
            stream.shutdown().await.unwrap();
        });
        let request = || Request::get("https://en.wikipedia.org/w/api.php").unwrap();
        let response = guard.exchange(request()).await.unwrap();
        assert_eq!(
            (response.status, response.body.as_slice()),
            (429, b"slow".as_slice())
        );
        server.await.unwrap();
        assert_eq!(capture.traffic.admitted_requests(), 1);
        assert_eq!(
            guard.exchange(request()).await.unwrap_err(),
            Error::RequestLimit
        );
        assert_eq!(capture.traffic.admitted_requests(), 1);
        assert_eq!(capture.inventory_counts(), (1, 1));

        let mut dir = Dir::open(&root.0, DIRECTORY_FLAGS, Mode::empty()).unwrap();
        let bytes = index_in_directory(&mut dir, &digest(&manifest), 1).unwrap();
        let evidence: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(evidence["entries"][0]["raw_response_complete"], true);
        assert_eq!(
            evidence["entries"][0]["raw_response_sha256"],
            digest(b"slow")
        );
        let state = guard.state.lock().unwrap();
        assert_eq!(
            state.first_rate_limit.as_ref().unwrap().archive_slot,
            Some(1)
        );
    }

    struct Fixture {
        calls: AtomicUsize,
        status: u16,
        location: Option<&'static str>,
        body_bytes: usize,
    }

    impl Transport for Fixture {
        fn exchange(&self, request: Request) -> ExchangeFuture<'_> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::Relaxed);
                let mut headers = header::HeaderMap::new();
                if let Some(location) = self.location {
                    headers.insert(header::LOCATION, header::HeaderValue::from_static(location));
                }
                Ok(Response {
                    url: request.url,
                    status: self.status,
                    headers,
                    body: vec![0; self.body_bytes],
                })
            })
        }
    }

    const ARXIV: &str = "https://export.arxiv.org/api/query?search_query=example";
    const GITHUB: &str = "https://api.github.com/search/repositories?q=example";

    fn fixture(status: u16, location: Option<&'static str>, body_bytes: usize) -> Arc<Fixture> {
        Arc::new(Fixture {
            calls: AtomicUsize::new(0),
            status,
            location,
            body_bytes,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn stage_request_cap_is_shared_across_engine_guards() {
        let traffic = Arc::new(StageTrafficBudget::registered());
        traffic.remaining.lock().unwrap().requests = 1;
        let inner = fixture(200, None, 8);
        let guard = |engine| {
            GuardedTransport::new(
                Endpoint::registered(engine).unwrap(),
                inner.clone(),
                1,
                Duration::ZERO,
                Duration::from_secs(1),
                Instant::now() + Duration::from_secs(5),
            )
            .with_stage_traffic(Some(traffic.clone()))
        };
        let first = guard("github");
        let second = guard("arxiv");
        first.exchange(Request::get(GITHUB).unwrap()).await.unwrap();
        assert_eq!(
            second
                .exchange(Request::get(ARXIV).unwrap())
                .await
                .unwrap_err(),
            Error::RequestLimit,
        );
        assert_eq!(inner.calls.load(Ordering::Relaxed), 1);
        let state = second.state.lock().unwrap();
        assert_eq!(state.stage_budget_denied, 1);
        assert_eq!(state.attempts[0].outcome, "stage_request_cap");
        assert!(!state.attempts[0].dispatched);
    }

    #[tokio::test(start_paused = true)]
    async fn stage_transfer_cap_keeps_only_reported_bytes_after_success() {
        let traffic = Arc::new(StageTrafficBudget::registered());
        let inner = fixture(200, None, 5);
        let guard = GuardedTransport::new(
            Endpoint::registered("github").unwrap(),
            inner.clone(),
            3,
            Duration::ZERO,
            Duration::from_secs(1),
            Instant::now() + Duration::from_secs(5),
        )
        .with_stage_traffic(Some(traffic.clone()));
        let request = Request::get(GITHUB).unwrap();
        let request_bytes = guard.request_bytes(&request).unwrap();
        traffic.remaining.lock().unwrap().bytes = RESPONSE_LIMIT + 2 * request_bytes + 5;
        guard.exchange(request.clone()).await.unwrap();
        assert_eq!(
            traffic.remaining.lock().unwrap().bytes,
            RESPONSE_LIMIT + request_bytes
        );
        guard.exchange(request.clone()).await.unwrap();
        assert_eq!(traffic.remaining.lock().unwrap().bytes, RESPONSE_LIMIT - 5);
        assert_eq!(
            guard.exchange(request).await.unwrap_err(),
            Error::WireBodyLimit
        );
        assert_eq!(traffic.admitted_requests(), 2);
        assert_eq!(inner.calls.load(Ordering::Relaxed), 2);
        let state = guard.state.lock().unwrap();
        assert_eq!(state.stage_budget_denied, 1);
        assert_eq!(state.attempts[2].outcome, "stage_transfer_cap");
        assert!(!state.attempts[2].dispatched);
    }

    #[tokio::test(start_paused = true)]
    async fn pacing_timeout_consumes_no_physical_request() {
        let inner = fixture(302, Some("/api/query?redirected=1"), 0);
        let started = Instant::now();
        let transport = GuardedTransport::new(
            Endpoint::registered("arxiv").unwrap(),
            inner.clone(),
            2,
            Duration::from_micros(3_000_001),
            Duration::from_millis(50),
            started + Duration::from_secs(10),
        );
        let first = transport
            .exchange(Request::get(ARXIV).unwrap())
            .await
            .unwrap();
        assert_eq!(first.status, 302);
        assert_eq!(first.headers[header::LOCATION], "/api/query?redirected=1");
        let expired = transport
            .exchange(Request::get("https://export.arxiv.org/api/query?redirected=1").unwrap())
            .await
            .unwrap_err();
        assert_eq!(expired, Error::Deadline);
        assert_eq!(inner.calls.load(Ordering::Relaxed), 1);
        let state = transport.state.lock().unwrap();
        assert_eq!(state.admitted, 1);
        assert_eq!(
            state.attempts[1].outcome,
            "request_deadline_before_dispatch"
        );
        assert!(!state.attempts[1].dispatched);
        assert_eq!(Instant::now() - started, Duration::from_millis(50));
    }

    #[tokio::test(start_paused = true)]
    async fn stage_cutoff_is_rechecked_after_physical_pacing() {
        let inner = fixture(200, None, 0);
        let started = Instant::now();
        let cutoff = started + Duration::from_secs(2);
        let transport = GuardedTransport::new(
            Endpoint::registered("arxiv").unwrap(),
            inner.clone(),
            2,
            Duration::from_secs(3),
            Duration::from_secs(10),
            started + Duration::from_secs(10),
        )
        .with_stage_window(Some(Arc::new(move || {
            cutoff
                .checked_duration_since(Instant::now())
                .filter(|remaining| !remaining.is_zero())
                .ok_or("dispatch window closed")
        })));
        transport
            .exchange(Request::get(ARXIV).unwrap())
            .await
            .unwrap();
        assert_eq!(
            transport
                .exchange(Request::get(ARXIV).unwrap())
                .await
                .unwrap_err(),
            Error::Deadline,
        );
        assert_eq!(inner.calls.load(Ordering::Relaxed), 1);
        let state = transport.state.lock().unwrap();
        assert_eq!(state.admitted, 1);
        assert_eq!(state.attempts[1].outcome, "stage_dispatch_window_closed");
        assert!(!state.attempts[1].dispatched);
    }

    #[tokio::test(start_paused = true)]
    async fn endpoint_and_credential_checks_run_before_dispatch() {
        let inner = fixture(200, None, 0);
        let transport = GuardedTransport::new(
            Endpoint::registered("github").unwrap(),
            inner.clone(),
            1,
            Duration::ZERO,
            Duration::from_secs(10),
            Instant::now() + Duration::from_secs(10),
        );
        for url in [
            "https://example.invalid/search/repositories?q=example",
            "https://api.github.com:8443/search/repositories?q=example",
            "http://api.github.com/search/repositories?q=example",
            "https://api.github.com/search/issues?q=example",
            "https://api.github.com/search/repositories?token=fixture",
        ] {
            assert_eq!(
                transport
                    .exchange(Request::get(url).unwrap())
                    .await
                    .unwrap_err(),
                Error::InvalidRequest
            );
        }
        let mut credential = Request::get(GITHUB).unwrap();
        credential.headers.insert(
            header::AUTHORIZATION,
            header::HeaderValue::from_static("fixture"),
        );
        assert_eq!(
            transport.exchange(credential).await.unwrap_err(),
            Error::InvalidRequest
        );
        assert_eq!(inner.calls.load(Ordering::Relaxed), 0);
        transport
            .exchange(Request::get(GITHUB).unwrap())
            .await
            .unwrap();
        assert_eq!(
            transport
                .exchange(Request::get(GITHUB).unwrap())
                .await
                .unwrap_err(),
            Error::RequestLimit
        );
        let state = transport.state.lock().unwrap();
        assert_eq!(
            (state.admitted, state.policy_denied, state.budget_denied),
            (1, 6, 1)
        );
        assert_eq!(
            state.attempts.last().unwrap().outcome,
            "per_engine_request_cap"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn arxiv_redirects_are_bounded_and_paced() {
        let inner = fixture(302, Some("/api/query?search_query=next"), 0);
        let started = Instant::now();
        let transport = GuardedTransport::new(
            Endpoint::registered("arxiv").unwrap(),
            inner.clone(),
            2,
            Duration::from_micros(3_000_001),
            Duration::from_secs(10),
            started + Duration::from_secs(10),
        );
        transport
            .exchange(Request::get(ARXIV).unwrap())
            .await
            .unwrap();
        transport
            .exchange(Request::get("https://export.arxiv.org/api/query?search_query=next").unwrap())
            .await
            .unwrap();
        assert!(Instant::now() - started >= Duration::from_micros(3_000_001));
        assert_eq!(inner.calls.load(Ordering::Relaxed), 2);
        assert_eq!(
            transport
                .exchange(Request::get(ARXIV).unwrap())
                .await
                .unwrap_err(),
            Error::RequestLimit
        );

        for (status, location, bytes, error, outcome) in [
            (
                302,
                Some("https://example.invalid/api/query"),
                0,
                Error::InvalidResponse,
                "redirect_not_allowed",
            ),
            (
                200,
                None,
                RESPONSE_LIMIT + 1,
                Error::WireBodyLimit,
                "response_body_cap",
            ),
        ] {
            let transport = GuardedTransport::new(
                Endpoint::registered("arxiv").unwrap(),
                fixture(status, location, bytes),
                1,
                Duration::ZERO,
                Duration::from_secs(10),
                Instant::now() + Duration::from_secs(10),
            );
            assert_eq!(
                transport
                    .exchange(Request::get(ARXIV).unwrap())
                    .await
                    .unwrap_err(),
                error
            );
            let state = transport.state.lock().unwrap();
            assert!(state.attempts[0].dispatched);
            assert_eq!(state.attempts[0].outcome, outcome);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stage_cooldown_records_only_dispatched_http_429() {
        use super::super::acquisition_cooldown::StageCooldown;
        use ssx_application::rate::RateStore;
        use ssx_domain::rate::{EngineKey, RateFailure, SharedCooldown};

        let store = StageCooldown::default();
        let github = EngineKey::new("github").unwrap();
        let arxiv = EngineKey::new("arxiv").unwrap();
        for status in [403, 429] {
            let transport = GuardedTransport::new(
                Endpoint::registered("github").unwrap(),
                fixture(status, None, 0),
                1,
                Duration::ZERO,
                Duration::from_secs(1),
                Instant::now() + Duration::from_secs(5),
            );
            transport
                .exchange(Request::get(GITHUB).unwrap())
                .await
                .unwrap();
            let state = transport.state.lock().unwrap();
            assert_eq!(state.first_rate_limit.is_some(), status == 429);
            if let Some(observed) = &state.first_rate_limit {
                store.record("github", "C-R01", observed.archive_slot);
            }
        }
        assert_eq!(
            store.cooldown(&github).await,
            Ok(SharedCooldown::Active { seconds: 1 })
        );
        assert_eq!(
            store.publish_cooldown(&arxiv, 300.0).await,
            Err(RateFailure::InvalidInput)
        );
        assert_eq!(store.cooldown(&arxiv).await, Ok(SharedCooldown::Missing));
        store.record("github", "C-R02", Some(10));
        let first = serde_json::to_value(store.prior_observations(&["github".into()])).unwrap();
        assert_eq!(first[0]["operation_id"], "C-R01");
        assert_eq!(first[0]["observed_status"], 429);
        assert!(first[0]["request_sequence"].is_null());
        assert_eq!(
            StageCooldown::default().cooldown(&github).await,
            Ok(SharedCooldown::Missing)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_retains_the_dispatched_attempt() {
        struct Stalled(tokio::sync::Notify);
        impl Transport for Stalled {
            fn exchange(&self, _request: Request) -> ExchangeFuture<'_> {
                Box::pin(async move {
                    self.0.notify_one();
                    std::future::pending().await
                })
            }
        }
        use std::{fs, path::PathBuf};
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let scratch = Scratch(root.join(format!("ssx-http-cancel-{}-{nonce}", std::process::id())));
        let pools =
            super::super::frozen_pools::FrozenPools::create(&scratch.0, b"{}", b"{}").unwrap();
        let archive = pools.archive();
        let inner = Arc::new(Stalled(tokio::sync::Notify::new()));
        let traffic = Arc::new(StageTrafficBudget::registered());
        let transport = Arc::new(
            GuardedTransport::new(
                Endpoint::registered("github").unwrap(),
                inner.clone(),
                1,
                Duration::ZERO,
                Duration::from_secs(10),
                Instant::now() + Duration::from_secs(10),
            )
            .with_stage_traffic(Some(traffic.clone()))
            .with_archive(Some(&archive), "C-R01"),
        );
        let request_bytes = transport
            .request_bytes(&Request::get(GITHUB).unwrap())
            .unwrap();

        traffic.remaining.lock().unwrap().bytes = request_bytes + RESPONSE_LIMIT;
        let other_inner = fixture(200, None, 0);
        let other = GuardedTransport::new(
            Endpoint::registered("arxiv").unwrap(),
            other_inner.clone(),
            1,
            Duration::ZERO,
            Duration::from_secs(10),
            Instant::now() + Duration::from_secs(10),
        )
        .with_stage_traffic(Some(traffic.clone()));

        let task = tokio::spawn({
            let transport = transport.clone();
            async move { transport.exchange(Request::get(GITHUB).unwrap()).await }
        });
        inner.0.notified().await;
        let attempts = scratch.0.join("http-attempts");
        let start = fs::read(attempts.join("http-0001-start.json")).unwrap();
        let final_path = attempts.join("http-0001-final.json");
        let started: serde_json::Value = serde_json::from_slice(&start).unwrap();
        assert_eq!(started["operation_id"], "C-R01");
        assert_eq!(started["engine"], "github");
        assert_eq!(started["request_bytes"], request_bytes);
        assert!(!String::from_utf8_lossy(&start).contains(GITHUB));
        assert!(!final_path.exists());
        assert!(archive.inventory(1).is_err());
        assert_eq!(
            other
                .exchange(Request::get(ARXIV).unwrap())
                .await
                .unwrap_err(),
            Error::WireBodyLimit
        );
        assert_eq!(other_inner.calls.load(Ordering::Relaxed), 0);

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let terminal = fs::read(final_path).unwrap();
        let finished: serde_json::Value = serde_json::from_slice(&terminal).unwrap();
        assert_eq!(finished["attempt"]["outcome"], "cancelled_after_dispatch");
        assert_eq!(finished["attempt"]["dispatched"], true);
        let inventory = archive.inventory(1).unwrap();
        let row = &inventory["attempts"][0];
        let digest = super::super::transport::digest;
        assert_eq!(row["start_sha256"], digest(&start));
        assert_eq!(row["final_sha256"], digest(&terminal));
        assert_eq!(finished["start_sha256"], row["start_sha256"]);
        let ops = serde_json::json!([{"operation_id": "C-R01"}]);
        let index = serde_json::json!({
            "http_attempt_archive": inventory,
            "admitted_replay_requests": 1
        });
        let verify = super::super::acquisition_archive::verify_inventory;
        assert!(verify(&scratch.0, &index, ops.as_array().unwrap()).is_ok());
        let final_path = attempts.join("http-0001-final.json");
        fs::write(final_path, b"{}").unwrap();
        assert_eq!(
            verify(&scratch.0, &index, ops.as_array().unwrap()),
            Err("frozen replay HTTP receipt digest mismatch".into())
        );

        {
            let remaining = traffic.remaining.lock().unwrap();
            assert_eq!(remaining.requests, super::super::acquisition::STAGE_CAP - 1);
            assert_eq!(remaining.bytes, 0);
        }
        {
            let state = transport.state.lock().unwrap();
            assert_eq!(state.admitted, 1);
            assert_eq!(state.attempts.len(), 1);
            assert!(state.attempts[0].dispatched);
            assert_eq!(state.attempts[0].outcome, "cancelled_after_dispatch");
        }

        assert_eq!(
            other
                .exchange(Request::get(ARXIV).unwrap())
                .await
                .unwrap_err(),
            Error::WireBodyLimit
        );
        assert_eq!(other_inner.calls.load(Ordering::Relaxed), 0);
        assert_eq!(traffic.admitted_requests(), 1);
    }
}
