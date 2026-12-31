//! Stack0 Rift: a programming language for AI agents with immediate compile times.
//!
//! Pipeline: `parser::split_file` cuts a file into one chunk per top-level definition,
//! `parser::parse_def` parses each chunk on its own, `check::resolve_iface` resolves each
//! signature, and `check::check_body` checks each body against the signatures it uses.
//! `store::Workspace` keeps the results and re-checks only what an edit can affect.

pub mod aot_c;
pub mod aot_c_freestanding;
pub mod aot_wasm;
pub mod array;
pub mod ast;
pub mod bench;
pub mod blocking;
pub mod bundle;
mod case_tables;
pub mod channel;
pub mod check;
pub mod compile;
pub mod crypto;
pub mod cycle;
pub mod daemon;
pub mod depth;
pub mod diag;
pub mod dl;
pub mod ed25519;
pub mod exhaust;
pub mod ffi;
pub mod format;
pub mod fsafe;
pub mod r#gen;
pub mod handle;
pub mod hash;
pub mod host;
pub mod impact;
pub mod items;
pub mod json;
pub mod json_value;
pub mod law_lock;
pub mod lexer;
pub mod liveness;
pub mod loan;
pub mod lock;
pub mod lsp;
pub mod map;
pub mod mcp;
pub mod native;
pub mod net;
pub mod observe;
pub mod par;
pub mod parser;
pub mod pkg;
pub mod poller;
pub mod pool;
pub mod proc_tree;
pub mod project;
pub mod report;
pub mod sandbox;
pub mod scaffold;
pub mod search;
pub mod span;
pub mod stops;
pub mod store;
pub mod synth;
pub mod tasks;
pub mod text;
pub mod thin;
pub mod tir;
pub mod tls;
pub mod tools;
pub mod ts_types;
pub mod value;
pub mod vm;
pub mod wal;

/// The agent guide, shipped with the compiler so it always matches this version.
pub const GUIDE: &str = include_str!("../docs/guide.md");

/// A brief (~5k-token) quick-reference guide (`rift guide --brief`).
pub const GUIDE_BRIEF: &str = include_str!("../docs/guide-brief.md");

/// An ultra-compact (~1.2k-token) cheat sheet for local/small-context models (`rift guide --mini`).
pub const GUIDE_MINI: &str = include_str!("../docs/guide-mini.md");

/// Extracts a compact API reference (module header, imports, doc comments, `type`
/// definitions, and `function` signatures with contracts/effects, omitting function
/// bodies) for a built-in standard module in `STD_MODULES`.
pub fn std_module_api(name: &str) -> Option<String> {
    let needle = name.trim().to_ascii_lowercase();
    let &(mod_name, src) = STD_MODULES
        .iter()
        .find(|&&(m, _)| m.eq_ignore_ascii_case(&needle))?;
    let mut out = String::new();
    out.push_str(&format!(
        "## Built-in module `{mod_name}`\n\nAdd `import {mod_name}` to use this module.\n\n```rift\n"
    ));
    let mut pending_docs: Vec<&str> = Vec::new();
    let mut in_type = false;
    let mut in_fn_header = false;
    let mut in_fn_body = false;
    for line in src.lines() {
        let trimmed = line.trim();
        let col0 = !line.starts_with(' ') && !line.starts_with('\t');
        if in_fn_body {
            if col0 && trimmed == "}" {
                in_fn_body = false;
            }
            continue;
        }
        if in_type {
            out.push_str(line);
            out.push('\n');
            if col0 && trimmed == "}" {
                in_type = false;
                out.push('\n');
            }
            continue;
        }
        if in_fn_header {
            if trimmed == "{" {
                in_fn_header = false;
                in_fn_body = true;
                out.push('\n');
                continue;
            }
            if let Some(before) = line.strip_suffix(" {") {
                out.push_str(before);
                out.push('\n');
                out.push('\n');
                in_fn_header = false;
                in_fn_body = true;
                continue;
            }
            if trimmed.starts_with("requires ")
                || trimmed.starts_with("ensures ")
                || trimmed.starts_with("effects ")
            {
                out.push_str(line);
                out.push('\n');
            }
            continue;
        }
        if col0 && trimmed.starts_with("///") {
            pending_docs.push(line);
            continue;
        }
        if col0 && (trimmed.starts_with("module ") || trimmed.starts_with("import ")) {
            pending_docs.clear();
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if col0 && trimmed.starts_with("type ") {
            for doc in pending_docs.drain(..) {
                out.push_str(doc);
                out.push('\n');
            }
            out.push_str(line);
            out.push('\n');
            if trimmed.ends_with('{') {
                in_type = true;
            } else {
                out.push('\n');
            }
            continue;
        }
        if col0 && trimmed.starts_with("function ") {
            for doc in pending_docs.drain(..) {
                out.push_str(doc);
                out.push('\n');
            }
            if let Some(idx) = line.find(" {") {
                out.push_str(line[..idx].trim_end());
                out.push('\n');
                out.push('\n');
                if !trimmed.ends_with('}') {
                    in_fn_body = true;
                }
            } else {
                out.push_str(line);
                out.push('\n');
                in_fn_header = true;
            }
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        pending_docs.clear();
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("```\n");
    Some(out)
}

/// Extracts one or more `## ` sections (or `### ` subsections if no `## ` heading matches)
/// from `GUIDE` whose heading matches `section` (case-insensitive substring match), or the
/// API reference of a built-in standard module in `STD_MODULES`. Returns an error listing
/// available headings and built-in modules on miss.
pub fn guide_section(section: &str) -> Result<String, String> {
    let section = section.trim();
    if section.is_empty() {
        return Err("`section` must not be empty".into());
    }
    if let Some(api) = std_module_api(section) {
        return Ok(api);
    }
    let needle = section.to_ascii_lowercase();
    let mut headings = Vec::new();
    let mut exact = Vec::new();
    let mut partial = Vec::new();
    for chunk in GUIDE.split("\n## ").skip(1) {
        let heading = chunk.lines().next().unwrap_or("").trim();
        headings.push(heading);
        let low = heading.to_ascii_lowercase();
        if low == needle {
            exact.push(format!("## {chunk}"));
        } else if low.contains(&needle) {
            partial.push(format!("## {chunk}"));
        }
    }
    let mut matched = if !exact.is_empty() { exact } else { partial };
    if matched.is_empty() {
        let mut sub_exact = Vec::new();
        let mut sub_partial = Vec::new();
        for chunk in GUIDE.split("\n## ").skip(1) {
            for sub in chunk.split("\n### ").skip(1) {
                let heading = sub.lines().next().unwrap_or("").trim();
                let low = heading.to_ascii_lowercase();
                if low == needle {
                    sub_exact.push(format!("### {sub}"));
                } else if low.contains(&needle) {
                    sub_partial.push(format!("### {sub}"));
                }
            }
        }
        matched = if !sub_exact.is_empty() {
            sub_exact
        } else {
            sub_partial
        };
    }
    if matched.is_empty() {
        let mods: Vec<&str> = STD_MODULES.iter().map(|&(m, _)| m).collect();
        return Err(format!(
            "no guide section matches `{section}`; available sections: {}; built-in modules: {}",
            headings.join(", "),
            mods.join(", ")
        ));
    }
    Ok(matched.join("\n\n"))
}

/// Declarations that every module can use without an import.
pub const PRELUDE: &str = include_str!("prelude.rift");

/// Built-in standard library modules embedded in the compiler and loaded lazily on `import`.
/// A user file or installed package defining the same module name shadows the built-in module.
pub const STD_MODULES: &[(&str, &str)] = &[
    ("std_cli", include_str!("../packages/rift-std/std_cli.rift")),
    ("std_csv", include_str!("../packages/rift-std/std_csv.rift")),
    (
        "std_json",
        include_str!("../packages/rift-std/std_json.rift"),
    ),
    (
        "std_path",
        include_str!("../packages/rift-std/std_path.rift"),
    ),
    (
        "std_regex",
        include_str!("../packages/rift-std/std_regex.rift"),
    ),
    (
        "std_time",
        include_str!("../packages/rift-std/std_time.rift"),
    ),
    (
        "std_toml",
        include_str!("../packages/rift-std/std_toml.rift"),
    ),
    ("std_url", include_str!("../packages/rift-std/std_url.rift")),
    (
        "web_auth",
        include_str!("../packages/rift-web/web_auth.rift"),
    ),
    (
        "web_client",
        include_str!("../packages/rift-web/web_client.rift"),
    ),
    (
        "web_html",
        include_str!("../packages/rift-web/web_html.rift"),
    ),
    (
        "web_http",
        include_str!("../packages/rift-web/web_http.rift"),
    ),
    ("web_mw", include_str!("../packages/rift-web/web_mw.rift")),
    ("web_sse", include_str!("../packages/rift-web/web_sse.rift")),
    (
        "web_webhook",
        include_str!("../packages/rift-web/web_webhook.rift"),
    ),
    ("web_ws", include_str!("../packages/rift-web/web_ws.rift")),
];

/// Returns the embedded Rift source for a built-in standard module by name.
pub fn std_module(name: &str) -> Option<&'static str> {
    STD_MODULES
        .iter()
        .find_map(|&(m, src)| (m == name).then_some(src))
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
