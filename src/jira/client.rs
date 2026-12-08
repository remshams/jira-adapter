use std::collections::BTreeMap;
use std::io::{self, Read};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;
use serde::de::DeserializeOwned;
use thiserror::Error;
use url::Url;

use crate::config::Config;
use crate::jira::account::Account;
use crate::output::terminal_field;

const USER_AGENT: &str = concat!("jcli/", env!("CARGO_PKG_VERSION"));
pub(crate) const MAX_METADATA_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Jira error bodies are short JSON documents; anything larger is not one.
pub(crate) const MAX_ERROR_RESPONSE_BYTES: usize = 64 * 1024;
/// Stops a connection attempt to an unreachable Jira endpoint early.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// reqwest's blocking client applies this timeout to sending the request and
/// receiving the response headers, and then separately to each read call on
/// a streamed body. It limits idle time, not total time: an attachment
/// download keeps going as long as data keeps arriving, while a server that
/// sends nothing for this long fails the request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum JiraClientError {
    #[error("failed to build request URL")]
    InvalidUrl,
    #[error("HTTP request failed")]
    Http {
        #[source]
        source: reqwest::Error,
    },
    #[error("attachment HTTP request failed")]
    AttachmentHttp {
        #[source]
        source: reqwest::Error,
    },
    #[error("Jira metadata response could not be read")]
    MetadataRead {
        #[source]
        source: io::Error,
    },
    #[error("Jira metadata response exceeds the safety limit")]
    MetadataTooLarge,
    #[error("Jira metadata response is invalid")]
    MetadataJson {
        #[source]
        source: serde_json::Error,
    },
    #[error("Jira returned an unsafe attachment ID")]
    InvalidAttachmentId,
    #[error("authentication failed (401): check JIRA_EMAIL and JIRA_API_TOKEN")]
    Unauthorized,
    #[error("forbidden (403): the account lacks permission for this operation")]
    Forbidden,
    #[error("not found (404): {0}")]
    NotFound(&'static str),
    #[error("rate limited by Jira (429): try again later")]
    RateLimited,
    #[error("Jira API error (HTTP {status})")]
    Api { status: u16 },
    #[error("invalid JQL query (400): {0}")]
    InvalidJql(String),
    #[error("attachment download failed (HTTP {status})")]
    AttachmentStatus { status: u16 },
}

impl JiraClientError {
    fn http(source: reqwest::Error) -> Self {
        Self::Http { source }
    }
}

/// Blocking, GET-only client for the Jira Cloud REST API v3.
///
/// There is deliberately no method here that sends another HTTP verb; making
/// jcli writable later means consciously extending this type.
pub struct JiraClient {
    http: Client,
    attachment_http: Client,
    base_url: Url,
    email: String,
    api_token: String,
}

impl JiraClient {
    pub fn new(config: &Config) -> Result<Self, JiraClientError> {
        Self::build(config, CONNECT_TIMEOUT, REQUEST_TIMEOUT)
    }

    #[cfg(test)]
    pub(crate) fn with_timeouts(
        config: &Config,
        connect_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Self, JiraClientError> {
        Self::build(config, connect_timeout, request_timeout)
    }

    fn build(
        config: &Config,
        connect_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Self, JiraClientError> {
        let http = Client::builder()
            .user_agent(USER_AGENT)
            .referer(false)
            .redirect(same_origin_redirect_policy())
            .connect_timeout(connect_timeout)
            .timeout(request_timeout)
            .build()
            .map_err(JiraClientError::http)?;
        let attachment_http = Client::builder()
            .user_agent(USER_AGENT)
            .referer(false)
            .redirect(Policy::none())
            .connect_timeout(connect_timeout)
            .timeout(request_timeout)
            .build()
            .map_err(JiraClientError::http)?;
        Ok(JiraClient {
            http,
            attachment_http,
            base_url: config.base_url.clone(),
            email: config.email.clone(),
            api_token: config.api_token.clone(),
        })
    }

    /// Who am I? Smoke-tests authentication against `/rest/api/3/myself`.
    pub fn myself(&self) -> Result<Account, JiraClientError> {
        let url = self.endpoint_url(&["rest", "api", "3", "myself"])?;
        self.get_json_url(url, "account")
    }

    /// Sends an authenticated GET to `segments` below the configured base
    /// URL, with `query` appended in order. Feature requests reach Jira only
    /// through this method, [`Self::get_metadata_json`] and
    /// [`Self::get_attachment`], so every request stays on the configured
    /// origin.
    pub(crate) fn get(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<Response, JiraClientError> {
        let url = self.request_url(segments, query)?;
        self.authenticated_get(url)
    }

    /// Like [`Self::get`], then checks the status and reads the JSON body
    /// within the metadata response limit.
    pub(crate) fn get_metadata_json<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
        error_resource: &'static str,
    ) -> Result<T, JiraClientError> {
        let response = self.get(segments, query)?;
        Self::bounded_metadata_json(response, error_resource)
    }

    /// Sends an authenticated GET for attachment content. This client
    /// follows no redirects, so the credentials never leave the configured
    /// origin.
    pub(crate) fn get_attachment(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<Response, JiraClientError> {
        let url = self.request_url(segments, query)?;
        self.attachment_http
            .get(url)
            .basic_auth(&self.email, Some(&self.api_token))
            .send()
            .map_err(|source| JiraClientError::AttachmentHttp { source })
    }

    fn request_url(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<Url, JiraClientError> {
        let mut url = self.endpoint_url(segments)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    fn endpoint_url(&self, segments: &[&str]) -> Result<Url, JiraClientError> {
        let mut url = self.base_url.clone();
        url.set_query(None);
        url.set_fragment(None);
        let mut path = url
            .path_segments_mut()
            .map_err(|_| JiraClientError::InvalidUrl)?;
        path.pop_if_empty();
        for segment in segments {
            path.push(segment);
        }
        drop(path);
        Ok(url)
    }

    fn get_json_url<T: DeserializeOwned>(
        &self,
        url: Url,
        error_resource: &'static str,
    ) -> Result<T, JiraClientError> {
        let response = self.authenticated_get(url)?;
        let response = Self::check_json_response(response, error_resource)?;
        response.json().map_err(JiraClientError::http)
    }

    pub(crate) fn bounded_metadata_json<T: DeserializeOwned>(
        response: Response,
        error_resource: &'static str,
    ) -> Result<T, JiraClientError> {
        let response = Self::check_json_response(response, error_resource)?;
        if content_length_exceeds(response.content_length(), MAX_METADATA_RESPONSE_BYTES) {
            return Err(JiraClientError::MetadataTooLarge);
        }

        let body = read_bounded_body(response, MAX_METADATA_RESPONSE_BYTES)?;
        serde_json::from_slice(&body).map_err(|source| JiraClientError::MetadataJson { source })
    }

    fn check_json_response(
        response: Response,
        error_resource: &'static str,
    ) -> Result<Response, JiraClientError> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        Err(status_error(status, error_resource, |status| {
            JiraClientError::Api { status }
        }))
    }

    /// Reads Jira's error collection from an error `response` and joins its
    /// messages into one terminal-safe line, with the request credentials
    /// redacted. Returns `None` for a body that is too large, unreadable,
    /// not an error collection, or without messages.
    pub(crate) fn error_messages(&self, response: Response) -> Option<String> {
        error_collection_messages(response, &self.credential_values())
    }

    /// The request credentials as they could appear in a reflected error
    /// body: the Basic authorization value, its base64 part, and the API
    /// token. The full header value comes first so it is redacted whole.
    /// The email alone is not a secret and legitimately appears in JQL.
    fn credential_values(&self) -> [String; 3] {
        let encoded = BASE64_STANDARD.encode(format!("{}:{}", self.email, self.api_token));
        [format!("Basic {encoded}"), encoded, self.api_token.clone()]
    }

    fn authenticated_get(&self, url: Url) -> Result<Response, JiraClientError> {
        self.http
            .get(url)
            .basic_auth(&self.email, Some(&self.api_token))
            .send()
            .map_err(JiraClientError::http)
    }
}

/// Maps the failure statuses shared by all Jira endpoints. `NotFound` names
/// `resource`, and any other status becomes the error built by `other`.
pub(crate) fn status_error(
    status: StatusCode,
    resource: &'static str,
    other: fn(u16) -> JiraClientError,
) -> JiraClientError {
    match status {
        StatusCode::UNAUTHORIZED => JiraClientError::Unauthorized,
        StatusCode::FORBIDDEN => JiraClientError::Forbidden,
        StatusCode::NOT_FOUND => JiraClientError::NotFound(resource),
        StatusCode::TOO_MANY_REQUESTS => JiraClientError::RateLimited,
        status => other(status.as_u16()),
    }
}

/// Jira's error body: general messages plus messages keyed by field.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ErrorCollection {
    error_messages: Option<Vec<String>>,
    errors: Option<BTreeMap<String, String>>,
}

/// Joins the messages of Jira's error collection into one line. Occurrences
/// of `credentials` in field names and messages become `[REDACTED]`.
fn error_collection_messages(response: Response, credentials: &[String]) -> Option<String> {
    if content_length_exceeds(response.content_length(), MAX_ERROR_RESPONSE_BYTES) {
        return None;
    }
    let body = read_bounded_body(response, MAX_ERROR_RESPONSE_BYTES).ok()?;
    let collection: ErrorCollection = serde_json::from_slice(&body).ok()?;
    let field_messages = collection
        .errors
        .into_iter()
        .flatten()
        .filter_map(|(field, message)| {
            let message = error_line(&message, credentials)?;
            let field = error_line(&field, credentials).unwrap_or_default();
            Some(format!("{field}: {message}"))
        });
    let messages: Vec<String> = collection
        .error_messages
        .into_iter()
        .flatten()
        .filter_map(|message| error_line(&message, credentials))
        .chain(field_messages)
        .collect();
    (!messages.is_empty()).then(|| messages.join("; "))
}

/// One terminal-safe piece of a Jira error with `credentials` redacted, or
/// `None` when nothing visible remains. Redaction runs after sanitizing so
/// control characters inside a credential cannot hide it.
fn error_line(text: &str, credentials: &[String]) -> Option<String> {
    let line = terminal_field(Some(text), "").trim().to_owned();
    let line = credentials.iter().fold(line, |line, credential| {
        line.replace(credential.as_str(), "[REDACTED]")
    });
    (!line.is_empty()).then_some(line)
}

fn same_origin_redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        let same_origin = attempt
            .previous()
            .first()
            .is_some_and(|original| urls_have_same_origin(original, attempt.url()));
        if !same_origin {
            attempt.stop()
        } else if attempt.previous().len() >= 10 {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}

fn urls_have_same_origin(first: &Url, second: &Url) -> bool {
    first.scheme() == second.scheme()
        && first.host_str() == second.host_str()
        && first.port_or_known_default() == second.port_or_known_default()
}

fn content_length_exceeds(content_length: Option<u64>, limit: usize) -> bool {
    content_length.is_some_and(|length| length > limit as u64)
}

fn read_bounded_body(mut reader: impl Read, limit: usize) -> Result<Vec<u8>, JiraClientError> {
    let mut body = Vec::new();
    reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|source| JiraClientError::MetadataRead { source })?;
    if body.len() > limit {
        return Err(JiraClientError::MetadataTooLarge);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jira::test_support::{AUTH_HEADER, client, short_timeout_client, stalled_server};
    use httpmock::Method::GET;
    use httpmock::MockServer;
    use std::time::Instant;

    #[test]
    fn metadata_limit_matches_the_response_contract() {
        assert_eq!(MAX_METADATA_RESPONSE_BYTES, 16_777_216);
    }

    #[test]
    fn content_length_limit_accepts_the_boundary() {
        assert!(!content_length_exceeds(None, 20));
        assert!(!content_length_exceeds(Some(20), 20));
        assert!(content_length_exceeds(Some(21), 20));
    }

    #[test]
    fn myself_sends_basic_auth_and_parses_the_account() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/myself")
                .header("Authorization", AUTH_HEADER);
            then.status(200).json_body(serde_json::json!({
                "accountId": "5b10a2844c20165700ede21g",
                "displayName": "Jane Doe",
                "emailAddress": "jane@example.com"
            }));
        });

        let account = client(&server).myself().unwrap();

        mock.assert();
        assert_eq!(account.account_id, "5b10a2844c20165700ede21g");
        assert_eq!(account.display_name.as_deref(), Some("Jane Doe"));
        assert_eq!(account.email_address.as_deref(), Some("jane@example.com"));
    }

    #[test]
    fn metadata_reader_enforces_the_exact_boundary_without_truncation() {
        let exact = read_bounded_body(
            std::io::Cursor::new(vec![b' '; MAX_METADATA_RESPONSE_BYTES]),
            MAX_METADATA_RESPONSE_BYTES,
        )
        .unwrap();
        assert_eq!(exact.len(), 16_777_216);

        let error = read_bounded_body(
            std::io::Cursor::new(vec![b' '; MAX_METADATA_RESPONSE_BYTES + 1]),
            MAX_METADATA_RESPONSE_BYTES,
        )
        .unwrap_err();
        assert!(matches!(error, JiraClientError::MetadataTooLarge));
    }

    #[test]
    fn json_endpoints_follow_redirects() {
        let server = MockServer::start();
        let myself_redirect = server.mock(|when, then| {
            when.method(GET).path("/rest/api/3/myself");
            then.status(302).header("Location", "/redirected-myself");
        });
        let myself_target = server.mock(|when, then| {
            when.method(GET).path("/redirected-myself");
            then.status(200).json_body(serde_json::json!({
                "accountId": "account-id",
                "displayName": "Jane"
            }));
        });

        client(&server).myself().unwrap();

        myself_redirect.assert_calls(1);
        myself_target.assert_calls(1);
    }

    #[test]
    fn json_endpoints_reject_cross_origin_redirects() {
        let source = MockServer::start();
        let target = MockServer::start();
        let redirect = source.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/myself")
                .header("Authorization", AUTH_HEADER);
            then.status(302)
                .header("Location", format!("{}/target", target.base_url()));
        });
        let redirected_target = target.mock(|when, then| {
            when.method(GET).path("/target");
            then.status(200).json_body(serde_json::json!({
                "accountId": "should-not-be-read"
            }));
        });

        let error = client(&source).myself().unwrap_err();

        redirect.assert_calls(1);
        redirected_target.assert_calls(0);
        assert!(matches!(error, JiraClientError::Api { status: 302 }));
    }

    #[test]
    fn appends_api_segments_to_a_base_url_with_a_path_prefix() {
        let mut config = Config {
            base_url: Url::parse("https://example.com/jira").unwrap(),
            email: "jane@example.com".to_string(),
            api_token: "token".to_string(),
        };
        config.base_url.set_path("/jira/");
        let client = JiraClient::new(&config).unwrap();
        let url = client
            .endpoint_url(&["rest", "api", "3", "attachment", "content", "a/b"])
            .unwrap();
        assert_eq!(
            url.as_str(),
            "https://example.com/jira/rest/api/3/attachment/content/a%2Fb"
        );
    }

    #[test]
    fn endpoint_builder_discards_base_query_and_fragment() {
        let config = Config {
            base_url: Url::parse("https://example.com/jira/?unsafe=1#fragment").unwrap(),
            email: "jane@example.com".to_string(),
            api_token: "token".to_string(),
        };
        let client = JiraClient::new(&config).unwrap();
        let url = client
            .endpoint_url(&["rest", "api", "3", "myself"])
            .unwrap();

        assert_eq!(url.as_str(), "https://example.com/jira/rest/api/3/myself");
    }

    #[test]
    fn maps_401_to_unauthorized() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET);
            then.status(401);
        });

        let err = client(&server).myself().unwrap_err();
        assert!(matches!(err, JiraClientError::Unauthorized));
    }

    #[test]
    fn maps_403_to_forbidden() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET);
            then.status(403);
        });

        let err = client(&server).myself().unwrap_err();
        assert!(matches!(err, JiraClientError::Forbidden));
    }

    #[test]
    fn maps_404_to_not_found_with_a_safe_resource_name() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET);
            then.status(404);
        });

        let err = client(&server).myself().unwrap_err();
        match err {
            JiraClientError::NotFound(resource) => assert_eq!(resource, "account"),
            other => panic!("expected NotFound, got: {other}"),
        }
    }

    #[test]
    fn maps_429_to_rate_limited() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET);
            then.status(429);
        });

        let err = client(&server).myself().unwrap_err();
        assert!(matches!(err, JiraClientError::RateLimited));
    }

    #[test]
    fn maps_500_to_a_status_only_api_error() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET);
            then.status(500)
                .body("secret-token\n\u{1b}[31m untrusted response data");
        });

        let error = client(&server).myself().unwrap_err();

        assert!(matches!(error, JiraClientError::Api { status: 500 }));
        assert_eq!(error.to_string(), "Jira API error (HTTP 500)");
    }

    #[test]
    fn timeouts_match_the_documented_values() {
        assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(10));
        assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(30));
    }

    #[test]
    fn a_stalled_json_response_times_out() {
        let client = short_timeout_client(stalled_server(), Duration::from_millis(400));

        let started = Instant::now();
        let error = client.myself().unwrap_err();

        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the stalled response took {:?} to fail",
            started.elapsed()
        );
        match error {
            JiraClientError::Http { source } => assert!(source.is_timeout(), "{source:?}"),
            other => panic!("expected a timeout, got {other:?}"),
        }
    }

    #[test]
    fn error_body_limit_matches_the_response_contract() {
        assert_eq!(MAX_ERROR_RESPONSE_BYTES, 65_536);
    }

    #[test]
    fn other_endpoints_keep_generic_400_errors() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET);
            then.status(400)
                .json_body(serde_json::json!({"errorMessages": ["Field does not exist"]}));
        });

        let error = client(&server).myself().unwrap_err();

        assert!(matches!(error, JiraClientError::Api { status: 400 }));
    }

    #[test]
    fn error_messages_join_jira_errors_and_redact_credentials() {
        let encoded = AUTH_HEADER.strip_prefix("Basic ").unwrap();
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/rest/api/3/myself");
            then.status(400).json_body(serde_json::json!({
                "errorMessages": [format!("header {AUTH_HEADER} and {encoded}")],
                "errors": {"field": "token secret-token"}
            }));
        });
        let client = client(&server);

        let response = client.get(&["rest", "api", "3", "myself"], &[]).unwrap();

        assert_eq!(
            client.error_messages(response).as_deref(),
            Some("header [REDACTED] and [REDACTED]; field: token [REDACTED]")
        );
    }

    #[test]
    fn request_urls_stay_below_the_base_url_and_keep_the_query_order() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/issue/a%2Fb")
                .query_param("first", "1 2")
                .query_param("second", "&");
            then.status(200);
        });
        let client = client(&server);

        let url = client
            .request_url(
                &["rest", "api", "3", "issue", "a/b"],
                &[("first", "1 2"), ("second", "&")],
            )
            .unwrap();
        client
            .get(
                &["rest", "api", "3", "issue", "a/b"],
                &[("first", "1 2"), ("second", "&")],
            )
            .unwrap();

        assert_eq!(url.query(), Some("first=1+2&second=%26"));
        assert_eq!(client.request_url(&["rest"], &[]).unwrap().query(), None);
        mock.assert_calls(1);
    }
}
