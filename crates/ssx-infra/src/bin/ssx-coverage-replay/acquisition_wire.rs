//! Read one admitted acquisition HTTP attempt while preserving raw evidence.

use super::owned_wire::{self, WireFailure};
use reqwest::{
    Client, Request, StatusCode, Url,
    header::{HeaderMap, HeaderValue},
};
use tokio::time::Instant;

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Failure {
    Deadline,
    Connect,
    Stream,
    Limit,
}

pub(super) struct ResponseHead {
    pub(super) status: StatusCode,
    pub(super) headers: HeaderMap,
    pub(super) url: Url,
}

#[derive(Default)]
pub(super) struct Attempt {
    pub(super) dispatched: bool,
    pub(super) response: Option<ResponseHead>,
    pub(super) complete: bool,
    pub(super) raw: Vec<u8>,
    pub(super) observed_bytes: usize,
    pub(super) failure: Option<Failure>,
}

pub(super) struct AcquisitionWire {
    client: Client,
    response_limit: usize,
    #[cfg(test)]
    test_loopback: Option<Url>,
}

impl AcquisitionWire {
    pub(super) fn registered(response_limit: usize) -> Result<Self, reqwest::Error> {
        Ok(Self {
            client: owned_wire::client_builder().build()?,
            response_limit,
            #[cfg(test)]
            test_loopback: None,
        })
    }

    #[cfg(test)]
    pub(super) fn with_test_client(client: Client, response_limit: usize) -> Self {
        Self {
            client,
            response_limit,
            test_loopback: None,
        }
    }

    #[cfg(test)]
    pub(super) fn with_test_loopback(mut self, url: Url) -> Self {
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        self.test_loopback = Some(url);
        self
    }

    #[cfg(test)]
    async fn exchange(&self, request: Request, deadline: Instant) -> Attempt {
        let mut attempt = Attempt::default();
        self.exchange_into(request, deadline, &mut attempt, |_| {})
            .await;
        attempt
    }

    /// Store progress in the caller's attempt so it survives cancellation of
    /// the future by the search operation. The caller owns terminal publication.
    pub(super) async fn exchange_into(
        &self,
        mut request: Request,
        deadline: Instant,
        attempt: &mut Attempt,
        on_dispatch: impl FnOnce(Instant),
    ) {
        if Instant::now() >= deadline {
            attempt.failure = Some(Failure::Deadline);
            return;
        }
        request
            .headers_mut()
            .entry(reqwest::header::ACCEPT_ENCODING)
            .or_insert(HeaderValue::from_static("gzip, deflate"));
        #[cfg(test)]
        if let Some(loopback) = &self.test_loopback {
            *request.url_mut() = loopback.clone();
        }
        let result = tokio::time::timeout_at(deadline, async {
            let sent_at = Instant::now();
            if sent_at >= deadline {
                return Err(Failure::Deadline);
            }
            on_dispatch(sent_at);
            attempt.dispatched = true;
            let mut response = self.client.execute(request).await.map_err(|error| {
                if error.is_timeout() {
                    Failure::Deadline
                } else {
                    Failure::Connect
                }
            })?;
            attempt.response = Some(ResponseHead {
                status: response.status(),
                headers: response.headers().clone(),
                url: response.url().clone(),
            });
            owned_wire::read_body(
                &mut response,
                self.response_limit,
                &mut attempt.raw,
                &mut attempt.observed_bytes,
            )
            .await
            .map_err(|error| match error {
                WireFailure::Stream => Failure::Stream,
                WireFailure::Limit => Failure::Limit,
            })
        })
        .await;
        attempt.failure = match result {
            Ok(result) if Instant::now() < deadline => result.err(),
            Ok(_) | Err(_) => Some(Failure::Deadline),
        };
        attempt.complete = attempt.failure.is_none();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    async fn fixture(limit: usize) -> (TcpListener, AcquisitionWire, Request) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let client = owned_wire::client_builder()
            .https_only(false)
            .build()
            .unwrap();
        let request = client.get(url).build().unwrap();
        (
            listener,
            AcquisitionWire::with_test_client(client, limit),
            request,
        )
    }

    async fn respond(listener: TcpListener, bytes: &[u8]) -> tokio::net::TcpStream {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
            assert!(request.len() < 4096);
        }
        stream.write_all(bytes).await.unwrap();
        stream
    }

    #[tokio::test]
    async fn registered_client_refuses_plaintext() {
        let (listener, _, request) = fixture(4).await;
        let wire = AcquisitionWire::registered(4).unwrap();
        let attempt = wire
            .exchange(request, Instant::now() + Duration::from_secs(5))
            .await;
        assert_eq!(attempt.failure, Some(Failure::Connect));
        assert!(attempt.response.is_none());
        assert!(
            tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn expired_attempt_never_sends() {
        let (listener, wire, request) = fixture(4).await;
        let attempt = wire.exchange(request, Instant::now()).await;
        assert_eq!(attempt.failure, Some(Failure::Deadline));
        assert!(!attempt.dispatched);
        assert!(attempt.response.is_none());
        assert!(
            tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn overflow_retains_response_head_and_only_one_extra_byte() {
        let (listener, wire, request) = fixture(4).await;
        let server = tokio::spawn(async move {
            respond(
                listener,
                b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 8\r\n\r\n12345678",
            )
            .await
            .shutdown()
            .await
            .unwrap();
        });
        let url = request.url().clone();
        let attempt = wire
            .exchange(request, Instant::now() + Duration::from_secs(5))
            .await;
        assert!(attempt.dispatched);
        assert_eq!(attempt.failure, Some(Failure::Limit));
        let head = attempt.response.unwrap();
        assert_eq!(head.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(head.url, url);
        assert_eq!(head.headers[reqwest::header::CONTENT_LENGTH], "8");
        assert_eq!(attempt.raw, b"12345");
        assert_eq!(attempt.observed_bytes, 8);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn deadline_drops_the_response_connection_and_retains_the_prefix() {
        let (listener, wire, request) = fixture(10).await;
        let server = tokio::spawn(async move {
            let mut stream =
                respond(listener, b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc").await;
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut byte = [0];
                assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
            })
            .await
            .expect("response connection remained open after the request deadline");
        });
        let attempt = wire
            .exchange(request, Instant::now() + Duration::from_secs(2))
            .await;
        assert!(attempt.dispatched);
        assert_eq!(attempt.failure, Some(Failure::Deadline));
        assert_eq!(attempt.response.unwrap().status, StatusCode::OK);
        assert_eq!(attempt.raw, b"abc");
        assert_eq!(attempt.observed_bytes, 3);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn operator_cancellation_leaves_progress_with_the_attempt_owner() {
        let (listener, wire, request) = fixture(10).await;
        let server = tokio::spawn(async move {
            let mut stream =
                respond(listener, b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc").await;
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
        });
        let mut attempt = Attempt::default();
        let outer = tokio::time::timeout(
            Duration::from_secs(2),
            wire.exchange_into(
                request,
                Instant::now() + Duration::from_secs(8),
                &mut attempt,
                |_| {},
            ),
        )
        .await;
        assert!(outer.is_err());
        assert!(attempt.dispatched);
        assert!(!attempt.complete);
        assert_eq!(attempt.response.unwrap().status, StatusCode::OK);
        assert_eq!(attempt.raw, b"abc");
        assert_eq!(attempt.observed_bytes, 3);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn incomplete_body_retains_received_prefix_and_status() {
        let (listener, wire, request) = fixture(10).await;
        let server = tokio::spawn(async move {
            respond(listener, b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc")
                .await
                .shutdown()
                .await
                .unwrap();
        });
        let attempt = wire
            .exchange(request, Instant::now() + Duration::from_secs(5))
            .await;
        assert!(attempt.dispatched);
        assert_eq!(attempt.failure, Some(Failure::Stream));
        assert_eq!(attempt.response.unwrap().status, StatusCode::OK);
        assert_eq!(attempt.raw, b"abc");
        assert_eq!(attempt.observed_bytes, 3);
        server.await.unwrap();
    }
}
