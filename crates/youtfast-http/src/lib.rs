//! Shared transport for unsigned public GETs. Call from blocking workers only.
//! The updater validates each redirect itself. No session headers or cookies.

use std::sync::LazyLock;
use std::time::Duration;

use reqwest::{Client, Response, redirect::Policy};

/// Reuse a single I/O driver across blocking workers and standalone callers.
/// A process-wide pool must not retain a connection tied to a short-lived runtime.
fn runtime() -> Option<&'static tokio::runtime::Runtime> {
    static IO: LazyLock<Option<tokio::runtime::Runtime>> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("public-http")
            .enable_all()
            .build()
            .ok()
    });
    IO.as_ref()
}

/// Public pools are separate from the OS-verified authenticated client.
pub fn client(timeout: Duration, read: Duration, redirects: Policy) -> Option<Client> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .ok()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(redirects)
        .referer(false)
        .pool_max_idle_per_host(8)
        .user_agent(concat!("youtfast/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(15).min(timeout))
        .read_timeout(read)
        .build()
        .ok()
}

/// Keep URLs and TLS details out of application diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Network,
    Invalid,
    TooLarge,
}

/// Issue a request on the public transport, without automatic status conversion.
pub fn send(request: reqwest::RequestBuilder) -> Result<Response, Failure> {
    runtime()
        .ok_or(Failure::Network)?
        .block_on(async { request.send().await })
        .map_err(|error| {
            if error.is_connect() || error.is_timeout() || error.is_request() {
                Failure::Network
            } else {
                Failure::Invalid
            }
        })
}

/// Metadata services share one no-redirect pool.
pub fn metadata(url: &str) -> Option<Response> {
    static CLIENT: LazyLock<Option<Client>> = LazyLock::new(|| {
        let timeout = Duration::from_secs(10);
        client(timeout, timeout, Policy::none())
    });
    send(CLIENT.as_ref()?.get(url)).ok()
}

/// Feed each chunk to a blocking consumer without buffering the entire file.
pub fn consume<E>(
    mut response: Response,
    read_error: E,
    mut write: impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    let Some(runtime) = runtime() else {
        return Err(read_error);
    };
    runtime.block_on(async {
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => write(&chunk)?,
                Ok(None) => return Ok(()),
                Err(_) => return Err(read_error),
            }
        }
    })
}

/// Reject an overlong body before copying the chunk that exceeds the limit.
pub fn bounded(response: Response, limit: u64) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    consume(response, Failure::Network, |chunk| {
        if bytes.len().saturating_add(chunk.len()) as u64 > limit {
            return Err(Failure::TooLarge);
        }
        bytes.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// Serves one plain HTTP response of `body_len` bytes per connection.
    fn serve(body_len: usize, connections: usize) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let address = listener.local_addr().expect("listener address");
        std::thread::spawn(move || {
            for stream in listener.incoming().take(connections) {
                let mut stream = stream.expect("accept test connection");
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&vec![b'x'; body_len]);
            }
        });
        format!("http://{address}/")
    }

    #[test]
    fn bounded_reads_accept_the_limit_and_reject_one_byte_more() {
        let url = serve(4096, 2);
        let client = client(
            Duration::from_secs(5),
            Duration::from_secs(5),
            Policy::none(),
        )
        .expect("public client");
        let exact = send(client.get(&url)).expect("first response");
        assert_eq!(bounded(exact, 4096).map(|bytes| bytes.len()), Ok(4096));
        let over = send(client.get(&url)).expect("second response");
        assert_eq!(bounded(over, 4095), Err(Failure::TooLarge));
    }

    #[test]
    fn unreachable_hosts_are_network_failures_without_details() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}/", listener.local_addr().expect("address"));
        drop(listener);
        let client = client(
            Duration::from_secs(5),
            Duration::from_secs(5),
            Policy::none(),
        )
        .expect("public client");
        assert_eq!(send(client.get(&url)).err(), Some(Failure::Network));
    }
}
