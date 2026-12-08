//! An issue's attachments: the metadata and content requests, the
//! selection by `--name` and `--id`, the list output and downloads.

mod download;
mod list;
mod request;
mod selection;

pub(crate) use download::{AttachmentError, download_all};
pub(crate) use list::AttachmentListOutput;
pub(crate) use selection::{AttachmentSelection, parse_name_pattern};
