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
pub mod channel;
pub mod check;
pub mod compile;
pub mod daemon;
pub mod depth;
pub mod diag;
pub mod ed25519;
pub mod exhaust;
pub mod ffi;
pub mod format;
pub mod fsafe;
pub mod r#gen;
pub mod handle;
pub mod hash;
pub mod host;
pub mod items;
pub mod json;
pub mod json_value;
pub mod lexer;
pub mod liveness;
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

/// Extracts one or more `## ` sections from `GUIDE` whose heading matches `section`
/// (case-insensitive substring match). Returns an error listing available headings on miss.
pub fn guide_section(section: &str) -> Result<String, String> {
    let section = section.trim();
    if section.is_empty() {
        return Err("`section` must not be empty".into());
    }
    let needle = section.to_ascii_lowercase();
    let mut headings = Vec::new();
    let mut matched = Vec::new();
    for chunk in GUIDE.split("\n## ").skip(1) {
        let heading = chunk.lines().next().unwrap_or("").trim();
        headings.push(heading);
        if heading.to_ascii_lowercase().contains(&needle) {
            matched.push(format!("## {chunk}"));
        }
    }
    if matched.is_empty() {
        return Err(format!(
            "no guide section matches `{section}`; available sections: {}",
            headings.join(", ")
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
