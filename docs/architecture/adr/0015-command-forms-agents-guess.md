# 0015: accept the command forms agents guess

## Status

Accepted

## Date

2026-12-08

## Context

Agent session logs from October to December 2026 show 107 jcli launches.
Many failed on the command line, before any request:

- 33 calls left out `--json` on `issue search`, `issue attachments list` or
  `xray test-runs`. Those commands print only JSON, so the flag selects nothing.
- 51 calls used a command or argument shape jcli doesn't have, most often
  `issue attachments <KEY>` (at least 18 times), `issue get <KEY>` and
  `issue view <KEY>`.

Each failure costs the agent a retry and some context. [ADR 0007](0007-output-for-agents.md)
required `--json` to keep room for a Markdown default later, and
[ADR 0010](0010-list-and-select-attachments.md) removed the bare
`issue attachments <KEY>` form without an alias.

## Decision

- `--json` is optional on `issue search`, `issue attachments list` and
  `xray test-runs`. The flag is still accepted, so existing calls keep working,
  and the output is JSON with or without it. If a Markdown form is ever added, it
  gets its own opt-in flag.
- `jcli issue attachments <KEY>` lists the attachments, the same as
  `issue attachments list <KEY>`, and accepts the same `--name`, `--id` and
  `--json` flags. Listing downloads nothing, so a guessed call has no side
  effect. A subcommand after the key, such as `issue attachments <KEY> download`,
  is a usage error.
- `issue get` and `issue view` are hidden aliases of `issue read`. They don't
  appear in `--help`, so the help and the jira skill keep one name per command.

jcli doesn't accept `jcli issue <KEY>`. It would need an optional argument on the
`issue` group, and the logs don't show it often enough to justify that.

This partially supersedes the clause of [ADR 0007](0007-output-for-agents.md)
that requires `--json` on `issue search` and `xray test-runs`, and two clauses of
[ADR 0010](0010-list-and-select-attachments.md): `--json` being required on
`issue attachments list`, and the removal of the bare `issue attachments <KEY>`
form without an alias. The bare form now lists, where before ADR 0010 it
downloaded.

## Consequences

The most common guessed calls now succeed. A caller that relied on the old
download behaviour of `issue attachments <KEY>` gets a JSON list instead of
files; that form has been a usage error since ADR 0010, so no current caller
depends on it. jcli has a few more argument shapes to keep stable, and the hidden
aliases are part of the CLI contract even though `--help` doesn't show them.
