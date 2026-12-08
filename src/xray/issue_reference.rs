//! The Jira request that resolves an issue key to what Xray needs: the
//! numeric issue ID and the issue type name.

use crate::issue_key::IssueKey;
use crate::jira::client::{JiraClient, JiraClientError};

/// The numeric ID and the issue type name of one issue. Xray's GraphQL API
/// references issues by this ID, and the type name decides which Xray
/// filter applies. `issue_type` is `None` when Jira sends no type name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueReference {
    pub id: String,
    pub issue_type: Option<String>,
}

impl JiraClient {
    /// Returns the numeric issue ID (for example `"10400"`) and the issue
    /// type name in one request. The request asks for the `issuetype` field
    /// only, and deserialization keeps just the top-level `id` and the type
    /// name.
    pub(crate) fn issue_reference(
        &self,
        issue_key: &IssueKey,
    ) -> Result<IssueReference, JiraClientError> {
        let mut url = self.endpoint_url(&["rest", "api", "3", "issue", issue_key.as_str()])?;
        url.query_pairs_mut().append_pair("fields", "issuetype");
        let issue: MinimalIssue = self.get_bounded_metadata_json_url(url, "issue")?;
        let issue_type = issue
            .fields
            .and_then(|fields| fields.issue_type)
            .and_then(|issue_type| issue_type.name);
        Ok(IssueReference {
            id: issue.id,
            issue_type,
        })
    }
}

/// Minimal issue projection for lookups that need the numeric issue ID and
/// the issue type. Jira may omit `fields` or send a null `issuetype`.
#[derive(serde::Deserialize)]
struct MinimalIssue {
    id: String,
    fields: Option<MinimalIssueFields>,
}

#[derive(serde::Deserialize)]
struct MinimalIssueFields {
    #[serde(rename = "issuetype")]
    issue_type: Option<MinimalIssueType>,
}

#[derive(serde::Deserialize)]
struct MinimalIssueType {
    name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jira::test_support::{AUTH_HEADER, client};
    use httpmock::Method::GET;
    use httpmock::MockServer;

    fn issue_reference_mock(server: &MockServer, body: serde_json::Value) -> httpmock::Mock<'_> {
        server.mock(|when, then| {
            when.method(GET)
                .path("/rest/api/3/issue/ABC-123")
                .query_param("fields", "issuetype")
                .query_param_count(r".*", r".*", 1)
                .header("Authorization", AUTH_HEADER);
            then.status(200).json_body(body);
        })
    }

    #[test]
    fn issue_reference_requests_only_the_issuetype_field_and_reads_id_and_type_name() {
        let server = MockServer::start();
        let mock = issue_reference_mock(
            &server,
            serde_json::json!({
                "id": "10400",
                "key": "ABC-123",
                "fields": {
                    "issuetype": {"id": "10010", "name": "Test Execution", "subtask": false},
                    "summary": "Whatever"
                }
            }),
        );

        let reference = issue_reference(&server);

        mock.assert_calls(1);
        assert_eq!(
            reference,
            IssueReference {
                id: "10400".to_owned(),
                issue_type: Some("Test Execution".to_owned()),
            }
        );
    }

    #[test]
    fn issue_reference_keeps_a_missing_issue_type_name_as_none() {
        for body in [
            serde_json::json!({"id": "10400"}),
            serde_json::json!({"id": "10400", "fields": null}),
            serde_json::json!({"id": "10400", "fields": {}}),
            serde_json::json!({"id": "10400", "fields": {"issuetype": null}}),
            serde_json::json!({"id": "10400", "fields": {"issuetype": {"name": null}}}),
        ] {
            let server = MockServer::start();
            let mock = issue_reference_mock(&server, body.clone());

            let reference = issue_reference(&server);

            mock.assert_calls(1);
            assert_eq!(reference.id, "10400", "{body}");
            assert_eq!(reference.issue_type, None, "{body}");
        }
    }

    fn issue_reference(server: &MockServer) -> IssueReference {
        client(server)
            .issue_reference(&"ABC-123".parse().unwrap())
            .unwrap()
    }
}
