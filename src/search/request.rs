//! The JQL search request and its paging.

use reqwest::StatusCode;

use crate::jira::client::{JiraClient, JiraClientError};
use crate::search::model::{SearchPage, SearchResults};

const SEARCH_FIELDS: &str = "summary,status,issuetype,created,updated,labels";
/// The most issues jcli asks Jira for in one search request.
const SEARCH_PAGE_SIZE: usize = 100;

impl JiraClient {
    /// Runs a JQL search and returns at most `limit` issues in Jira's order.
    /// Each request asks for up to 100 issues and passes the previous page's
    /// `nextPageToken`. Paging stops once `limit` issues are collected, when
    /// a page is the last one, has no token, or adds no issues; the last
    /// rule ends a server that keeps handing out tokens for empty pages. The
    /// query is passed to Jira unchanged; a failed page fails the whole search.
    pub(crate) fn search_issues(
        &self,
        jql: &str,
        limit: u32,
    ) -> Result<SearchResults, JiraClientError> {
        let limit = limit as usize;
        let mut issues = Vec::new();
        let mut token = None;
        loop {
            let max_results = (limit - issues.len()).min(SEARCH_PAGE_SIZE);
            let page = self.search_page(jql, max_results, token.as_deref())?;
            let last = is_final_page(&page);
            issues.extend(page.issues.unwrap_or_default());
            token = page.next_page_token;
            if last || issues.len() >= limit {
                return Ok(SearchResults {
                    issues,
                    is_last: page.is_last,
                });
            }
        }
    }

    /// Fetches one search page. A 400 response carries Jira's explanation of
    /// the rejected query; see [`JiraClient::error_messages`].
    fn search_page(
        &self,
        jql: &str,
        max_results: usize,
        token: Option<&str>,
    ) -> Result<SearchPage, JiraClientError> {
        let mut url = self.endpoint_url(&["rest", "api", "3", "search", "jql"])?;
        let mut query = url.query_pairs_mut();
        query
            .append_pair("jql", jql)
            .append_pair("maxResults", &max_results.to_string())
            .append_pair("fields", SEARCH_FIELDS);
        if let Some(token) = token {
            query.append_pair("nextPageToken", token);
        }
        drop(query);
        let response = self.authenticated_get(url)?;
        if response.status() == StatusCode::BAD_REQUEST {
            return Err(self.error_messages(response).map_or(
                JiraClientError::Api { status: 400 },
                JiraClientError::InvalidJql,
            ));
        }
        Self::bounded_metadata_json(response, "issue search")
    }
}

/// Whether paging ends after `page`: Jira marked it the last one, gave no
/// token for the next one, or sent no issues on it.
fn is_final_page(page: &SearchPage) -> bool {
    page.is_last == Some(true)
        || page.next_page_token.is_none()
        || page.issues.as_ref().is_none_or(Vec::is_empty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jira::client::{MAX_ATTACHMENT_METADATA_BYTES, MAX_ERROR_RESPONSE_BYTES};
    use crate::jira::test_support::{AUTH_HEADER, client, raw_server, short_timeout_client};
    use httpmock::Method::GET;
    use httpmock::MockServer;
    use std::io::Write;
    use std::time::Duration;

    const SEARCH_JQL: &str = r#"project = "ABC" AND summary ~ "a&b=c+d #1" ORDER BY created DESC"#;

    fn search_mock<'a>(
        server: &'a MockServer,
        status: u16,
        body: impl Into<String>,
    ) -> httpmock::Mock<'a> {
        let body = body.into();
        server.mock(move |when, then| {
            when.method(GET)
                .path("/rest/api/3/search/jql")
                .query_param("jql", SEARCH_JQL)
                .query_param("maxResults", "25")
                .query_param("fields", "summary,status,issuetype,created,updated,labels")
                .query_param_count(r".*", r".*", 3)
                .header("Authorization", AUTH_HEADER);
            then.status(status)
                .header("Content-Type", "application/json")
                .body(body);
        })
    }

    fn search_with_limit(
        server: &MockServer,
        limit: u32,
    ) -> Result<SearchResults, JiraClientError> {
        client(server).search_issues(SEARCH_JQL, limit)
    }

    fn search_keys(results: &SearchResults) -> Vec<&str> {
        results
            .issues
            .iter()
            .map(|issue| issue.key.as_str())
            .collect()
    }

    /// Issues `ABC-<first>` to `ABC-<last>` as Jira search hits.
    fn search_hits(first: usize, last: usize) -> Vec<serde_json::Value> {
        (first..=last)
            .map(|number| serde_json::json!({"key": format!("ABC-{number}")}))
            .collect()
    }

    fn expected_keys(first: usize, last: usize) -> Vec<String> {
        (first..=last)
            .map(|number| format!("ABC-{number}"))
            .collect()
    }

    /// Mocks one search page. The first page sends no `nextPageToken`; later
    /// pages send the given token. Every other parameter stays the same.
    fn search_page_mock<'a>(
        server: &'a MockServer,
        max_results: usize,
        token: Option<&str>,
        status: u16,
        body: serde_json::Value,
    ) -> httpmock::Mock<'a> {
        let token = token.map(str::to_owned);
        server.mock(move |when, then| {
            let when = when
                .method(GET)
                .path("/rest/api/3/search/jql")
                .query_param("jql", SEARCH_JQL)
                .query_param("maxResults", max_results.to_string())
                .query_param("fields", "summary,status,issuetype,created,updated,labels")
                .header("Authorization", AUTH_HEADER);
            match token {
                Some(token) => when
                    .query_param("nextPageToken", token)
                    .query_param_count(r".*", r".*", 4),
                None => when.query_param_count(r".*", r".*", 3),
            };
            then.status(status).json_body(body);
        })
    }

    /// A JSON error collection padded with trailing whitespace to exactly
    /// `length` bytes.
    fn padded_error_body(length: usize) -> String {
        let mut body = serde_json::json!({"errorMessages": ["Bad query"]}).to_string();
        body.push_str(&" ".repeat(length - body.len()));
        body
    }

    #[test]
    fn search_sends_the_encoded_jql_limit_and_fields_and_keeps_jira_order() {
        let server = MockServer::start();
        let mock = search_mock(
            &server,
            200,
            serde_json::json!({
                "issues": [
                    {"id": "2", "key": "ABC-2", "fields": {"summary": "Second"}},
                    {"id": "1", "key": "ABC-1", "fields": {"summary": "First"}}
                ],
                "isLast": true
            })
            .to_string(),
        );

        let results = search(&server).unwrap();

        mock.assert_calls(1);
        assert_eq!(results.is_last, Some(true));
        assert_eq!(search_keys(&results), ["ABC-2", "ABC-1"]);
    }

    #[test]
    fn search_asks_for_the_whole_limit_up_to_100_in_one_request() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/search/jql")
                .query_param("jql", "")
                .query_param("maxResults", "100")
                .query_param_count(r".*", r".*", 3);
            // The token is never followed: isLast ends paging first.
            then.status(200).json_body(
                serde_json::json!({"issues": [], "isLast": true, "nextPageToken": "unused"}),
            );
        });

        let results = client(&server).search_issues("", 100).unwrap();

        mock.assert_calls(1);
        assert_eq!(results.is_last, Some(true));
        assert!(results.issues.is_empty());
    }

    #[test]
    fn search_pages_until_the_limit_and_asks_only_for_the_remainder() {
        let server = MockServer::start();
        let first = search_page_mock(
            &server,
            100,
            None,
            200,
            serde_json::json!({"issues": search_hits(1, 100), "nextPageToken": "t1", "isLast": false}),
        );
        let second = search_page_mock(
            &server,
            100,
            Some("t1"),
            200,
            serde_json::json!({"issues": search_hits(101, 200), "nextPageToken": "t2", "isLast": false}),
        );
        let third = search_page_mock(
            &server,
            50,
            Some("t2"),
            200,
            serde_json::json!({"issues": search_hits(201, 250), "nextPageToken": "t3", "isLast": false}),
        );

        let results = search_with_limit(&server, 250).unwrap();

        first.assert_calls(1);
        second.assert_calls(1);
        third.assert_calls(1);
        assert_eq!(search_keys(&results), expected_keys(1, 250));
        assert_eq!(results.is_last, Some(false));
    }

    #[test]
    fn search_stops_at_the_last_page_before_the_limit() {
        let server = MockServer::start();
        let first = search_page_mock(
            &server,
            100,
            None,
            200,
            serde_json::json!({"issues": search_hits(1, 100), "nextPageToken": "t1", "isLast": false}),
        );
        let second = search_page_mock(
            &server,
            100,
            Some("t1"),
            200,
            serde_json::json!({"issues": search_hits(101, 130), "nextPageToken": "t2", "isLast": true}),
        );

        let results = search_with_limit(&server, 250).unwrap();

        first.assert_calls(1);
        second.assert_calls(1);
        assert_eq!(search_keys(&results), expected_keys(1, 130));
        assert_eq!(results.is_last, Some(true));
    }

    #[test]
    fn search_stops_when_a_page_has_no_token() {
        for is_last in [Some(false), None] {
            let server = MockServer::start();
            let mut body = serde_json::json!({"issues": search_hits(1, 100)});
            if let Some(is_last) = is_last {
                body["isLast"] = serde_json::json!(is_last);
            }
            let first = search_page_mock(&server, 100, None, 200, body);

            let results = search_with_limit(&server, 250).unwrap();

            first.assert_calls(1);
            assert_eq!(results.issues.len(), 100);
            assert_eq!(results.is_last, is_last);
        }
    }

    #[test]
    fn search_stops_when_a_page_adds_no_issues() {
        let server = MockServer::start();
        let first = search_page_mock(
            &server,
            100,
            None,
            200,
            serde_json::json!({"issues": search_hits(1, 100), "nextPageToken": "t1", "isLast": false}),
        );
        let second = search_page_mock(
            &server,
            100,
            Some("t1"),
            200,
            serde_json::json!({"issues": [], "nextPageToken": "t2", "isLast": false}),
        );

        let results = search_with_limit(&server, 250).unwrap();

        first.assert_calls(1);
        second.assert_calls(1);
        assert_eq!(results.issues.len(), 100);
        assert_eq!(results.is_last, Some(false));
    }

    #[test]
    fn search_follows_a_token_when_jira_omits_is_last() {
        let server = MockServer::start();
        let first = search_page_mock(
            &server,
            100,
            None,
            200,
            serde_json::json!({"issues": search_hits(1, 100), "nextPageToken": "t1"}),
        );
        let second = search_page_mock(
            &server,
            20,
            Some("t1"),
            200,
            serde_json::json!({"issues": search_hits(101, 120), "nextPageToken": "t2"}),
        );

        let results = search_with_limit(&server, 120).unwrap();

        first.assert_calls(1);
        second.assert_calls(1);
        assert_eq!(search_keys(&results), expected_keys(1, 120));
        assert_eq!(results.is_last, None);
    }

    #[test]
    fn missing_or_null_issue_lists_are_empty_results() {
        // The token is never followed: isLast ends paging first.
        for body in [
            serde_json::json!({"isLast": true, "nextPageToken": "unused"}),
            serde_json::json!({"issues": null, "isLast": true, "nextPageToken": "unused"}),
        ] {
            let server = MockServer::start();
            let mock = search_page_mock(&server, 25, None, 200, body);

            let results = search(&server).unwrap();

            mock.assert_calls(1);
            assert!(results.issues.is_empty());
        }
    }

    #[test]
    fn a_failed_second_page_fails_the_search() {
        let cases: [(u16, serde_json::Value, &str); 2] = [
            (
                500,
                serde_json::json!({"errorMessages": ["secret-token leaked"]}),
                "Jira API error (HTTP 500)",
            ),
            (
                400,
                serde_json::json!({"errorMessages": ["The token expired"]}),
                "invalid JQL query (400): The token expired",
            ),
        ];
        for (status, body, expected) in cases {
            let server = MockServer::start();
            let first = search_page_mock(
                &server,
                100,
                None,
                200,
                serde_json::json!({"issues": search_hits(1, 100), "nextPageToken": "t1", "isLast": false}),
            );
            let second = search_page_mock(&server, 100, Some("t1"), status, body);

            let error = search_with_limit(&server, 200).unwrap_err();

            first.assert_calls(1);
            second.assert_calls(1);
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn search_400_surfaces_sanitized_jira_messages_on_one_line() {
        let server = MockServer::start();
        let mock = search_mock(
            &server,
            400,
            serde_json::json!({
                "errorMessages": [
                    "Error in the JQL Query:\r\n\u{1b}[31mThe character '#' is reserved\u{202e}.",
                    " \u{7}\t "
                ],
                "errors": {
                    "summary": "Field\n'summary' is \u{9b}odd",
                    "labels": " \u{7}",
                    "jql": "Expected a value"
                }
            })
            .to_string(),
        );

        let error = search(&server).unwrap_err();

        mock.assert_calls(1);
        assert_eq!(
            error.to_string(),
            "invalid JQL query (400): Error in the JQL Query: [31mThe character '#' is reserved.; jql: Expected a value; summary: Field 'summary' is odd"
        );
    }

    #[test]
    fn search_400_redacts_credentials_but_keeps_the_email() {
        let encoded = AUTH_HEADER.strip_prefix("Basic ").unwrap();
        let server = MockServer::start();
        let mock = search_mock(
            &server,
            400,
            serde_json::json!({
                "errorMessages": [
                    format!("header {AUTH_HEADER} and {encoded}"),
                    "token secret-token, split secret\u{1b}-token",
                    "assignee = jane@example.com is invalid"
                ],
                "errors": {"secret-token": format!("Basic\t{encoded}")}
            })
            .to_string(),
        );

        let error = search(&server).unwrap_err();

        mock.assert_calls(1);
        assert_eq!(
            error.to_string(),
            "invalid JQL query (400): header [REDACTED] and [REDACTED]; token [REDACTED], split [REDACTED]; assignee = jane@example.com is invalid; [REDACTED]: [REDACTED]"
        );
        let debug = format!("{error:?}");
        assert!(!debug.contains("secret-token"), "{debug}");
        assert!(!debug.contains(encoded), "{debug}");
    }

    #[test]
    fn search_400_without_usable_messages_falls_back_to_the_status_error() {
        for body in [
            "not json \u{1b}[31m secret-token".to_owned(),
            serde_json::json!({}).to_string(),
            serde_json::json!({"errorMessages": null, "errors": null}).to_string(),
            serde_json::json!({"errorMessages": [], "errors": {}}).to_string(),
            serde_json::json!({"errorMessages": ["\u{1b}\u{202e}", " "]}).to_string(),
            serde_json::json!({"errors": {"jql": ""}}).to_string(),
            serde_json::json!({"errors": {"jql": " \u{1b}\u{7}\u{202e}\t"}}).to_string(),
            serde_json::json!({"errorMessages": [42]}).to_string(),
        ] {
            let server = MockServer::start();
            let mock = search_mock(&server, 400, body.clone());

            let error = search(&server).unwrap_err();

            mock.assert_calls(1);
            assert!(
                matches!(error, JiraClientError::Api { status: 400 }),
                "{body}: {error:?}"
            );
            assert_eq!(error.to_string(), "Jira API error (HTTP 400)");
        }
    }

    #[test]
    fn search_400_error_bodies_are_bounded() {
        let server = MockServer::start();
        let exact = search_mock(&server, 400, padded_error_body(MAX_ERROR_RESPONSE_BYTES));
        assert_eq!(
            search(&server).unwrap_err().to_string(),
            "invalid JQL query (400): Bad query"
        );
        exact.assert_calls(1);

        let server = MockServer::start();
        let oversized = search_mock(
            &server,
            400,
            padded_error_body(MAX_ERROR_RESPONSE_BYTES + 1),
        );
        assert!(matches!(
            search(&server).unwrap_err(),
            JiraClientError::Api { status: 400 }
        ));
        oversized.assert_calls(1);
    }

    #[test]
    fn search_400_bodies_without_content_length_are_still_bounded() {
        let addr = raw_server(|mut stream| {
            stream
                .write_all(b"HTTP/1.1 400 Bad Request\r\nTransfer-Encoding: chunked\r\n\r\n")
                .unwrap();
            let body = padded_error_body(MAX_ERROR_RESPONSE_BYTES + 1);
            stream
                .write_all(format!("{:x}\r\n{body}\r\n0\r\n\r\n", body.len()).as_bytes())
                .unwrap();
        });
        let client = short_timeout_client(addr, Duration::from_secs(5));

        let error = client.search_issues("project = ABC", 20).unwrap_err();

        assert!(matches!(error, JiraClientError::Api { status: 400 }));
    }

    #[test]
    fn search_maps_other_statuses_without_response_data() {
        let cases: [(u16, &str); 5] = [
            (
                401,
                "authentication failed (401): check JIRA_EMAIL and JIRA_API_TOKEN",
            ),
            (
                403,
                "forbidden (403): the account lacks permission for this operation",
            ),
            (404, "not found (404): issue search"),
            (429, "rate limited by Jira (429): try again later"),
            (500, "Jira API error (HTTP 500)"),
        ];
        for (status, expected) in cases {
            let server = MockServer::start();
            let mock = search_mock(
                &server,
                status,
                serde_json::json!({"errorMessages": ["secret-token leaked"]}).to_string(),
            );

            let error = search(&server).unwrap_err();

            mock.assert_calls(1);
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn search_success_responses_are_bounded() {
        let server = MockServer::start();
        let mock = search_mock(&server, 200, " ".repeat(MAX_ATTACHMENT_METADATA_BYTES + 1));

        let error = search(&server).unwrap_err();

        mock.assert_calls(1);
        assert!(matches!(error, JiraClientError::MetadataTooLarge));
    }

    #[test]
    fn invalid_search_json_is_a_metadata_error() {
        let server = MockServer::start();
        let mock = search_mock(&server, 200, r#"{"issues": [{"fields": {}}]}"#);

        let error = search(&server).unwrap_err();

        mock.assert_calls(1);
        assert!(matches!(error, JiraClientError::MetadataJson { .. }));
    }
    fn search(server: &MockServer) -> Result<SearchResults, JiraClientError> {
        search_with_limit(server, 25)
    }
}
