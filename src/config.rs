use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;
use url::Url;

pub const BASE_URL_VAR: &str = "JIRA_BASE_URL";
pub const EMAIL_VAR: &str = "JIRA_EMAIL";
pub const API_TOKEN_VAR: &str = "JIRA_API_TOKEN";
pub const XRAY_BASE_URL_VAR: &str = "XRAY_BASE_URL";
pub const XRAY_CLIENT_ID_VAR: &str = "XRAY_CLIENT_ID";
pub const XRAY_CLIENT_SECRET_VAR: &str = "XRAY_CLIENT_SECRET";

/// Everything jcli needs to authenticate against a Jira Cloud instance:
/// the instance base URL plus an email and API token for Basic auth.
///
/// The manual `Debug` implementation prints a sanitized base URL only; the
/// email and API token never reach debug output.
pub struct Config {
    pub base_url: Url,
    pub email: String,
    pub api_token: String,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("base_url", &SanitizedUrl(&self.base_url))
            .finish_non_exhaustive()
    }
}

pub const JIRA_VARS: [&str; 3] = [BASE_URL_VAR, EMAIL_VAR, API_TOKEN_VAR];
pub const XRAY_VARS: [&str; 3] = [
    XRAY_BASE_URL_VAR,
    XRAY_CLIENT_ID_VAR,
    XRAY_CLIENT_SECRET_VAR,
];

/// How errors and `jcli doctor` name the `.env` file. jcli only ever reads
/// the `.env` in the working directory, so the relative form is exact and
/// keeps the project path out of messages that agents paste elsewhere.
pub const DOT_ENV_LABEL: &str = "./.env";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("missing configuration value {name} (checked {})", checked_sources(.user_file.as_deref()))]
    Missing {
        name: &'static str,
        user_file: Option<String>,
    },
    #[error("configuration value {0} is set but empty")]
    Empty(&'static str),
    #[error("invalid URL in {0}")]
    InvalidBaseUrl(&'static str),
    #[error("configuration file {0} cannot be read")]
    Unreadable(String),
    #[error("configuration file {0} is malformed")]
    Malformed(String),
}

fn checked_sources(user_file: Option<&str>) -> String {
    match user_file {
        Some(user_file) => format!("environment, {DOT_ENV_LABEL}, {user_file}"),
        None => format!("environment, {DOT_ENV_LABEL}"),
    }
}

/// One setting's value within a single source. Presence is tracked even when
/// the value is unusable (blank or non-Unicode), because a present value in
/// a higher-priority source is authoritative and must not silently fall
/// through to a lower-priority one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Lookup {
    Absent,
    NonUnicode,
    Value(String),
}

impl Lookup {
    fn from_os(value: Option<OsString>) -> Self {
        match value {
            None => Lookup::Absent,
            Some(value) => match value.into_string() {
                Ok(value) => Lookup::Value(value),
                Err(_) => Lookup::NonUnicode,
            },
        }
    }
}

/// Debug wrapper that renders a URL without its userinfo, query, and
/// fragment parts, so credentials or tracking data in those parts never
/// reach debug output. The path stays visible because it is needed to
/// identify the instance. No validation happens here; the URL is only
/// re-rendered from its already-parsed parts.
pub(crate) struct SanitizedUrl<'a>(pub &'a Url);

impl fmt::Debug for SanitizedUrl<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut sanitized = format!("{}://", self.0.scheme());
        if let Some(host) = self.0.host_str() {
            sanitized.push_str(host);
            if let Some(port) = self.0.port() {
                sanitized.push_str(&format!(":{port}"));
            }
        }
        sanitized.push_str(self.0.path());
        write!(f, "{sanitized:?}")
    }
}

impl Config {
    /// Loads the Jira settings from the process environment, the `.env` in
    /// the working directory and the per-user TOML file. See [`Sources`]
    /// for the precedence rules.
    pub fn load() -> Result<Self, ConfigError> {
        Self::from_sources(&Sources::load()?)
    }

    pub fn from_sources(sources: &Sources) -> Result<Self, ConfigError> {
        let base_url = sources.resolved(BASE_URL_VAR)?;
        Ok(Config {
            base_url: normalize_base_url(&base_url, BASE_URL_VAR)?,
            email: sources.resolved(EMAIL_VAR)?,
            api_token: sources.resolved(API_TOKEN_VAR)?,
        })
    }
}

/// Everything the Xray Cloud client needs: the Xray base URL plus the API
/// key credentials used to mint a short-lived bearer token.
///
/// Resolving it is optional by design: Jira-only commands never call
/// [`XrayConfig::from_sources`], so Xray settings are only required when an
/// Xray command runs.
///
/// The manual `Debug` implementation prints a sanitized base URL only; the
/// client ID and secret never reach debug output.
pub struct XrayConfig {
    pub base_url: Url,
    pub client_id: String,
    pub client_secret: String,
}

impl fmt::Debug for XrayConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("XrayConfig")
            .field("base_url", &SanitizedUrl(&self.base_url))
            .finish_non_exhaustive()
    }
}

impl XrayConfig {
    pub fn from_sources(sources: &Sources) -> Result<Self, ConfigError> {
        let base_url = sources.resolved(XRAY_BASE_URL_VAR)?;
        Ok(XrayConfig {
            base_url: normalize_base_url(&base_url, XRAY_BASE_URL_VAR)?,
            client_id: sources.resolved(XRAY_CLIENT_ID_VAR)?,
            client_secret: sources.resolved(XRAY_CLIENT_SECRET_VAR)?,
        })
    }
}

/// Where a setting's value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Environment,
    DotEnv,
    UserFile,
}

/// What the sources hold for one setting, without its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingState {
    Set(Source),
    /// Present but blank, or not valid Unicode in the environment. The
    /// setting fails even when a lower source has a value.
    Empty(Source),
    Missing,
}

/// The per-user TOML file: how messages name it, and its values when it
/// exists.
struct UserFile {
    label: String,
    values: Option<FileValues>,
}

/// The three configuration sources, read once.
///
/// Precedence per setting is the process environment, then the exact `.env`
/// in the working directory, then the per-user TOML file. A present value
/// in a higher source always wins, even when it is blank or non-Unicode;
/// only an absent value falls through. The `.env` is parsed without
/// mutating the process environment so values keep their source.
///
/// Both files are read on load, so a broken file fails every command, even
/// one whose settings all come from the environment.
///
/// `Sources` has no `Debug` implementation, because it holds credentials.
pub struct Sources {
    env: BTreeMap<&'static str, Lookup>,
    dot_env: Option<BTreeMap<String, String>>,
    user_file: Option<UserFile>,
}

impl Sources {
    pub fn load() -> Result<Self, ConfigError> {
        let dot_env = read_dot_env(Path::new(".env"))?;
        let home = env::var_os("HOME");
        let user_file = match discover_config_path(
            env::var_os("XDG_CONFIG_HOME").as_deref(),
            home.as_deref(),
        ) {
            Some(path) => {
                let label = path_label(&path, home.as_deref());
                let values = read_config_file(&path, &label)?;
                Some(UserFile { label, values })
            }
            None => None,
        };
        let env = JIRA_VARS
            .iter()
            .chain(&XRAY_VARS)
            .map(|name| (*name, Lookup::from_os(env::var_os(name))))
            .collect();
        Ok(Sources {
            env,
            dot_env,
            user_file,
        })
    }

    /// Whether the `.env` in the working directory exists.
    pub fn has_dot_env(&self) -> bool {
        self.dot_env.is_some()
    }

    /// How messages name the per-user TOML file, or `None` when jcli has no
    /// absolute `XDG_CONFIG_HOME` or `HOME` to look in.
    pub fn user_file_label(&self) -> Option<&str> {
        self.user_file.as_ref().map(|file| file.label.as_str())
    }

    /// Whether the per-user TOML file exists.
    pub fn has_user_file(&self) -> bool {
        self.user_file
            .as_ref()
            .is_some_and(|file| file.values.is_some())
    }

    /// How messages name a source.
    pub fn source_label(&self, source: Source) -> &str {
        match source {
            Source::Environment => "environment",
            Source::DotEnv => DOT_ENV_LABEL,
            // A setting comes from the user file only when there is one.
            Source::UserFile => self.user_file_label().unwrap_or_default(),
        }
    }

    /// Reports which source sets `name` and whether the value has content.
    pub fn setting(&self, name: &str) -> SettingState {
        match self.lookup(name) {
            Some((source, Lookup::Value(value))) if has_content(&value) => {
                SettingState::Set(source)
            }
            Some((source, _)) => SettingState::Empty(source),
            None => SettingState::Missing,
        }
    }

    /// The first source that holds `name`. An absent value falls through;
    /// a blank or non-Unicode one does not.
    fn lookup(&self, name: &str) -> Option<(Source, Lookup)> {
        if let Some(lookup) = self
            .env
            .get(name)
            .filter(|lookup| **lookup != Lookup::Absent)
        {
            return Some((Source::Environment, lookup.clone()));
        }
        if let Some(value) = self.dot_env.as_ref().and_then(|values| values.get(name)) {
            return Some((Source::DotEnv, Lookup::Value(value.clone())));
        }
        let file = self.user_file.as_ref()?.values.as_ref()?;
        file.get(name)
            .map(|value| (Source::UserFile, Lookup::Value(value.to_owned())))
    }

    /// Picks one setting's value. A present-but-blank value must not fall
    /// through to a lower source: that could combine credentials from two
    /// different sources.
    fn resolved(&self, name: &'static str) -> Result<String, ConfigError> {
        match self.lookup(name) {
            Some((_, Lookup::Value(value))) if has_content(&value) => Ok(value),
            Some(_) => Err(ConfigError::Empty(name)),
            None => Err(ConfigError::Missing {
                name,
                user_file: self.user_file_label().map(str::to_owned),
            }),
        }
    }
}

/// Names a path for messages, with the home directory shortened to `~` so
/// the user name stays out of output that agents paste elsewhere. Only an
/// absolute home directory counts: an empty one would prefix every path.
fn path_label(path: &Path, home: Option<&OsStr>) -> String {
    let home = home.map(Path::new).filter(|home| home.is_absolute());
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(relative) => format!("~/{}", relative.display()),
        None => path.display().to_string(),
    }
}

/// Flat schema of `config.toml`. Keys are lowercase and optional because the
/// environment may supply any subset; the `xray_*` keys mirror the `XRAY_*`
/// variables and stay optional so Jira-only setups need no Xray values.
/// Unknown keys are rejected so typos fail loudly instead of silently
/// disabling a setting.
///
/// The manual `Debug` implementation prints only which settings are
/// present; raw URLs (which may carry userinfo, query, or fragment data)
/// and credentials never reach debug output, even in test assertion
/// messages.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileValues {
    base_url: Option<String>,
    email: Option<String>,
    api_token: Option<String>,
    xray_base_url: Option<String>,
    xray_client_id: Option<String>,
    xray_client_secret: Option<String>,
}

impl fmt::Debug for FileValues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileValues")
            .field("base_url", &self.base_url.is_some())
            .field("email", &self.email.is_some())
            .field("api_token", &self.api_token.is_some())
            .field("xray_base_url", &self.xray_base_url.is_some())
            .field("xray_client_id", &self.xray_client_id.is_some())
            .field("xray_client_secret", &self.xray_client_secret.is_some())
            .finish()
    }
}

impl FileValues {
    fn get(&self, name: &str) -> Option<&str> {
        match name {
            BASE_URL_VAR => self.base_url.as_deref(),
            EMAIL_VAR => self.email.as_deref(),
            API_TOKEN_VAR => self.api_token.as_deref(),
            _ => self.xray_value(name),
        }
    }

    fn xray_value(&self, name: &str) -> Option<&str> {
        match name {
            XRAY_BASE_URL_VAR => self.xray_base_url.as_deref(),
            XRAY_CLIENT_ID_VAR => self.xray_client_id.as_deref(),
            XRAY_CLIENT_SECRET_VAR => self.xray_client_secret.as_deref(),
            _ => None,
        }
    }
}

/// Reads the exact `.env` in the given directory — no ancestor search —
/// without mutating the process environment. A missing file is `None`.
/// Duplicate keys keep the first assignment, matching `dotenvy::from_path`
/// (and `dotenv()`); `from_path_override` is the last-wins variant and is
/// not what jcli uses.
fn read_dot_env(path: &Path) -> Result<Option<BTreeMap<String, String>>, ConfigError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ConfigError::Unreadable(DOT_ENV_LABEL.to_owned())),
    };
    // `dotenvy::Iter::load` removes this marker before parsing. Keep the
    // same behavior while parsing without mutating the process environment.
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    let malformed = || ConfigError::Malformed(DOT_ENV_LABEL.to_owned());
    let contents = std::str::from_utf8(bytes).map_err(|_| malformed())?;
    let mut values = BTreeMap::new();
    for entry in dotenvy::Iter::new(contents.as_bytes()) {
        let Ok((key, value)) = entry else {
            return Err(malformed());
        };
        values.entry(key).or_insert(value);
    }
    Ok(Some(values))
}

/// Reads and parses the optional per-user TOML configuration file. A
/// missing file is normal and yields `None`; anything else wrong with a
/// present file is an error that names the file by `label` and never
/// echoes its contents.
fn read_config_file(path: &Path, label: &str) -> Result<Option<FileValues>, ConfigError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ConfigError::Unreadable(label.to_owned())),
    };
    let malformed = || ConfigError::Malformed(label.to_owned());
    let contents = String::from_utf8(bytes).map_err(|_| malformed())?;
    parse_config_file(&contents).map(Some).ok_or_else(malformed)
}

fn parse_config_file(contents: &str) -> Option<FileValues> {
    toml::from_str(contents).ok()
}

/// Picks the per-user configuration file: `$XDG_CONFIG_HOME/jcli/config.toml`
/// when `XDG_CONFIG_HOME` is set, non-empty and absolute, otherwise
/// `~/.config/jcli/config.toml` when the home directory is absolute. A
/// relative value would resolve against the current working directory and
/// is therefore never used as a credential path. There is no system-wide
/// fallback.
fn discover_config_path(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(config_home) = xdg.filter(|value| !value.is_empty()) {
        let config_home = Path::new(config_home);
        if config_home.is_absolute() {
            return Some(config_home.join("jcli").join("config.toml"));
        }
    }
    let home = Path::new(home?);
    if !home.is_absolute() {
        return None;
    }
    Some(home.join(".config").join("jcli").join("config.toml"))
}

fn has_content(value: &str) -> bool {
    !value.trim().is_empty()
}

/// Ensures the base URL ends in `/` so that `Url::join` with a relative API
/// path appends to the path instead of replacing its last segment:
/// `https://x/browse` + `rest/...` would otherwise lose `/browse`.
fn normalize_base_url(raw: &str, name: &'static str) -> Result<Url, ConfigError> {
    let mut url = Url::parse(raw).map_err(|_| ConfigError::InvalidBaseUrl(name))?;
    if !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Lookup + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| Lookup::Value((*value).to_owned()))
                .unwrap_or(Lookup::Absent)
        }
    }

    fn absent(_: &str) -> Lookup {
        Lookup::Absent
    }

    const USER_FILE_LABEL: &str = "~/.config/jcli/config.toml";

    /// Builds `Sources` from an environment lookup, the `.env` values and
    /// the parsed TOML values, so tests never touch the real environment or
    /// filesystem. A given TOML file is named by `USER_FILE_LABEL`.
    fn sources(
        env: impl Fn(&str) -> Lookup,
        dot_env: Option<&BTreeMap<String, String>>,
        file: Option<&FileValues>,
    ) -> Sources {
        Sources {
            env: JIRA_VARS
                .iter()
                .chain(&XRAY_VARS)
                .map(|name| (*name, env(name)))
                .collect(),
            dot_env: dot_env.cloned(),
            user_file: file.map(|values| UserFile {
                label: USER_FILE_LABEL.to_owned(),
                values: Some(values.clone()),
            }),
        }
    }

    fn missing(name: &'static str, user_file: Option<&str>) -> ConfigError {
        ConfigError::Missing {
            name,
            user_file: user_file.map(str::to_owned),
        }
    }

    fn dot_env_values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    const ALL: &[(&str, &str)] = &[
        (BASE_URL_VAR, "https://example.atlassian.net"),
        (EMAIL_VAR, "jane@example.com"),
        (API_TOKEN_VAR, "secret-token"),
    ];

    fn file_values(contents: &str) -> FileValues {
        parse_config_file(contents).unwrap()
    }

    const FULL_FILE: &str = "base_url = \"https://file.example.com\"\n\
                             email = \"file@example.com\"\n\
                             api_token = \"file-token\"\n";

    #[test]
    fn loads_all_three_variables() {
        let config = Config::from_sources(&sources(vars(ALL), None, None)).unwrap();
        assert_eq!(config.base_url.as_str(), "https://example.atlassian.net/");
        assert_eq!(config.email, "jane@example.com");
        assert_eq!(config.api_token, "secret-token");
    }

    #[test]
    fn keeps_a_base_url_with_a_path_prefix_intact() {
        let mut all = ALL.to_vec();
        all[0] = (BASE_URL_VAR, "https://example.com/jira");
        let config = Config::from_sources(&sources(vars(&all), None, None)).unwrap();
        assert_eq!(config.base_url.as_str(), "https://example.com/jira/");
    }

    #[test]
    fn accepts_a_plaintext_url_that_parses() {
        let mut all = ALL.to_vec();
        all[0] = (BASE_URL_VAR, "http://localhost:8080");
        let config = Config::from_sources(&sources(vars(&all), None, None)).unwrap();
        assert_eq!(config.base_url.as_str(), "http://localhost:8080/");
    }

    #[test]
    fn reports_the_first_missing_variable() {
        let err = Config::from_sources(&sources(vars(&ALL[1..]), None, None)).unwrap_err();
        assert_eq!(err, missing(BASE_URL_VAR, None));

        let without_token = &ALL[..2];
        let err = Config::from_sources(&sources(vars(without_token), None, None)).unwrap_err();
        assert_eq!(err, missing(API_TOKEN_VAR, None));
    }

    #[test]
    fn treats_empty_and_whitespace_values_as_missing_content() {
        let all = [
            (BASE_URL_VAR, "https://example.atlassian.net"),
            (EMAIL_VAR, "  "),
            (API_TOKEN_VAR, "token"),
        ];
        assert_eq!(
            Config::from_sources(&sources(vars(&all), None, None)).unwrap_err(),
            ConfigError::Empty(EMAIL_VAR)
        );
    }

    #[test]
    fn a_blank_environment_value_is_authoritative_and_never_falls_through() {
        let file = file_values(FULL_FILE);
        let dot_env = dot_env_values(&[(EMAIL_VAR, "env@example.com")]);
        let all = [
            (BASE_URL_VAR, "https://example.atlassian.net"),
            (EMAIL_VAR, ""),
            (API_TOKEN_VAR, "token"),
        ];

        assert_eq!(
            Config::from_sources(&sources(vars(&all), Some(&dot_env), Some(&file))).unwrap_err(),
            ConfigError::Empty(EMAIL_VAR)
        );
    }

    #[test]
    fn a_non_unicode_environment_value_is_authoritative_and_never_falls_through() {
        let file = file_values(FULL_FILE);
        let env = |name: &str| match name {
            EMAIL_VAR => Lookup::NonUnicode,
            BASE_URL_VAR => Lookup::Value("https://example.atlassian.net".to_owned()),
            API_TOKEN_VAR => Lookup::Value("token".to_owned()),
            _ => Lookup::Absent,
        };

        assert_eq!(
            Config::from_sources(&sources(env, None, Some(&file))).unwrap_err(),
            ConfigError::Empty(EMAIL_VAR)
        );
    }

    #[test]
    fn rejects_a_base_url_that_is_not_parseable() {
        let all = [
            (BASE_URL_VAR, "not a url"),
            (EMAIL_VAR, "jane@example.com"),
            (API_TOKEN_VAR, "token"),
        ];
        assert_eq!(
            Config::from_sources(&sources(vars(&all), None, None)).unwrap_err(),
            ConfigError::InvalidBaseUrl(BASE_URL_VAR)
        );
        assert_eq!(
            ConfigError::InvalidBaseUrl(BASE_URL_VAR).to_string(),
            "invalid URL in JIRA_BASE_URL"
        );
    }

    #[test]
    fn debug_output_never_contains_credentials() {
        let config = Config::from_sources(&sources(vars(ALL), None, None)).unwrap();
        let rendered = format!("{config:?}");
        assert!(rendered.contains("base_url"));
        assert!(!rendered.contains("jane@example.com"));
        assert!(!rendered.contains("secret-token"));

        let file = file_values(FULL_FILE);
        let rendered = format!("{file:?}");
        assert!(!rendered.contains("file@example.com"));
        assert!(!rendered.contains("file-token"));
    }

    #[test]
    fn parses_the_flat_schema() {
        let file = file_values(FULL_FILE);
        assert_eq!(file.base_url.as_deref(), Some("https://file.example.com"));
        assert_eq!(file.email.as_deref(), Some("file@example.com"));
        assert_eq!(file.api_token.as_deref(), Some("file-token"));
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(parse_config_file("base_ur1 = \"https://x\"\n").is_none());
        assert!(parse_config_file("[table]\nkey = \"x\"\n").is_none());
    }

    #[test]
    fn malformed_file_names_the_file_without_its_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let secret = "token-value";
        write_file(
            &path,
            &format!("base_url = \"https://x\"\nemail = 123\napi_token = \"{secret}\"\n"),
        );

        let error = read_config_file(&path, USER_FILE_LABEL).unwrap_err();

        assert_eq!(error, ConfigError::Malformed(USER_FILE_LABEL.to_owned()));
        let message = error.to_string();
        assert_eq!(
            message,
            "configuration file ~/.config/jcli/config.toml is malformed"
        );
        assert!(!message.contains(secret));
        assert!(!message.contains("email = 123"));
    }

    #[test]
    fn environment_values_override_dot_env_and_the_file() {
        let file = file_values(FULL_FILE);
        let dot_env = dot_env_values(&[
            (BASE_URL_VAR, "https://dotenv.example.com"),
            (EMAIL_VAR, "dotenv@example.com"),
            (API_TOKEN_VAR, "dotenv-token"),
        ]);
        let config =
            Config::from_sources(&sources(vars(ALL), Some(&dot_env), Some(&file))).unwrap();
        assert_eq!(config.base_url.as_str(), "https://example.atlassian.net/");
        assert_eq!(config.email, "jane@example.com");
        assert_eq!(config.api_token, "secret-token");
    }

    #[test]
    fn dot_env_values_override_the_file() {
        let file = file_values(FULL_FILE);
        let dot_env = dot_env_values(&[
            (BASE_URL_VAR, "https://dotenv.example.com"),
            (EMAIL_VAR, "dotenv@example.com"),
            (API_TOKEN_VAR, "dotenv-token"),
        ]);

        let config = Config::from_sources(&sources(absent, Some(&dot_env), Some(&file))).unwrap();
        assert_eq!(config.base_url.as_str(), "https://dotenv.example.com/");
        assert_eq!(config.email, "dotenv@example.com");
        assert_eq!(config.api_token, "dotenv-token");
    }

    #[test]
    fn the_file_supplies_values_only_when_the_dot_env_supplies_none() {
        let file = file_values(FULL_FILE);
        let config = Config::from_sources(&sources(vars(&ALL[..1]), None, Some(&file))).unwrap();
        assert_eq!(config.base_url.as_str(), "https://example.atlassian.net/");
        assert_eq!(config.email, "file@example.com");
        assert_eq!(config.api_token, "file-token");
    }

    #[test]
    fn file_only_configuration() {
        let file = file_values(FULL_FILE);
        let config = Config::from_sources(&sources(absent, None, Some(&file))).unwrap();
        assert_eq!(config.base_url.as_str(), "https://file.example.com/");
        assert_eq!(config.email, "file@example.com");
        assert_eq!(config.api_token, "file-token");
    }

    #[test]
    fn an_empty_dot_env_file_keeps_the_file_active() {
        let file = file_values(FULL_FILE);
        let dot_env = BTreeMap::new();

        let config = Config::from_sources(&sources(absent, Some(&dot_env), Some(&file))).unwrap();
        assert_eq!(config.base_url.as_str(), "https://file.example.com/");
    }

    #[test]
    fn a_blank_dot_env_value_is_authoritative() {
        let file = file_values(FULL_FILE);
        let dot_env = dot_env_values(&[(EMAIL_VAR, "   ")]);
        let all = [
            (BASE_URL_VAR, "https://example.atlassian.net"),
            (API_TOKEN_VAR, "token"),
        ];

        assert_eq!(
            Config::from_sources(&sources(vars(&all), Some(&dot_env), Some(&file))).unwrap_err(),
            ConfigError::Empty(EMAIL_VAR)
        );
    }

    #[test]
    fn an_invalid_dot_env_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(".env"),
            "JIRA_EMAIL=partial@example.com\nnot a valid line\n",
        )
        .unwrap();

        let error = read_dot_env(&dir.path().join(".env")).unwrap_err();
        assert_eq!(error, ConfigError::Malformed(DOT_ENV_LABEL.to_owned()));
        assert_eq!(error.to_string(), "configuration file ./.env is malformed");
    }

    #[test]
    fn an_unreadable_dot_env_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        fs::create_dir(&path).unwrap();

        let error = read_dot_env(&path).unwrap_err();
        assert_eq!(error, ConfigError::Unreadable(DOT_ENV_LABEL.to_owned()));
        assert_eq!(
            error.to_string(),
            "configuration file ./.env cannot be read"
        );
    }

    #[test]
    fn a_value_missing_from_all_sources_is_a_configuration_error() {
        let file = file_values("base_url = \"https://file.example.com\"\n");
        let error = Config::from_sources(&sources(absent, None, Some(&file))).unwrap_err();
        assert_eq!(error, missing(EMAIL_VAR, Some(USER_FILE_LABEL)));
        assert_eq!(
            error.to_string(),
            "missing configuration value JIRA_EMAIL \
             (checked environment, ./.env, ~/.config/jcli/config.toml)"
        );
    }

    #[test]
    fn a_blank_file_value_reports_empty_while_an_omitted_key_reports_missing() {
        let file = file_values("base_url = \"https://file.example.com\"\nemail = \"\"\n");
        assert_eq!(
            Config::from_sources(&sources(absent, None, Some(&file))).unwrap_err(),
            ConfigError::Empty(EMAIL_VAR)
        );

        let file = file_values("base_url = \"https://file.example.com\"\n");
        assert_eq!(
            Config::from_sources(&sources(absent, None, Some(&file))).unwrap_err(),
            missing(EMAIL_VAR, Some(USER_FILE_LABEL))
        );
    }

    #[test]
    fn file_values_are_validated_like_environment_values() {
        let file = file_values("base_url = \"not a url\"\n");
        assert_eq!(
            Config::from_sources(&sources(absent, None, Some(&file))).unwrap_err(),
            ConfigError::InvalidBaseUrl(BASE_URL_VAR)
        );
    }

    #[test]
    fn reads_the_exact_dot_env_file_without_touching_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(dir.path().join(".env"), "JIRA_EMAIL=root@example.com\n").unwrap();

        assert!(read_dot_env(&nested.join(".env")).unwrap().is_none());

        let values = read_dot_env(&dir.path().join(".env")).unwrap().unwrap();
        assert_eq!(
            values.get(EMAIL_VAR).map(String::as_str),
            Some("root@example.com")
        );
    }

    #[test]
    fn a_missing_dot_env_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_dot_env(&dir.path().join(".env")).unwrap().is_none());
    }

    #[test]
    fn duplicate_dot_env_keys_keep_the_first_assignment() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(".env"),
            "JIRA_EMAIL=first@example.com\nJIRA_EMAIL=second@example.com\n",
        )
        .unwrap();

        let values = read_dot_env(&dir.path().join(".env")).unwrap().unwrap();
        assert_eq!(
            values.get(EMAIL_VAR).map(String::as_str),
            Some("first@example.com")
        );
    }

    #[test]
    fn a_bom_prefixed_dot_env_is_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"JIRA_EMAIL=bom@example.com\n");
        fs::write(dir.path().join(".env"), bytes).unwrap();

        let values = read_dot_env(&dir.path().join(".env")).unwrap().unwrap();
        assert_eq!(
            values.get(EMAIL_VAR).map(String::as_str),
            Some("bom@example.com")
        );
    }

    #[test]
    fn setting_names_the_source_that_wins_without_the_value() {
        let file = file_values(FULL_FILE);
        let dot_env = dot_env_values(&[(EMAIL_VAR, "dotenv@example.com"), (API_TOKEN_VAR, " ")]);
        let layered = sources(vars(&ALL[..1]), Some(&dot_env), Some(&file));

        assert_eq!(
            layered.setting(BASE_URL_VAR),
            SettingState::Set(Source::Environment)
        );
        assert_eq!(
            layered.setting(EMAIL_VAR),
            SettingState::Set(Source::DotEnv)
        );
        assert_eq!(
            layered.setting(API_TOKEN_VAR),
            SettingState::Empty(Source::DotEnv)
        );
        assert_eq!(layered.setting(XRAY_BASE_URL_VAR), SettingState::Missing);

        let file_only = sources(absent, None, Some(&file));
        assert_eq!(
            file_only.setting(EMAIL_VAR),
            SettingState::Set(Source::UserFile)
        );
    }

    #[test]
    fn a_non_unicode_environment_value_is_an_empty_setting() {
        let env = |name: &str| match name {
            EMAIL_VAR => Lookup::NonUnicode,
            _ => Lookup::Absent,
        };
        let file = file_values(FULL_FILE);

        let layered = sources(env, None, Some(&file));

        assert_eq!(
            layered.setting(EMAIL_VAR),
            SettingState::Empty(Source::Environment)
        );
    }

    #[test]
    fn sources_report_which_files_exist_and_how_they_are_named() {
        let file = file_values(FULL_FILE);
        let dot_env = BTreeMap::new();
        let found = sources(absent, Some(&dot_env), Some(&file));
        assert!(found.has_dot_env());
        assert!(found.has_user_file());
        assert_eq!(found.user_file_label(), Some(USER_FILE_LABEL));
        assert_eq!(found.source_label(Source::Environment), "environment");
        assert_eq!(found.source_label(Source::DotEnv), "./.env");
        assert_eq!(found.source_label(Source::UserFile), USER_FILE_LABEL);

        let mut absent_file = sources(absent, None, Some(&file));
        absent_file.user_file.as_mut().unwrap().values = None;
        assert!(!absent_file.has_dot_env());
        assert!(!absent_file.has_user_file());
        assert_eq!(absent_file.user_file_label(), Some(USER_FILE_LABEL));

        let no_home = sources(absent, None, None);
        assert!(!no_home.has_user_file());
        assert_eq!(no_home.user_file_label(), None);
    }

    #[test]
    fn a_path_under_home_is_shortened_to_a_tilde() {
        let home = OsStr::new("/home/jane");
        assert_eq!(
            path_label(Path::new("/home/jane/.config/jcli/config.toml"), Some(home)),
            "~/.config/jcli/config.toml"
        );
        assert_eq!(
            path_label(Path::new("/xdg/jcli/config.toml"), Some(home)),
            "/xdg/jcli/config.toml"
        );
        assert_eq!(
            path_label(Path::new("/home/janet/jcli/config.toml"), Some(home)),
            "/home/janet/jcli/config.toml"
        );
        assert_eq!(
            path_label(Path::new("/home/jane/jcli/config.toml"), None),
            "/home/jane/jcli/config.toml"
        );
        assert_eq!(
            path_label(Path::new("/xdg/jcli/config.toml"), Some(OsStr::new(""))),
            "/xdg/jcli/config.toml"
        );
    }

    #[test]
    fn an_absolute_xdg_config_home_wins() {
        assert_eq!(
            discover_config_path(
                Some(OsStr::new("/xdg/config")),
                Some(OsStr::new("/home/jane")),
            ),
            Some(PathBuf::from("/xdg/config/jcli/config.toml"))
        );
    }

    #[test]
    fn an_unset_or_empty_xdg_config_home_uses_the_home_directory() {
        let expected = Some(PathBuf::from("/home/jane/.config/jcli/config.toml"));
        assert_eq!(
            discover_config_path(None, Some(OsStr::new("/home/jane"))),
            expected
        );
        assert_eq!(
            discover_config_path(Some(OsStr::new("")), Some(OsStr::new("/home/jane"))),
            expected
        );
    }

    #[test]
    fn a_relative_xdg_config_home_is_ignored_rather_than_resolved_against_cwd() {
        assert_eq!(
            discover_config_path(
                Some(OsStr::new("xdg/config")),
                Some(OsStr::new("/home/jane"))
            ),
            Some(PathBuf::from("/home/jane/.config/jcli/config.toml"))
        );
        assert_eq!(
            discover_config_path(Some(OsStr::new("./xdg/config")), None),
            None
        );
    }

    #[test]
    fn a_relative_home_directory_is_never_used() {
        assert_eq!(
            discover_config_path(None, Some(OsStr::new("home/jane"))),
            None
        );
    }

    #[test]
    fn without_any_usable_home_there_is_no_config_file() {
        assert_eq!(discover_config_path(None, None), None);
    }

    fn write_file(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn a_missing_config_file_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            read_config_file(&dir.path().join("jcli/config.toml"), USER_FILE_LABEL).unwrap(),
            None
        );
    }

    #[test]
    fn a_present_config_file_is_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        write_file(&path, FULL_FILE);

        let file = read_config_file(&path, USER_FILE_LABEL).unwrap().unwrap();
        assert_eq!(file.email.as_deref(), Some("file@example.com"));
    }

    #[test]
    fn a_non_regular_target_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config-dir");
        fs::create_dir(&path).unwrap();

        let error = read_config_file(&path, USER_FILE_LABEL).unwrap_err();
        assert_eq!(error, ConfigError::Unreadable(USER_FILE_LABEL.to_owned()));
        assert_eq!(
            error.to_string(),
            "configuration file ~/.config/jcli/config.toml cannot be read"
        );
    }

    #[test]
    fn a_non_utf8_file_is_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, b"email = \"\xff\xfe\"\n").unwrap();

        assert_eq!(
            read_config_file(&path, USER_FILE_LABEL).unwrap_err(),
            ConfigError::Malformed(USER_FILE_LABEL.to_owned())
        );
    }

    #[test]
    fn an_unparsable_file_is_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        write_file(&path, "email = \n");

        assert_eq!(
            read_config_file(&path, USER_FILE_LABEL).unwrap_err(),
            ConfigError::Malformed(USER_FILE_LABEL.to_owned())
        );
    }

    #[test]
    fn file_errors_stay_generic() {
        let dir = tempfile::tempdir().unwrap();
        let secret = "secret-token";
        let path = dir.path().join("config.toml");
        write_file(&path, &format!("api_token = \"{secret}\"\nemail = ]\n"));

        let message = read_config_file(&path, USER_FILE_LABEL)
            .unwrap_err()
            .to_string();
        assert!(!message.contains(secret));
        assert!(!message.contains(dir.path().to_string_lossy().as_ref()));
        assert!(!message.contains("expected"));
    }

    const XRAY_ALL: &[(&str, &str)] = &[
        (XRAY_BASE_URL_VAR, "https://xray.example.com"),
        (XRAY_CLIENT_ID_VAR, "xray-client"),
        (XRAY_CLIENT_SECRET_VAR, "xray-secret"),
    ];

    const FULL_XRAY_FILE: &str = "xray_base_url = \"https://file-xray.example.com\"\n\
                                  xray_client_id = \"file-client\"\n\
                                  xray_client_secret = \"file-xray-secret\"\n";

    #[test]
    fn loads_all_three_xray_variables() {
        let config = XrayConfig::from_sources(&sources(vars(XRAY_ALL), None, None)).unwrap();
        assert_eq!(config.base_url.as_str(), "https://xray.example.com/");
        assert_eq!(config.client_id, "xray-client");
        assert_eq!(config.client_secret, "xray-secret");
    }

    #[test]
    fn a_path_prefixed_xray_base_url_keeps_its_prefix_and_gains_a_trailing_slash() {
        let mut all = XRAY_ALL.to_vec();
        all[0] = (XRAY_BASE_URL_VAR, "https://example.com/xray");
        let config = XrayConfig::from_sources(&sources(vars(&all), None, None)).unwrap();
        assert_eq!(config.base_url.as_str(), "https://example.com/xray/");
    }

    #[test]
    fn a_missing_xray_variable_names_the_variable() {
        let err = XrayConfig::from_sources(&sources(vars(&XRAY_ALL[1..]), None, None)).unwrap_err();
        assert_eq!(err, missing(XRAY_BASE_URL_VAR, None));

        let without_secret = &XRAY_ALL[..2];
        let err = XrayConfig::from_sources(&sources(vars(without_secret), None, None)).unwrap_err();
        assert_eq!(err, missing(XRAY_CLIENT_SECRET_VAR, None));
        assert_eq!(
            err.to_string(),
            "missing configuration value XRAY_CLIENT_SECRET (checked environment, ./.env)"
        );
    }

    #[test]
    fn xray_environment_values_override_dot_env_and_the_file() {
        let file = file_values(FULL_XRAY_FILE);
        let dot_env = dot_env_values(&[
            (XRAY_BASE_URL_VAR, "https://dotenv-xray.example.com"),
            (XRAY_CLIENT_ID_VAR, "dotenv-client"),
            (XRAY_CLIENT_SECRET_VAR, "dotenv-xray-secret"),
        ]);

        let config =
            XrayConfig::from_sources(&sources(vars(XRAY_ALL), Some(&dot_env), Some(&file)))
                .unwrap();
        assert_eq!(config.base_url.as_str(), "https://xray.example.com/");
        assert_eq!(config.client_id, "xray-client");
        assert_eq!(config.client_secret, "xray-secret");
    }

    #[test]
    fn the_file_supplies_xray_values_when_no_higher_source_has_them() {
        let file = file_values(FULL_XRAY_FILE);
        let config = XrayConfig::from_sources(&sources(absent, None, Some(&file))).unwrap();
        assert_eq!(config.base_url.as_str(), "https://file-xray.example.com/");
        assert_eq!(config.client_id, "file-client");
        assert_eq!(config.client_secret, "file-xray-secret");
    }

    #[test]
    fn a_blank_xray_value_is_authoritative_and_never_falls_through() {
        let file = file_values(FULL_XRAY_FILE);
        let all = [
            (XRAY_BASE_URL_VAR, "https://xray.example.com"),
            (XRAY_CLIENT_ID_VAR, "client"),
            (XRAY_CLIENT_SECRET_VAR, "   "),
        ];

        assert_eq!(
            XrayConfig::from_sources(&sources(vars(&all), None, Some(&file))).unwrap_err(),
            ConfigError::Empty(XRAY_CLIENT_SECRET_VAR)
        );
    }

    #[test]
    fn jira_and_xray_values_can_live_in_one_file() {
        let file = file_values(&format!("{FULL_FILE}{FULL_XRAY_FILE}"));
        assert_eq!(file.base_url.as_deref(), Some("https://file.example.com"));
        assert_eq!(
            file.xray_base_url.as_deref(),
            Some("https://file-xray.example.com")
        );
        assert_eq!(file.xray_client_secret.as_deref(), Some("file-xray-secret"));

        let mut all = ALL.to_vec();
        all.extend_from_slice(XRAY_ALL);
        let config = Config::from_sources(&sources(vars(&all), None, Some(&file))).unwrap();
        let xray = XrayConfig::from_sources(&sources(vars(&all), None, Some(&file))).unwrap();
        assert_eq!(config.email, "jane@example.com");
        assert_eq!(xray.client_id, "xray-client");
    }

    #[test]
    fn xray_debug_output_never_contains_secrets() {
        let config = XrayConfig::from_sources(&sources(vars(XRAY_ALL), None, None)).unwrap();
        let rendered = format!("{config:?}");
        assert!(rendered.contains("base_url"));
        assert!(!rendered.contains("xray-client"));
        assert!(!rendered.contains("xray-secret"));

        let file = file_values(FULL_XRAY_FILE);
        let rendered = format!("{file:?}");
        assert!(!rendered.contains("file-client"));
        assert!(!rendered.contains("file-xray-secret"));
    }

    #[test]
    fn config_debug_output_hides_url_userinfo_query_and_fragment() {
        let config = Config {
            base_url: Url::parse("https://user:pass@example.com/jira/?unsafe=1#fragment").unwrap(),
            email: "jane@example.com".to_owned(),
            api_token: "secret-token".to_owned(),
        };

        let rendered = format!("{config:?}");

        assert!(rendered.contains("https://example.com/jira/"));
        assert!(!rendered.contains("user:pass"));
        assert!(!rendered.contains("unsafe=1"));
        assert!(!rendered.contains("#fragment"));
        assert!(!rendered.contains("secret-token"));
    }

    #[test]
    fn xray_config_debug_output_hides_url_userinfo_query_and_fragment() {
        let config = XrayConfig {
            base_url: Url::parse("https://user:pass@example.com/xray/?unsafe=1#fragment").unwrap(),
            client_id: "client".to_owned(),
            client_secret: "secret".to_owned(),
        };

        let rendered = format!("{config:?}");

        assert!(rendered.contains("https://example.com/xray/"));
        assert!(!rendered.contains("user:pass"));
        assert!(!rendered.contains("unsafe=1"));
        assert!(!rendered.contains("#fragment"));
        assert!(!rendered.contains("secret"));
    }

    #[test]
    fn file_values_debug_exposes_no_raw_urls_or_credentials() {
        let file = file_values(&format!("{FULL_FILE}{FULL_XRAY_FILE}"));

        let rendered = format!("{file:?}");

        assert!(!rendered.contains("https://"));
        assert!(!rendered.contains("file.example.com"));
        assert!(!rendered.contains("file@example.com"));
        assert!(!rendered.contains("file-token"));
        assert!(!rendered.contains("file-client"));
        assert!(!rendered.contains("file-xray-secret"));
        // Presence is still visible for debugging.
        assert!(rendered.contains("true"));
    }

    #[test]
    fn an_invalid_xray_base_url_names_the_xray_variable() {
        let all = [
            (XRAY_BASE_URL_VAR, "not a url"),
            (XRAY_CLIENT_ID_VAR, "client"),
            (XRAY_CLIENT_SECRET_VAR, "secret"),
        ];

        assert_eq!(
            XrayConfig::from_sources(&sources(vars(&all), None, None)).unwrap_err(),
            ConfigError::InvalidBaseUrl(XRAY_BASE_URL_VAR)
        );
        assert_eq!(
            ConfigError::InvalidBaseUrl(XRAY_BASE_URL_VAR).to_string(),
            "invalid URL in XRAY_BASE_URL"
        );
    }
}
