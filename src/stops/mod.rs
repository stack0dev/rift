//! Proved sites (plan 096): for each place in a function where a run-time error of the
//! guide's list can start, whether the error can happen.
//!
//! A site is one operator, index, call of a prelude function that stops on bad
//! arguments, call of a function with a `requires`, or `ensures` line. Each gets a
//! verdict: `proved` (the error cannot happen on any run that passes the function's
//! `requires`), `fails` (it happens on every run that reaches the site), or `open` (not
//! proved), with the condition that would prove it as Rift source.
//!
//! Since plan 097 the typed interpreter and machine code leave out the check of a
//! proved site of the kinds `overflow`, `zero_division`, `shift`, `requires`, and
//! `ensures` (`tir::prove`), so a wrong `proved` is the one result that must not
//! happen; an `open` site that could have been proved costs nothing. `audit.rs` is the
//! way to run with every check kept and every proved site watched.
//!
//! The engine (`engine.rs`) works on the checked syntax tree, not on the typed form
//! (`src/tir`). The typed form has no names for the condition of an open site; one
//! source index is one of five instructions there (`Index`, `ListGet`, `BytesGet`,
//! `Borrow`, `ListTakeAt`) after `borrow.rs` and `own.rs`; the body of a function value
//! passed to `list_update` is copied into its caller, so one source site is several
//! instructions; and a function's form depends on which parameters its callees borrow.
//! The syntax tree with the checker's annotations has one node per site.
//!
//! A law has one more kind of site (plan 098): each `return` of its body, proved when
//! the value returned is `true` on every run that reaches it. `law.rs` makes the
//! verdict of a law from its sites and the sites of the functions it can reach.
//!
//! `zone.rs` holds the facts at a program point, `facts.rs` the table of the prelude,
//! and `tests.rs` the tests: the edges by hand, the mutations, the table against the
//! interpreter, and the differential fuzz.

use crate::check::SymbolId;
use crate::span::Span;
use crate::store::Workspace;

pub mod audit;
mod engine;
pub(crate) mod facts;
pub mod law;
pub mod report;
#[cfg(test)]
mod tests;
mod zone;

/// The kind of run-time error that can start at a site.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// The result of `+`, `-`, `*`, `/`, `%`, or `-x` does not fit the integer type.
    Overflow,
    /// `/` or `%` by zero.
    ZeroDivision,
    /// A count of `<<` or `>>` below 0 or not below the width of the type.
    Shift,
    /// An index outside a list or bytes.
    Index,
    /// A range outside a list, bytes, or text, and a start outside bytes.
    Range,
    /// An empty separator of `text_split` or `text_replace`.
    Separator,
    /// A false `requires` of the function called.
    Requires,
    /// A false `ensures` when the function returns.
    Ensures,
    /// Another argument a prelude function stops on.
    Argument,
    /// A `return` of a law's body whose value is `false` (plan 098). It stops no run:
    /// the law is false for the input.
    Law,
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Kind::Overflow,
        Kind::ZeroDivision,
        Kind::Shift,
        Kind::Index,
        Kind::Range,
        Kind::Separator,
        Kind::Requires,
        Kind::Ensures,
        Kind::Argument,
        Kind::Law,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Overflow => "overflow",
            Kind::ZeroDivision => "zero_division",
            Kind::Shift => "shift",
            Kind::Index => "index",
            Kind::Range => "range",
            Kind::Separator => "separator",
            Kind::Requires => "requires",
            Kind::Ensures => "ensures",
            Kind::Argument => "argument",
            Kind::Law => "law",
        }
    }

    /// The run-time error of the kind, for a diagnostic.
    pub fn describe(self) -> &'static str {
        match self {
            Kind::Overflow => "the result may not fit the integer type",
            Kind::ZeroDivision => "the divisor may be zero",
            Kind::Shift => "the count may be outside 0 to the width of the type less one",
            Kind::Index => "the index may be outside the list or the bytes",
            Kind::Range => "the range may be outside the list, the bytes, or the text",
            Kind::Separator => "the separator may be empty",
            Kind::Requires => "a `requires` of the function called may be false",
            Kind::Ensures => "the `ensures` may be false at a `return`",
            Kind::Argument => "the argument may be one the function stops on",
            Kind::Law => "the law may be false at a `return`",
        }
    }

    /// The run-time error of the kind at a site where it always happens.
    pub fn happens(self) -> &'static str {
        match self {
            Kind::Overflow => "the result does not fit the integer type",
            Kind::ZeroDivision => "the divisor is zero",
            Kind::Shift => "the count is outside 0 to the width of the type less one",
            Kind::Index => "the index is outside the list or the bytes",
            Kind::Range => "the range is outside the list, the bytes, or the text",
            Kind::Separator => "the separator is empty",
            Kind::Requires => "a `requires` of the function called is false",
            Kind::Ensures => "the `ensures` is false",
            Kind::Argument => "the argument is one the function stops on",
            Kind::Law => "the law is false",
        }
    }

    pub fn from_name(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// The kinds of run-time error this plan does not analyse. No site of these is proved.
pub const NOT_ANALYSED: [&str; 8] = [
    "more than 100,000 nested calls",
    "the step limit",
    "a `send` to a closed channel",
    "a second `close` of a channel",
    "every task waiting",
    "a list from `list_range` that needs more memory than there is",
    "`channel` on a platform without stack switching",
    "array bounds, shape, and axis checks (`array_*`)",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The error cannot happen.
    Proved,
    /// Not proved. The text is the condition that would prove it, as Rift source over
    /// the names in scope.
    Open(String),
    /// The error happens on every run that reaches the site.
    Fails,
}

impl Verdict {
    pub fn name(&self) -> &'static str {
        match self {
            Verdict::Proved => "proved",
            Verdict::Open(_) => "open",
            Verdict::Fails => "fails",
        }
    }
}

/// The part of a `Requires` site of a call whose target is not known where it is
/// written.
pub const ANY_REQUIRES: u16 = u16::MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    /// Where the error is reported: the operator's expression, the call, or the
    /// `ensures` line, in the definition's text.
    pub span: Span,
    pub kind: Kind,
    /// For `Requires`, which `requires` line of the function called, from 0, or
    /// `ANY_REQUIRES`. Else 0.
    pub part: u16,
    /// The operator or the function, such as `+` or `list_slice`.
    pub what: String,
    pub verdict: Verdict,
    /// Why the engine stopped short, when it did: its bound on work was reached.
    pub gave_up: bool,
    /// The site is the `requires` of a spawned call: the error stops the task, and the
    /// function that spawned it only at a `wait` for the task.
    pub in_task: bool,
    /// At this unsigned remainder, every reached dividend is at most the divisor.
    /// Only usable with a proof that the divisor is positive.
    pub bounded_remainder: bool,
}

/// The sites of function or law `id`, in source order, or `None` when it has no body.
/// The workspace must have no errors in `id` or in a definition it can reach.
pub fn analyse(ws: &Workspace, id: SymbolId) -> Option<Vec<Site>> {
    engine::run(ws, id).map(|a| a.sites)
}

/// The sites of a definition and whether the engine reached its bound on work in it.
pub struct Analysis {
    pub sites: Vec<Site>,
    /// The engine gave up somewhere in the definition. A site decided before that is
    /// right; a site it did not reach after that counts as proved without being so, so
    /// no check of such a definition is left out (`tir::Proofs::of`).
    pub gave_up: bool,
}

/// `analyse`, with whether the engine gave up. The engine follows the definition by
/// recursion, and since plan 097 it runs wherever a typed form is first made, which
/// can be a thread with a small stack. So a definition that is nested deeply
/// (`is_deep`) is decided on a thread of its own with the stack of a checker thread.
pub fn analyse_whole(ws: &Workspace, id: SymbolId) -> Option<Analysis> {
    if !is_deep(ws, id) {
        return engine::run(ws, id);
    }
    #[cfg(test)]
    let wrong = MUTANT.with(|m| m.get());
    std::thread::scope(|s| {
        let decide = move || {
            #[cfg(test)]
            MUTANT.with(|m| m.set(wrong));
            engine::run(ws, id)
        };
        std::thread::Builder::new()
            .stack_size(crate::par::STACK_BYTES)
            .spawn_scoped(s, decide)
            .expect("cannot start a thread for the engine")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// The most levels of expressions, one inside another, and of braces that the engine
/// follows on the stack it was called on. In a debug build it used about 2 MB for a
/// chain of 199 additions, and a test's thread has 2 MB.
const DEEP: usize = 48;

/// Whether definition `id` has expressions or blocks nested more than `DEEP` levels:
/// the parser allows 500 and 200.
fn is_deep(ws: &Workspace, id: SymbolId) -> bool {
    use crate::ast::DefKind;
    let Some(e) = ws.defs.get(id as usize).and_then(Option::as_ref) else {
        return false;
    };
    let Some(DefKind::Function(f) | DefKind::Law(f)) = e.parsed.as_ref().map(|d| &d.kind) else {
        return false;
    };
    // The braces of the definition's tokens: one in a text or bytes literal or in a
    // comment is no token, so it opens and closes nothing here. Most definitions have
    // fewer braces of any kind, and their tokens are not needed.
    if e.text.bytes().filter(|&b| b == b'{').count() > DEEP {
        let mut braces = 0usize;
        for t in crate::lexer::lex(&e.text).0 {
            match t.tok {
                crate::lexer::Tok::LBrace => braces += 1,
                crate::lexer::Tok::RBrace => braces = braces.saturating_sub(1),
                _ => {}
            }
            if braces > DEEP {
                return true;
            }
        }
    }
    if f.exprs.len() <= DEEP {
        return false;
    }
    // The spans in the order a walk of the tree meets them: an expression before the
    // ones inside it. The ones still open are the levels above the next.
    let mut spans: Vec<Span> = f.exprs.iter().map(|x| x.span).collect();
    spans.sort_unstable_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
    let mut open: Vec<u32> = Vec::new();
    for s in spans {
        while open.last().is_some_and(|&end| end <= s.start) {
            open.pop();
        }
        open.push(s.end);
        if open.len() > DEEP {
            return true;
        }
    }
    false
}

/// How many sites of each verdict.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub sites: usize,
    pub proved: usize,
    pub open: usize,
    pub fails: usize,
}

impl Counts {
    pub fn add(&mut self, site: &Site) {
        self.sites += 1;
        match site.verdict {
            Verdict::Proved => self.proved += 1,
            Verdict::Open(_) => self.open += 1,
            Verdict::Fails => self.fails += 1,
        }
    }

    pub fn of<'a>(sites: impl IntoIterator<Item = &'a Site>) -> Counts {
        let mut c = Counts::default();
        for s in sites {
            c.add(s);
        }
        c
    }
}

#[cfg(test)]
thread_local! {
    /// Which rule of the engine a test has made wrong on this thread; 0 for none.
    pub(crate) static MUTANT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Whether a test has made rule `n` wrong. Always false outside tests.
#[inline(always)]
fn mutant(_n: u32) -> bool {
    #[cfg(test)]
    {
        MUTANT.with(|m| m.get()) == _n
    }
    #[cfg(not(test))]
    {
        false
    }
}
