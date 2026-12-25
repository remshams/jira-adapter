# AGENTS.md

jcli is a read-only Rust CLI that coding agents use to read Jira Cloud and Xray. `cargo install --path .` installs the current version. Other projects use the [agent skill](skills/jira/SKILL.md) through a link to `skills/jira` in the agent's skill directory.

The [architecture document](docs/architecture/architecture.md) and the [decision records](docs/architecture/adr/README.md) explain why the code is the way it is. Accepted records are immutable, and their index says which changes need a new one. Before you hand off a change, run the checks in [Checks](docs/agents/checks.md).

## Design

- Keep the project small and simple. Handle realistic failures only, not speculative edge cases or race conditions.
- Organize code by feature, not by layer or external system. Features never import each other, and only `main` and `commands` import features. Nothing checks this.
- Use the [domain words](docs/architecture/architecture.md#domain-language) of Jira and Xray in code, docs and output, one word per concept.
- Parse input once, where it enters the tool, into a type that only holds valid values, such as `IssueKey`. Give a closed set of states its own type, such as `XrayIssueKind`, instead of strings or booleans.
- The serde response models hold only the requested fields and are the model. Don't add entities, repositories, a mapping layer, or an interface or folder just to match a pattern.

In the same change, update `skills/jira/SKILL.md` when the CLI contract (commands, flags, output, exit codes) changes, and the architecture document, with the `architecture-docs` skill, when the contract, modules, dependencies, external systems or requests change. Nothing checks either.

## Trust model

Local input, such as configuration files and `JIRA_BASE_URL`, is trusted. Validate only what the code needs to work, for example that the base URL parses. Don't add size caps, symlink or permission checks, or scheme allowlists for it. Responses from Jira and Xray are not trusted.

Failures must still speak: one short line on stderr that names the missing setting or the affected file, and a non-zero exit code. Never print credentials or file contents.

## Issues and pull requests

- Leave credentials and private Jira content out of issues, pull requests and test fixtures.
- In an issue, name the affected part of the CLI contract, and mark assumptions about Jira or Xray responses as such.
- Say in the PR whether new behavior was checked against a real Jira or Xray, or only against `httpmock`.
- Besides the cases in the `pull-request-description` skill, a PR needs the `human review required` label when it changes configuration sources, exit codes, module boundaries or the pre-commit hook.
- Merge a PR with the label only after the maintainer approves it, in a GitHub review or a message, and leave the label on. Merge one without it once CI passes.

## Commits

Use Conventional Commits with one of these types: `feat`, `fix`, `refactor`, `chore`, `build`, `docs`, `perf`, `test`, `style`, `ci`, `revert`. A repository move or a formatting run may be one commit across modules.
