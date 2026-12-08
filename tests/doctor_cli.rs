mod common;

use std::fs;
use std::process::Output;

use common::jcli_in;
use httpmock::Method::{GET, POST};
use httpmock::MockServer;

// base64 of "cli@example.com:cli-test-token"
const AUTH_HEADER: &str = "Basic Y2xpQGV4YW1wbGUuY29tOmNsaS10ZXN0LXRva2Vu";
const API_TOKEN: &str = "cli-test-token";
const XRAY_CLIENT_ID: &str = "xray-client-id";
const XRAY_CLIENT_SECRET: &str = "xray-client-secret";

/// A working directory and a home directory for one doctor run.
struct Setup {
    work: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl Setup {
    fn new() -> Self {
        Setup {
            work: tempfile::tempdir().unwrap(),
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn write_dot_env(&self, contents: &str) {
        fs::write(self.work.path().join(".env"), contents).unwrap();
    }

    fn write_user_file(&self, contents: &str) {
        let path = self.home.path().join(".config/jcli/config.toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn doctor(&self, env: &[(&str, &str)]) -> Output {
        let home = self.home.path().to_str().unwrap();
        let mut env = env.to_vec();
        env.push(("HOME", home));
        jcli_in(self.work.path(), &["doctor"], &env)
    }

    fn working_directory(&self) -> String {
        fs::canonicalize(self.work.path())
            .unwrap()
            .display()
            .to_string()
    }
}

fn jira_env(server: &MockServer) -> Vec<(&'static str, String)> {
    vec![
        ("JIRA_BASE_URL", server.base_url()),
        ("JIRA_EMAIL", "cli@example.com".to_owned()),
        ("JIRA_API_TOKEN", API_TOKEN.to_owned()),
    ]
}

fn refs<'a>(env: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    env.iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect()
}

fn myself(server: &MockServer, status: u16) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(GET)
            .path("/rest/api/3/myself")
            .header("Authorization", AUTH_HEADER);
        then.status(status).json_body(serde_json::json!({
            "accountId": "account-id",
            "displayName": "Jane Doe",
            "emailAddress": "jane@example.com"
        }));
    })
}

fn xray_auth(server: &MockServer, status: u16) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/authenticate")
            .json_body(serde_json::json!({
                "client_id": XRAY_CLIENT_ID,
                "client_secret": XRAY_CLIENT_SECRET,
            }));
        then.status(status).body("\"xray-bearer-token\"");
    })
}

fn any_request(server: &MockServer) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.any_request();
        then.status(200);
    })
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn assert_no_secrets(output: &Output) {
    for text in [stdout(output), stderr(output)] {
        for secret in [
            API_TOKEN,
            XRAY_CLIENT_SECRET,
            "cli@example.com",
            "xray-bearer-token",
        ] {
            assert!(!text.contains(secret), "leaked {secret:?}: {text}");
        }
    }
}

#[test]
fn reports_sources_and_accepted_jira_credentials_without_xray() {
    let setup = Setup::new();
    let server = MockServer::start();
    let myself = myself(&server, 200);

    let output = setup.doctor(&refs(&jira_env(&server)));

    myself.assert_calls(1);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    assert_eq!(
        stdout(&output),
        format!(
            "Working directory: {}\n\
             ./.env: not found\n\
             ~/.config/jcli/config.toml: not found\n\
             \n\
             JIRA_BASE_URL: environment\n\
             JIRA_EMAIL: environment\n\
             JIRA_API_TOKEN: environment\n\
             XRAY_BASE_URL: missing\n\
             XRAY_CLIENT_ID: missing\n\
             XRAY_CLIENT_SECRET: missing\n\
             \n\
             Jira: credentials accepted\n\
             Xray: not configured\n",
            setup.working_directory()
        )
    );
    assert_no_secrets(&output);
}

#[test]
fn names_the_source_of_each_setting() {
    let setup = Setup::new();
    let server = MockServer::start();
    let myself = myself(&server, 200);
    let auth = xray_auth(&server, 200);
    setup.write_dot_env(&format!(
        "JIRA_EMAIL=cli@example.com\nXRAY_BASE_URL={}\n",
        server.base_url()
    ));
    setup.write_user_file(&format!(
        "email = \"ignored@example.com\"\napi_token = \"{API_TOKEN}\"\n\
         xray_client_id = \"{XRAY_CLIENT_ID}\"\n\
         xray_client_secret = \"{XRAY_CLIENT_SECRET}\"\n"
    ));
    let base_url = server.base_url();

    let output = setup.doctor(&[("JIRA_BASE_URL", base_url.as_str())]);

    myself.assert_calls(1);
    auth.assert_calls(1);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    let stdout = stdout(&output);
    assert!(
        stdout.contains(
            "./.env: found\n\
             ~/.config/jcli/config.toml: found\n\
             \n\
             JIRA_BASE_URL: environment\n\
             JIRA_EMAIL: ./.env\n\
             JIRA_API_TOKEN: ~/.config/jcli/config.toml\n\
             XRAY_BASE_URL: ./.env\n\
             XRAY_CLIENT_ID: ~/.config/jcli/config.toml\n\
             XRAY_CLIENT_SECRET: ~/.config/jcli/config.toml\n\
             \n\
             Jira: credentials accepted\n\
             Xray: credentials accepted\n"
        ),
        "stdout: {stdout}"
    );
    assert!(!stdout.contains(setup.home.path().to_str().unwrap()));
    assert_no_secrets(&output);
}

#[test]
fn incomplete_jira_settings_exit_two_without_a_request() {
    let setup = Setup::new();
    let server = MockServer::start();
    let anything = any_request(&server);
    let base_url = server.base_url();

    let output = setup.doctor(&[("JIRA_BASE_URL", base_url.as_str()), ("JIRA_EMAIL", " ")]);

    anything.assert_calls(0);
    assert_eq!(output.status.code(), Some(2));
    let stdout = stdout(&output);
    assert!(
        stdout.contains("JIRA_EMAIL: environment (empty)\nJIRA_API_TOKEN: missing\n"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.ends_with(
            "Jira: configuration value JIRA_EMAIL is set but empty\nXray: not configured\n"
        ),
        "stdout: {stdout}"
    );
    assert_eq!(
        stderr(&output),
        "error: Jira: configuration value JIRA_EMAIL is set but empty\n"
    );
}

#[test]
fn rejected_jira_credentials_exit_three() {
    let setup = Setup::new();
    let server = MockServer::start();
    let myself = myself(&server, 401);

    let output = setup.doctor(&refs(&jira_env(&server)));

    myself.assert_calls(1);
    assert_eq!(output.status.code(), Some(3));
    let message = "Jira: authentication failed (401): check JIRA_EMAIL and JIRA_API_TOKEN";
    assert!(
        stdout(&output).ends_with(&format!("{message}\nXray: not configured\n")),
        "stdout: {}",
        stdout(&output)
    );
    assert_eq!(stderr(&output), format!("error: {message}\n"));
    assert_no_secrets(&output);
}

#[test]
fn rejected_xray_credentials_exit_three() {
    let setup = Setup::new();
    let server = MockServer::start();
    let myself = myself(&server, 200);
    let auth = xray_auth(&server, 401);
    let mut env = jira_env(&server);
    env.extend([
        ("XRAY_BASE_URL", server.base_url()),
        ("XRAY_CLIENT_ID", XRAY_CLIENT_ID.to_owned()),
        ("XRAY_CLIENT_SECRET", XRAY_CLIENT_SECRET.to_owned()),
    ]);

    let output = setup.doctor(&refs(&env));

    myself.assert_calls(1);
    auth.assert_calls(1);
    assert_eq!(output.status.code(), Some(3));
    let message = "Xray: Xray authentication failed (HTTP 401): \
                   check XRAY_CLIENT_ID and XRAY_CLIENT_SECRET";
    assert!(
        stdout(&output).ends_with(&format!("Jira: credentials accepted\n{message}\n")),
        "stdout: {}",
        stdout(&output)
    );
    assert_eq!(stderr(&output), format!("error: {message}\n"));
    assert_no_secrets(&output);
}

#[test]
fn partial_xray_settings_exit_two_without_an_xray_request() {
    let setup = Setup::new();
    let server = MockServer::start();
    let myself = myself(&server, 200);
    let auth = xray_auth(&server, 200);
    let mut env = jira_env(&server);
    env.push(("XRAY_CLIENT_ID", XRAY_CLIENT_ID.to_owned()));

    let output = setup.doctor(&refs(&env));

    myself.assert_calls(1);
    auth.assert_calls(0);
    assert_eq!(output.status.code(), Some(2));
    let message = "Xray: missing configuration value XRAY_BASE_URL \
                   (checked environment, ./.env, ~/.config/jcli/config.toml)";
    assert!(
        stdout(&output).ends_with(&format!("{message}\n")),
        "stdout: {}",
        stdout(&output)
    );
    assert_eq!(stderr(&output), format!("error: {message}\n"));
}

#[test]
fn a_malformed_dot_env_fails_naming_the_file() {
    let setup = Setup::new();
    let server = MockServer::start();
    let anything = any_request(&server);
    setup.write_dot_env(&format!("JIRA_API_TOKEN={API_TOKEN}\nnot a valid line\n"));

    let output = setup.doctor(&refs(&jira_env(&server)));

    anything.assert_calls(0);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        stderr(&output),
        "error: configuration file ./.env is malformed\n"
    );
}

#[test]
fn without_a_home_directory_the_user_file_is_not_checked() {
    let work = tempfile::tempdir().unwrap();
    let server = MockServer::start();
    let _myself = myself(&server, 200);

    let output = jcli_in(work.path(), &["doctor"], &refs(&jira_env(&server)));

    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout(&output);
    assert!(
        stdout.contains(
            "./.env: not found\nUser configuration file: none (neither XDG_CONFIG_HOME nor HOME is an absolute path)\n\n"
        ),
        "stdout: {stdout}"
    );
}

#[test]
fn the_user_file_outside_home_keeps_its_absolute_path() {
    let setup = Setup::new();
    let config_home = tempfile::tempdir().unwrap();
    let server = MockServer::start();
    let _myself = myself(&server, 200);
    let jira = jira_env(&server);
    let mut env = refs(&jira);
    env.push(("XDG_CONFIG_HOME", config_home.path().to_str().unwrap()));

    let output = setup.doctor(&env);

    assert_eq!(output.status.code(), Some(0));
    let expected = format!(
        "{}: not found\n",
        config_home.path().join("jcli/config.toml").display()
    );
    assert!(
        stdout(&output).contains(&expected),
        "stdout: {}",
        stdout(&output)
    );
}

fn xray_env(server: &MockServer) -> [(&'static str, String); 3] {
    [
        ("XRAY_BASE_URL", server.base_url()),
        ("XRAY_CLIENT_ID", XRAY_CLIENT_ID.to_owned()),
        ("XRAY_CLIENT_SECRET", XRAY_CLIENT_SECRET.to_owned()),
    ]
}

#[test]
fn a_jira_failure_wins_over_an_xray_failure() {
    let setup = Setup::new();
    let server = MockServer::start();
    let myself = myself(&server, 401);
    let auth = xray_auth(&server, 401);
    let mut env = jira_env(&server);
    env.extend(xray_env(&server));

    let output = setup.doctor(&refs(&env));

    myself.assert_calls(1);
    auth.assert_calls(1);
    assert_eq!(output.status.code(), Some(3));
    let jira = "Jira: authentication failed (401): check JIRA_EMAIL and JIRA_API_TOKEN";
    let xray = "Xray: Xray authentication failed (HTTP 401): \
                check XRAY_CLIENT_ID and XRAY_CLIENT_SECRET";
    assert!(
        stdout(&output).ends_with(&format!("{jira}\n{xray}\n")),
        "stdout: {}",
        stdout(&output)
    );
    assert_eq!(stderr(&output), format!("error: {jira}\n"));
}

#[test]
fn a_jira_configuration_error_still_checks_xray() {
    let setup = Setup::new();
    let server = MockServer::start();
    let myself = myself(&server, 200);
    let auth = xray_auth(&server, 200);
    let env = xray_env(&server);

    let output = setup.doctor(&refs(&env));

    myself.assert_calls(0);
    auth.assert_calls(1);
    assert_eq!(output.status.code(), Some(2));
    let jira = "Jira: missing configuration value JIRA_BASE_URL \
                (checked environment, ./.env, ~/.config/jcli/config.toml)";
    assert!(
        stdout(&output).ends_with(&format!("{jira}\nXray: credentials accepted\n")),
        "stdout: {}",
        stdout(&output)
    );
    assert_eq!(stderr(&output), format!("error: {jira}\n"));
}
