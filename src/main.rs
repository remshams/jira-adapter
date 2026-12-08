mod attachments;
mod commands;
mod config;
mod doctor;
mod issue;
mod issue_key;
mod jira;
mod output;
mod search;
mod xray;

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use globset::GlobMatcher;

use crate::attachments::AttachmentSelection;

use crate::xray::{TestRunSortDirection, TestRunSortField};

#[derive(Parser)]
#[command(name = "jcli", version, about = "Read-only Jira Cloud CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Work with Jira issues
    Issue {
        #[command(subcommand)]
        command: IssueCommand,
    },
    /// Work with Xray Cloud test data
    Xray {
        #[command(subcommand)]
        command: XrayCommand,
    },
    /// Print the account the configured credentials belong to
    Whoami,
    /// Show where each setting comes from and check the Jira and Xray
    /// credentials, without printing any setting's value
    Doctor,
}

#[derive(Subcommand)]
enum IssueCommand {
    /// Print an issue's content as markdown
    #[command(alias = "get", alias = "view")]
    Read {
        /// Canonical issue key (e.g. ABC-123)
        issue: String,
        /// Append the issue's comments, oldest first, up to 1000
        #[arg(long)]
        comments: bool,
    },
    /// List or download an issue's attachments; without a subcommand,
    /// list them
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Attachments {
        #[command(subcommand)]
        command: Option<AttachmentsCommand>,
        #[command(flatten)]
        list: ListArgs,
    },
    /// Search issues with JQL and print up to --limit matches as JSON
    Search {
        /// JQL query, passed to Jira unchanged. Use ORDER BY to sort.
        #[arg(long, value_name = "JQL", allow_hyphen_values = true)]
        jql: String,
        /// Accepted for compatibility; the output is always JSON
        #[arg(long)]
        json: bool,
        /// Maximum number of issues to return (1-1000)
        #[arg(
            long,
            value_name = "N",
            default_value_t = 20,
            value_parser = clap::value_parser!(u32).range(1..=1000)
        )]
        limit: u32,
    },
}

#[derive(Subcommand)]
enum AttachmentsCommand {
    /// List an issue's attachments as JSON without downloading them
    List(ListArgs),
    /// Download an issue's attachments, all or a selection (Unix only)
    Download {
        /// Canonical issue key (e.g. ABC-123)
        issue: String,
        /// Destination directory; defaults to ./<issue-key>/
        #[arg(long, value_name = "DIRECTORY")]
        out: Option<PathBuf>,
        #[command(flatten)]
        filters: AttachmentFilters,
    },
}

#[derive(Args)]
struct ListArgs {
    /// Canonical issue key (e.g. ABC-123)
    #[arg(required = true)]
    issue: Option<String>,
    /// Accepted for compatibility; the output is always JSON
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    filters: AttachmentFilters,
}

#[derive(Args)]
struct AttachmentFilters {
    /// Select attachments whose Jira filename matches this case-sensitive
    /// glob. Repeat for several. An attachment matching any --name or --id
    /// is selected; without either, all attachments are selected.
    #[arg(
        long = "name",
        value_name = "GLOB",
        value_parser = attachments::parse_name_pattern
    )]
    names: Vec<GlobMatcher>,
    /// Select the attachment with this ID. Repeat for several.
    #[arg(long = "id", value_name = "ID")]
    ids: Vec<String>,
}

impl AttachmentFilters {
    fn into_selection(self) -> AttachmentSelection {
        AttachmentSelection::new(self.names, self.ids)
    }
}

#[derive(Subcommand)]
enum XrayCommand {
    /// List the test runs of an Xray Test or Test Execution as JSON
    TestRuns {
        /// Canonical key of a Test or Test Execution issue (e.g. TEST-123)
        issue: String,
        /// Accepted for compatibility; the output is always JSON
        #[arg(long)]
        json: bool,
        /// Xray run status to keep, e.g. PASSED or a custom status ID.
        /// Repeat for several values; omit to keep every status.
        #[arg(long = "status", value_name = "STATUS")]
        statuses: Vec<String>,
        /// Sort the returned runs (not the full history) by this field
        #[arg(long, value_enum, value_name = "FIELD")]
        sort: Option<TestRunSortField>,
        /// Sort order for --sort; defaults to desc
        #[arg(long, value_enum, requires = "sort", value_name = "DIRECTION")]
        direction: Option<TestRunSortDirection>,
        /// Add each run's comment, defects, evidence, step results and
        /// automated results with their error log
        #[arg(long)]
        details: bool,
        /// Maximum number of runs to return (1-1000)
        #[arg(
            long,
            value_name = "N",
            default_value_t = 100,
            value_parser = clap::value_parser!(u32).range(1..=1000)
        )]
        limit: u32,
    },
}

fn main() {
    let cli = Cli::parse();

    match cli.command {
        Command::Issue { command } => run_issue(command),
        Command::Xray { command } => run_xray(command),
        Command::Whoami => commands::whoami(),
        Command::Doctor => commands::doctor(),
    }
}

fn run_issue(command: IssueCommand) -> ! {
    match command {
        IssueCommand::Read { issue, comments } => commands::read_issue(&issue, comments),
        IssueCommand::Attachments { command, list } => {
            run_attachments(command.unwrap_or(AttachmentsCommand::List(list)))
        }
        IssueCommand::Search {
            jql,
            json: _,
            limit,
        } => commands::search_issues(&jql, limit),
    }
}

fn run_attachments(command: AttachmentsCommand) -> ! {
    match command {
        AttachmentsCommand::List(ListArgs {
            issue,
            json: _,
            filters,
        }) => {
            // The key is optional in the type only because a subcommand
            // after `attachments` makes it so; clap requires it otherwise.
            let issue = issue.expect("clap requires the issue key");
            commands::list_attachments(&issue, &filters.into_selection())
        }
        AttachmentsCommand::Download {
            issue,
            out,
            filters,
        } => commands::download_attachments(&issue, out, &filters.into_selection()),
    }
}

fn run_xray(command: XrayCommand) -> ! {
    match command {
        XrayCommand::TestRuns {
            issue,
            json: _,
            statuses,
            sort,
            direction,
            details,
            limit,
        } => commands::xray_test_runs(&issue, statuses, sort, direction, details, limit),
    }
}
