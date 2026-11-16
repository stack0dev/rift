//! The tests of proved sites. A `proved` site that stops a run is the one result that
//! must not happen, so every test here runs code in the bytecode interpreter and asks
//! where the run stopped: `Program::judge` fails for a stop at a proved site, and for a
//! stop at a place the engine has no site for.
//!
//! - `edges.rs`: the edges by hand.
//! - `mutations.rs`: each rule of the engine made wrong, and the program that shows it.
//! - `rows.rs`: each row of the prelude's table against the interpreter on small
//!   arguments, and each row made wrong.
//! - `fuzz.rs`: generated programs on generated inputs.
//! - `programs.rs`: the examples, the benchmarks, the guide, and the prelude.

use std::cell::RefCell;
use std::collections::HashMap;

use super::*;
use crate::ast::DefKind;
use crate::host::LiveHost;
use crate::value::Value;
use crate::vm::{self, Limits, Native, Trap};

mod edges;
mod fuzz;
mod mutations;
mod programs;
mod rows;

/// A checked program and the sites of its functions.
pub(super) struct Program {
    pub ws: Workspace,
    sites: RefCell<HashMap<SymbolId, Vec<Site>>>,
}

/// What a stop of a run says about the engine.
#[derive(Debug, PartialEq)]
pub(super) enum Judged {
    /// The stop is at a site that is `open` or `fails`, or is of a kind the engine
    /// does not analyse.
    Fine,
    /// The stop is at a site the engine proved.
    Proved(String),
    /// The stop is at a place for which the engine has no site.
    NoSite(String),
}

impl Program {
    /// Builds one file. Panics when it has an error.
    pub fn new(src: &str) -> Program {
        Program::files(vec![("t.rift".to_string(), src.to_string())])
    }

    pub fn files(files: Vec<(String, String)>) -> Program {
        let ws = Workspace::build(files, 1).0;
        let errors: Vec<String> = ws
            .errors()
            .iter()
            .map(|d| format!("{}:{}: {} {}", d.at.file, d.at.line, d.code, d.message))
            .collect();
        assert!(errors.is_empty(), "the program has errors: {errors:#?}");
        Program {
            ws,
            sites: RefCell::new(HashMap::new()),
        }
    }

    pub fn id(&self, name: &str) -> SymbolId {
        self.ws
            .lookup("t", name)
            .unwrap_or_else(|| panic!("no function t.{name}"))
    }

    /// The sites of a function, decided once per program.
    pub fn sites(&self, id: SymbolId) -> Vec<Site> {
        self.sites
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| analyse(&self.ws, id).unwrap_or_default())
            .clone()
    }

    /// Forgets the sites decided, so that they are decided again: under another
    /// mutation, say.
    pub fn forget(&self) {
        self.sites.borrow_mut().clear();
    }

    pub fn sites_of(&self, name: &str) -> Vec<Site> {
        self.sites(self.id(name))
    }

    /// Runs a function in the bytecode interpreter.
    pub fn run(&self, id: SymbolId, args: Vec<Value>, steps: u64) -> Result<Value, Trap> {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: Some(steps),
            native: Native::Off,
            tasks: 1,
        };
        vm::run(&self.ws, id, args, &mut host, limits)
    }

    fn describe(&self, id: SymbolId, span: Span) -> String {
        let text = self.ws.def_text(id);
        let (line, col) = crate::span::line_col(text, span.start);
        format!(
            "{} at {line}:{col} `{}`",
            self.ws.qualified_name(id),
            &text[span.start as usize..(span.end as usize).min(text.len())]
        )
    }

    /// Finds the site a stop started at and says whether the engine was right.
    pub fn judge(&self, trap: &Trap) -> Judged {
        let Some(kind) = kind_of(&trap.message) else {
            return if not_analysed(&trap.message) {
                Judged::Fine
            } else {
                Judged::NoSite(format!("an error of no known kind: {}", trap.message))
            };
        };
        let Some(&(at, span)) = trap.frames.first() else {
            return Judged::NoSite(format!("an error without a frame: {}", trap.message));
        };
        let (holder, place, part) = if kind == Kind::Requires {
            // The stop is in the function called; the site is the call.
            let Some(&(caller, call)) = trap.frames.get(1) else {
                // The entry's own `requires` failed: the inputs were not allowed.
                return Judged::Fine;
            };
            let line = self.ws.defs[at as usize]
                .as_ref()
                .and_then(|e| e.parsed.as_ref())
                .and_then(|d| match &d.kind {
                    DefKind::Function(f) => f
                        .requires
                        .iter()
                        .position(|r| f.exprs[r.0 as usize].span == span),
                    _ => None,
                });
            (caller, call, line.map(|l| l as u16))
        } else {
            (at, span, Some(0))
        };
        let sites = self.sites(holder);
        let found = sites.iter().find(|s| {
            s.span == place
                && s.kind == kind
                && (Some(s.part) == part || (kind == Kind::Requires && s.part == ANY_REQUIRES))
        });
        // Bytecode runs `x = x + k` on an `I64` local as one instruction (`Op::AddLocal`)
        // and reports its overflow at the name `x`, where the expression `x + k` starts,
        // not at the expression as the other modes do.
        let found = found.or_else(|| {
            let name = place.end > place.start
                && self.ws.def_text(holder)[place.start as usize..place.end as usize]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_');
            sites
                .iter()
                .filter(|s| name && kind == Kind::Overflow && s.kind == kind && s.what == "+")
                .filter(|s| s.span.start == place.start && s.span.end > place.end)
                .min_by_key(|s| s.span.end)
        });
        // A call of a function value that is not known is one open site for whatever
        // the function behind it stops on: a prelude function called through it
        // reports its error at the call.
        let found = found.or_else(|| {
            sites.iter().find(|s| {
                s.span == place
                    && s.kind == Kind::Requires
                    && s.part == ANY_REQUIRES
                    && s.verdict != Verdict::Proved
            })
        });
        let what = format!("{}: {}", self.describe(holder, place), trap.message);
        match found {
            None => return Judged::NoSite(what),
            Some(s) if s.verdict == Verdict::Proved => return Judged::Proved(what),
            Some(_) => {}
        }
        // A stop raised inside the prelude belongs to the code that called the prelude
        // too: the call that led there, in the first function outside the prelude,
        // must be a site that is not proved. A program without an open site then
        // cannot stop, wherever the error is raised.
        let in_prelude = |id: SymbolId| self.ws.qualified_name(id).starts_with("prelude.");
        if in_prelude(holder)
            && let Some(&(user, call)) = trap
                .frames
                .iter()
                .skip(usize::from(kind == Kind::Requires))
                .find(|(id, _)| !in_prelude(*id))
        {
            let open = self
                .sites(user)
                .iter()
                .any(|s| s.span == call && s.verdict != Verdict::Proved);
            if !open {
                return Judged::Proved(format!(
                    "{}, raised in the prelude: {}",
                    self.describe(user, call),
                    trap.message
                ));
            }
        }
        Judged::Fine
    }

    /// Runs a function and judges its stop, if it stops.
    pub fn check(&self, id: SymbolId, args: Vec<Value>, steps: u64) -> Judged {
        match self.run(id, args, steps) {
            Ok(_) => Judged::Fine,
            Err(trap) => self.judge(&trap),
        }
    }

    /// Runs every function without parameters whose name starts with `t`, and returns
    /// the first stop that shows the engine wrong.
    pub fn wrong(&self) -> Option<String> {
        let mut ids: Vec<SymbolId> = Vec::new();
        for id in 0..self.ws.defs.len() as SymbolId {
            let Some(e) = self.ws.defs[id as usize].as_ref() else {
                continue;
            };
            let Some(DefKind::Function(f)) = e.parsed.as_ref().map(|d| &d.kind) else {
                continue;
            };
            let name = self.ws.qualified_name(id);
            if name.starts_with("t.t") && f.params.is_empty() && f.body.is_some() {
                ids.push(id);
            }
        }
        for id in ids {
            match self.check(id, Vec::new(), 200_000) {
                Judged::Fine => {}
                Judged::Proved(w) => return Some(format!("stopped at a proved site: {w}")),
                Judged::NoSite(w) => return Some(format!("stopped where there is no site: {w}")),
            }
        }
        None
    }
}

/// The kind of site a run-time error message belongs to.
pub(super) fn kind_of(message: &str) -> Option<Kind> {
    let has = |part: &str| message.contains(part);
    if message == "division by zero" {
        Some(Kind::ZeroDivision)
    } else if message.starts_with("integer overflow") {
        Some(Kind::Overflow)
    } else if message.starts_with("the count of") {
        Some(Kind::Shift)
    } else if message.starts_with("`requires ") {
        Some(Kind::Requires)
    } else if message.starts_with("`ensures ") {
        Some(Kind::Ensures)
    } else if (message.starts_with("index ") && has("is outside the"))
        || message.starts_with("list_insert at")
        || (message.starts_with("bytes_") && has(" reads "))
    {
        Some(Kind::Index)
    } else if message.starts_with("list_slice from")
        || message.starts_with("bytes_slice from")
        || message.starts_with("text_slice from")
        || message.starts_with("bytes_find from")
        || message.starts_with("bytes_find_byte from")
    {
        Some(Kind::Range)
    } else if has("needs a separator") || has("needs a text to replace") {
        Some(Kind::Separator)
    } else if message.starts_with("list_sort_by_keys")
        || has("is not a Unicode character code")
        || has("which is outside 0 to 65535")
        || has("needs a limit above 0")
        || has("needs a status from 0 to 255")
        || has("a channel needs a capacity")
        || message.starts_with("text_of_f64_fixed")
        || message.starts_with("int_of_f64")
        || has("needs a `max` of at least 1")
    {
        Some(Kind::Argument)
    } else {
        None
    }
}

/// Whether a message is of a kind this plan does not analyse.
fn not_analysed(message: &str) -> bool {
    message.starts_with("stack overflow: more than")
        || message.starts_with("the program ran more than")
        || message.contains("needs more memory than there is")
        || message.contains("closed channel")
        || message == "every task is waiting"
        || message.starts_with("replay diverged")
        // A replay of a trace that has no line left for a call that waits.
        || message.starts_with("the trace ended while")
}

/// Runs `f` with rule `n` of the engine made wrong.
pub(super) fn with_mutant<T>(n: u32, f: impl FnOnce() -> T) -> T {
    MUTANT.with(|m| m.set(n));
    let out = f();
    MUTANT.with(|m| m.set(0));
    out
}
