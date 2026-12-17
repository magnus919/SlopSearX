//! The owned transport for an independently qualified source-capture endpoint.
use super::{
    capture_artifacts::ArchivedResponse,
    capture_authority::CandidateEndpoints,
    capture_body::{BodyFailure, ContentEncoding, verified_body},
    capture_schedule::MAX_RESPONSE_BYTES,
    owned_wire::{self, WireFailure},
};
use reqwest::{
    Certificate, Client, RequestBuilder,
    header::{ACCEPT, ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE, HeaderValue},
};
use std::time::Duration;

pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const MAX_REQUEST_BYTES: usize = 16_384;
const MAX_TOKEN_CHARS: usize = 8_192;

pub(super) trait CaptureTransport {
    async fn health(&self, endpoints: &CandidateEndpoints, timeout: Duration) -> CapturedExchange;

    async fn scrape(
        &self,
        endpoints: &CandidateEndpoints,
        body: &[u8],
        timeout: Duration,
    ) -> Result<CapturedExchange, &'static str>;
}

pub(super) struct OwnedCaptureHttp<'a> {
    client: Client,
    token: Option<&'a str>,
    authorization: Option<HeaderValue>,
}

pub(super) struct CapturedExchange {
    status: Option<u16>,
    raw: Vec<u8>,
    decoded: Option<String>,
    failure: Option<&'static str>,
    pub(super) observed_bytes: usize,
    pub(super) encoding: Option<&'static str>,
    pub(super) timeout: Duration,
}

impl CapturedExchange {
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn fixture(response: Result<(u16, &str), &'static str>, timeout: Duration) -> Self {
        match response {
            Ok((status, body)) => Self {
                status: Some(status),
                raw: body.as_bytes().to_vec(),
                decoded: Some(body.into()),
                failure: None,
                observed_bytes: body.len(),
                encoding: Some("identity"),
                timeout,
            },
            Err(failure) => Self {
                status: None,
                raw: Vec::new(),
                decoded: None,
                failure: Some(failure),
                observed_bytes: 0,
                encoding: None,
                timeout,
            },
        }
    }

    pub(super) fn response(&self) -> Result<(u16, &str), &'static str> {
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        Ok((
            self.status.ok_or("transport-failure")?,
            self.decoded.as_deref().ok_or("transport-failure")?,
        ))
    }

    pub(super) fn archive(&self) -> ArchivedResponse<'_> {
        let complete = self.failure.is_none();
        let status = match self.failure {
            None if self.status.is_some_and(|code| (200..300).contains(&code)) => "complete",
            None => "http-failure",
            Some("capture-response-byte-cap") => "response-byte-cap",
            Some("capture-decoded-response-byte-cap") => "decoded-response-byte-cap",
            Some("credential-reflection-suppressed") => "credential-reflection-suppressed",
            Some(_) => "transport-failure",
        };
        ArchivedResponse {
            complete,
            status,
            http_status: self.status,
            body: &self.raw,
        }
    }
}

pub(super) const MAX_CA_BYTES: usize = 262_144;

pub(super) fn scoped_roots(bytes: &[u8]) -> Result<Vec<Certificate>, &'static str> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    if bytes.is_empty() || bytes.len() > MAX_CA_BYTES || !bytes.is_ascii() {
        return Err("capture CA bundle exceeds its bound or is invalid");
    }
    let mut remaining = std::str::from_utf8(bytes)
        .map_err(|_| "capture CA bundle invalid")?
        .trim_ascii();
    while !remaining.is_empty() {
        let (body, tail) = remaining
            .strip_prefix(BEGIN)
            .and_then(|rest| rest.split_once(END))
            .ok_or("capture CA bundle contains material other than certificates")?;
        if body.trim_ascii().is_empty()
            || !body.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || byte.is_ascii_whitespace() || b"+/=".contains(&byte)
            })
        {
            return Err("capture CA bundle certificate encoding invalid");
        }
        remaining = tail.trim_ascii_start();
    }
    let roots = Certificate::from_pem_bundle(bytes).map_err(|_| "capture CA bundle invalid")?;
    if roots.is_empty() {
        return Err("capture CA bundle is empty");
    }
    Ok(roots)
}

impl<'a> OwnedCaptureHttp<'a> {
    pub(super) fn new(
        token: Option<&'a str>,
        ca_bundle: Option<&[u8]>,
    ) -> Result<Self, &'static str> {
        let authorization = token
            .map(|value| {
                if value.is_empty()
                    || value.chars().count() > MAX_TOKEN_CHARS
                    || value.bytes().any(|byte| byte < b'!' || byte == 0x7f)
                {
                    return Err("capture operator token invalid");
                }
                let mut header = HeaderValue::from_str(&format!("Bearer {value}"))
                    .map_err(|_| "capture operator token invalid")?;
                header.set_sensitive(true);
                Ok(header)
            })
            .transpose()?;
        let mut builder = owned_wire::client_builder();
        if let Some(bytes) = ca_bundle {
            builder = builder.tls_certs_only(scoped_roots(bytes)?);
        }
        let client = builder
            .build()
            .map_err(|_| "capture HTTPS client could not be initialized")?;
        Ok(Self {
            client,
            token,
            authorization,
        })
    }
}

impl CaptureTransport for OwnedCaptureHttp<'_> {
    async fn health(&self, endpoints: &CandidateEndpoints, timeout: Duration) -> CapturedExchange {
        self.dispatch(self.client.get(endpoints.health.clone()), timeout)
            .await
    }

    async fn scrape(
        &self,
        endpoints: &CandidateEndpoints,
        body: &[u8],
        timeout: Duration,
    ) -> Result<CapturedExchange, &'static str> {
        if body.is_empty() || body.len() > MAX_REQUEST_BYTES {
            return Err("capture request body size invalid");
        }
        let request = self
            .client
            .post(endpoints.scrape.clone())
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_vec());
        Ok(self.dispatch(request, timeout).await)
    }
}

impl OwnedCaptureHttp<'_> {
    async fn dispatch(&self, request: RequestBuilder, timeout: Duration) -> CapturedExchange {
        let timeout = timeout.min(REQUEST_TIMEOUT);
        let mut exchange = CapturedExchange {
            status: None,
            raw: Vec::new(),
            decoded: None,
            failure: None,
            observed_bytes: 0,
            encoding: None,
            timeout,
        };
        let mut request = request
            .header(ACCEPT, "application/json")
            .header(ACCEPT_ENCODING, "gzip, deflate, identity");
        if let Some(header) = &self.authorization {
            request = request.header(AUTHORIZATION, header.clone());
        }
        let failure =
            match tokio::time::timeout(timeout, self.receive(request, &mut exchange)).await {
                Ok(result) => result.err(),
                Err(_) => Some("capture-request-timeout"),
            };
        if let Some(cause) = failure {
            // Incomplete encoded data cannot prove that an operator token was
            // absent from the decoded body. Retain the count, but omit the body.
            if self.token.is_some() || cause != BodyFailure::EncodedLimit.code() {
                exchange.raw.clear();
            }
            exchange.failure = Some(cause);
        }
        exchange
    }

    async fn receive(
        &self,
        request: RequestBuilder,
        exchange: &mut CapturedExchange,
    ) -> Result<(), &'static str> {
        let mut response = request.send().await.map_err(|_| "transport-failure")?;
        let status = response.status().as_u16();
        exchange.status = Some(status);
        let encodings = response.headers().get_all(CONTENT_ENCODING);
        let mut headers = encodings.iter();
        let encoding = ContentEncoding::parse(
            headers
                .next()
                .map(|header| {
                    header
                        .to_str()
                        .map_err(|_| BodyFailure::UnsupportedEncoding.code())
                })
                .transpose()?,
        )
        .map_err(BodyFailure::code)?;
        if headers.next().is_some() {
            return Err(BodyFailure::UnsupportedEncoding.code());
        }
        exchange.encoding = Some(encoding.name());
        owned_wire::read_body(
            &mut response,
            MAX_RESPONSE_BYTES,
            &mut exchange.raw,
            &mut exchange.observed_bytes,
        )
        .await
        .map_err(|error| match error {
            WireFailure::Stream => "transport-failure",
            WireFailure::Limit => {
                exchange.raw.truncate(MAX_RESPONSE_BYTES);
                BodyFailure::EncodedLimit.code()
            }
        })?;
        let decoded =
            verified_body(&exchange.raw, encoding, self.token).map_err(BodyFailure::code)?;
        exchange.decoded = Some(if (200..300).contains(&status) {
            std::str::from_utf8(&decoded)
                .map_err(|_| "capture-response-utf8-invalid")?
                .to_owned()
        } else {
            String::new()
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::digest;

    #[tokio::test]
    async fn owned_transport_rejects_unrepresentable_input_before_dispatch() {
        let invalid = OwnedCaptureHttp::new(Some("not a header value"), None);
        assert!(invalid.is_err());
        let valid = OwnedCaptureHttp::new(Some("synthetic-credential"), None).unwrap();
        assert!(valid.authorization.as_ref().unwrap().is_sensitive());
        let url = "https://scraper.example";
        let endpoints = CandidateEndpoints::verify(url, &digest(url.as_bytes())).unwrap();
        let oversized = vec![b'x'; MAX_REQUEST_BYTES + 1];
        assert!(
            valid
                .scrape(&endpoints, &oversized, REQUEST_TIMEOUT)
                .await
                .is_err()
        );
    }

    #[test]
    fn captured_exchange_archives_wire_bytes_and_projects_only_decoded_content() {
        let exchange = CapturedExchange {
            status: Some(200),
            raw: vec![0x1f, 0x8b, 0x08],
            decoded: Some(String::from("{\"success\":true}")),
            failure: None,
            observed_bytes: 3,
            encoding: Some("gzip"),
            timeout: REQUEST_TIMEOUT,
        };
        assert_eq!(exchange.response().unwrap(), (200, "{\"success\":true}"));
        let archived = exchange.archive();
        assert!(archived.complete);
        assert_eq!(archived.status, "complete");
        assert_eq!(archived.http_status, Some(200));
        assert_eq!(archived.body, &[0x1f, 0x8b, 0x08]);
    }

    #[test]
    fn capture_ca_bundle_refuses_private_and_non_certificate_material() {
        for invalid in [
            &b""[..],
            &b"-----BEGIN PRIVATE KEY-----\nZm9v\n-----END PRIVATE KEY-----"[..],
            &b"-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----"[..],
            &b"-----BEGIN CERTIFICATE-----\n?\n-----END CERTIFICATE-----"[..],
            &b"-----BEGIN CERTIFICATE-----\nZm9v\n-----END CERTIFICATE-----\nextra material"[..],
        ] {
            assert!(scoped_roots(invalid).is_err());
        }
        assert!(scoped_roots(&vec![b'A'; MAX_CA_BYTES + 1]).is_err());
    }
}
