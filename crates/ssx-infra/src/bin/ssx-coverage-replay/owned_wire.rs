//! Read bounded wire bytes for operator-owned HTTP exchanges.

use reqwest::{Client, ClientBuilder, Response};

pub(super) fn client_builder() -> ClientBuilder {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .http1_only()
        .pool_max_idle_per_host(0)
        .no_gzip()
        .no_deflate()
        .no_brotli()
        .no_zstd()
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum WireFailure {
    Stream,
    Limit,
}

/// Stop on the first chunk crossing the limit. Keep at most one extra byte so
/// the receipt can independently prove overflow without retaining the rest.
pub(super) async fn read_body(
    response: &mut Response,
    limit: usize,
    raw: &mut Vec<u8>,
    observed: &mut usize,
) -> Result<(), WireFailure> {
    while let Some(chunk) = response.chunk().await.map_err(|_| WireFailure::Stream)? {
        *observed = observed.saturating_add(chunk.len());
        let available = limit.saturating_add(1).saturating_sub(raw.len());
        raw.extend_from_slice(&chunk[..available.min(chunk.len())]);
        if raw.len() > limit {
            return Err(WireFailure::Limit);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use reqwest::header::LOCATION;
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    async fn response(headers: &str, body: &[u8]) -> Response {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let data = [headers.as_bytes(), body].concat();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
                assert!(request.len() < 4096);
            }
            stream.write_all(&data).await.unwrap();
            stream.shutdown().await.unwrap();
        });
        let client = client_builder()
            .https_only(false)
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let result = client.get(format!("http://{addr}/")).send().await.unwrap();
        server.await.unwrap();
        result
    }

    #[tokio::test]
    async fn owned_wire_retains_encoded_response_without_following_redirect() {
        let mut response = response(
            "HTTP/1.1 302 Found\r\nLocation: /never-follow\r\nContent-Encoding: gzip\r\nContent-Length: 4\r\n\r\n",
            b"wire",
        )
        .await;
        assert_eq!(response.status().as_u16(), 302);
        assert_eq!(response.headers()[LOCATION], "/never-follow");
        let mut raw = Vec::new();
        let mut observed = 0;
        assert_eq!(
            read_body(&mut response, 4, &mut raw, &mut observed).await,
            Ok(())
        );
        assert_eq!(raw, b"wire");
        assert_eq!(observed, 4);
    }

    #[tokio::test]
    async fn owned_wire_retains_only_one_overflow_byte() {
        let mut response = response(
            "HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\n",
            b"abcdefghijkl",
        )
        .await;
        let mut raw = Vec::new();
        let mut observed = 0;
        assert_eq!(
            read_body(&mut response, 4, &mut raw, &mut observed).await,
            Err(WireFailure::Limit)
        );
        assert_eq!(raw, b"abcde");
        assert!(observed > 4 && observed <= 12);
    }
    #[tokio::test]
    async fn owned_wire_preserves_partial_bytes_on_stream_failure() {
        let mut response =
            response("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n", b"partial").await;
        let mut raw = Vec::new();
        let mut observed = 0;
        assert_eq!(
            read_body(&mut response, 10, &mut raw, &mut observed).await,
            Err(WireFailure::Stream)
        );
        assert_eq!(raw, b"partial");
        assert_eq!(observed, 7);
    }
}
