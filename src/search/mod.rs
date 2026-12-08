//! Searching issues with JQL: the paged search request, its response models
//! and the `issue search` JSON output.

mod model;
mod output;
mod request;

pub(crate) use output::IssueSearchOutput;
