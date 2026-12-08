//! Shared Jira transport: the GET-only client, status mapping, body limits
//! and redaction, plus the response models more than one feature reads.

pub(crate) mod account;
pub(crate) mod attachment;
pub(crate) mod client;
#[cfg(test)]
pub(crate) mod test_support;
