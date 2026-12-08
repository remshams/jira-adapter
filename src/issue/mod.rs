//! Reading an issue: the issue, remote link and comment requests, their
//! response models and the Markdown page with the ADF renderer.

mod comment;
mod link;
mod markdown;
mod model;
mod request;

pub(crate) use markdown::render_issue;
