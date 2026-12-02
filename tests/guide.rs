//! The guide agrees with the prelude, the diagnostic codes, the tools, and the effects.

use rift::json::Json;
use std::collections::{BTreeSet, HashSet};

fn guide_lines() -> Vec<&'static str> {
    rift::GUIDE.lines().map(str::trim).collect()
}

#[test]
fn every_prelude_function_is_in_the_guide_with_the_same_signature() {
    let in_guide: HashSet<&str> = guide_lines().into_iter().collect();
    let missing: Vec<&str> = rift::PRELUDE
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("extern function ") || line.starts_with("function "))
        // The guide shows a function with a body as its signature line only.
        .map(|line| line.strip_suffix(" {").unwrap_or(line))
        .filter(|line| !in_guide.contains(line))
        .collect();
    assert!(
        missing.is_empty(),
        "prelude lines missing from the guide:\n{}",
        missing.join("\n")
    );
}

/// Every `"AAA000"` literal in the given text.
fn quoted_codes(text: &str) -> BTreeSet<String> {
    let bytes = text.as_bytes();
    let mut codes = BTreeSet::new();
    for start in 0..bytes.len().saturating_sub(7) {
        let window = &bytes[start..start + 8];
        if window[0] == b'"'
            && window[7] == b'"'
            && window[1..4].iter().all(u8::is_ascii_uppercase)
            && window[4..7].iter().all(u8::is_ascii_digit)
        {
            codes.insert(String::from_utf8_lossy(&window[1..7]).into_owned());
        }
    }
    codes
}

fn source_codes() -> BTreeSet<String> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let mut codes = BTreeSet::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "rs") {
            codes.extend(quoted_codes(&std::fs::read_to_string(path).unwrap()));
        }
    }
    codes
}

/// Splits `AAA000` into its letters and number.
fn split_code(code: &str) -> Option<(&str, u32)> {
    if code.len() != 6 || !code.is_char_boundary(3) {
        return None;
    }
    let (letters, digits) = code.split_at(3);
    let valid = letters.bytes().all(|b| b.is_ascii_uppercase())
        && digits.bytes().all(|b| b.is_ascii_digit());
    if valid {
        Some((letters, digits.parse().ok()?))
    } else {
        None
    }
}

fn guide_codes() -> BTreeSet<String> {
    let mut codes = BTreeSet::new();
    for line in guide_lines() {
        let Some(rest) = line.strip_prefix("| ") else {
            continue;
        };
        let cell = rest.split('|').next().unwrap_or("").trim();
        match cell.split_once('\u{2013}') {
            Some((from, to)) => {
                let (Some((prefix, first)), Some((_, last))) = (split_code(from), split_code(to))
                else {
                    continue;
                };
                for number in first..=last {
                    codes.insert(format!("{prefix}{number:03}"));
                }
            }
            None => {
                if split_code(cell).is_some() {
                    codes.insert(cell.to_string());
                }
            }
        }
    }
    codes
}

#[test]
fn the_diagnostics_table_lists_exactly_the_codes_in_the_source() {
    let source = source_codes();
    let guide = guide_codes();
    let only_source: Vec<_> = source.difference(&guide).collect();
    let only_guide: Vec<_> = guide.difference(&source).collect();
    assert!(
        only_source.is_empty() && only_guide.is_empty(),
        "codes in the source but not the guide: {only_source:?}\ncodes in the guide but not the source: {only_guide:?}"
    );
}

#[test]
fn the_tool_table_lists_exactly_the_tools() {
    let Json::Array(tools) = rift::tools::definitions() else {
        panic!("tool definitions are not an array");
    };
    let in_code: BTreeSet<String> = tools
        .iter()
        .map(|tool| match tool.get("name") {
            Some(Json::Str(name)) => name.clone(),
            _ => panic!("a tool has no name"),
        })
        .collect();
    let in_guide: BTreeSet<String> = guide_lines()
        .into_iter()
        .filter(|line| line.starts_with("| `rift_"))
        .filter_map(|line| line.strip_prefix("| `")?.split('`').next())
        .map(str::to_string)
        .collect();
    let only_code: Vec<_> = in_code.difference(&in_guide).collect();
    let only_guide: Vec<_> = in_guide.difference(&in_code).collect();
    assert!(
        only_code.is_empty() && only_guide.is_empty(),
        "tools in the code but not the guide: {only_code:?}\ntools in the guide but not the code: {only_guide:?}"
    );
}

#[test]
fn the_guide_names_every_effect() {
    let lines = guide_lines();
    let heading = lines
        .iter()
        .position(|line| *line == "### Effects")
        .expect("the guide has no Effects heading");
    let text = lines[heading + 1..]
        .iter()
        .take(4)
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    let sentence_end = text.find("ffi`.").map(|i| i + "ffi`.".len());
    let sentence = &text[..sentence_end.expect("the effect list does not end with `ffi`.")];
    let listed: BTreeSet<&str> = sentence.split('`').skip(1).step_by(2).collect();
    let expected: BTreeSet<&str> = rift::check::EFFECT_NAMES.into_iter().collect();
    assert_eq!(
        listed, expected,
        "effects in the guide and in EFFECT_NAMES differ"
    );
}

/// The first `rift` code block after the heading `heading`.
fn first_block_after(heading: &str) -> String {
    let guide = rift::GUIDE.replace("\r\n", "\n");
    let after = (guide.split_once(&format!("\n{heading}\n")))
        .unwrap_or_else(|| panic!("the guide has no `{heading}`"))
        .1;
    let block = after.split_once("```rift\n").unwrap().1;
    block.split_once("```").unwrap().0.to_string()
}

#[test]
fn the_worker_pool_of_the_channels_section_prints_what_the_guide_says_on_one_and_eight_threads() {
    let src = format!("module app\n\n{}", first_block_after("## Channels"));
    let (ws, _) = rift::store::Workspace::build(vec![("app.rift".into(), src)], 1);
    let errors: Vec<_> = (ws.diagnostics().into_iter())
        .filter(|d| !rift::diag::is_lint(d.code) && d.at.file == "app.rift")
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let main = rift::vm::find_entry(&ws, None).unwrap();
    let said = "This prints `100 jobs, 100 done, sum 338350` on any number of threads.";
    assert!(rift::GUIDE.contains(said));
    // Channels require stack switching, which Windows does not implement yet.
    if cfg!(windows) {
        return;
    }
    for native in [
        rift::vm::Native::Off,
        rift::vm::Native::Tir,
        rift::vm::Native::Typed,
    ] {
        for tasks in [1, 8] {
            let mut out = Vec::new();
            let mut host = rift::host::LiveHost::new(&mut out, false);
            let limits = rift::vm::Limits {
                max_steps: None,
                native,
                tasks,
            };
            let r = rift::vm::run(&ws, main, Vec::new(), &mut host, limits);
            assert!(r.is_ok(), "{native:?} on {tasks}: {:?}", r.err());
            drop(host);
            assert_eq!(
                String::from_utf8(out).unwrap(),
                "100 jobs, 100 done, sum 338350\n",
                "{native:?} on {tasks}"
            );
        }
    }
}
