//! The attachment metadata and content requests.

use reqwest::StatusCode;
use reqwest::blocking::Response;
use serde::Deserialize;

use crate::issue_key::IssueKey;
use crate::jira::attachment::Attachment;
use crate::jira::client::{JiraClient, JiraClientError, status_error};

/// The longest attachment ID jcli accepts from Jira.
pub(super) const MAX_ATTACHMENT_ID_BYTES: usize = 256;

#[derive(Debug, Deserialize)]
struct AttachmentIssue {
    fields: AttachmentFields,
}

#[derive(Debug, Deserialize)]
struct AttachmentFields {
    #[serde(default)]
    attachment: Vec<Attachment>,
}

impl JiraClient {
    pub(crate) fn attachments(
        &self,
        issue_key: &IssueKey,
    ) -> Result<Vec<Attachment>, JiraClientError> {
        let mut url = self.endpoint_url(&["rest", "api", "3", "issue", issue_key.as_str()])?;
        url.query_pairs_mut().append_pair("fields", "attachment");
        let issue: AttachmentIssue = self.get_bounded_metadata_json_url(url, "issue")?;
        Ok(issue.fields.attachment)
    }

    /// Returns a checked streaming response for one attachment.
    ///
    /// The attachment ID is appended as one encoded path segment. Jira-provided
    /// resource URLs are never accepted here.
    pub(crate) fn attachment_content(&self, id: &str) -> Result<Response, JiraClientError> {
        validate_attachment_id(id)?;
        let mut url = self.endpoint_url(&["rest", "api", "3", "attachment", "content", id])?;
        url.query_pairs_mut().append_pair("redirect", "false");

        let response = self.authenticated_attachment_get(url)?;
        let status = response.status();
        if status == StatusCode::OK {
            return Ok(response);
        }
        Err(status_error(status, "attachment content", |status| {
            JiraClientError::AttachmentStatus { status }
        }))
    }
}

fn validate_attachment_id(id: &str) -> Result<(), JiraClientError> {
    if id.is_empty() || id.len() > MAX_ATTACHMENT_ID_BYTES || matches!(id, "." | "..") {
        Err(JiraClientError::InvalidAttachmentId)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jira::client::MAX_METADATA_RESPONSE_BYTES;
    use crate::jira::test_support::{
        AUTH_HEADER, client, raw_server, short_timeout_client, stalled_server,
    };
    use httpmock::Method::GET;
    use httpmock::MockServer;
    use std::io::{Read, Write};
    use std::thread;
    use std::time::{Duration, Instant};

    pub(crate) fn assert_io_timeout(error: &std::io::Error) {
        let source = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
            .expect("the read error should wrap a reqwest error");
        assert!(source.is_timeout(), "{source:?}");
    }

    #[test]
    fn parses_only_the_modelled_attachment_metadata() {
        let issue: AttachmentIssue = serde_json::from_value(serde_json::json!({
            "fields": {
                "attachment": [{
                    "id": "opaque/id?value",
                    "filename": "report.pdf",
                    "size": 42,
                    "created": "2026-10-26T02:13:45.123+0100",
                    "mimeType": "application/pdf",
                    "content": "https://untrusted.example/content",
                    "self": "https://untrusted.example/metadata",
                    "thumbnail": "https://untrusted.example/thumbnail",
                    "author": {"displayName": "Ignored"}
                }]
            }
        }))
        .unwrap();

        assert_eq!(
            issue.fields.attachment,
            [Attachment {
                id: "opaque/id?value".to_string(),
                filename: "report.pdf".to_string(),
                size: 42,
                created: Some("2026-10-26T02:13:45.123+0100".to_string()),
                mime_type: Some("application/pdf".to_string()),
            }]
        );
    }

    #[test]
    fn defaults_a_missing_attachment_field_to_empty() {
        let issue: AttachmentIssue =
            serde_json::from_value(serde_json::json!({"fields": {}})).unwrap();

        assert!(issue.fields.attachment.is_empty());
    }

    #[test]
    fn attachment_metadata_uses_only_the_attachment_field() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/issue/ABC-123")
                .query_param("fields", "attachment")
                .query_param_count(r".*", r".*", 1)
                .header("Authorization", AUTH_HEADER);
            then.status(200).json_body(serde_json::json!({
                "fields": {"attachment": [{
                    "id": "a/b?c#d",
                    "filename": "report.pdf",
                    "size": 4,
                    "content": "https://ignored.example/content",
                    "self": "https://ignored.example/self",
                    "thumbnail": "https://ignored.example/thumbnail"
                }]}
            }));
        });

        let attachments = client(&server)
            .attachments(&"ABC-123".parse().unwrap())
            .unwrap();

        mock.assert_calls(1);
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].id, "a/b?c#d");
    }

    #[test]
    fn attachment_metadata_response_is_bounded_without_truncation() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET).path("/rest/api/3/issue/ABC-123");
            then.status(200)
                .body(vec![b' '; MAX_METADATA_RESPONSE_BYTES + 1]);
        });

        let error = client(&server)
            .attachments(&"ABC-123".parse().unwrap())
            .unwrap_err();

        mock.assert_calls(1);
        assert!(matches!(error, JiraClientError::MetadataTooLarge));
    }

    #[test]
    fn attachment_content_encodes_the_id_as_one_segment_and_has_one_query() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/attachment/content/a%2Fb%3Fc%23d")
                .query_param("redirect", "false")
                .query_param_count(r".*", r".*", 1)
                .header("Authorization", AUTH_HEADER)
                .header_missing("Range");
            then.status(200).body("data");
        });

        let response = client(&server).attachment_content("a/b?c#d").unwrap();

        mock.assert_calls(1);
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[test]
    fn attachment_ids_enforce_exact_boundaries_before_a_request() {
        let server = MockServer::start();
        let any_request = server.mock(|when, then| {
            when.method(GET);
            then.status(200);
        });
        let client = client(&server);

        for id in [".", ".."] {
            let error = client.attachment_content(id).unwrap_err();
            assert!(matches!(error, JiraClientError::InvalidAttachmentId));
            assert!(!error.to_string().contains(id));
        }
        let oversized_id = "a".repeat(MAX_ATTACHMENT_ID_BYTES + 1);
        assert!(matches!(
            client.attachment_content(&oversized_id).unwrap_err(),
            JiraClientError::InvalidAttachmentId
        ));
        any_request.assert_calls(0);

        let maximum_id = "a".repeat(256);
        assert_eq!(
            client.attachment_content(&maximum_id).unwrap().status(),
            StatusCode::OK
        );
        any_request.assert_calls(1);
    }

    #[test]
    fn attachment_content_rejects_partial_content_without_a_range_request() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/attachment/content/id")
                .query_param("redirect", "false");
            then.status(206).body("partial");
        });

        let error = client(&server).attachment_content("id").unwrap_err();

        mock.assert_calls(1);
        assert!(matches!(
            error,
            JiraClientError::AttachmentStatus { status: 206 }
        ));
    }

    #[test]
    fn content_redirects_are_not_followed_and_do_not_forward_auth() {
        let server = MockServer::start();
        let redirect = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/attachment/content/id")
                .query_param("redirect", "false")
                .header("Authorization", AUTH_HEADER);
            then.status(302).header("Location", "/untrusted-target");
        });
        let target = server.mock(|when, then| {
            when.method(GET).path("/untrusted-target");
            then.status(200).body("should not be read");
        });

        let error = client(&server).attachment_content("id").unwrap_err();

        redirect.assert_calls(1);
        target.assert_calls(0);
        assert!(matches!(
            error,
            JiraClientError::AttachmentStatus { status: 302 }
        ));
    }

    #[test]
    fn attachment_status_errors_do_not_echo_response_data() {
        let server = MockServer::start();
        let secret_body = "https://content.example/private\n\u{1b}[31mraw metadata";
        server.mock(|when, then| {
            when.method(GET);
            then.status(500).body(secret_body);
        });

        let error = client(&server).attachment_content("unsafe/id").unwrap_err();
        let rendered = error.to_string();

        assert_eq!(rendered, "attachment download failed (HTTP 500)");
        assert!(!rendered.contains("content.example"));
        assert!(!rendered.contains("unsafe/id"));
        assert!(!rendered.contains('\u{1b}'));
    }

    #[test]
    fn a_stalled_metadata_body_times_out() {
        let addr = raw_server(|mut stream| {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\n\r\n{\"fields\":")
                .unwrap();
            thread::sleep(Duration::from_secs(10));
        });
        let client = short_timeout_client(addr, Duration::from_millis(400));

        let started = Instant::now();
        let error = client.attachments(&"ABC-123".parse().unwrap()).unwrap_err();

        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the stalled body took {:?} to fail",
            started.elapsed()
        );
        match error {
            JiraClientError::MetadataRead { source } => assert_io_timeout(&source),
            other => panic!("expected a timeout, got {other:?}"),
        }
    }

    #[test]
    fn a_stalled_attachment_response_times_out() {
        let client = short_timeout_client(stalled_server(), Duration::from_millis(400));

        let started = Instant::now();
        let error = client.attachment_content("id").unwrap_err();

        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the stalled response took {:?} to fail",
            started.elapsed()
        );
        match error {
            JiraClientError::AttachmentHttp { source } => {
                assert!(source.is_timeout(), "{source:?}");
            }
            other => panic!("expected a timeout, got {other:?}"),
        }
    }

    #[test]
    fn a_stalled_attachment_body_times_out() {
        let addr = raw_server(|mut stream| {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nabcd")
                .unwrap();
            thread::sleep(Duration::from_secs(10));
        });
        let client = short_timeout_client(addr, Duration::from_millis(400));
        let mut response = client.attachment_content("id").unwrap();

        let started = Instant::now();
        let mut body = Vec::new();
        let error = response.read_to_end(&mut body).unwrap_err();

        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the stalled body took {:?} to fail",
            started.elapsed()
        );
        assert_eq!(body, b"abcd");
        assert_io_timeout(&error);
    }

    #[test]
    fn attachment_downloads_may_outlast_the_request_timeout_while_data_arrives() {
        // Eight one-byte chunks 150 ms apart take well over the 500 ms
        // timeout in total, but no single read waits that long.
        let request_timeout = Duration::from_millis(500);
        let addr = raw_server(|mut stream| {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n")
                .unwrap();
            for byte in b"abcdefgh" {
                thread::sleep(Duration::from_millis(150));
                stream.write_all(&[*byte]).unwrap();
                stream.flush().unwrap();
            }
        });
        let client = short_timeout_client(addr, request_timeout);

        let started = Instant::now();
        let mut response = client.attachment_content("id").unwrap();
        let mut body = Vec::new();
        response.read_to_end(&mut body).unwrap();

        assert_eq!(body, b"abcdefgh");
        assert!(
            started.elapsed() > request_timeout,
            "the download finished in {:?}, so it did not test the total time",
            started.elapsed()
        );
    }

    #[test]
    fn attachment_metadata_follows_redirects() {
        let server = MockServer::start();
        let metadata_redirect = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/issue/XYZ-789")
                .query_param("fields", "attachment");
            then.status(302).header("Location", "/redirected-metadata");
        });
        let metadata_target = server.mock(|when, then| {
            when.method(GET).path("/redirected-metadata");
            then.status(200)
                .json_body(serde_json::json!({"fields": {"attachment": []}}));
        });

        client(&server)
            .attachments(&"XYZ-789".parse().unwrap())
            .unwrap();

        metadata_redirect.assert_calls(1);
        metadata_target.assert_calls(1);
    }
}
