//! Checks that no Rust file is longer than its limit.
//!
//! Agents write most of this code, and a file can grow for months without anybody
//! noticing. The limits only stop the longest files. They aren't a size to aim for.

use std::fs;
use std::path::{Path, PathBuf};

const PRODUCTION_LIMIT: usize = 800;
const TEST_LIMIT: usize = 1500;

const PRODUCTION_ADVICE: &str = "Split it by feature or responsibility. \
    Don't move lines into a file such as helpers2 to get below the limit.";
const TEST_ADVICE: &str = "If it covers several features, split it by feature. \
    If it covers only one, raise TEST_LIMIT in tests/file_size.rs instead of splitting it.";

#[test]
fn no_rust_file_is_longer_than_its_limit() {
    let mut files = Vec::new();
    collect_rust_files(Path::new("src"), &mut files);
    collect_rust_files(Path::new("tests"), &mut files);

    let violations: Vec<String> = files
        .iter()
        .filter_map(|file| violation(file, &fs::read_to_string(file).unwrap()))
        .collect();
    assert!(violations.is_empty(), "\n{}", violations.join("\n"));
}

fn collect_rust_files(directory: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

fn violation(path: &Path, source: &str) -> Option<String> {
    let (lines, limit, advice) = if is_test_file(path) {
        (source.lines().count(), TEST_LIMIT, TEST_ADVICE)
    } else {
        (
            production_lines(source),
            PRODUCTION_LIMIT,
            PRODUCTION_ADVICE,
        )
    };
    (lines > limit).then(|| {
        format!(
            "{} has {lines} lines, {limit} are allowed. {advice}",
            path.display()
        )
    })
}

/// Matches `tests/` and the modules `tests` and `test_support`, as a file or a folder.
fn is_test_file(path: &Path) -> bool {
    path.with_extension("")
        .iter()
        .any(|part| part == "tests" || part == "test_support")
}

/// Counts the lines before the inline `#[cfg(test)] mod name { ... }` block. Clippy's
/// `items_after_test_module` keeps that block at the end of the file.
fn production_lines(source: &str) -> usize {
    let lines: Vec<&str> = source.lines().collect();
    lines
        .windows(2)
        .position(|pair| {
            pair[0] == "#[cfg(test)]" && pair[1].starts_with("mod ") && pair[1].ends_with('{')
        })
        .unwrap_or(lines.len())
}

#[test]
fn a_file_may_reach_its_limit_but_not_pass_it() {
    for (path, limit, advice) in [
        ("src/issue/markdown.rs", PRODUCTION_LIMIT, PRODUCTION_ADVICE),
        ("src/jira/test_support.rs", TEST_LIMIT, TEST_ADVICE),
        ("src/issue/markdown/tests.rs", TEST_LIMIT, TEST_ADVICE),
        ("tests/common/mod.rs", TEST_LIMIT, TEST_ADVICE),
    ] {
        let path = Path::new(path);
        assert_eq!(violation(path, &"x\n".repeat(limit)), None);

        let message = violation(path, &"x\n".repeat(limit + 1)).unwrap();
        let expected = format!(
            "{} has {} lines, {limit} are allowed. {advice}",
            path.display(),
            limit + 1
        );
        assert_eq!(message, expected);
    }
}

#[test]
fn only_the_inline_test_module_does_not_count_as_production_lines() {
    let production = "\
#[cfg(test)]
mod test_support;
#[cfg(test)]
fn helper() {
}
mod real {
}
";
    let source = format!("{production}#[cfg(test)]\nmod tests {{\n    use super::*;\n}}\n");
    assert_eq!(production_lines(production), 7);
    assert_eq!(production_lines(&source), 7);
}
