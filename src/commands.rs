use std::io::{self, Write};
use std::path::PathBuf;

use crate::attachments::{self, AttachmentListOutput, AttachmentSelection};
use crate::config::{self, SettingState, XRAY_VARS};
use crate::doctor::{Check, DoctorReport};
use crate::issue;
use crate::issue_key::IssueKey;
use crate::jira::client::JiraClient;
use crate::output::terminal_field;
use crate::search::IssueSearchOutput;
use crate::xray::{
    TestRunSortDirection, TestRunSortField, TestRunsOutput, XrayClient, XrayIssueKind, sort_page,
};

pub(crate) fn read_issue(value: &str, with_comments: bool) -> ! {
    let issue_key = parse_issue_key(value);
    let config = load_config();
    let client = or_exit(JiraClient::new(&config), 3);
    let issue = or_exit(client.issue(&issue_key), 3);
    let remote_links = or_exit(client.remote_links(&issue_key), 3);
    let comments = with_comments.then(|| or_exit(client.comments(&issue_key), 3));
    write_stdout(&issue::render_issue(
        &issue,
        &remote_links,
        comments.as_ref(),
    ));
}

pub(crate) fn search_issues(jql: &str, limit: u32) -> ! {
    let config = load_config();
    let client = or_exit(JiraClient::new(&config), 3);
    let results = or_exit(client.search_issues(jql, limit), 3);
    write_stdout(&IssueSearchOutput::from_results(jql, results).to_pretty_json());
}

pub(crate) fn list_attachments(value: &str, selection: &AttachmentSelection) -> ! {
    let issue_key = parse_issue_key(value);
    let config = load_config();
    let client = or_exit(JiraClient::new(&config), 3);
    let metadata = selection.select(or_exit(client.attachments(&issue_key), 3));
    write_stdout(&AttachmentListOutput::from_attachments(&issue_key, metadata).to_pretty_json());
}

pub(crate) fn download_attachments(
    value: &str,
    output_directory: Option<PathBuf>,
    selection: &AttachmentSelection,
) -> ! {
    let issue_key = parse_issue_key(value);
    let output_directory = output_directory.unwrap_or_else(|| PathBuf::from(issue_key.as_str()));

    if !cfg!(unix) {
        exit(4, attachments::AttachmentError::UnsupportedPlatform);
    }

    let config = load_config();
    let client = or_exit(JiraClient::new(&config), 3);
    // Download planning and its limits see only the selected attachments.
    let metadata = selection.select(or_exit(client.attachments(&issue_key), 3));
    let manifest = match attachments::download_all(&client, &metadata, &output_directory) {
        Ok(manifest) => manifest,
        Err(error) => exit(attachment_exit_code(&error), error),
    };
    write_stdout(&manifest.stdout(&issue_key));
}

fn attachment_exit_code(error: &attachments::AttachmentError) -> i32 {
    if error.is_filesystem() { 4 } else { 3 }
}

pub(crate) fn xray_test_runs(
    value: &str,
    statuses: Vec<String>,
    sort: Option<TestRunSortField>,
    direction: Option<TestRunSortDirection>,
    details: bool,
    limit: u32,
) -> ! {
    let issue_key = parse_issue_key(value);
    // Both configuration sets are resolved from one read of the sources
    // before any request, so a missing setting fails without touching the
    // network.
    let sources = or_exit(config::Sources::load(), 2);
    let config = or_exit(config::Config::from_sources(&sources), 2);
    let xray_config = or_exit(config::XrayConfig::from_sources(&sources), 2);
    let jira_client = or_exit(JiraClient::new(&config), 3);
    let issue = or_exit(jira_client.issue_reference(&issue_key), 3);
    // The issue type picks the Xray filter. Any other type fails here,
    // before an Xray request is sent.
    let kind = or_exit(
        XrayIssueKind::for_issue(issue_key.as_str(), issue.issue_type.as_deref()),
        3,
    );
    let xray_client = or_exit(XrayClient::new(&xray_config), 3);
    let statuses = if statuses.is_empty() {
        None
    } else {
        Some(statuses.as_slice())
    };
    let mut page = or_exit(
        xray_client.test_runs(kind, &issue.id, statuses, details, limit as usize),
        3,
    );
    if let Some(field) = sort {
        // A sort without an explicit direction defaults to desc. Sorting
        // applies to the runs of all fetched pages, never to the full
        // history.
        let direction = direction.unwrap_or(TestRunSortDirection::Desc);
        sort_page(&mut page, field, direction);
    }
    write_stdout(
        &TestRunsOutput::from_page(issue_key.as_str(), kind, &page, details).to_pretty_json(),
    );
}

pub(crate) fn whoami() -> ! {
    let config = load_config();
    let client = or_exit(JiraClient::new(&config), 3);
    match client.myself() {
        Ok(account) => {
            let display_name = terminal_field(account.display_name.as_deref(), "<unknown>");
            let email = terminal_field(account.email_address.as_deref(), "<no email shown>");
            let account_id = terminal_field(Some(&account.account_id), "<unknown account>");
            write_stdout(&format!("{display_name} <{email}> ({account_id})\n"));
        }
        Err(error) => exit(3, error),
    }
}

/// Prints where each setting comes from, then checks the Jira credentials
/// and, when any Xray setting is present, the Xray credentials. The report
/// goes to stdout even when a check fails; the first failure also goes to
/// stderr and sets the exit code.
pub(crate) fn doctor() -> ! {
    let sources = or_exit(config::Sources::load(), 2);
    let working_directory = std::env::current_dir()
        .map(|path| path.display().to_string())
        .ok();
    let report = DoctorReport {
        working_directory: terminal_field(working_directory.as_deref(), "<unknown>"),
        sources: &sources,
        jira: check_jira(&sources),
        xray: check_xray(&sources),
    };
    let rendered = report.render();
    match report.failure() {
        None => write_stdout(&rendered),
        Some((code, message)) => {
            print_stdout(&rendered);
            exit(code, message)
        }
    }
}

fn check_jira(sources: &config::Sources) -> Check {
    let config = match config::Config::from_sources(sources) {
        Ok(config) => config,
        Err(error) => return Check::Configuration(error.to_string()),
    };
    match JiraClient::new(&config).and_then(|client| client.myself()) {
        Ok(_) => Check::Passed,
        Err(error) => Check::Request(error.to_string()),
    }
}

fn check_xray(sources: &config::Sources) -> Check {
    if XRAY_VARS
        .iter()
        .all(|name| sources.setting(name) == SettingState::Missing)
    {
        return Check::NotConfigured;
    }
    let config = match config::XrayConfig::from_sources(sources) {
        Ok(config) => config,
        Err(error) => return Check::Configuration(error.to_string()),
    };
    match XrayClient::new(&config).and_then(|client| client.check_credentials()) {
        Ok(()) => Check::Passed,
        Err(error) => Check::Request(error.to_string()),
    }
}

fn parse_issue_key(value: &str) -> IssueKey {
    match value.parse() {
        Ok(issue) => issue,
        Err(error) => exit(1, error),
    }
}

fn load_config() -> config::Config {
    // Load configuration only after command arguments that guard
    // configuration access have been validated. Config::load parses the
    // exact `.env` in the working directory itself, without mutating the
    // process environment.
    match config::Config::load() {
        Ok(config) => config,
        Err(error) => exit(2, error),
    }
}

fn write_stdout(output: &str) -> ! {
    print_stdout(output);
    std::process::exit(0);
}

/// Writes `output` to stdout in one call, or exits 4 when that fails.
fn print_stdout(output: &str) {
    if let Err(error) = io::stdout().write_all(output.as_bytes()) {
        exit(4, error);
    }
}

fn or_exit<T>(result: Result<T, impl std::fmt::Display>, code: i32) -> T {
    match result {
        Ok(value) => value,
        Err(error) => exit(code, error),
    }
}

fn exit(code: i32, error: impl std::fmt::Display) -> ! {
    eprintln!("error: {error}");
    std::process::exit(code);
}
