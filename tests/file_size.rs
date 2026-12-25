//! Checks that no Rust file is longer than its limit.
//!
//! Agents write most of this code, and a file can grow for months without anybody
//! noticing. The limits only stop the longest files. They aren't a size to aim for.

use std::fs;
use std::path::{Path, PathBuf};
use std::str::Lines;

const PRODUCTION_LIMIT: usize = 800;
const TEST_LIMIT: usize = 1500;

#[test]
fn no_rust_file_is_longer_than_its_limit() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect_rust_files(&root.join("src"), &mut files);
    collect_rust_files(&root.join("tests"), &mut files);
    assert!(!files.is_empty(), "found no Rust files to check");

    let violations: Vec<String> = files
        .iter()
        .filter_map(|file| {
            let path = file.strip_prefix(root).unwrap();
            violation(path, &fs::read_to_string(file).unwrap())
        })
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
    let (lines, limit) = if is_test_file(path) {
        (source.lines().count(), TEST_LIMIT)
    } else {
        (production_lines(source), PRODUCTION_LIMIT)
    };
    (lines > limit).then(|| {
        format!(
            "{} has {lines} lines, {limit} are allowed. Split it by feature or responsibility. \
             Don't move lines into a file such as helpers2 to get below the limit.",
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

/// Counts the lines outside inline `#[cfg(test)] mod name { ... }` blocks.
fn production_lines(source: &str) -> usize {
    let mut count = 0;
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        if line == "#[cfg(test)]" && starts_inline_module(lines.clone()) {
            skip_inline_module(&mut lines);
        } else {
            count += 1;
        }
    }
    count
}

/// rustfmt puts the closing brace of the module in the first column. A raw string can
/// have one there too, but then its closing quote follows on the next line.
fn skip_inline_module(lines: &mut Lines) {
    while let Some(line) = lines.next() {
        let ends_raw_string = lines
            .clone()
            .next()
            .is_some_and(|next| next.starts_with('"'));
        if line == "}" && !ends_raw_string {
            return;
        }
    }
}

fn starts_inline_module(mut lines: Lines) -> bool {
    lines
        .find(|line| !line.starts_with("#["))
        .is_some_and(|item| {
            (item.starts_with("mod ") || item.starts_with("pub(crate) mod ")) && item.ends_with('{')
        })
}

#[test]
fn a_file_may_reach_its_limit_but_not_pass_it() {
    for (path, limit) in [
        ("src/issue/markdown.rs", 800),
        ("src/jira/test_support.rs", 1500),
        ("src/issue/markdown/tests.rs", 1500),
        ("tests/common/mod.rs", 1500),
    ] {
        let path = Path::new(path);
        assert_eq!(violation(path, &"x\n".repeat(limit)), None);

        let message = violation(path, &"x\n".repeat(limit + 1)).unwrap();
        let expected = format!(
            "{} has {} lines, {limit} are allowed. Split it by feature or responsibility.",
            path.display(),
            limit + 1
        );
        assert!(message.starts_with(&expected), "{message}");
    }
}

#[test]
fn inline_test_modules_do_not_count_as_production_lines() {
    let source = r##"fn before() {}
#[cfg(test)]
#[allow(dead_code)]
pub(crate) mod test_data {
    fn a() {
    }
}
fn between() {}
#[cfg(test)]
mod tests {
    const JSON: &str = r#"{
}
"#;
}
fn after() {}
"##;
    assert_eq!(production_lines(source), 3);
}

#[test]
fn other_test_only_items_count_as_production_lines() {
    let source = "\
#[cfg(test)]
mod test_support;
#[cfg(test)]
fn helper() {
}
mod real {
}
";
    assert_eq!(production_lines(source), 7);
}
