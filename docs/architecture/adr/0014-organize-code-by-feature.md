# 0014: organize code by feature

## Status

Accepted

## Date

2026-12-08

## Context

jcli groups most code by external system: `src/jira/` holds the Jira client with
the requests and response models of every command, and `src/xray/` does the same
for Xray. The output of each command sits in its own top-level file
(`issue_search.rs`, `attachment_list.rs`, `attachments.rs`) or in `src/adf/`.
`src/jira/client.rs` has grown to about 2,200 lines, most of them tests, and
mixes the shared transport with the requests of four commands. A change to one
command touches files in several places, and nothing shows which code belongs to
which command.

The project keeps a small subset of domain-driven design (see `AGENTS.md`). One
rule of that subset is to organize code by feature, not by layer or external
system.

## Decision

Each feature is one folder that owns its Jira requests, its response models and
its output:

| Feature | Folder | Holds |
| --- | --- | --- |
| Reading an issue | `src/issue/` | the issue, remote link and comment requests, their models and the ADF-to-Markdown renderer |
| Searching issues | `src/search/` | the JQL search request and paging, its models and the `issue search` JSON output |
| Attachments | `src/attachments/` | the metadata and content requests, the attachment selection, the list output and downloads |
| Xray test runs | `src/xray/` | the Xray client, the issue reference request Xray needs, the test run models, sort and output |

Shared code stays outside the features: `config`, `issue_key`, `output` and the
Jira transport in `src/jira/`. The Jira transport keeps what ADR 0005 and the
request rules need for every request: the GET-only `JiraClient`, its redirect
policies and timeouts, endpoint URLs built from the base URL, status mapping,
body limits, the error collection reader that redacts credentials, and
`JiraClientError`. The error type stays shared, including the variants only one
feature returns, such as `InvalidJql`, so commands map every Jira failure the
same way. It also keeps two response models: `Account`, which the transport's
`myself` returns and `issue` reads for the assignee and reporter, and
`Attachment`, which the attachment commands and the attachment count in
`issue read` both deserialize.
`whoami` is a credentials check of the transport, so `myself` stays in the
shared client instead of becoming a feature.

Each feature adds its requests as methods of `JiraClient` in its own
`impl JiraClient` block. It passes path segments and query pairs to the
transport's `pub(crate)` GET methods, which build every URL below the
configured base URL. The client's fields and its URL builder stay private to
`jira::client`, so a feature cannot send a request other than an authenticated
GET to the configured origin. A feature that reads an error body
itself must use the transport's error collection reader, which redacts
credentials; reviews check that, as they check the dependency rule below.

Allowed dependencies:

- Features depend on shared code, never on each other.
- Shared code depends on no feature.
- Only `main` and `commands` use more than one feature; they wire the features
  together.

Each feature's `mod.rs` keeps its files private and re-exports only the items
`main` and `commands` use. That privacy is the only automatic check: it hides a
feature's internals, but a `pub(crate)` item or `JiraClient` method of one
feature is still visible to another. Reviews check the rule that features don't
import each other.

This partially supersedes four records, only in the clauses that say where code
lives; all their other decisions remain accepted:

- [ADR 0008](0008-hand-rolled-adf-to-markdown-renderer.md): the renderer lives
  in `src/issue/markdown.rs`, not `src/adf/markdown.rs`.
- [ADR 0011](0011-xray-issue-kinds.md): the Jira response types of the issue
  reference request live in `src/xray/issue_reference.rs`, not `src/jira/`.
- [ADR 0012](0012-search-paging.md): the page loop, `nextPageToken` and the
  page type live in `src/search/`, not `src/jira/`. The loop is still a
  `JiraClient` method and hands `search::output` the collected issues.
- [ADR 0013](0013-issue-read-links-and-comments.md): the link and comment
  models live in `src/issue/link.rs` and `src/issue/comment.rs`, not
  `src/jira/`.

## Consequences

The code of one command sits in one folder, and the module diagram shows the
dependency rule directly. Requests, models and their tests move out of
`jira/client.rs`, which keeps only the transport and its tests.

Feature request methods live on the shared `JiraClient` type, so the read-only
rule of ADR 0005 still holds through one type, and call sites stay
`client.issue(&key)`. The cost is that a reader finds a client method in the
feature folder, not in `src/jira/`.

Two response models stay shared. `myself` in the transport returns `Account`,
and shared code may not depend on a feature. Moving `Attachment` into
`src/attachments/` would make `issue` depend on another feature, or change
`issue read` to stop validating attachment entries.

Rust offers no cheap way to forbid imports between sibling modules of one crate.
Splitting the binary into crates per feature would, but it is not worth the
build and packaging cost for a tool this size.
