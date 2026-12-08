//! The report `jcli doctor` prints: where each setting comes from and
//! whether Jira and Xray accept the credentials. It never shows a setting's
//! value.

use std::fmt::Write;

use crate::config::{JIRA_VARS, SettingState, Sources, XRAY_VARS};

/// The outcome of checking one service.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Check {
    /// The service accepted the credentials.
    Passed,
    /// Every setting of the service is missing. Only Xray is optional.
    NotConfigured,
    /// The settings are incomplete or invalid, so no request was sent.
    Configuration(String),
    /// The request failed or the service rejected the credentials.
    Request(String),
}

impl Check {
    fn status(&self) -> &str {
        match self {
            Check::Passed => "credentials accepted",
            Check::NotConfigured => "not configured",
            Check::Configuration(message) | Check::Request(message) => message,
        }
    }

    fn exit_code(&self) -> Option<i32> {
        match self {
            Check::Passed | Check::NotConfigured => None,
            Check::Configuration(_) => Some(2),
            Check::Request(_) => Some(3),
        }
    }
}

pub(crate) struct DoctorReport<'a> {
    pub working_directory: String,
    pub sources: &'a Sources,
    pub jira: Check,
    pub xray: Check,
}

impl DoctorReport<'_> {
    pub(crate) fn render(&self) -> String {
        let sources = self.sources;
        let mut report = format!("Working directory: {}\n", self.working_directory);
        report.push_str(&file_line(
            crate::config::DOT_ENV_LABEL,
            sources.has_dot_env(),
        ));
        match sources.user_file_label() {
            Some(label) => report.push_str(&file_line(label, sources.has_user_file())),
            None => report.push_str("User configuration file: none (neither XDG_CONFIG_HOME nor HOME is an absolute path)\n"),
        }
        report.push('\n');
        for name in JIRA_VARS.iter().chain(&XRAY_VARS) {
            let state = match sources.setting(name) {
                SettingState::Set(source) => sources.source_label(source).to_owned(),
                SettingState::Empty(source) => format!("{} (empty)", sources.source_label(source)),
                SettingState::Missing => "missing".to_owned(),
            };
            // Writing to a String cannot fail.
            let _ = writeln!(report, "{name}: {state}");
        }
        let _ = writeln!(report, "\nJira: {}", self.jira.status());
        let _ = writeln!(report, "Xray: {}", self.xray.status());
        report
    }

    /// The exit code and error line of the first failed check, Jira before
    /// Xray, or `None` when nothing failed.
    pub(crate) fn failure(&self) -> Option<(i32, String)> {
        [("Jira", &self.jira), ("Xray", &self.xray)]
            .into_iter()
            .find_map(|(service, check)| {
                check
                    .exit_code()
                    .map(|code| (code, format!("{service}: {}", check.status())))
            })
    }
}

fn file_line(label: &str, found: bool) -> String {
    let state = if found { "found" } else { "not found" };
    format!("{label}: {state}\n")
}
