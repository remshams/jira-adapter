//! Shared Jira transport: the GET-only client, status mapping, body limits
//! and redaction, plus the `Account` and `Attachment` response models.

pub(crate) mod account;
pub(crate) mod attachment;
pub(crate) mod client;
#[cfg(test)]
pub(crate) mod test_support;
