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

/// A compact (~2.5k-token) quick-reference guide (`rift guide --brief`).
pub const GUIDE_BRIEF: &str = include_str!("../docs/guide-brief.md");

/// Declarations that every module can use without an import.
pub const PRELUDE: &str = include_str!("prelude.rift");

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
