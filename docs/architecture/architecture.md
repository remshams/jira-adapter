# jcli architecture

jcli is a small Rust CLI that reads Jira Cloud for coding agents. It prints an
issue as Markdown, searches issues with JQL, downloads an issue's attachments,
lists the test runs Xray Cloud stores for a Test or Test Execution issue and
diagnoses its own configuration with `jcli doctor`. It never
changes data in Jira or Xray ([ADR 0005](adr/0005-read-only-get-only-http-layer.md)).
The binary is built with the stable toolchain and blocking reqwest, without an
async runtime ([ADR 0002](adr/0002-build-jcli-as-a-single-rust-binary.md)), and
trusts its local input ([ADR 0003](adr/0003-keep-the-tool-small-and-trust-local-input.md)).

## Domain language

jcli uses Jira's and Xray's words, in code, docs and output.

- **Issue**: a Jira issue, read with its summary, metadata, description, links
  and, on request, comments.
- **Issue key**: the canonical key of an issue, such as `ABC-123`. `IssueKey`
  only exists in canonical form.
- **Attachment**: a file attached to an issue, identified by its ID and shown
  with Jira's filename.
- **Attachment selection**: the `--name` globs and `--id` values that pick which
  attachments `list` and `download` work on.
- **JQL**: Jira's query language. `issue search` passes it to Jira unchanged.
- **Issue link** and **remote link**: a link to another issue, with its relation
  text, or to a URL outside Jira, such as a pull request.
- **Comment**: a comment on an issue, with its author, created timestamp and body.
- **Test** and **Test Execution**: the Xray issue kinds `xray test-runs` accepts.
  A Sub Test Execution counts as a Test Execution.
- **Test run**: one run of a Test inside a Test Execution, with its status and
  timing.

## Context

```mermaid
---
title: jcli and its surroundings
---
flowchart TD
    agent(["Coding agent<br>Runs jcli for the user"]):::person
    jcli["jcli<br>Reads Jira issues and Xray test runs"]:::system
    config[("Configuration<br>environment, .env, config.toml")]:::store
    jira["Jira Cloud<br>REST API v3, GET only"]:::external
    xray["Xray Cloud<br>API v2, auth and GraphQL"]:::external
    files[("Attachment directory<br>local files")]:::store
    stderr["stderr<br>one error line, exit 1 to 4"]:::error
    agent -->|runs commands, reads Markdown or JSON| jcli
    jcli -->|reads settings| config
    jcli -->|reads issues, searches, downloads attachments| jira
    jcli -->|reads test runs, checks the API key| xray
    jcli -->|writes downloaded attachments| files
    jcli --x|reports failures| stderr
```

The agent runs one command per call and reads its stdout.

## Modules and dependencies

The code is organized by feature
([ADR 0014](adr/0014-organize-code-by-feature.md)). Each feature folder owns its
Jira or Xray requests, its response models and its output. Arrows show the
dependencies modules may have.

```mermaid
---
title: Modules of the jcli binary
---
flowchart TD
    main["main<br>src/main.rs<br>clap command tree and dispatch"]:::module
    commands["commands<br>src/commands.rs<br>Runs one command, sets the exit code"]:::module
    issue["issue<br>src/issue/<br>Reads an issue with links and comments"]:::module
    search["search<br>src/search/<br>Runs a JQL search page by page"]:::module
    attachments["attachments<br>src/attachments/<br>Lists, selects and downloads attachments"]:::module
    xray["xray<br>src/xray/<br>Lists the test runs of a Test or Test Execution"]:::module
    doctor["doctor<br>src/doctor.rs<br>Renders the configuration report"]:::module
    jira["jira<br>src/jira/<br>GET-only Jira transport and shared models"]:::module
    shared["Shared<br>config, issue_key, output"]:::group
    main --> commands & attachments & xray
    commands --> issue & search & attachments & xray & doctor & jira & shared
    doctor --> shared
    issue & search & attachments & xray --> jira & shared
    jira --> shared
```

Features depend on `jira` and the shared modules, never on each other.
`doctor` needs only `config`. Only
`main` and `commands` use more than one feature. `jira`, `config`, `issue_key`
and `output` depend on no feature, and `config`, `issue_key` and `output` import
no other jcli module.

Each feature's `mod.rs` keeps its files private and re-exports only what `main`
and `commands` use. That module privacy is the only check: a `pub(crate)` item
or `JiraClient` method of one feature is still visible to another, so reviews
check that features don't import each other.

### Features

- [`issue`](../../src/issue/mod.rs) reads an issue for `issue read`.
  `request.rs` adds the issue, remote link and comment requests to
  `JiraClient`, with the comment paging. `model.rs`, `link.rs` and `comment.rs`
  are the response models. `link.rs` turns each Jira link into an `IssueLink`
  (relation text, key, summary and status of a linked issue) or a `RemoteLink`
  (title and URL); Jira's link shapes, such as `outwardIssue` and `object`, stay
  private to that file. `comment.rs` holds `Comment` (author display name,
  created timestamp and ADF body) and `Comments`, the comments of all fetched
  pages with the last page's `total`; Jira's comment author object stays private
  to that file. `markdown.rs` translates Jira's Atlassian Document Format (ADF)
  into Markdown and renders the issue page
  ([ADR 0008](adr/0008-hand-rolled-adf-to-markdown-renderer.md)).
- [`search`](../../src/search/mod.rs) runs `issue search`. `request.rs` adds the
  JQL search request and its paging to `JiraClient`. `model.rs` holds the page
  models and `SearchResults`, the issues of all fetched pages with the last
  page's `isLast`; `nextPageToken` never leaves the request. `output.rs` maps
  the results to the `IssueSearchOutput` JSON contract.
- [`attachments`](../../src/attachments/mod.rs) runs `issue attachments list`
  and `download`. `request.rs` adds the metadata and content requests to
  `JiraClient`. `selection.rs` holds `AttachmentSelection`, the `--name` globs
  and `--id` values, and picks the attachments both commands work on.
  `list.rs` maps the metadata to the `AttachmentListOutput` JSON contract.
  `download.rs` plans and checks downloads, builds safe file names, and streams
  and writes each file ([ADR 0009](adr/0009-attachment-downloads.md)).
- [`xray`](../../src/xray/mod.rs) runs `xray test-runs`. `issue_reference.rs`
  adds the Jira request for `IssueReference`, the numeric ID and issue type name
  Xray needs, to `JiraClient`. `client.rs` exchanges the API key for a bearer
  token and runs the `getTestRuns` GraphQL query with the filter for the issue
  kind, page by page, and merges the pages into one. `test_runs.rs` holds
  `XrayIssueKind`, the response models, the sort and the `TestRunsOutput` JSON
  contract. `XrayClient::check_credentials` runs only the token exchange, for
  `jcli doctor`.
- [`doctor`](../../src/doctor.rs) renders the `jcli doctor` report. It is a
  feature in one file: `DoctorReport`, the text it prints, and `Check`, one
  service's check result with its exit code. `commands` runs the Jira and Xray
  checks, because they use the `jira` transport and the `xray` feature.

### Shared modules

- [`main`](../../src/main.rs) declares the commands with clap's derive API. It
  uses `AttachmentSelection` and the test run sort options as clap value types,
  and hands each command to `commands`.
- [`commands`](../../src/commands.rs) holds one `pub(crate)` function per
  command plus exit handling. It builds the clients and hands their results to
  the feature that renders them.
- [`jira`](../../src/jira/mod.rs) is the Jira transport. `client.rs` holds the
  GET-only `JiraClient` with its redirect policies and timeouts, status mapping,
  body limits, the error collection reader that redacts credentials,
  `JiraClientError` and `myself` for `whoami` ([ADR
  0005](adr/0005-read-only-get-only-http-layer.md)). Features add their requests
  to `JiraClient` in their own `impl` blocks. They pass path segments and query
  pairs to the transport's `pub(crate)` GET methods, which build every URL below
  the configured base URL; the client's fields and its URL builder stay private,
  so a feature can only send authenticated GETs to the configured origin. A
  feature that reads an error body itself uses the error collection reader,
  which redacts credentials; reviews check that. `account.rs` holds `Account`,
  which `myself` returns and `issue` reads for the assignee and reporter.
  `attachment.rs` holds `Attachment`, which the attachment commands and the
  attachment count in `issue read` both deserialize.
- [`issue_key`](../../src/issue_key.rs) holds `IssueKey`. Its parse error never
  echoes the input.
- [`config`](../../src/config.rs) reads `Sources` once: the process
  environment, the `.env` in the working directory and the per-user
  `config.toml`. `Config` for Jira and `XrayConfig` for Xray resolve from it.
  `Sources` also reports which source sets a setting (`SettingState`) without
  exposing the value, and names the files for messages. `config` owns
  `SanitizedUrl`, which the `Debug` output of `Config`, `XrayConfig` and
  `XrayClient` uses.
- [`output`](../../src/output.rs) holds the shared output rules: escaped pretty
  JSON and single-line, control-free terminal fields.

All response models deserialize only the fields jcli requests. Jira's names such
as `issuetype` and `isLast` stop at their serde attributes.

There is no separate domain model between the Jira response and the output. The
serde models hold only the requested fields, and each feature turns them
straight into its output. There are two exceptions. In `xray test-runs`,
`XrayIssueKind` turns the type name from `IssueReference` into `Test` or
`TestExecution`, which picks the Xray filter. In `issue read`, `issue::link`
resolves each link's direction while it deserializes, so the renderer never sees
the direction, and `issue::comment` keeps only the author's display name of each
comment.

## Runtime flow

`main` parses the arguments with clap. Clap rejects unknown commands, missing
required flags, out-of-range values such as `--limit 0` and invalid `--name`
globs before jcli reads any configuration, and exits with code 2. Each function
in `commands` then runs the same steps in order:

1. Parse the issue key, if the command takes one. A malformed key exits 1 before
   jcli loads configuration.
2. Load the configuration. `xray test-runs` reads the sources once and resolves
   the Jira and the Xray configuration before it sends any request, so a missing
   Xray setting fails without network traffic.
3. Build the client and send the requests.
4. Render the complete result and write it to stdout in one call, then exit 0.

Every command function ends the process itself and returns `!`. A failure at any
step prints `error: <message>` on stderr and exits with the step's code. stdout
stays empty on failure, except for `jcli doctor`, which prints its report and then
fails ([ADR 0016](adr/0016-configuration-diagnosis.md)).

`doctor` reads the sources once, checks Jira with the `whoami` request when the
Jira settings are complete, then checks Xray with the token exchange when any
Xray setting is present. `doctor` renders the report from the sources and both
check results. The first failed check, Jira before Xray, sets the exit code: 2
for a configuration error, 3 for a failed request.

```mermaid
---
title: Reading an issue with its comments
---
sequenceDiagram
    actor Agent as Coding agent
    participant Main as main
    participant Commands as commands
    participant Shared as issue_key and config
    participant Issue as issue
    participant Transport as jira
    participant Jira as Jira Cloud
    Agent->>Main: issue read ABC-123 --comments
    Main->>Commands: issue read
    Commands->>Shared: parse the key, load settings
    Shared-->>Commands: IssueKey and Config
    Commands->>Issue: issue, remote links, comments
    Issue->>Transport: authenticated GETs
    Transport->>Jira: GET issue, GET remotelink
    loop up to 1000 comments
        Transport->>Jira: GET comment page
    end
    Jira--xTransport: 404 or another failure ends the command with exit 3
    Issue-->>Commands: Issue, links and Comments
    Commands->>Issue: render the issue page
    Issue-->>Commands: Markdown
    Commands-->>Agent: Markdown on stdout, exit 0
```

`issue read` sends the issue request first and the remote link request second.
With `--comments` it then sends the comment requests. If any of them fails, the
command exits 3 and prints nothing on stdout
([ADR 0013](adr/0013-issue-read-links-and-comments.md)).

```mermaid
---
title: Listing the test runs of an Xray issue
---
sequenceDiagram
    actor Agent as Coding agent
    participant Commands as main and commands
    participant XrayFeature as xray
    participant Transport as jira
    participant Jira as Jira Cloud
    participant Xray as Xray Cloud
    Agent->>Commands: xray test-runs ABC-7
    Commands->>XrayFeature: issue reference
    XrayFeature->>Transport: authenticated GET
    Transport->>Jira: GET issue?fields=issuetype
    Jira-->>XrayFeature: numeric ID and issue type
    XrayFeature-->>Commands: IssueReference
    Commands->>XrayFeature: XrayIssueKind from the type name
    XrayFeature--xCommands: not a Test or Test Execution, exit 3
    Commands->>XrayFeature: runs for the kind and ID
    XrayFeature->>Xray: POST authenticate
    loop pages of up to 100 runs
        XrayFeature->>Xray: POST graphql getTestRuns
    end
    XrayFeature-->>Commands: merged pages
    Commands->>XrayFeature: sort and build TestRunsOutput
    Commands-->>Agent: JSON on stdout, exit 0
```

`xray test-runs` resolves the issue key to Jira's numeric issue ID and issue type
with one Jira request. A `Test`, `Test Execution` or `Sub Test Execution` issue
goes on to Xray with the matching filter. Any other or missing type exits 3 before
jcli sends an Xray request ([ADR 0011](adr/0011-xray-issue-kinds.md)).

```mermaid
---
title: Downloading selected attachments
---
sequenceDiagram
    actor Agent as Coding agent
    participant Commands as main and commands
    participant Attachments as attachments
    participant Transport as jira
    participant Jira as Jira Cloud
    Agent->>Commands: issue attachments download ABC-1 --name '*.png'
    Commands->>Attachments: attachment metadata
    Attachments->>Transport: authenticated GET
    Transport->>Jira: GET issue?fields=attachment
    Jira-->>Attachments: attachments
    Commands->>Attachments: select by --name and --id
    Attachments-->>Commands: selected attachments
    Commands->>Attachments: plan and download
    Attachments--xCommands: invalid plan exits 3, file error exits 4
    loop each selected attachment
        Attachments->>Transport: authenticated GET without redirects
        Transport->>Jira: GET attachment content, redirect=false
        Jira-->>Attachments: bytes into a temporary file
    end
    Attachments-->>Commands: file names
    Commands-->>Agent: Markdown list on stdout, exit 0
```

`issue attachments download` checks for Unix before it loads the configuration and
exits 4 on other platforms. `issue attachments list` runs on every platform.

## Commands

| Command | Output on stdout |
| --- | --- |
| `jcli issue read <KEY> [--comments]` | The issue as Markdown, with its issue links and remote links, and with `--comments` up to 1000 comments |
| `jcli issue search --jql <JQL> [--json] [--limit N]` | Up to N matching issues as JSON, fetched page by page |
| `jcli issue attachments list <KEY> [--json] [--name GLOB]... [--id ID]...` | The issue's attachment metadata as JSON |
| `jcli issue attachments download <KEY> [--out DIR] [--name GLOB]... [--id ID]...` | A Markdown list of the downloaded files |
| `jcli xray test-runs <KEY> [--json] [--status S]... [--sort started-on] [--direction asc\|desc] [--details] [--limit N]` | Up to N test runs of a Test or Test Execution issue as JSON, fetched page by page |
| `jcli whoami` | The account the credentials belong to, on one line |
| `jcli doctor` | The source of each setting and the result of the Jira and Xray credential checks, as text |

The JSON commands always print JSON; `--json` is accepted for compatibility.
`jcli issue attachments <KEY>` without a subcommand is
`issue attachments list <KEY>`, and `issue get` and `issue view` are hidden
aliases of `issue read` ([ADR 0015](adr/0015-command-forms-agents-guess.md)).

`<KEY>` is a canonical issue key such as `ABC-123`: a project part of 2 to 10
uppercase ASCII letters or digits that starts with a letter, a hyphen, and a
positive number without leading zeros. URLs and bare numbers are rejected.

## Exit codes

| Exit code | Cause |
| --- | --- |
| 0 | Success |
| 1 | Invalid issue key |
| 2 | Configuration error, or a usage error reported by clap |
| 3 | Jira or Xray request failure, a Jira response jcli refuses to use, or an issue that is not an Xray Test or Test Execution |
| 4 | Filesystem failure, unsupported platform for attachments, or a failed stdout write |

## Configuration

jcli reads six settings. The Jira settings are required by every command, the
Xray settings only by `xray test-runs`. `doctor` reports on all six without
requiring any.

| Environment variable | `config.toml` key |
| --- | --- |
| `JIRA_BASE_URL` | `base_url` |
| `JIRA_EMAIL` | `email` |
| `JIRA_API_TOKEN` | `api_token` |
| `XRAY_BASE_URL` | `xray_base_url` |
| `XRAY_CLIENT_ID` | `xray_client_id` |
| `XRAY_CLIENT_SECRET` | `xray_client_secret` |

Precedence is per setting: the process environment, then the `.env` file in the
current working directory, then the per-user `config.toml`
([ADR 0006](adr/0006-configuration-sources-and-precedence.md)).

- The `.env` is read from the working directory only, with no search in parent
  directories. jcli parses it with dotenvy without changing the process
  environment. A leading UTF-8 byte order mark is skipped, and a duplicate key
  keeps its first value.
- The TOML file is `$XDG_CONFIG_HOME/jcli/config.toml` when `XDG_CONFIG_HOME` is
  set, non-empty and absolute, otherwise `~/.config/jcli/config.toml` when `HOME`
  is absolute. There is no system-wide file. Unknown keys are an error.
- A value that is present in a higher source wins even when it is blank or, in
  the environment, not valid Unicode. That setting then fails as
  `configuration value <NAME> is set but empty`; it never falls through to a
  lower source. Only an absent value falls
  through, and a setting absent everywhere fails as `missing configuration value
  <NAME> (checked environment, ./.env, ~/.config/jcli/config.toml)`. The user file
  part is left out when neither `XDG_CONFIG_HOME` nor `HOME` is an absolute path.
- Both files are read on every load, so an unreadable or malformed file fails the
  command even when the environment supplies every setting. A `.env` or TOML file
  that is not valid UTF-8 fails as a whole. File errors read `configuration file
  <file> is malformed` or `configuration file <file> cannot be read` and never
  show the file's contents.
- Messages name the `.env` as `./.env` and the user file with an absolute home
  directory shortened to `~`, so error lines don't show the project path or the
  user name. A `XDG_CONFIG_HOME` outside the home directory stays absolute
  ([ADR 0016](adr/0016-configuration-diagnosis.md)).
- A base URL only has to parse as a URL. jcli appends a trailing slash so API
  paths join onto any path prefix, and drops the query and fragment when it
  builds request URLs.

Following the trust model in `AGENTS.md`, jcli does not cap file sizes, check
permissions or reject symlinks for these files
([ADR 0003](adr/0003-keep-the-tool-small-and-trust-local-input.md)).

## Jira and Xray requests

### Jira

`JiraClient` sends only GET requests, with Basic authentication from `JIRA_EMAIL`
and `JIRA_API_TOKEN` and the user agent `jcli/<version>`
([ADR 0005](adr/0005-read-only-get-only-http-layer.md)). It keeps two reqwest
clients:

- The JSON client follows redirects only to the same scheme, host and port, for
  at most 9 redirects. A redirect to another origin is not followed, and the redirect
  status becomes a `Jira API error`.
- The attachment client follows no redirects, so credentials never leave the
  configured origin. It asks Jira for `redirect=false` and accepts only status 200.

Both use a 10 second connect timeout and a 30 second request timeout. reqwest's
blocking client applies the request timeout to sending the request and receiving
the headers, then to each read on a streamed body. For attachments it is an idle
timeout: a large video keeps downloading while data arrives.

| Command | Request |
| --- | --- |
| `whoami` | `GET rest/api/3/myself` |
| `doctor` | `GET rest/api/3/myself`, only when the Jira settings are complete and valid |
| `issue read` | `GET rest/api/3/issue/{key}?fields=summary,issuetype,status,assignee,reporter,labels,created,description,attachment,issuelinks`, then `GET rest/api/3/issue/{key}/remotelink`; with `--comments` then `GET rest/api/3/issue/{key}/comment?startAt=N&maxResults=N&orderBy=created` per page |
| `issue search` | `GET rest/api/3/search/jql?jql=...&maxResults=N&fields=summary,status,issuetype,created,updated,labels`, then the same request with `&nextPageToken=...` per further page |
| `issue attachments list` | `GET rest/api/3/issue/{key}?fields=attachment` |
| `issue attachments download` | `GET rest/api/3/issue/{key}?fields=attachment`, then `GET rest/api/3/attachment/content/{id}?redirect=false` per attachment |
| `xray test-runs` | `GET rest/api/3/issue/{key}?fields=issuetype` for the numeric issue ID and the issue type |

jcli builds every URL from the configured base URL. It ignores the resource URLs
in Jira's responses, and appends the issue key and attachment ID as single encoded
path segments.

`issue search` pages through the results
([ADR 0012](adr/0012-search-paging.md)). Each request asks for
`min(100, remaining)` issues, where `remaining` is `--limit` minus the issues
collected so far. A request after the first adds the previous page's
`nextPageToken` and keeps `jql` and `fields` unchanged. Paging stops once
`--limit` issues are collected, when a page has `isLast: true`, when a page has
no `nextPageToken`, or when a page adds no issues. A failed page fails the whole
search.

`issue read --comments` pages through the comments oldest first
([ADR 0013](adr/0013-issue-read-links-and-comments.md)). Each request asks for
`min(100, 1000 - fetched)` comments with `startAt` set to the number fetched so
far. Paging stops at 1000 comments, when `startAt` plus the page's comments
reach `total`, when a page has no `total`, or when a page has no comments. A
failed page fails the whole command.

Issue, remote link, comment, search and attachment metadata responses are read
into memory up to 16 MiB; a larger body fails without truncation. The limit
applies to each search and comment page. `whoami` reads its small response
without that limit.

Status codes map to fixed messages: 401 names `JIRA_EMAIL` and `JIRA_API_TOKEN`,
403 is a permission error, 404 names the resource, 429 asks to retry later, and
anything else reports only the HTTP status. Error messages never contain response
bodies, with one exception. A 400 from the search endpoint reads Jira's
`errorMessages` and `errors` from a body of at most 64 KiB and joins them into one
line: `invalid JQL query (400): ...`. Each message is reduced to one terminal-safe
line, and field errors with a blank message are dropped. The API token and the
Basic authorization value, with and without the `Basic ` prefix, become
`[REDACTED]`. The email stays, because JQL errors quote it. Without a usable
message the error falls back to the generic HTTP 400.

### Xray

Xray Cloud authenticates and queries over POST, so `XrayClient` cannot be GET-only.
It sends one authentication request and one or more GraphQL requests per
`xray test-runs` call, and none of them changes Xray data. `jcli doctor` sends only
the authentication request, when the Xray settings are complete and valid:

1. `POST api/v2/authenticate` with the client ID and secret. Xray answers with a
   bearer token as a bare JSON string, read up to 64 KiB. The token lives only
   for this call.
2. `POST api/v2/graphql` with the bearer token and the `getTestRuns` query for the
   numeric issue ID, once per page. A Test sends the ID as `testIssueIds`, a Test
   Execution or Sub Test Execution as `testExecIssueIds`. Both kinds select the
   same run fields; `--details` adds `comment`, `defects`, `evidence`, `steps` and
   `results` to them. Tests pin all four query texts. `--status` values travel
   as a GraphQL variable, never as query text. Each response is read up to
   16 MiB.

`xray test-runs` pages through the runs
([ADR 0011](adr/0011-xray-issue-kinds.md)). Each request asks for
`limit: min(100, remaining)` runs, where `remaining` is `--limit` minus the runs
collected so far, and `start` is the number of runs collected so far. The query
and the other variables stay the same on every page. Paging stops once `--limit`
runs are collected, when `start` plus the page's runs reaches the page's `total`,
when a page has no `total`, or when a page returns no runs. A failed page fails
the whole command.

The Xray client follows no redirects, because all its requests carry credentials.
It uses the same 10 second connect and 30 second request timeouts. Status codes map
like the Jira ones. A GraphQL `errors` array in a 200 response becomes the generic
`Xray GraphQL query failed`; the server's message is discarded because it may echo
input. reqwest errors have their URL removed before jcli stores them.

## Output

Output is written for agents ([ADR 0007](adr/0007-output-for-agents.md)).
Results go to stdout as Markdown or JSON with no colors or progress. Once the arguments
parse, errors go to stderr as one `error: ` line and the exit code is non-zero.
Invalid arguments get clap's multi-line usage message and exit 2.

`issue read` prints:

```text
# ABC-123: <summary>

- Type: <issue type or Unknown>
- Status: <status>
- Assignee: <display name, Unassigned or Unknown>
- Reporter: <display name or Unknown>
- Created: <timestamp as Jira returns it, or Unknown>
- Labels: <comma-separated or None>
- Attachments: <count>

## Description

<ADF rendered as Markdown, or No description.>

## Links

- <relation> <key>: <summary> (<status>)
- Remote: <title> <<url>>

## Comments

Showing the first <shown> of <total> comments.

### <author> · <created>

<comment body rendered as Markdown, or No content.>
```

`## Links` is always shown. It lists the issue links, then the remote links,
each in Jira's order, or says `None` when there are none. An issue link's
relation is the link type's `outward` text for an outward link, such as
`blocks`, and its `inward` text for an inward link, such as `is blocked by`. A
remote link shows its URL as an autolink only when it is an absolute `http` or
`https` URL; otherwise the line ends after the title. Any missing or blank link
value shows as `Unknown`
([ADR 0013](adr/0013-issue-read-links-and-comments.md)).

`## Comments` is shown only with `--comments`. It lists the comments oldest
first, each under a `###` line with the author's display name and the created
timestamp as Jira returns it, or says `None`. A missing or empty body shows as
`No content.` and a missing or blank author or timestamp as `Unknown`.
Headings in a comment body move three levels down, to at most level 6, so they
nest under the comment's `###` line and cannot pose as a section. The
`Showing the first ...` line appears only when Jira's `total` is higher than the
number of comments shown, for example past 1000 comments. It comes directly under
the heading, where no comment body can imitate it.

Metadata, link values, comment authors and comment timestamps are reduced to
one line, have control and bidirectional formatting characters removed and have
Markdown characters escaped. The ADF renderer handles paragraphs, headings,
bullet and ordered lists, code blocks, blockquotes, hard breaks and the
`strong`, `em`, `code` and `link` marks, in the description and in comment
bodies. Links render only for absolute `http` and `https` URLs. For an unknown
node it renders the text and known child content it can find instead of failing
the issue.

`issue search` prints pretty JSON with `jql`, `returned`, `truncated` and
`issues`. `returned` counts the issues of all fetched pages. `truncated` is
`!isLast` of the last fetched page: `true` when the limit, a missing token or an
empty page stopped paging while Jira reports more matches, and null when that
page has no `isLast`. Each issue has `key`, `issueType`, `status`, `summary`,
`created`, `updated` and `labels`. Missing values stay null, except `labels`, which becomes
`[]`. Issues keep Jira's order across pages, so sorting is done with `ORDER BY`
in the JQL. jcli passes the JQL to Jira unchanged; `--limit` defaults to 20 and
accepts 1 to 1000. An empty result exits 0 with `"issues": []`.

`xray test-runs` prints pretty JSON with `issueKey`, `issueKind`, `total`,
`returned`, `truncated`, `start`, `limit` and `runs`. `issueKind` is `test` or
`testExecution` and names the filter that was queried, so an empty `runs` list
means the key has no runs. Each run has `id`, `status`,
`startedOn`, `finishedOn` and `testExecutionIssueId`; a null entry from Xray stays
null. With `--details` each run also has `comment`, `defects` (issue IDs),
`evidence` (`filename`, `downloadLink`), `steps` (`status`, `actualResult`,
`comment`, `evidence`) and `results` (`name`, `status`, `log`, `duration`). `log`
holds the error output of an automated result. jcli doesn't download evidence and
passes `downloadLink` through. A missing value or list is null, and a null list
entry stays null. `total` is the total Xray reported on the last fetched page,
`returned` counts the runs of all fetched pages, `start` is 0 and `limit` is the
requested `--limit`, which defaults to 100 and accepts 1 to 1000. `truncated` is
`total > returned`, or null without a total. `--sort started-on` reorders the runs
of all fetched pages, newest first unless `--direction asc` is given. Runs with
a missing or unparseable `startedOn` come after dated runs, and null entries come
last. Ties break by run ID, then by original position.

`issue attachments list` prints pretty JSON with `issue`, `returned` and
`attachments` ([ADR 0010](adr/0010-list-and-select-attachments.md)). Each
attachment has `id`, `filename`, `size`, `created` and `mimeType`, in Jira's
order. `filename` is Jira's name, not the sanitized name `download` writes.
Missing `created` and `mimeType` values are null. An issue without attachments,
or filters that match none, exits 0 with `"attachments": []`.

All JSON outputs escape DEL, the C1 control range and bidirectional formatting
characters as `\uXXXX`, so parsing the JSON returns the original text.

`issue attachments download` prints `# <KEY> attachments` followed by one `- <file name>`
line per downloaded file, or `No attachments.` when the issue has no attachments
or the filters match none. In the second case it creates no directory.

`whoami` prints `<display name> <<email>> (<account ID>)` with placeholders for
missing values.

`doctor` prints plain text, not a stable machine format ([ADR 0016](adr/0016-configuration-diagnosis.md)):

```text
Working directory: /abs/path/to/cwd
./.env: found
~/.config/jcli/config.toml: not found

JIRA_BASE_URL: environment
JIRA_EMAIL: ./.env
JIRA_API_TOKEN: ./.env (empty)
XRAY_BASE_URL: missing
XRAY_CLIENT_ID: missing
XRAY_CLIENT_SECRET: missing

Jira: configuration value JIRA_API_TOKEN is set but empty
Xray: not configured
```

Each setting line names its source, adds `(empty)` for a blank value, or says
`missing`; it never shows the value. When neither `XDG_CONFIG_HOME` nor `HOME` is
an absolute path, the user file line reads `User configuration file: none
(neither XDG_CONFIG_HOME nor HOME is an absolute path)`. A service line says
`credentials accepted`, `not configured` (Xray only, when all three Xray settings
are missing), or the configuration or request error. The first failure is
repeated on stderr as `error: Jira: ...` or `error: Xray: ...`.

## Attachment selection

`list` and `download` accept `--name <GLOB>` and `--id <ID>`, each repeatable
([ADR 0010](adr/0010-list-and-select-attachments.md)). An attachment is selected
when its ID equals any `--id` or its filename matches any `--name`; without
filters every attachment is selected, in Jira's order. `--name` matches Jira's
original filename, not the sanitized file name on disk, and is case-sensitive.
The `globset` crate parses and matches the globs. clap parses them, so an invalid
glob exits 2 before jcli loads configuration.

## Attachment downloads

`issue attachments download` writes into `./<KEY>/`, or into the directory given with
`--out`, which jcli uses as is. It plans every selected download before the first
download and rejects the whole selection when:

- an attachment ID is empty, longer than 256 bytes, `.` or `..`, or repeated,
- a size is negative or larger than 20 GiB,
- the selection has more than 1,000 attachments or more than 100 GiB in total,
- two generated file names are equal when compared case-insensitively.

A file name is `<id>-<filename>`, at most 240 bytes. A numeric ID of up to 48
bytes stays as is; other IDs become `id-<hex>` or, when longer than 48 bytes,
`id-sha256-<hash>`. The filename keeps ASCII letters, digits, `.` and `-`, and
collapses every other run of characters to one `-`. Leading and trailing dots and
hyphens are trimmed, an empty result becomes `attachment`, and Windows device
names such as `CON` get a `file-` prefix.

jcli creates the output directory with mode `0700` when it is missing. It then
downloads attachments one at a time in Jira's order. Each download streams into a
temporary `.jcli-attachment-*` file in that directory, which only the owner can
read. The byte count must match the size in Jira's metadata exactly. A verified
file then atomically replaces its final name. If a later attachment fails, the
files already replaced stay, the failed temporary file is removed and stdout stays
empty ([ADR 0009](adr/0009-attachment-downloads.md)).

## Credentials

Credentials never reach output. `Config`, `XrayConfig` and `XrayClient` implement
`Debug` by hand and print only a URL without user info, query or fragment.
`Sources` has no `Debug` implementation. Error messages and the doctor report
name settings and sources, not values. The only Jira text that reaches an error is the
JQL error described above, with credentials redacted. Xray GraphQL messages are
dropped.

## Tests and quality gates

Unit tests live next to the code in `#[cfg(test)]` modules. They cover parsers,
the ADF renderer per node type, configuration precedence through a testable
`from_sources` function, download planning and file naming. Client tests use
`httpmock` to check the exact requests, authentication headers, status mapping and
body limits. Timeout tests start raw `TcpListener` servers that stall headers or
bodies, or that keep sending data past the request timeout.

The CLI tests in `tests/` are black-box tests. `tests/common/mod.rs` runs the
built `jcli` binary with a cleared environment, in a fresh temporary directory or
one the test provides. Tests that reach Jira or Xray start their own `httpmock`
server, and the tests assert only on stdout, stderr, exit codes and written
files.

The gates ([ADR 0004](adr/0004-quality-gates.md) and
[ADR 0017](adr/0017-file-size-limit.md)):

- `cargo fmt --check`, also run by the `.githooks/pre-commit` hook.
- `cargo clippy --all-targets -- -D warnings`. `Cargo.toml` also denies the whole
  `clippy::all` group.
- `cargo test`. It includes `tests/file_size.rs`, which fails when a Rust file has
  more than 800 lines, or 1,500 for test files. Inline `#[cfg(test)]` modules don't
  count. The pre-commit hook runs this test too.
- `cargo llvm-cov` for coverage and `cargo crap` for the CRAP score, with the
  threshold in `.cargo-crap.toml`.
- `cargo machete` for unused dependencies.
- `cargo mutants`. Pull requests check the mutants in their diff against the base
  branch; pushes to `main` and manual runs check the full suite in four shards.
  `.cargo/mutants.toml` sets a minimum test timeout of 20 seconds for the
  timeout tests.

CI runs the gates in jobs; `fmt` and `clippy` share the Lint job, which also fails
when `AGENTS.md` reaches 500 words. The `ci-success` job fails if any job failed
or was cancelled, and a ruleset on `main` requires it.

## Decisions

The [ADR index](adr/README.md) lists the decisions behind this design and
explains when to add or supersede a record.
