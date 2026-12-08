//! The requests behind `issue read`: the issue, its remote links and its
//! comments.

use crate::issue::comment::{CommentPage, Comments};
use crate::issue::link::RemoteLink;
use crate::issue::model::Issue;
use crate::issue_key::IssueKey;
use crate::jira::client::{JiraClient, JiraClientError};

const ISSUE_FIELDS: &str =
    "summary,issuetype,status,assignee,reporter,labels,created,description,attachment,issuelinks";
/// The most comments jcli asks Jira for in one comment request.
const COMMENT_PAGE_SIZE: usize = 100;
/// The most comments `issue read --comments` collects.
const MAX_COMMENTS: usize = 1000;

impl JiraClient {
    pub(crate) fn issue(&self, issue_key: &IssueKey) -> Result<Issue, JiraClientError> {
        let mut url = self.endpoint_url(&["rest", "api", "3", "issue", issue_key.as_str()])?;
        url.query_pairs_mut().append_pair("fields", ISSUE_FIELDS);
        // The issue response now includes attachment metadata. Bound the
        // complete response so a large attachment list cannot bypass its
        // metadata limit through `issue read`.
        self.get_bounded_metadata_json_url(url, "issue")
    }

    /// Returns the issue's remote links, such as pull request URLs, in Jira's
    /// order. The endpoint is not paged, so one request returns all of them.
    pub(crate) fn remote_links(
        &self,
        issue_key: &IssueKey,
    ) -> Result<Vec<RemoteLink>, JiraClientError> {
        let url = self.endpoint_url(&[
            "rest",
            "api",
            "3",
            "issue",
            issue_key.as_str(),
            "remotelink",
        ])?;
        self.get_bounded_metadata_json_url(url, "remote links")
    }

    /// Returns up to 1000 of the issue's comments, oldest first. Each request
    /// asks for up to 100 comments from the offset reached so far. Paging
    /// stops once 1000 comments are collected, when a page reaches Jira's
    /// `total`, has no `total`, or adds no comments; the last rule ends a
    /// server that keeps reporting a higher total than it sends. A failed page
    /// fails the whole request.
    pub(crate) fn comments(&self, issue_key: &IssueKey) -> Result<Comments, JiraClientError> {
        let mut comments = Vec::new();
        loop {
            let max_results = (MAX_COMMENTS - comments.len()).min(COMMENT_PAGE_SIZE);
            let page = self.comment_page(issue_key, comments.len(), max_results)?;
            let last = is_final_comment_page(&page, comments.len());
            comments.extend(page.comments.unwrap_or_default());
            if last || comments.len() >= MAX_COMMENTS {
                return Ok(Comments {
                    comments,
                    total: page.total,
                });
            }
        }
    }

    fn comment_page(
        &self,
        issue_key: &IssueKey,
        start_at: usize,
        max_results: usize,
    ) -> Result<CommentPage, JiraClientError> {
        let mut url =
            self.endpoint_url(&["rest", "api", "3", "issue", issue_key.as_str(), "comment"])?;
        url.query_pairs_mut()
            .append_pair("startAt", &start_at.to_string())
            .append_pair("maxResults", &max_results.to_string())
            .append_pair("orderBy", "created");
        self.get_bounded_metadata_json_url(url, "comments")
    }
}

/// Whether comment paging ends after `page`, fetched from `start_at`: the
/// page reached Jira's `total`, has no `total`, or sent no comments.
fn is_final_comment_page(page: &CommentPage, start_at: usize) -> bool {
    let returned = page.comments.as_ref().map_or(0, Vec::len);
    returned == 0 || page.total.is_none_or(|total| start_at + returned >= total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issue::link::IssueLink;
    use crate::jira::client::MAX_ATTACHMENT_METADATA_BYTES;
    use crate::jira::test_support::{AUTH_HEADER, client};
    use httpmock::Method::GET;
    use httpmock::MockServer;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn issue_requests_selected_fields_once_and_parses_attachment_metadata() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/issue/ABC-123")
                .query_param("fields", ISSUE_FIELDS)
                .query_param_count(r".*", r".*", 1)
                .header("Authorization", AUTH_HEADER);
            then.status(200).json_body(serde_json::json!({
                "key": "ABC-123",
                "fields": {
                    "summary": "Fix the thing",
                    "issuetype": {"name": "Bug"},
                    "status": {"name": "In Progress"},
                    "assignee": null,
                    "reporter": {
                        "accountId": "reporter-id",
                        "displayName": "Reporter",
                        "emailAddress": null
                    },
                    "labels": ["backend", "urgent"],
                    "created": "2026-10-17T02:13:45.123+0200",
                    "description": {
                        "version": 1,
                        "type": "doc",
                        "content": [{
                            "type": "paragraph",
                            "content": [{"type": "text", "text": "Description"}]
                        }]
                    },
                    "attachment": [{
                        "id": "opaque-id",
                        "filename": "report.pdf",
                        "size": 42,
                        "content": "https://ignored.example/content"
                    }],
                    "issuelinks": [{
                        "type": {"name": "Blocks", "inward": "is blocked by", "outward": "blocks"},
                        "outwardIssue": {
                            "key": "ABC-2",
                            "fields": {"summary": "Other", "status": {"name": "Done"}}
                        }
                    }]
                }
            }));
        });

        let issue = client(&server).issue(&"ABC-123".parse().unwrap()).unwrap();

        mock.assert_calls(1);
        assert_eq!(issue.key, "ABC-123");
        assert_eq!(issue.fields.summary, "Fix the thing");
        assert_eq!(
            issue.fields.issue_type.unwrap().name.as_deref(),
            Some("Bug")
        );
        assert_eq!(issue.fields.status.name, "In Progress");
        assert!(issue.fields.assignee.is_none());
        assert_eq!(issue.fields.reporter.as_ref().unwrap().email_address, None);
        assert_eq!(issue.fields.labels, ["backend", "urgent"]);
        assert_eq!(
            issue.fields.created.as_deref(),
            Some("2026-10-17T02:13:45.123+0200")
        );
        assert_eq!(issue.fields.attachment.len(), 1);
        assert_eq!(issue.fields.attachment[0].id, "opaque-id");
        assert_eq!(
            issue.fields.issue_links,
            [IssueLink {
                relation: Some("blocks".to_string()),
                key: Some("ABC-2".to_string()),
                summary: Some("Other".to_string()),
                status: Some("Done".to_string()),
            }]
        );
        let description = issue.fields.description.unwrap();
        assert_eq!(description.node_type, "doc");
        assert_eq!(description.content[0].node_type, "paragraph");
        assert_eq!(
            description.content[0].content[0].text.as_deref(),
            Some("Description")
        );
    }

    #[test]
    fn issue_fields_include_issue_links() {
        assert_eq!(
            ISSUE_FIELDS,
            "summary,issuetype,status,assignee,reporter,labels,created,description,attachment,issuelinks"
        );
    }

    fn remote_links_mock<'a>(
        server: &'a MockServer,
        status: u16,
        body: &str,
    ) -> httpmock::Mock<'a> {
        server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/issue/ABC-123/remotelink")
                .query_param_count(r".*", r".*", 0)
                .header("Authorization", AUTH_HEADER);
            then.status(status).body(body);
        })
    }

    #[test]
    fn remote_links_request_the_remotelink_endpoint_once_and_keep_jira_order() {
        let server = MockServer::start();
        let mock = remote_links_mock(
            &server,
            200,
            r#"[
                {"id": 1, "object": {"url": "https://github.com/acme/repo/pull/1", "title": "PR 1"}},
                {"id": 2, "object": {"url": "https://example.com/doc", "title": "Doc"}}
            ]"#,
        );

        let links = remote_links(&server).unwrap();

        mock.assert_calls(1);
        assert_eq!(
            links,
            [
                RemoteLink {
                    title: Some("PR 1".to_string()),
                    url: Some("https://github.com/acme/repo/pull/1".to_string()),
                },
                RemoteLink {
                    title: Some("Doc".to_string()),
                    url: Some("https://example.com/doc".to_string()),
                },
            ]
        );
    }

    #[test]
    fn remote_links_map_404_to_not_found_remote_links() {
        let server = MockServer::start();
        let mock = remote_links_mock(&server, 404, "private body");

        let error = remote_links(&server).unwrap_err();

        mock.assert_calls(1);
        assert_eq!(error.to_string(), "not found (404): remote links");
    }

    #[test]
    fn remote_link_responses_are_bounded() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/issue/ABC-123/remotelink");
            then.status(200)
                .body(vec![b' '; MAX_ATTACHMENT_METADATA_BYTES + 1]);
        });

        let error = remote_links(&server).unwrap_err();

        mock.assert_calls(1);
        assert!(matches!(error, JiraClientError::MetadataTooLarge));
    }

    /// Mocks one comment page requested from `start_at` for `max_results`
    /// comments, oldest first. No other query parameter is accepted. The mock
    /// answers only the first such request, so a client that requests the
    /// same page again gets a 404 instead of looping.
    fn comment_page_mock(
        server: &MockServer,
        start_at: usize,
        max_results: usize,
        status: u16,
        body: serde_json::Value,
    ) -> httpmock::Mock<'_> {
        let served = AtomicBool::new(false);
        let start = start_at.to_string();
        server.mock(move |when, then| {
            when.method(GET)
                .path("/rest/api/3/issue/ABC-123/comment")
                .query_param("startAt", start_at.to_string())
                .query_param("maxResults", max_results.to_string())
                .query_param("orderBy", "created")
                .query_param_count(r".*", r".*", 3)
                .header("Authorization", AUTH_HEADER)
                .is_true(move |request| {
                    request.query_params_map().get("startAt") == Some(&start)
                        && !served.swap(true, Ordering::SeqCst)
                });
            then.status(status).json_body(body);
        })
    }

    /// Comments by `Author <first>` to `Author <last>` as Jira sends them.
    fn comment_hits(first: usize, last: usize) -> Vec<serde_json::Value> {
        (first..=last)
            .map(|number| {
                serde_json::json!({
                    "author": {"displayName": format!("Author {number}")},
                    "created": "2026-10-17T02:13:45.123+0200"
                })
            })
            .collect()
    }

    fn expected_authors(first: usize, last: usize) -> Vec<String> {
        (first..=last)
            .map(|number| format!("Author {number}"))
            .collect()
    }

    fn comment_authors(comments: &Comments) -> Vec<String> {
        comments
            .comments
            .iter()
            .map(|comment| comment.author.clone().unwrap())
            .collect()
    }

    #[test]
    fn comment_limits_match_the_documented_values() {
        assert_eq!(COMMENT_PAGE_SIZE, 100);
        assert_eq!(MAX_COMMENTS, 1000);
    }

    #[test]
    fn comments_request_the_first_page_oldest_first_and_keep_jira_order() {
        let server = MockServer::start();
        let mock = comment_page_mock(
            &server,
            0,
            100,
            200,
            serde_json::json!({"startAt": 0, "maxResults": 100, "total": 2, "comments": comment_hits(1, 2)}),
        );

        let comments = comments(&server).unwrap();

        mock.assert_calls(1);
        assert_eq!(comment_authors(&comments), expected_authors(1, 2));
        assert_eq!(comments.total, Some(2));
    }

    #[test]
    fn comments_page_until_the_total_is_reached() {
        let server = MockServer::start();
        let pages = [(0, 1, 100), (100, 101, 200), (200, 201, 250)].map(|(start, first, last)| {
            comment_page_mock(
                &server,
                start,
                100,
                200,
                serde_json::json!({"total": 250, "comments": comment_hits(first, last)}),
            )
        });

        let comments = comments(&server).unwrap();

        for page in pages {
            page.assert_calls(1);
        }
        assert_eq!(comment_authors(&comments), expected_authors(1, 250));
        assert_eq!(comments.total, Some(250));
    }

    #[test]
    fn comments_stop_at_exactly_1000_over_ten_pages() {
        let server = MockServer::start();
        let pages = (0..10)
            .map(|page| {
                comment_page_mock(
                    &server,
                    page * 100,
                    100,
                    200,
                    serde_json::json!({
                        "total": 1500,
                        "comments": comment_hits(page * 100 + 1, page * 100 + 100)
                    }),
                )
            })
            .collect::<Vec<_>>();

        let comments = comments(&server).unwrap();

        for page in pages {
            page.assert_calls(1);
        }
        assert_eq!(comment_authors(&comments), expected_authors(1, 1000));
        assert_eq!(comments.total, Some(1500));
    }

    #[test]
    fn comments_ask_only_for_the_remainder_below_1000() {
        // Jira sends 90 comments per page, so the twelfth page asks for 10.
        let server = MockServer::start();
        let mut pages = (0..11)
            .map(|page| {
                comment_page_mock(
                    &server,
                    page * 90,
                    100,
                    200,
                    serde_json::json!({
                        "total": 2000,
                        "comments": comment_hits(page * 90 + 1, page * 90 + 90)
                    }),
                )
            })
            .collect::<Vec<_>>();
        pages.push(comment_page_mock(
            &server,
            990,
            10,
            200,
            serde_json::json!({"total": 2000, "comments": comment_hits(991, 1000)}),
        ));

        let comments = comments(&server).unwrap();

        for page in pages {
            page.assert_calls(1);
        }
        assert_eq!(comment_authors(&comments), expected_authors(1, 1000));
        assert_eq!(comments.total, Some(2000));
    }

    #[test]
    fn comments_stop_when_a_page_has_no_total() {
        for total in [None, Some(serde_json::Value::Null)] {
            let server = MockServer::start();
            let mut body = serde_json::json!({"comments": comment_hits(1, 100)});
            if let Some(total) = total {
                body["total"] = total;
            }
            let mock = comment_page_mock(&server, 0, 100, 200, body);

            let comments = comments(&server).unwrap();

            mock.assert_calls(1);
            assert_eq!(comments.comments.len(), 100);
            assert_eq!(comments.total, None);
        }
    }

    #[test]
    fn comments_stop_when_a_page_adds_no_comments() {
        for empty in [
            serde_json::json!({"total": 300, "comments": []}),
            serde_json::json!({"total": 300}),
            serde_json::json!({"total": 300, "comments": null}),
        ] {
            let server = MockServer::start();
            let first = comment_page_mock(
                &server,
                0,
                100,
                200,
                serde_json::json!({"total": 300, "comments": comment_hits(1, 100)}),
            );
            let second = comment_page_mock(&server, 100, 100, 200, empty.clone());

            let comments = comments(&server).unwrap();

            first.assert_calls(1);
            second.assert_calls(1);
            assert_eq!(
                comment_authors(&comments),
                expected_authors(1, 100),
                "{empty}"
            );
            assert_eq!(comments.total, Some(300));
        }
    }

    #[test]
    fn an_issue_without_comments_needs_one_request() {
        let server = MockServer::start();
        let mock = comment_page_mock(
            &server,
            0,
            100,
            200,
            serde_json::json!({"startAt": 0, "maxResults": 100, "total": 0, "comments": []}),
        );

        let comments = comments(&server).unwrap();

        mock.assert_calls(1);
        assert!(comments.comments.is_empty());
        assert_eq!(comments.total, Some(0));
    }

    #[test]
    fn a_failed_second_comment_page_fails_the_request() {
        for (status, expected) in [
            (500, "Jira API error (HTTP 500)"),
            (404, "not found (404): comments"),
        ] {
            let server = MockServer::start();
            let first = comment_page_mock(
                &server,
                0,
                100,
                200,
                serde_json::json!({"total": 200, "comments": comment_hits(1, 100)}),
            );
            let second = comment_page_mock(
                &server,
                100,
                100,
                status,
                serde_json::json!({"errorMessages": ["secret-token leaked"]}),
            );

            let error = comments(&server).unwrap_err();

            first.assert_calls(1);
            second.assert_calls(1);
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn comment_responses_are_bounded() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET).path("/rest/api/3/issue/ABC-123/comment");
            then.status(200)
                .body(vec![b' '; MAX_ATTACHMENT_METADATA_BYTES + 1]);
        });

        let error = comments(&server).unwrap_err();

        mock.assert_calls(1);
        assert!(matches!(error, JiraClientError::MetadataTooLarge));
    }

    #[test]
    fn issue_response_with_attachment_metadata_is_bounded() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET).path("/rest/api/3/issue/ABC-123");
            then.status(200)
                .body(vec![b' '; MAX_ATTACHMENT_METADATA_BYTES + 1]);
        });

        let error = client(&server)
            .issue(&"ABC-123".parse().unwrap())
            .unwrap_err();

        mock.assert_calls(1);
        assert!(matches!(error, JiraClientError::MetadataTooLarge));
    }

    fn remote_links(server: &MockServer) -> Result<Vec<RemoteLink>, JiraClientError> {
        client(server).remote_links(&"ABC-123".parse().unwrap())
    }

    fn comments(server: &MockServer) -> Result<Comments, JiraClientError> {
        client(server).comments(&"ABC-123".parse().unwrap())
    }

    #[test]
    fn issue_requests_follow_redirects() {
        let server = MockServer::start();
        let issue_redirect = server.mock(|when, then| {
            when.method(GET).path("/rest/api/3/issue/ABC-123");
            then.status(302).header("Location", "/redirected-issue");
        });
        let issue_target = server.mock(|when, then| {
            when.method(GET).path("/redirected-issue");
            then.status(200).json_body(serde_json::json!({
                "key": "ABC-123",
                "fields": {
                    "summary": "Summary",
                    "status": {"name": "Open"},
                    "assignee": null,
                    "reporter": null,
                    "labels": [],
                    "description": null,
                    "attachment": []
                }
            }));
        });

        client(&server).issue(&"ABC-123".parse().unwrap()).unwrap();

        issue_redirect.assert_calls(1);
        issue_target.assert_calls(1);
    }
}
