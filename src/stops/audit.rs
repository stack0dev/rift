//! The audit of proofs (plan 097): a run that keeps every check and reports a stop at a
//! proved site.
//!
//! The typed interpreter and machine code leave out the check of a site the engine
//! proved. A wrong `proved` then changes a run without a sign, so there is a way to run
//! with every check kept and every proved site watched: `rift run --audit-proofs`, and
//! `RIFT_AUDIT_PROOFS=1` for every workspace of a process (`scripts/verify.sh` runs the
//! whole suite so). A stop at a proved site is a defect of Rift, never of the program.
//! It is reported as the other defects of the compiler are, with a panic, whose message
//! starts with `REPORT`; `rift run` then ends with the status of a panic, 101.
//!
//! Two watches, because the modes differ in what they know:
//!
//! - The instruction. In the `tir` and `typed` modes an instruction carries the flag of
//!   its site (`tir::prove`). A workspace that audits proofs keeps the check of a flagged
//!   instruction, and when it fails calls `flagged_stop`, which panics at once. This
//!   watches the flags themselves, so a flag on the wrong instruction is found too.
//! - The error. In every mode, bytecode included, each run-time error that ends a task
//!   or the entry is given to `judge`, which finds the site of the error from its
//!   message and its call stack, as the tests of plan 096 do, and answers with a report
//!   when the site is proved. The run keeps it (`tasks::Run::audit`), writes it to
//!   stderr at once, and panics with it when the run ends, so the error of a task
//!   nobody waits for is not lost. This watches the sites of every kind, also the ones
//!   whose checks are never left out (an index, a range, an argument).

use super::{ANY_REQUIRES, Kind, Site, Verdict};
use crate::ast::DefKind;
use crate::check::SymbolId;
use crate::span::Span;
use crate::store::Workspace;
use crate::tir::Op;
use crate::vm::Trap;

/// How the message of every report starts.
pub const REPORT: &str = "internal: a proved site stopped";

/// The bit of a kind in the set of kinds an instruction is flagged for.
pub fn mask(kind: Kind) -> u16 {
    1 << Kind::ALL
        .iter()
        .position(|&k| k == kind)
        .expect("every kind is in `Kind::ALL`")
}

/// The kinds of proved site an instruction of the typed form is flagged for, as a set
/// of `mask` bits: the errors that a check of the instruction would be a defect of
/// Rift to stop with. 0 for an instruction without a flag.
pub fn flags(op: &Op) -> u16 {
    let when = |proved: bool, kind: Kind| if proved { mask(kind) } else { 0 };
    match op {
        Op::IntArith { proved, .. } => {
            when(proved.overflow, Kind::Overflow) | when(proved.zero, Kind::ZeroDivision)
        }
        Op::IntNeg { proved, .. } => when(*proved, Kind::Overflow),
        Op::IntBit { proved, .. } => when(*proved, Kind::Shift),
        Op::Check { proved, .. } => when(*proved, Kind::Requires) | when(*proved, Kind::Ensures),
        _ => 0,
    }
}

/// The kind of site a run-time error message belongs to, or `None` for an error of a
/// kind the engine does not analyse.
pub fn kind_of(message: &str) -> Option<Kind> {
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
        || message.starts_with("text_find_from from")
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
        || has("needs a count from 0 to 1048576")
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

/// A place in a definition: the definition and a span of its text.
pub type Place = (SymbolId, Span);

/// The report of a stop with `message` at the site of `kind` at `at`: the kind, the
/// definition, the position, and the source of the site. For a `requires`, `at` is the
/// line that failed, and `call` the call whose site is proved, when it is known.
fn report(ws: &Workspace, at: Place, call: Option<Place>, kind: Kind, message: &str) -> String {
    let place = |(id, span): Place| {
        let text = ws.def_text(id);
        let (line, col) = crate::span::line_col(text, span.start);
        let source = text
            .get(span.start as usize..(span.end as usize).min(text.len()))
            .unwrap_or("");
        format!("`{}` at {line}:{col} (`{source}`)", ws.qualified_name(id))
    };
    let called = call.map_or(String::new(), |c| format!(", called from {}", place(c)));
    format!(
        "{REPORT}: {} in {}{called}: {message}",
        kind.name(),
        place(at)
    )
}

/// A check failed with `message` at an instruction at `at` whose flags name the kinds
/// of `flagged`, in a run that audits proofs. Panics with the report when the error is
/// of a flagged kind: the engine proved that it cannot happen. `call` is the call that
/// entered the function, for the report of a `requires`, when the caller's frame is at
/// hand.
#[cold]
pub fn flagged_stop(ws: &Workspace, at: Place, call: Option<Place>, flagged: u16, message: &str) {
    if let Some(kind) = kind_of(message)
        && flagged & mask(kind) != 0
    {
        let call = call.filter(|_| kind == Kind::Requires);
        panic!("{}", report(ws, at, call, kind, message));
    }
}

/// Whether a stop with `message` at an instruction flagged for `flagged` is a failed
/// `requires` on the side of proved calls: its report names the call, so machine code
/// makes it when the caller adds its frame.
pub fn waits_for_the_call(flagged: u16, message: &str) -> bool {
    flagged & mask(Kind::Requires) != 0 && kind_of(message) == Some(Kind::Requires)
}

/// The report of the run-time error `trap` when it started at a site the engine proved,
/// or was raised inside the prelude through a call whose sites are all proved. `None`
/// for every other error. Only a workspace that audits proofs keeps the sites this
/// reads (`Workspace::analysed`).
pub fn judge(ws: &Workspace, trap: &Trap) -> Option<String> {
    let kind = kind_of(&trap.message)?;
    let &(at, span) = trap.frames.first()?;
    let (holder, place, part) = if kind == Kind::Requires {
        // The stop is in the function called; the site is the call, or the `spawn`. An
        // entry's own `requires` has no site: its arguments come from outside.
        let &(caller, call) = trap.frames.get(1)?;
        let line = match ws.defs.get(at as usize)?.as_ref()?.parsed.as_ref()?.kind {
            DefKind::Function(ref f) => (f.requires.iter())
                .position(|r| f.exprs[r.0 as usize].span == span)
                .map(|l| l as u16),
            _ => None,
        };
        (caller, call, line)
    } else {
        (at, span, Some(0))
    };
    let sites = &ws.analysed(holder).sites;
    let found = sites.iter().find(|s| {
        s.span == place
            && s.kind == kind
            && (Some(s.part) == part || (kind == Kind::Requires && s.part == ANY_REQUIRES))
    });
    // Bytecode runs `x = x + k` on an `I64` local as one instruction (`Op::AddLocal`)
    // and reports its overflow at the name `x`, where the expression `x + k` starts.
    let found = found.or_else(|| {
        let text = ws.def_text(holder);
        let name = place.end > place.start
            && text
                .get(place.start as usize..place.end as usize)
                .is_some_and(|t| t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
        sites
            .iter()
            .filter(|s| name && kind == Kind::Overflow && s.kind == kind && s.what == "+")
            .filter(|s| s.span.start == place.start && s.span.end > place.end)
            .min_by_key(|s| s.span.end)
    });
    let found: &Site = found?;
    if found.verdict == Verdict::Proved {
        return Some(match kind {
            Kind::Requires => report(ws, (at, span), Some((holder, place)), kind, &trap.message),
            _ => report(ws, (holder, place), None, kind, &trap.message),
        });
    }
    // A stop raised inside the prelude belongs to the code that called the prelude too:
    // the call that led there, in the first function outside the prelude, has a site
    // that is not proved, or the engine is wrong. A call with no site at all is not
    // reported here: an `example` line has none, and the tests of plan 096 hold that
    // every other call that can stop has one.
    let in_prelude = |id: SymbolId| ws.qualified_name(id).starts_with("prelude.");
    if in_prelude(holder)
        && let Some(&(user, call)) = trap
            .frames
            .iter()
            .skip(usize::from(kind == Kind::Requires))
            .find(|(id, _)| !in_prelude(*id))
    {
        let mut at_call = (ws.analysed(user).sites.iter()).filter(|s| s.span == call);
        let proved =
            at_call.clone().next().is_some() && at_call.all(|s| s.verdict == Verdict::Proved);
        if proved {
            return Some(format!(
                "{}, raised in the prelude",
                report(ws, (user, call), None, kind, &trap.message)
            ));
        }
    }
    None
}
