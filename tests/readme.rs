//! `README.md` agrees with the platform conditions in the source (plan 107).

use std::collections::BTreeSet;

const README: &str = include_str!("../README.md");

/// Each platform condition of `src/native/mod.rs` with the rows of the README's table
/// "What runs where" that it covers, in the order of the table. The first has machine
/// code and stack switching; the second has neither.
const CONDITIONS: [(&str, &[&str]); 2] = [
    (
        r#"all(any(target_arch = "aarch64", target_arch = "x86_64"), any(target_os = "macos", target_os = "linux"))"#,
        &["arm64 macOS", "arm64 Linux", "x86_64 macOS", "x86_64 Linux"],
    ),
    (
        r#"not(all(any(target_arch = "aarch64", target_arch = "x86_64"), any(target_os = "macos", target_os = "linux")))"#,
        &["FreeBSD", "Windows"],
    ),
];

/// Architecture-specific backend conditions inside `src/native/mod.rs` that partition
/// the first condition in `CONDITIONS` (`aarch64` vs `x86_64`).
const BACKEND_CONDITIONS: [&str; 2] = [
    r#"all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux"))"#,
    r#"all(target_arch = "x86_64", any(target_os = "macos", target_os = "linux"))"#,
];

/// The name the README uses for each system that both `src/poller.rs` and
/// `src/daemon.rs` have code for.
const SYSTEMS: [(&str, &str); 4] = [
    ("macos", "macOS"),
    ("freebsd", "FreeBSD"),
    ("linux", "Linux"),
    ("windows", "Windows"),
];

const HEADER: &str =
    "| Platform | Checker, tools, AOT | How code runs | Tasks | Channels, `select`, timers |";

fn source(path: &str) -> String {
    let full = format!("{}/{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("{full}: {e}"))
}

/// The text with each run of white space as one space, so that a sentence is found
/// wherever its lines break.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The section "What runs where", without its heading.
fn section() -> &'static str {
    let heading = "## What runs where\n";
    let start = README
        .find(heading)
        .expect("the README has no section `What runs where`")
        + heading.len();
    let rest = &README[start..];
    &rest[..rest.find("\n## ").unwrap_or(rest.len())]
}

/// The rows of the section's table after the header and the line under it: the cells
/// of each.
fn rows() -> Vec<Vec<&'static str>> {
    let mut lines = section().lines().skip_while(|line| *line != HEADER);
    assert_eq!(lines.next(), Some(HEADER), "the table has another header");
    lines
        .skip(1)
        .take_while(|line| line.starts_with("| "))
        .map(|line| {
            line.trim_matches('|')
                .split('|')
                .map(str::trim)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The conditions of the `#[cfg(...)]` attributes of `src/native/mod.rs` (including
/// multi-line `#[cfg(...)]` attributes), normalized and without `test`.
fn native_conditions() -> BTreeSet<String> {
    let text = source("src/native/mod.rs");
    let mut out = BTreeSet::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find("#[cfg(") {
        rest = &rest[at + "#[cfg(".len()..];
        let mut depth = 1usize;
        let mut end = 0usize;
        for (i, ch) in rest.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let raw = &rest[..end];
        rest = &rest[end..];
        let norm = one_line(raw)
            .replace("( ", "(")
            .replace(" )", ")")
            .replace(",)", ")");
        let cleaned = match norm.strip_prefix("all(test, ") {
            Some(inner) => format!("all({inner}"),
            None => norm,
        };
        out.insert(cleaned);
    }
    out
}

/// Every `target_os = "NAME"` of a source file.
fn systems_of(path: &str) -> BTreeSet<String> {
    let text = source(path);
    let mark = "target_os = \"";
    text.match_indices(mark)
        .filter_map(|(at, _)| {
            let rest = &text[at + mark.len()..];
            Some(rest[..rest.find('"')?].to_string())
        })
        .collect()
}

#[test]
fn the_platform_table_has_a_row_for_each_condition_of_the_source() {
    let in_source = native_conditions();
    let known: BTreeSet<String> = CONDITIONS
        .iter()
        .map(|(c, _)| c.to_string())
        .chain(BACKEND_CONDITIONS.iter().map(|c| c.to_string()))
        .collect();
    assert_eq!(
        in_source, known,
        "the platform conditions of src/native/mod.rs changed: update `What runs where` \
         in README.md and `CONDITIONS` in tests/readme.rs"
    );

    let rows = rows();
    let labels: Vec<&str> = rows.iter().map(|row| row[0]).collect();
    let expected: Vec<&str> = CONDITIONS
        .iter()
        .flat_map(|(_, labels)| labels.iter().copied())
        .collect();
    assert_eq!(labels, expected, "the rows of the table");

    let (_, with_machine_code) = CONDITIONS[0];
    for row in &rows {
        assert_eq!(row.len(), 5, "{row:?}");
        let (runs, channels) = (row[2], row[4]);
        if with_machine_code.contains(&row[0]) {
            assert!(runs.starts_with("Machine code by default."), "{row:?}");
            assert!(channels.starts_with("Work"), "{row:?}");
        } else {
            assert!(!runs.to_lowercase().contains("machine code"), "{row:?}");
            assert!(runs.contains("Typed interpreter"), "{row:?}");
            assert!(
                channels.contains("`channel` and waiting `select` are run-time errors"),
                "{row:?}"
            );
        }
    }
}

#[test]
fn the_readme_quotes_the_errors_of_a_platform_without_the_switch() {
    let section = one_line(section());
    for message in [
        rift::tasks::NO_SWITCH,
        rift::tasks::NO_SELECT_SWITCH,
        rift::tasks::NO_STACK,
    ] {
        assert!(
            section.contains(message),
            "`What runs where` does not have the message `{message}`"
        );
    }
    assert!(section.contains("the checker accepts a program that makes a channel"));
}

#[test]
fn the_readme_names_each_system_the_source_has_code_for() {
    let poller = systems_of("src/poller.rs");
    let daemon = systems_of("src/daemon.rs");
    let section = one_line(section());
    for system in poller.intersection(&daemon) {
        let name = SYSTEMS
            .iter()
            .find(|(os, _)| os == system)
            .unwrap_or_else(|| {
                panic!(
                    "src/poller.rs and src/daemon.rs have code for `{system}`: document it \
                     in `What runs where` of README.md and add it to `SYSTEMS` in tests/readme.rs"
                )
            })
            .1;
        assert!(
            section.contains(name),
            "`What runs where` does not name {name}"
        );
    }
}

#[test]
fn the_readme_does_not_say_what_stopped_being_true() {
    let readme = one_line(README);
    for stale in [
        "Native code comes in phase 6",
        "there are no closures, so no value can point back to itself",
    ] {
        assert!(!readme.contains(stale), "the README still says `{stale}`");
    }
}
