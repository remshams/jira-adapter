//! Test helpers for the Jira transport and the feature requests built on it.

use std::io::{self, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use httpmock::MockServer;
use url::Url;

use crate::config::Config;
use crate::jira::client::JiraClient;

// base64 of "jane@example.com:secret-token"
pub(crate) const AUTH_HEADER: &str = "Basic amFuZUBleGFtcGxlLmNvbTpzZWNyZXQtdG9rZW4=";

pub(crate) fn client(server: &MockServer) -> JiraClient {
    JiraClient::new(&Config {
        base_url: Url::parse(&server.base_url()).unwrap(),
        email: "jane@example.com".to_string(),
        api_token: "secret-token".to_string(),
    })
    .unwrap()
}

/// Starts a raw TCP server for one connection. It reads the request and
/// hands the stream to `respond`. Callers that need to stall keep the
/// thread detached so the test finishes through the client timeout.
pub(crate) fn raw_server(respond: impl FnOnce(TcpStream) + Send + 'static) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 4096];
        let _ = stream.read(&mut request);
        respond(stream);
    });
    addr
}

pub(crate) fn stalled_server() -> SocketAddr {
    raw_server(|_stream| thread::sleep(Duration::from_secs(10)))
}

pub(crate) fn short_timeout_client(addr: SocketAddr, request_timeout: Duration) -> JiraClient {
    JiraClient::with_timeouts(
        &Config {
            base_url: Url::parse(&format!("http://{addr}/")).unwrap(),
            email: "jane@example.com".to_string(),
            api_token: "secret-token".to_string(),
        },
        Duration::from_millis(50),
        request_timeout,
    )
    .unwrap()
}

pub(crate) fn assert_io_timeout(error: &io::Error) {
    let source = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
        .expect("the read error should wrap a reqwest error");
    assert!(source.is_timeout(), "{source:?}");
}
