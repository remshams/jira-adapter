# 0017: limit the length of Rust files

## Status

Accepted

## Date

2026-12-25

## Context

Agents write most of this code, and files grow slowly without anybody noticing. The
gates in [ADR 0004](0004-quality-gates.md) look at single functions, so a file with
hundreds of simple functions passes all of them.

## Decision

A production file has at most 800 lines and a test file at most 1,500. Inline
`#[cfg(test)] mod name { ... }` blocks don't count towards the limit of a production
file. There is no list of exceptions: a file over its limit is split by feature or
responsibility.

The check is a Rust test, `tests/file_size.rs`. `cargo test` runs it locally and in
CI without another tool or CI job, and the pre-commit hook runs it on its own. A
script would have needed Python, which the project doesn't use, or more untested
shell code.

## Consequences

A change that takes a file over its limit has to split the file first. The limits
only stop the longest files; they are not a size to aim for. The pre-commit hook now
builds jcli, so it takes longer and rejects a commit when the crate doesn't compile.
