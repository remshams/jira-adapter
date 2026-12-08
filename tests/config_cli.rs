mod common;

use std::fs;

use common::jcli_in;

#[test]
fn a_missing_setting_names_the_checked_sources_with_short_paths() {
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();

    let output = jcli_in(
        work.path(),
        &["whoami"],
        &[("HOME", home.path().to_str().unwrap())],
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "error: missing configuration value JIRA_BASE_URL \
         (checked environment, ./.env, ~/.config/jcli/config.toml)\n"
    );
}

#[test]
fn a_malformed_user_file_is_named_without_its_contents() {
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".config/jcli/config.toml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "api_token = \"secret-token\"\nemail = ]\n").unwrap();

    let output = jcli_in(
        work.path(),
        &["whoami"],
        &[("HOME", home.path().to_str().unwrap())],
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "error: configuration file ~/.config/jcli/config.toml is malformed\n"
    );
}

#[test]
fn an_unreadable_dot_env_is_named() {
    let work = tempfile::tempdir().unwrap();
    fs::create_dir(work.path().join(".env")).unwrap();

    let output = jcli_in(work.path(), &["whoami"], &[]);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "error: configuration file ./.env cannot be read\n"
    );
}

#[test]
fn an_empty_home_does_not_shorten_the_user_file_path() {
    let work = tempfile::tempdir().unwrap();
    let config_home = tempfile::tempdir().unwrap();
    let config_home = config_home.path().to_str().unwrap();

    let output = jcli_in(
        work.path(),
        &["whoami"],
        &[("HOME", ""), ("XDG_CONFIG_HOME", config_home)],
    );

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "error: missing configuration value JIRA_BASE_URL \
             (checked environment, ./.env, {config_home}/jcli/config.toml)\n"
        )
    );
}
