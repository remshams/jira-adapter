# 0016: diagnose the configuration with jcli doctor

## Status

Accepted

## Date

2026-12-08

## Context

Agent session logs from October to December 2026 show 26 jcli failures from
missing `XRAY_*` settings. Many came from agents that ran jcli from a temporary
directory, where the project's `.env` doesn't apply
([ADR 0006](0006-configuration-sources-and-precedence.md)). The error,
`missing configuration value XRAY_CLIENT_ID`, didn't say where jcli had looked.
The file errors `configuration file is malformed` and
`configuration file exists but cannot be read` didn't say which file, although
`AGENTS.md` asks errors to name the affected file. `jcli whoami` checks the Jira
credentials, but nothing showed which source a setting came from or checked the
Xray credentials.

Agents paste error lines into pull requests, issues and chat. An absolute path
can show the local user name and the client or project a checkout belongs to.

## Decision

Configuration errors name where jcli looked, with short paths:

- `missing configuration value <NAME> (checked environment, ./.env, <user file>)`.
  The user file part is left out when neither `XDG_CONFIG_HOME` nor `HOME` is an
  absolute path.
- `configuration file <file> is malformed` and
  `configuration file <file> cannot be read`. A `.env` that dotenvy can't parse
  is malformed too; the separate `the project .env file is invalid` message is
  gone.
- The `.env` is always `./.env`, because jcli reads only that file. The user
  file is shown with the home directory replaced by `~`, for example
  `~/.config/jcli/config.toml`. A `XDG_CONFIG_HOME` outside the home directory
  stays absolute.

`jcli doctor` prints a report to stdout:

1. The absolute working directory, then whether `./.env` and the user file exist.
2. One line per setting with the source it comes from (`environment`, `./.env`
   or the user file), `<source> (empty)` for a blank value, or `missing`. No
   value is printed.
3. `Jira:` with the result of `GET rest/api/3/myself`, the request `whoami` sends.
   It doesn't print the account; `whoami` does that.
4. `Xray:` with `not configured` when all three Xray settings are missing, or
   the result of the Xray API key exchange. That is the `POST api/v2/authenticate`
   request [ADR 0005](0005-read-only-get-only-http-layer.md) already allows; doctor
   sends no GraphQL query.

A service whose settings are incomplete or invalid shows the configuration error
and gets no request. Missing Xray settings are normal, so `not configured` still
exits 0. The first failed check, Jira before Xray, sets the exit code: 2 for a
configuration error, 3 for a failed request. Its message also goes to stderr as
`error: <service>: <message>`. A malformed or unreadable `.env` or user file
fails before the report, like in any other command, with stdout empty.

Doctor shows the absolute working directory, which other output avoids, because
a caller runs it on purpose and needs that directory to tell why `./.env` wasn't
found.

The report is written to stdout even when a check fails. This partially
supersedes the clause of [ADR 0007](0007-output-for-agents.md) that keeps stdout
empty on failure, for `jcli doctor` only. Naming the file in configuration file
errors partially supersedes the clause of
[ADR 0003](0003-keep-the-tool-small-and-trust-local-input.md) that says those
errors are generic and don't say whether `.env` or `config.toml` failed.

## Consequences

An agent that gets a configuration error sees which sources jcli checked, and
`jcli doctor` explains the rest in one call, without credentials in the output.
Error lines show `./.env` and `~` paths, not the working directory or the user
name. `jcli doctor` sends up to two requests. Callers that matched the old file
error texts must change. The doctor output is plain text for people and agents to
read; it is not a stable machine format like the JSON outputs.
