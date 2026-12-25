# Checks

Run these before you hand off a change. CI runs them on every pull request, and all mutants on `main`. It also fails when `AGENTS.md` reaches 500 words (`wc -w AGENTS.md`).

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo machete
cargo llvm-cov --lcov --output-path lcov.info
cargo crap --lcov lcov.info
git diff --default-prefix <base>... > mutants.diff
cargo mutants --in-diff mutants.diff
```

`<base>` is the branch the PR targets, usually `origin/main`. Commit first, because the diff holds only committed changes. Keep `--default-prefix`: when the local git config changes the `a/` and `b/` prefixes, `cargo mutants` can otherwise test nothing and still pass.

Skip the checks for a change that can't affect the code, tests or build inputs, such as documentation.

## Setup

- Turn on the pre-commit hook once per clone with `git config core.hooksPath .githooks`.
- [ci.yml](../../.github/workflows/ci.yml) pins the versions of `cargo-mutants`, `cargo-machete`, `cargo-llvm-cov` and `cargo-crap`. Install a missing one with `cargo install --locked <tool> --version <version>`. `cargo-llvm-cov` also needs `rustup component add llvm-tools-preview`. When a result differs from CI, compare the versions first.
