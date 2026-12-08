use serde::Deserialize;

/// A Jira Cloud account, as returned by `/rest/api/3/myself` and embedded in
/// issue fields such as assignee and reporter.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub account_id: String,
    pub display_name: Option<String>,
    pub email_address: Option<String>,
}
