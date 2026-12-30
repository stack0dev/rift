//! Builds the typed form of one function from its checked source.
//!
//! A function has a typed form when its parameters, result, locals, and every
//! expression are integers, `F64`, `Bool`, `Unit`, `Text`, lists and maps of those,
//! records, unions, `Option`, `Result`, nominal types, function values, or type
//! parameters (`kind_of`); and it uses only literals, names, unary and binary operators,
//! `if`, `match`, `while`, `for`, `let`, `var`, assignment, `return`, `break`,
//! `continue`, `requires`, `ensures`, `?`, list and record literals, record updates,
//! `list[index]`, field reads, constructors, named functions as values, function values,
//! calls of function values, and calls of other functions and of the prelude functions
//! the runtime implements. It may have effects. Whether the functions it calls have a
//! typed form is decided separately and kept by the workspace (`Answers`).
//!
//! Text, lists, maps, records, cases, function values, and values of type parameters are
//! owned values (`Kind::Value`). A number, `Bool`, or `Unit` read from a record or a case
//! is unboxed, and boxed before it is written into one, before it is passed for a type
//! parameter, and before it is passed to or captured by a function value. Lowering
//! treats owned values like numbers (`lower_body`). Then each form gets the parameters it
//! borrows and each call the positions its callee borrows (`lend`), `borrow::mark` turns
//! the reads that follow the borrow rule into `Op::Borrow`, and `own::insert` adds the
//! `Dup` and `Drop` instructions of the ownership rule (`finish`).
//!
//! A function value written in the definition gets a typed form of its own, kept in
//! `Func::lambdas` by the index its bytecode has (`lambda_indexes`). One written as the
//! argument of `list_update` or `map_update` is not made: its body is lowered in place of
//! the call (`Lowerer::inline`), and its form keeps only its parameters; inside
//! `MAX_INLINED` such bodies it is called with `Op::CallLambda` instead.
//!
//! A law's form is its body; its `requires` lines do not stop it. The `example` lines of
//! a function and the `requires` lines of a law get forms of their own (`lower_tests`),
//! which only `rift check` builds.
//!
//! Every checked function with a body has a typed form. Lowering reads the checked
//! source and its annotations, never the bytecode. Where it finds source that the
//! checker rejects, it panics (`Lowerer::bug`): that is a bug in the checker or here.
//!
//! The order of operations, of possible errors, and of step counts follows the bytecode
//! compiler (`src/compile.rs`) exactly.
//!
//! Values that differ by path are found with the standard method for structured code:
//! each variable's current value is kept while lowering. Where paths join, a variable
//! whose value differs between the incoming paths becomes a parameter of the joining
//! block. A variable assigned inside a loop is a parameter of the loop's first block.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use super::{
    Block, BlockId, Borrows, Builtin, Callee, Const, End, Func, Inst, Kind, Line, Op, Proved,
    SelectArm, SelectLast, Target, Tests, Val,
};
use crate::ast::{self, BinOp, ExprId, ExprKind, FnDef, FormatPart, PatKind, Pattern, Stmt, UnOp};
use crate::check::{Annotations, FnSig, FnTy, Iface, IntKind, Res, SymbolId, Ty};
use crate::compile::{Arith, CallKind, ChannelOp, Rel, range_bounds};
use crate::span::Span;
use crate::store::Workspace;
use crate::value::Value;
use crate::vm;

/// Builds the form of function or law `id`, with the forms of its function values, as
/// lowering makes it before the parameters it borrows are known: no call passes an
/// argument borrowed, and no `Borrow`, `Dup`, or `Drop` is in it but the `Dup` that
/// `list_update` and `map_update` write. `lend::param_uses` reads this form, and
/// `finish` makes the typed form from it. `Err` when `id` is not a checked function with
/// a body or a checked law. The workspace must have no errors. A law's `requires` lines
/// do not stop it: they are lines of its tests (`lower_tests`), and its form is the body
/// alone.
///
/// Panics when the source is one the checker rejects: that is a compiler bug.
pub fn lower_body(ws: &Workspace, id: SymbolId) -> Result<Func, String> {
    let def = Checked::of(ws, id)?;
    let (f, ann, sig, law) = (def.f, def.ann, def.sig, def.law);
    let body = f.body.as_ref().ok_or_else(not_a_body)?;
    let last_reads = crate::liveness::last_reads(f, ann);
    let field_takes = crate::liveness::field_takes(f, ann, &last_reads);
    let order = Rc::new(lambda_indexes(f, law));
    let mut l = Lowerer::new(ws, id, f, ann, def.source, order, field_takes);
    l.lambdas = (0..l.order.len()).map(|_| None).collect();
    let ret = l.kind_of_type(&sig.ret);
    let params = l.params(sig);
    l.inout_params = sig.inout.clone();
    l.body(body, ret, law);
    let lambdas = l.made_lambdas(0);
    let func_ret = if sig.inout.is_empty() {
        ret
    } else {
        Kind::Value
    };
    let mut func = l.finish_func(params, func_ret, ws.qualified_name(id).into());
    super::slices::read_kept(&mut func, &[]);
    for mut lambda in lambdas {
        lambda.callees = func.callees.clone();
        lambda.externs = func.externs.clone();
        func.lambdas.push(lambda);
    }
    Ok(func)
}

/// The typed form of definition `id` from `func`, the form `lower_body` built: each form
/// gets the parameters it borrows, and each call the positions its callee borrows, from
/// the workspace's answers (`Workspace::lent`); then the borrowed reads of the borrow
/// rule and the `Dup` and `Drop` instructions of the ownership rule, checked by `verify`.
/// Before those, each stopping instruction of a function gets the flag of its proved
/// site (`prove::mark`), and a proved `requires` or `ensures` check goes with what only
/// computed its condition (`prove::drop_checks`), unless the workspace audits proofs.
///
/// Panics when `verify` rejects a form: that is a bug in this lowering.
pub fn finish(ws: &Workspace, id: SymbolId, mut func: Func) -> Func {
    // The sites of a definition are decided only when its form has an instruction
    // that one of them could flag: most small functions have none, and a run pays for
    // the analysis of what it runs.
    // A law's body gets no flag: its run keeps every check, and each call from it
    // enters its function on the checked side. The engine reads more forms of a
    // condition in a law than in a function (plan 098), and those must not be able to
    // leave a check out; a law runs 200 times in a check and is not hot code.
    let law = (ws.defs.get(id as usize).and_then(Option::as_ref))
        .and_then(|e| e.parsed.as_ref())
        .is_some_and(|d| matches!(d.kind, ast::DefKind::Law(_)));
    if !law && super::prove::has_flags(ws, &func) {
        super::prove::mark(ws, &mut func, ws.proofs(id));
    }
    if !ws.audits_proofs() {
        super::prove::drop_checks(&mut func);
    }
    let own = ws.lent(id, id);
    let at = |k: usize| own.get(k).copied().unwrap_or(Borrows::NONE);
    func.borrows = at(0);
    for (k, l) in func.lambdas.iter_mut().enumerate() {
        l.borrows = at(k + 1);
    }
    let lambdas: Vec<Borrows> = func.lambdas.iter().map(|l| l.borrows).collect();
    give_calls(ws, id, &mut func, &lambdas);
    for l in &mut func.lambdas {
        give_calls(ws, id, l, &lambdas);
    }
    let audited = ws.audits_proofs();
    complete(&mut func, audited);
    for l in func.lambdas.iter_mut().filter(|l| l.has_code()) {
        complete(l, audited);
    }
    func
}

/// Gives each call of `f` the positions its callee borrows: a function's from the
/// workspace's answers, which the typed form of `reader` then follows, and function value
/// `k`'s from `lambdas[k]`.
fn give_calls(ws: &Workspace, reader: SymbolId, f: &mut Func, lambdas: &[Borrows]) {
    for inst in f.blocks.iter_mut().flat_map(|b| &mut b.insts) {
        match &mut inst.op {
            Op::Call { func, borrows, .. } => {
                *borrows = ws.lent(*func, reader).first().copied().unwrap_or_default();
            }
            Op::CallLambda { index, borrows, .. } => *borrows = lambdas[*index as usize],
            _ => {}
        }
    }
}

/// Marks the borrowed reads of `func`, inserts the `Dup` and `Drop` instructions of the
/// ownership rule, and checks the result with `verify`, as the form of a workspace
/// that audits proofs or of one that does not.
///
/// Panics when `verify` rejects it: that is a bug in this lowering.
fn complete(func: &mut Func, audited: bool) {
    super::borrow::mark(func);
    super::own::insert(func);
    if let Err(e) = super::verify(func, audited) {
        panic!(
            "the typed form of `{}` is not well formed: {e}\n{func}",
            func.name
        );
    }
}

fn not_a_body() -> String {
    "it is not a checked function with a body or a checked law".to_string()
}

/// How many `requires` lines function `func` has, when its form starts with an
/// `End::Entry`: a call of it whose `requires` sites are all proved may then be
/// `proved`. `None` for a function without a body or without `requires`, and for a law.
pub(super) fn proved_entry(ws: &Workspace, func: SymbolId) -> Option<usize> {
    let def = Checked::of(ws, func).ok()?;
    entry_lines(def.f, def.law)
}

/// The number of `requires` lines that the form of `f` runs on each side of an
/// `End::Entry`. `None` when the form has no such end: a law (its `requires` lines are
/// lines of its tests), a function without `requires`, and a function with a function
/// value written in a `requires` line, whose form is made once and so cannot be
/// lowered on both sides.
fn entry_lines(f: &FnDef, law: bool) -> Option<usize> {
    if law || f.requires.is_empty() {
        return None;
    }
    let lines: Vec<Span> = (f.requires.iter())
        .map(|r| f.exprs[r.0 as usize].span)
        .collect();
    let written_in_a_line = |e: &ast::Expr| {
        matches!(e.kind, ExprKind::Lambda(_))
            && (lines.iter()).any(|l| l.start <= e.span.start && e.span.end <= l.end)
    };
    if f.exprs.iter().any(written_in_a_line) {
        return None;
    }
    Some(f.requires.len())
}

/// A checked function with a body, or a checked law, as lowering reads it.
struct Checked<'w> {
    f: &'w FnDef,
    ann: &'w Annotations,
    sig: &'w FnSig,
    source: Source<'w>,
    law: bool,
}

/// A definition's text and what lowering finds in all of it once, which the forms of the
/// definition, its function values, and each line of its tests share.
#[derive(Clone)]
struct Source<'w> {
    text: &'w str,
    /// The copy of `text` that the forms hold (`Func::text`).
    form_text: Arc<str>,
    erased_lemmas: Rc<[Span]>,
    /// The value blocks (`ExprKind::Block`) outside the erased lemmas, with their spans,
    /// which `assigned_in` scans too.
    value_blocks: Rc<[(Span, &'w ast::Block)]>,
}

impl<'w> Source<'w> {
    fn of(text: &'w str, f: &'w FnDef) -> Source<'w> {
        let erased = lemma_spans(f);
        let value_blocks = (f.exprs.iter())
            .filter_map(|e| match &e.kind {
                ExprKind::Block(b, _) if !within_any(e.span, &erased) => Some((e.span, &**b)),
                _ => None,
            })
            .collect();
        Source {
            text,
            form_text: text.into(),
            erased_lemmas: erased.into(),
            value_blocks,
        }
    }
}

impl<'w> Checked<'w> {
    fn of(ws: &'w Workspace, id: SymbolId) -> Result<Checked<'w>, String> {
        let entry = (ws.defs.get(id as usize))
            .and_then(Option::as_ref)
            .ok_or_else(not_a_body)?;
        let (f, law) = match entry.parsed.as_ref().map(|d| &d.kind) {
            Some(ast::DefKind::Function(f)) if !f.is_extern && f.body.is_some() => (&**f, false),
            Some(ast::DefKind::Law(f)) if f.body.is_some() => (&**f, true),
            _ => return Err(not_a_body()),
        };
        let (Some(ann), Some(Iface::Function(sig) | Iface::Law(sig))) =
            (entry.ann.as_ref(), &ws.ifaces[id as usize])
        else {
            return Err(not_a_body());
        };
        Ok(Checked {
            f,
            ann,
            sig,
            source: Source::of(&entry.text, f),
            law,
        })
    }
}

/// Builds the typed forms of the `example` lines of function `id`, or of the `requires`
/// lines of law `id`, with the definition's own form (`Tests`). The lines are lowered as
/// the bytecode compiles them (`example`, `condition`, and `standalone` in
/// `src/compile.rs`): an example's test and each side by itself, with no parameters; a
/// law's `requires` line with the law's parameters. `Err` when `id` has no typed form.
pub fn lower_tests(ws: &Workspace, id: SymbolId) -> Result<Tests, String> {
    let def = Checked::of(ws, id)?;
    let owner = ws.typed(id).map_err(str::to_string)?;
    let (f, ann) = (def.f, def.ann);
    let name = ws.qualified_name(id);
    // Each line's parts, in the order the bytecode compiles them, with their names, and
    // the type of the sides of each line that shows them.
    let mut parts: Vec<(ExprId, String)> = Vec::new();
    let mut side_types = Vec::new();
    if def.law {
        for (i, &e) in f.requires.iter().enumerate() {
            parts.push((e, format!("{name}/requires{}", i + 1)));
            side_types.push(None);
        }
    } else {
        for (i, &e) in f.examples.iter().enumerate() {
            let line = format!("{name}/example{}", i + 1);
            parts.push((e, line.clone()));
            let sides = match &f.exprs[e.0 as usize].kind {
                ExprKind::Binary(op, l, r)
                    if rel_of(*op).is_some() && shows_sides(&ann.tys[l.0 as usize]) =>
                {
                    parts.push((*l, format!("{line}/left")));
                    parts.push((*r, format!("{line}/right")));
                    Some(ann.tys[l.0 as usize].clone())
                }
                _ => None,
            };
            side_types.push(sides);
        }
    }
    let first_line_lambda = owner.lambdas.len();
    let orders = line_lambda_indexes(f, parts.iter().map(|(e, _)| *e), first_line_lambda);
    let total = orders
        .last()
        .map_or(first_line_lambda, |(_, next)| *next as usize);
    let mut shared = Shared {
        callees: owner.callees.clone(),
        callee_symbols: owner.callees.iter().map(|c| c.symbol).collect(),
        externs: owner.externs.clone(),
        lambdas: (0..total).map(|_| None).collect(),
    };
    let mut forms = Vec::with_capacity(parts.len());
    for ((e, part_name), (order, _)) in parts.into_iter().zip(orders) {
        let mut l = Lowerer::new(
            ws,
            id,
            f,
            ann,
            def.source.clone(),
            Rc::new(order),
            HashSet::new(),
        );
        shared.lend(&mut l);
        let params = if def.law {
            l.params(def.sig)
        } else {
            Vec::new()
        };
        let ret = l.kind(e);
        let v = l.expr(e);
        l.end(End::Return(v));
        shared.take_back(&mut l);
        forms.push(l.finish_func(params, ret, part_name.into()));
    }
    let mut forms = forms.into_iter();
    let mut lines = Vec::with_capacity(side_types.len());
    for sides in side_types {
        let test = forms.next().expect("a test for each line");
        let sides = sides.map(|t| {
            let left = forms.next().expect("a left side");
            let right = forms.next().expect("a right side");
            (left, right, t)
        });
        lines.push(Line { test, sides });
    }
    let mut l = Lowerer::new(ws, id, f, ann, def.source, Rc::default(), HashSet::new());
    shared.lend(&mut l);
    let made = l.made_lambdas(first_line_lambda);
    let (callees, externs) = (l.callees, l.externs);
    let mut owner = owner.clone();
    // The lines and the function values written in them borrow no parameter: a check runs
    // a line as an entry, which takes its arguments, and calls their function values
    // through `CallValue`.
    let lambdas: Vec<Borrows> = (owner.lambdas.iter().map(|l| l.borrows))
        .chain(made.iter().map(|_| Borrows::NONE))
        .collect();
    for mut lambda in made {
        lambda.callees = callees.clone();
        lambda.externs = externs.clone();
        give_calls(ws, id, &mut lambda, &lambdas);
        if lambda.has_code() {
            complete(&mut lambda, ws.audits_proofs());
        }
        owner.lambdas.push(lambda);
    }
    for line in &mut lines {
        let sides = line.sides.iter_mut().flat_map(|(a, b, _)| [a, b]);
        for form in std::iter::once(&mut line.test).chain(sides) {
            form.callees = callees.clone();
            form.externs = externs.clone();
            give_calls(ws, id, form, &lambdas);
            complete(form, ws.audits_proofs());
        }
    }
    Ok(Tests {
        owner,
        first_line_lambda,
        callees,
        lines,
    })
}

/// The lists that the forms of a definition's lines share while they are lowered, as a
/// definition and its function values share them.
struct Shared {
    callees: Vec<Callee>,
    callee_symbols: HashSet<SymbolId>,
    externs: Vec<Callee>,
    lambdas: Vec<Option<Func>>,
}

impl Shared {
    /// Gives the lists to `l` while it lowers a line.
    fn lend(&mut self, l: &mut Lowerer) {
        l.callees = std::mem::take(&mut self.callees);
        l.callee_symbols = std::mem::take(&mut self.callee_symbols);
        l.externs = std::mem::take(&mut self.externs);
        l.lambdas = std::mem::take(&mut self.lambdas);
    }

    fn take_back(&mut self, l: &mut Lowerer) {
        self.callees = std::mem::take(&mut l.callees);
        self.callee_symbols = std::mem::take(&mut l.callee_symbols);
        self.externs = std::mem::take(&mut l.externs);
        self.lambdas = std::mem::take(&mut l.lambdas);
    }
}

/// The spans of every erased `Stmt::Lemma` inside `f` (in its body, value blocks, and
/// lambda bodies). Expressions inside these spans never execute at runtime, so lambda
/// numbering and lowered-expression scans must ignore them just as bytecode does.
fn lemma_spans(f: &FnDef) -> Vec<Span> {
    fn block(b: &ast::Block, out: &mut Vec<Span>) {
        for s in &b.stmts {
            stmt(s, out);
        }
    }
    fn stmt(s: &Stmt, out: &mut Vec<Span>) {
        match s {
            Stmt::Lemma { span, .. } => out.push(*span),
            Stmt::If { then, els, .. } => {
                block(then, out);
                match els.as_deref() {
                    Some(ast::Else::Block(b)) => block(b, out),
                    Some(ast::Else::If(s)) => stmt(s, out),
                    None => {}
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => block(body, out),
            Stmt::Match { arms, .. } => arms.iter().for_each(|a| block(&a.body, out)),
            Stmt::Select { select, .. } => select.arms.iter().for_each(|a| block(&a.body, out)),
            Stmt::Let { .. }
            | Stmt::Assign { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Return { .. }
            | Stmt::Expr { .. }
            | Stmt::Consume { .. } => {}
        }
    }
    let mut out = Vec::new();
    if let Some(b) = &f.body {
        block(b, &mut out);
    }
    for e in &f.exprs {
        match &e.kind {
            ExprKind::Block(b, _) => block(b, &mut out),
            ExprKind::Lambda(l) => block(&l.body, &mut out),
            _ => {}
        }
    }
    out
}

fn within_any(span: Span, ranges: &[Span]) -> bool {
    ranges
        .iter()
        .any(|r| r.start <= span.start && span.end <= r.end)
}

/// The index of each function value of `f`'s body and contracts, the same index its
/// bytecode has. The bytecode compiler numbers them in the order it compiles them: the
/// `requires` lines of a function, the body, then the `ensures` lines, each in written
/// order, a function value before the ones written inside it. The function values of
/// `example` lines, and of a law's `requires` lines, come after those
/// (`line_lambda_indexes`). `assert_lambdas_numbered_as_bytecode` in
/// `tests/common/mod.rs` checks the two numberings against each other.
fn lambda_indexes(f: &FnDef, law: bool) -> HashMap<ExprId, u32> {
    let within = |inner: Span, outer: Span| outer.start <= inner.start && inner.end <= outer.end;
    let span_of = |e: ExprId| f.exprs[e.0 as usize].span;
    let selects = Selects::of(f);
    let erased = lemma_spans(f);
    let mut found: Vec<(u32, Place, ExprId)> = Vec::new();
    for (i, e) in f.exprs.iter().enumerate() {
        if !matches!(e.kind, ExprKind::Lambda(_)) || within_any(e.span, &erased) {
            continue;
        }
        let section = if !law && f.requires.iter().any(|&r| within(e.span, span_of(r))) {
            0
        } else if f.body.as_ref().is_some_and(|b| within(e.span, b.span)) {
            1
        } else if f.ensures.iter().any(|&r| within(e.span, span_of(r))) {
            2
        } else {
            continue;
        };
        found.push((section, selects.place(e.span.start), ExprId(i as u32)));
    }
    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    found
        .into_iter()
        .enumerate()
        .map(|(i, (_, _, id))| (id, i as u32))
        .collect()
}

/// The `select`s of a definition, to order its function values as the bytecode compiler
/// compiles them. Everything else is compiled in written order; a `select` compiles the
/// heads of all its arms first, then the bodies (`Gen::select` in `src/compile.rs`), so a
/// function value written in the head of a later arm comes before one written in the
/// body of an earlier arm.
struct Selects {
    /// Sorted by start, so the ones around a position come outermost first.
    all: Vec<SelectSpans>,
}

/// A `select`: where it starts and ends, and the spans of its arms' bodies.
type SelectSpans = (u32, u32, Vec<Span>);

/// Where a function value is in the order of compilation (`Selects::place`).
type Place = Vec<(u32, u32)>;

impl Selects {
    fn of(f: &FnDef) -> Selects {
        fn block(b: &ast::Block, all: &mut Vec<SelectSpans>) {
            for s in &b.stmts {
                stmt(s, all);
            }
        }
        fn stmt(s: &Stmt, all: &mut Vec<SelectSpans>) {
            match s {
                Stmt::If { then, els, .. } => {
                    block(then, all);
                    match els.as_deref() {
                        Some(ast::Else::Block(b)) => block(b, all),
                        Some(ast::Else::If(s)) => stmt(s, all),
                        None => {}
                    }
                }
                Stmt::While { body, .. } | Stmt::For { body, .. } => block(body, all),
                Stmt::Match { arms, .. } => arms.iter().for_each(|a| block(&a.body, all)),
                Stmt::Select { select, span } => {
                    let bodies = select.arms.iter().map(|a| a.body.span).collect();
                    all.push((span.start, span.end, bodies));
                    select.arms.iter().for_each(|a| block(&a.body, all));
                }
                Stmt::Let { .. }
                | Stmt::Assign { .. }
                | Stmt::Break { .. }
                | Stmt::Continue { .. }
                | Stmt::Return { .. }
                | Stmt::Expr { .. }
                | Stmt::Consume { .. }
                | Stmt::Lemma { .. } => {}
            }
        }
        let mut all = Vec::new();
        // Each block of statements is in the body, in a value block, or in the body of a
        // function value; the expressions hold the other two.
        if let Some(b) = &f.body {
            block(b, &mut all);
        }
        for e in &f.exprs {
            match &e.kind {
                ExprKind::Block(b, _) => block(b, &mut all),
                ExprKind::Lambda(l) => block(&l.body, &mut all),
                ExprKind::Select(s) => {
                    let bodies = (s.arms.iter())
                        .map(|a| f.exprs[a.body.0 as usize].span)
                        .collect();
                    all.push((s.kw.start, s.close.end, bodies));
                }
                _ => {}
            }
        }
        all.sort_by_key(|s| s.0);
        Selects { all }
    }

    /// The place of the function value written at `at` in the order of compilation: for
    /// each `select` around it, outermost first, where that `select` starts and whether
    /// `at` is in the body of one of its arms (1) or in a head (0); then `at` itself.
    /// Two places compare as the function values are compiled.
    fn place(&self, at: u32) -> Place {
        let mut place = Vec::new();
        for (start, end, bodies) in &self.all {
            if *start <= at && at < *end {
                let in_body = bodies.iter().any(|b| b.start <= at && at < b.end);
                place.push((*start, u32::from(in_body)));
            }
        }
        place.push((at, 0));
        place
    }
}

/// The index of each function value written in each of `parts`, the expressions of a
/// definition's lines in the order the bytecode compiles them, numbered from `first`, a
/// function value before the ones written inside it. Each part is compiled by itself, so
/// a function value in an example that shows its sides is compiled, and numbered, once
/// in the test and once in its side. Returns each part's indexes and the index after its
/// last.
fn line_lambda_indexes(
    f: &FnDef,
    parts: impl Iterator<Item = ExprId>,
    first: usize,
) -> Vec<(HashMap<ExprId, u32>, u32)> {
    let within = |inner: Span, outer: Span| outer.start <= inner.start && inner.end <= outer.end;
    let selects = Selects::of(f);
    let erased = lemma_spans(f);
    let lambdas: Vec<(Span, ExprId)> = (f.exprs.iter().enumerate())
        .filter(|(_, e)| matches!(e.kind, ExprKind::Lambda(_)) && !within_any(e.span, &erased))
        .map(|(i, e)| (e.span, ExprId(i as u32)))
        .collect();
    let mut next = first as u32;
    parts
        .map(|part| {
            let outer = f.exprs[part.0 as usize].span;
            let mut found: Vec<(Place, ExprId)> = (lambdas.iter())
                .filter(|(span, _)| within(*span, outer))
                .map(|&(span, id)| (selects.place(span.start), id))
                .collect();
            found.sort_by(|a, b| a.0.cmp(&b.0));
            let order = (found.into_iter())
                .map(|(_, id)| {
                    next += 1;
                    (id, next - 1)
                })
                .collect();
            (order, next)
        })
        .collect()
}

/// The relation of a comparison operator, as `rel_of` in `src/compile.rs` gives it.
fn rel_of(op: BinOp) -> Option<Rel> {
    match op {
        BinOp::Lt => Some(Rel::Lt),
        BinOp::Le => Some(Rel::Le),
        BinOp::Gt => Some(Rel::Gt),
        BinOp::Ge => Some(Rel::Ge),
        BinOp::Eq => Some(Rel::Eq),
        BinOp::Ne => Some(Rel::Ne),
        _ => None,
    }
}

/// Whether an example that compares values of type `t` shows the two values, as
/// `shows_sides` in `src/compile.rs` decides it.
fn shows_sides(t: &Ty) -> bool {
    matches!(t, Ty::Int(_) | Ty::F64 | Ty::Bool | Ty::Text)
}

/// Whether a value of type `t` is an owned value (`Kind::Value`) when the typed form
/// holds it: text, bytes, a list, a map, an `Option`, a `Result`, a record, a union, a function
/// value, a task, a channel, a listener, a connection, a type parameter, or a nominal type over one
/// of those. This is the one
/// list of the owned types. A generic function has one typed form, so a value of a type parameter is an
/// owned value whatever type a call gives it.
pub(super) fn owned_type(ws: &Workspace, t: &Ty) -> bool {
    match t {
        Ty::Text
        | Ty::Bytes
        | Ty::List(_)
        | Ty::Map(..)
        | Ty::Option(_)
        | Ty::Result(..)
        | Ty::Fn(_)
        | Ty::Task(_)
        | Ty::Channel(_)
        | Ty::Listener
        | Ty::Conn
        | Ty::UdpSocket
        | Ty::Param(_) => true,
        Ty::Named(id, _) => match &ws.ifaces[*id as usize] {
            Some(Iface::Record { .. } | Iface::Union { .. }) => true,
            Some(Iface::Nominal { inner, .. }) => owned_type(ws, inner),
            _ => false,
        },
        _ => false,
    }
}

/// The kind of a value of type `t`, when the typed form holds it: a number, `Bool`, or
/// `Unit` as itself; a nominal type as the type it wraps; a list or map of types it
/// holds, and every other owned type (`owned_type`), as an owned value. The values
/// inside a record, a case, an `Option`, or a `Result` are checked where they are read.
pub(super) fn kind_of(ws: &Workspace, t: &Ty) -> Option<Kind> {
    match t {
        Ty::Int(k) => Some(Kind::Int(*k)),
        Ty::F64 => Some(Kind::F64),
        Ty::Bool => Some(Kind::Bool),
        Ty::Unit => Some(Kind::Unit),
        Ty::List(item) => kind_of(ws, item).map(|_| Kind::Value),
        Ty::Map(key, value) => kind_of(ws, key)
            .and(kind_of(ws, value))
            .map(|_| Kind::Value),
        Ty::Named(id, _) if let Some(Iface::Nominal { inner, .. }) = &ws.ifaces[*id as usize] => {
            kind_of(ws, inner)
        }
        t if owned_type(ws, t) => Some(Kind::Value),
        _ => None,
    }
}

/// The built-in a call of the prelude function `func` runs, or `None` for a function
/// with effects, and the arguments the call passes borrowed: the parameters the built-in
/// only reads (`vm::Row::reads`). A function with effects takes each of its arguments.
pub(super) fn extern_call(ws: &Workspace, func: SymbolId) -> (Option<vm::Builtin>, Borrows) {
    match vm::resolve_extern(ws, func) {
        vm::Extern::Builtin(b) => (Some(b), b.row().reads()),
        vm::Extern::Effect | vm::Extern::Cancel | vm::Extern::Ffi | vm::Extern::Missing => {
            (None, Borrows::NONE)
        }
    }
}

/// Whether a call of the prelude function `name` is an instruction of its own.
fn has_instruction(name: &str) -> bool {
    matches!(
        name,
        "list_length"
            | "bytes_length"
            | "list_set"
            | "list_push"
            | "bytes_push"
            | "bytes_u16_le"
            | "bytes_u16_be"
            | "bytes_u32_le"
            | "bytes_u32_be"
            | "bytes_u64_le"
            | "bytes_u64_be"
    )
}

/// The instruction for a call of the prelude function `name` (`has_instruction`), and the
/// kind of its result. The new element of `list_set` and `list_push` is a number for a
/// flat list and an owned value for any other.
fn instruction(name: &str, args: &[Val]) -> Option<(Op, Kind)> {
    use crate::vm::Width;
    let i64 = Kind::Int(IntKind::I64);
    let read = |width, big, kind: IntKind| match *args {
        [bytes, at] => Some((
            Op::BytesRead {
                bytes,
                at,
                width,
                big,
            },
            Kind::Int(kind),
        )),
        _ => None,
    };
    match (name, args) {
        ("list_length", &[list]) => Some((Op::ListLen { list }, i64)),
        ("bytes_length", &[bytes]) => Some((Op::BytesLen { bytes }, i64)),
        ("list_set", &[list, index, value]) => {
            Some((Op::ListSet { list, index, value }, Kind::Value))
        }
        ("list_push", &[list, value]) => Some((Op::ListPush { list, value }, Kind::Value)),
        ("bytes_push", &[bytes, byte]) => Some((Op::BytesPush { bytes, byte }, Kind::Value)),
        ("bytes_u16_le", _) => read(Width::U16, false, IntKind::I64),
        ("bytes_u16_be", _) => read(Width::U16, true, IntKind::I64),
        ("bytes_u32_le", _) => read(Width::U32, false, IntKind::U32),
        ("bytes_u32_be", _) => read(Width::U32, true, IntKind::U32),
        ("bytes_u64_le", _) => read(Width::U64, false, IntKind::U64),
        ("bytes_u64_be", _) => read(Width::U64, true, IntKind::U64),
        _ => None,
    }
}

/// A function with a body that calls `func`, a function the runtime implements, and has
/// its symbol. The C and WASM backends make a function value of it, where the other ways
/// of running call the runtime by the symbol. A generic function is never a function
/// value (`TYP004`). `None` for a function that only the compiler can write out.
pub(super) fn extern_wrapper(ws: &Workspace, func: SymbolId) -> Option<Func> {
    let Some(Iface::Function(sig)) = &ws.ifaces[func as usize] else {
        return None;
    };
    if !sig.is_extern || matches!(vm::resolve_extern(ws, func), vm::Extern::Missing) {
        return None;
    }
    let mut kinds = (sig.params.iter())
        .map(|(_, t)| kind_of(ws, t))
        .collect::<Option<Vec<Kind>>>()?;
    let params: Vec<Val> = (0..kinds.len() as u32).map(Val).collect();
    let name = &ws.headers[func as usize].as_ref()?.name;
    let native = sig.extern_c.is_none();
    let (op, ret) = if native
        && sig.effects.0 == 0
        && let Some(builtin) = Builtin::of(name)
    {
        let args = params.clone();
        (Op::CallBuiltin { builtin, args }, kind_of(ws, &sig.ret)?)
    } else if native && let Some(found) = instruction(name, &params) {
        found
    } else {
        let (builtin, borrows) = extern_call(ws, func);
        let op = Op::CallExtern {
            func,
            types: Box::default(),
            args: params.clone(),
            builtin,
            borrows,
        };
        (op, kind_of(ws, &sig.ret)?)
    };
    // The caller keeps an owned value that the instruction only reads.
    let mut borrows = Borrows::NONE;
    op.each_operand(|v, how| {
        if how == super::Use::Borrow && kinds[v.0 as usize] == Kind::Value {
            borrows = borrows.with(v.0 as usize);
        }
    });
    let result = Val(kinds.len() as u32);
    kinds.push(ret);
    let span = Span::default();
    let step = Inst {
        dst: None,
        op: Op::Step,
        span,
    };
    let call = Inst {
        dst: Some(result),
        op,
        span,
    };
    let name: Box<str> = ws.qualified_name(func).into();
    Some(Func {
        symbol: func,
        name: name.clone(),
        params: params.clone(),
        borrows,
        ret,
        kinds,
        blocks: vec![Block {
            params,
            insts: vec![step, call],
            end: End::Return(result),
            inlined: 0,
        }],
        callees: Vec::new(),
        externs: vec![Callee { symbol: func, name }],
        values: Vec::new(),
        text: "".into(),
        lambdas: Vec::new(),
        inlined: Vec::new(),
    })
}

/// Whether the bytecode compiler treats a value of type `t` as one that can hold a list
/// or map (`may_hold_list` in `src/compile.rs`): it moves such a field out of a record
/// with `TakeField`.
fn may_hold_list(t: &Ty) -> bool {
    !matches!(
        t,
        Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::F64 | Ty::Text | Ty::Error
    )
}

/// The bytecode's message when no arm of a `match` matches (`match_stmt` in
/// `src/compile.rs`). The checker proves every `match` covers every case, so no run
/// reaches it.
const NO_ARM: &str = "no `match` arm matched";

/// The bytecode's message after the arms of a `select` (`Gen::select` in
/// `src/compile.rs`). `Select` gives the number of one of its arms, so no run reaches it.
const NO_SELECT_ARM: &str = "no arm of the `select` was taken";

/// A variable in scope and its value on the path being lowered.
struct Var {
    name: String,
    kind: Kind,
    value: Val,
}

/// A block being built. Its end is set when the block is finished.
struct Building {
    params: Vec<Val>,
    insts: Vec<Inst>,
    end: Option<End>,
    /// The block's `Block::inlined`.
    inlined: u32,
}

/// A jump to a joining block that is made when every jump to it is known. `side` is 0
/// for a `Jump` or the `then` side of a `Branch`, and 1 for the `els` side.
struct Edge {
    from: usize,
    side: usize,
    /// The values of the first `Join::vars` variables at the jump.
    vars: Vec<Val>,
    /// The values the construct passes, such as the value of an `if` expression.
    extra: Vec<Val>,
}

/// The place where paths join: after an `if`, after a loop, the `ensures` checks.
struct Join {
    /// How many variables, from the first, are in scope at the join.
    vars: usize,
    /// The kinds of the values each jump passes besides the variables.
    extra: Vec<Kind>,
    edges: Vec<Edge>,
}

/// An enclosing loop.
struct Loop {
    header: usize,
    /// The variables that are parameters of the header, in order.
    assigned: Vec<usize>,
    /// Where `break` goes.
    exit: Join,
    /// Where `continue` goes in a `for` loop: the step to the next element. A `while`
    /// loop's `continue` jumps back to the header.
    next: Option<Join>,
}

/// What a `for` loop goes over.
#[derive(Clone, Copy)]
enum Over {
    /// The numbers of a `list_range` call, below `end`.
    Range {
        end: Val,
    },
    List(Val),
}

struct Lowerer<'a> {
    ws: &'a Workspace,
    /// The definition being lowered, or that the function value being lowered is in.
    symbol: SymbolId,
    f: &'a FnDef,
    ann: &'a Annotations,
    source: Source<'a>,
    kinds: Vec<Kind>,
    blocks: Vec<Building>,
    /// The block being built, or `None` after a `return`, `break`, or `continue`.
    cur: Option<usize>,
    /// The variables in scope, innermost last.
    vars: Vec<Var>,
    loops: Vec<Loop>,
    /// Where `return` goes when there are `ensures` checks or `inout` parameters.
    epilogue: Option<Join>,
    /// Parameter positions declared `inout` on the function being lowered.
    inout_params: Vec<u16>,
    callees: Vec<Callee>,
    /// The symbols in `callees`, so that adding one does not search the list.
    callee_symbols: HashSet<SymbolId>,
    externs: Vec<Callee>,
    /// The constants of `Op::ConstValue`.
    values: Vec<Value>,
    /// The field reads that the bytecode compiles to `TakeField`, before its type test
    /// (`liveness::field_takes`).
    field_takes: HashSet<ExprId>,
    /// The index of each function value of the definition (`lambda_indexes`).
    order: Rc<HashMap<ExprId, u32>>,
    /// The typed forms of the definition's function values made so far, by index. The
    /// definition and its function values share this list and `callees` and `externs`.
    lambdas: Vec<Option<Func>>,
    /// The bodies of function values lowered in place of their calls (`Func::inlined`).
    inlined: Vec<super::Inlined>,
    /// The `Block::inlined` of the blocks being made.
    context: u32,
}

/// The function that `list_update` or `map_update` calls (`Lowerer::callable`).
enum Callable<'a> {
    /// A function value.
    Value(Val),
    /// Function value `index` of the definition, `l`, written at the call as expression
    /// `id`, and the values of its captures, each of its own kind.
    Written {
        id: ExprId,
        l: &'a ast::Lambda,
        index: u32,
        captures: Vec<Val>,
    },
}

/// How many bodies of function values written at their calls lowering puts one inside
/// another: a function value written inside that many is called with `Op::CallLambda`.
const MAX_INLINED: usize = 4;

/// The body of an arm of a `match`: a block for a statement, a value for an
/// expression.
enum ArmBody<'a> {
    Block(&'a ast::Block),
    Value(ExprId),
}

/// The scrutinee of a `match`: a value, or a `receive` received without an `Option`
/// (`Lowerer::received`): whether it got a value (`Some`), and the value, `Unit` when
/// it got none.
#[derive(Clone, Copy)]
enum Scrut {
    Value(Val),
    Received { found: Val, value: Val },
}

impl<'a> Lowerer<'a> {
    fn new(
        ws: &'a Workspace,
        symbol: SymbolId,
        f: &'a FnDef,
        ann: &'a Annotations,
        source: Source<'a>,
        order: Rc<HashMap<ExprId, u32>>,
        field_takes: HashSet<ExprId>,
    ) -> Self {
        Lowerer {
            ws,
            symbol,
            f,
            ann,
            source,
            kinds: Vec::new(),
            blocks: vec![Building {
                params: Vec::new(),
                insts: Vec::new(),
                end: None,
                inlined: 0,
            }],
            cur: Some(0),
            vars: Vec::new(),
            loops: Vec::new(),
            epilogue: None,
            inout_params: Vec::new(),
            callees: Vec::new(),
            callee_symbols: HashSet::new(),
            externs: Vec::new(),
            values: Vec::new(),
            field_takes,
            order,
            lambdas: Vec::new(),
            inlined: Vec::new(),
            context: 0,
        }
    }

    /// Panics for source the checker rejects, which lowering reached: a bug in the
    /// checker or in lowering.
    #[cold]
    #[track_caller]
    fn bug(&self, what: impl std::fmt::Display) -> ! {
        panic!(
            "lowering `{}`: {what}; the checker rejects such source, so this is a compiler bug",
            self.ws.qualified_name(self.symbol)
        )
    }

    /// The form of what was lowered, which borrows no parameter, before the borrowed reads
    /// of the borrow rule and the instructions of the ownership rule (`finish`).
    fn finish_func(self, params: Vec<Val>, ret: Kind, name: Box<str>) -> Func {
        Func {
            symbol: self.symbol,
            name,
            params,
            borrows: Borrows::NONE,
            ret,
            kinds: self.kinds,
            blocks: self
                .blocks
                .into_iter()
                .map(|b| Block {
                    params: b.params,
                    insts: b.insts,
                    end: b.end.expect("every block lowering creates ends"),
                    inlined: b.inlined,
                })
                .collect(),
            callees: self.callees,
            externs: self.externs,
            values: self.values,
            text: self.source.form_text.clone(),
            lambdas: Vec::new(),
            inlined: self.inlined,
        }
    }

    /// `fn(params) -> T { body }`: the typed form of the function value, kept by its
    /// index, and the value made from its captures, each boxed.
    fn lambda(&mut self, id: ExprId, l: &'a ast::Lambda, span: Span) -> Val {
        let (index, captures) = self.lambda_captures(id);
        self.lambda_form_at(id, l, index, &captures);
        let captures = (captures.into_iter())
            .map(|v| self.boxed(v, span))
            .collect();
        self.value(Op::MakeClosure { index, captures }, Kind::Value, span)
    }

    /// The index of the function value written at `id`, and the values of its captures,
    /// each of its own kind, in the order the bytecode pushes them.
    fn lambda_captures(&mut self, id: ExprId) -> (u32, Vec<Val>) {
        let names: &'a [Box<str>] = self.ann.captures.get(&id.0).map_or(&[], Vec::as_slice);
        let captures = names
            .iter()
            .map(|c| self.vars[self.local(c)].value)
            .collect();
        // `lambda_indexes` numbers every function value of the `requires` lines, the
        // body, and the `ensures` lines.
        let Some(&index) = self.order.get(&id) else {
            self.bug("a function value outside the body and the contracts");
        };
        (index, captures)
    }

    /// The type of the function value written at `id`.
    fn lambda_type(&self, id: ExprId) -> &'a FnTy {
        match self.ty(id) {
            Ty::Fn(fty) => fty,
            _ => self.bug("a function value whose type is not a function type"),
        }
    }

    /// Makes the typed form of function value `index`, `l`, written at `id` with
    /// `captures`, and keeps it by its index. The form takes the captures after its
    /// parameters.
    fn lambda_form_at(&mut self, id: ExprId, l: &'a ast::Lambda, index: u32, captures: &[Val]) {
        let fty = self.lambda_type(id);
        let names: &'a [Box<str>] = self.ann.captures.get(&id.0).map_or(&[], Vec::as_slice);
        let kinds: Vec<Kind> = captures.iter().map(|c| self.kinds[c.0 as usize]).collect();
        let func = self.lambda_form(index, l, fty, names, &kinds);
        self.lambdas[index as usize] = Some(func);
    }

    /// The function argument `e` of `list_update` or `map_update`, which the built-in
    /// calls once: a function value written there is not made (`Callable::Written`).
    /// Its captures are read here, where the bytecode makes the value.
    fn callable(&mut self, e: ExprId) -> Callable<'a> {
        match &self.ex(e).kind {
            ExprKind::Lambda(l) => {
                let (index, captures) = self.lambda_captures(e);
                Callable::Written {
                    id: e,
                    l,
                    index,
                    captures,
                }
            }
            _ => Callable::Value(self.expr(e)),
        }
    }

    /// The call of `f` with the owned values `args`, after its step, which defines the
    /// owned result. A function value written at the call has its body lowered in place
    /// of the call (`inline`), or, inside `MAX_INLINED` such bodies, is called as a
    /// function (`Op::CallLambda`): each argument is unboxed to its parameter's kind,
    /// the captures follow, and a number result is boxed.
    fn call_callable(&mut self, f: Callable<'a>, args: Vec<Val>, span: Span) -> Val {
        let (id, l, index, captures) = match f {
            Callable::Value(f) => {
                return self.value(
                    Op::CallValue {
                        f,
                        args,
                        lent: false,
                    },
                    Kind::Value,
                    span,
                );
            }
            Callable::Written {
                id,
                l,
                index,
                captures,
            } => (id, l, index, captures),
        };
        if self.calls_around(self.context) < MAX_INLINED {
            return self.inline(id, l, index, captures, args, span);
        }
        self.lambda_form_at(id, l, index, &captures);
        let form = self.lambdas[index as usize]
            .as_ref()
            .expect("the form is made above");
        let kinds: Vec<Kind> = form.params.iter().map(|&p| form.kind(p)).collect();
        let ret = form.ret;
        if kinds.len() != args.len() + captures.len() {
            self.bug("a call of a function value with other than its parameters");
        }
        let mut vals = Vec::with_capacity(kinds.len());
        for (a, &k) in args.into_iter().zip(&kinds) {
            vals.push(self.unboxed(a, k, span));
        }
        vals.extend(captures);
        let v = self.value(
            Op::CallLambda {
                index,
                args: vals,
                borrows: Borrows::NONE,
            },
            ret,
            span,
        );
        self.boxed(v, span)
    }

    /// How many bodies of function values the blocks of context `at` are lowered in.
    fn calls_around(&self, mut at: u32) -> usize {
        let mut n = 0;
        while at != 0 {
            at = self.inlined[at as usize - 1].outer;
            n += 1;
        }
        n
    }

    /// The body of function value `index`, `l`, written at `id`, lowered in place of its
    /// call at `span` with the owned values `args` and its `captures`, after the call's
    /// step. `Op::Enter` checks the nesting and counts the call; the body's blocks have
    /// a context of their own (`Func::inlined`), so a stop in them reports the function
    /// value's frame above this one, as the call would. The parameters are the
    /// arguments, unboxed to their kinds, and the captured names are the values read
    /// where the bytecode makes the function value, without a copy: the ownership rule
    /// adds one only where the body takes a value that is used again. `return` and `?`
    /// in the body jump to a block after it that defines the result, boxed, where
    /// `Op::Leave` counts the call's end. The form kept by `index` has the function
    /// value's parameters and no blocks.
    fn inline(
        &mut self,
        id: ExprId,
        l: &'a ast::Lambda,
        index: u32,
        captures: Vec<Val>,
        args: Vec<Val>,
        span: Span,
    ) -> Val {
        let fty = self.lambda_type(id);
        let names: &'a [Box<str>] = self.ann.captures.get(&id.0).map_or(&[], Vec::as_slice);
        if args.len() != l.params.len() || names.len() != captures.len() {
            self.bug("a call of a function value with other than its parameters");
        }
        let mut kinds: Vec<Kind> = fty.params.iter().map(|t| self.kind_of_type(t)).collect();
        kinds.extend(captures.iter().map(|c| self.kinds[c.0 as usize]));
        let ret = self.kind_of_type(&fty.ret);
        let name = format!("{}/fn{index}", self.ws.qualified_name(self.symbol));
        self.lambdas[index as usize] = Some(Func {
            symbol: self.symbol,
            name: name.into(),
            params: (0..kinds.len() as u32).map(Val).collect(),
            borrows: Borrows::NONE,
            ret,
            kinds: kinds.clone(),
            blocks: Vec::new(),
            callees: Vec::new(),
            externs: Vec::new(),
            values: Vec::new(),
            text: self.source.form_text.clone(),
            lambdas: Vec::new(),
            inlined: Vec::new(),
        });
        let params: Vec<Val> = (args.into_iter().zip(&kinds))
            .map(|(a, &k)| self.unboxed(a, k, span))
            .collect();
        let outer = self.context;
        self.inlined.push(super::Inlined {
            call: span,
            outer,
            func: None,
        });
        let at = self.inlined.len() as u32;
        self.emit(Op::Enter(at), None, span);
        self.context = at;
        let body = self.new_block();
        self.end(End::Jump(Target {
            block: BlockId(body as u32),
            args: Vec::new(),
        }));
        self.enter(body);
        let base = self.vars.len();
        for ((name, _), (v, &kind)) in l.params.iter().zip(params.into_iter().zip(&kinds)) {
            self.vars.push(Var {
                name: name.text.to_string(),
                kind,
                value: v,
            });
        }
        for (name, &c) in names.iter().zip(&captures) {
            let kind = self.kinds[c.0 as usize];
            self.vars.push(Var {
                name: name.to_string(),
                kind,
                value: c,
            });
        }
        // The body moves fields out of its records where the bytecode of the function
        // value does. A capture is held by two variables here, so `field` copies its
        // fields.
        let last_reads = crate::liveness::last_reads_in(self.f, self.ann, &l.body);
        let takes = crate::liveness::field_takes_in(self.f, self.ann, &l.body, &last_reads);
        self.field_takes.extend(takes);
        // `return` in the body returns from the function value, and no loop around the
        // call is the body's.
        let returns = Join {
            vars: base,
            extra: vec![ret],
            edges: Vec::new(),
        };
        let epilogue = self.epilogue.replace(returns);
        let loops = std::mem::take(&mut self.loops);
        self.block(&l.body);
        if self.cur.is_some() {
            if ret != Kind::Unit {
                // `RET001`.
                self.bug("the end of a function value's body that does not return `Unit`");
            }
            let end = Span::new(l.body.span.end as usize - 1, l.body.span.end as usize);
            let unit = self.value(Op::Const(Const::Unit), Kind::Unit, end);
            self.ret(unit);
        }
        self.loops = loops;
        let returns = std::mem::replace(&mut self.epilogue, epilogue).expect("set above");
        self.vars.truncate(base);
        let result = self.finish(returns);
        if self.cur.is_none() {
            // Every path through a body ends in a return or at its end: a loop's exit
            // and a `match`'s arms are never folded away.
            self.bug("a function value whose body never returns");
        }
        self.emit(Op::Leave(at), None, span);
        self.context = outer;
        self.boxed(result[0], span)
    }

    /// The typed form of function value `index`, `l`, whose captures `names` have
    /// `kinds`. It shares the definition's lists of callees and function values.
    fn lambda_form(
        &mut self,
        index: u32,
        l: &'a ast::Lambda,
        fty: &'a FnTy,
        names: &'a [Box<str>],
        kinds: &[Kind],
    ) -> Func {
        let last_reads = crate::liveness::last_reads_in(self.f, self.ann, &l.body);
        let field_takes = crate::liveness::field_takes_in(self.f, self.ann, &l.body, &last_reads);
        let mut child = Lowerer::new(
            self.ws,
            self.symbol,
            self.f,
            self.ann,
            self.source.clone(),
            self.order.clone(),
            field_takes,
        );
        child.callees = std::mem::take(&mut self.callees);
        child.callee_symbols = std::mem::take(&mut self.callee_symbols);
        child.externs = std::mem::take(&mut self.externs);
        child.lambdas = std::mem::take(&mut self.lambdas);
        let lowered = child.lambda_params_and_body(l, fty, names, kinds);
        self.callees = std::mem::take(&mut child.callees);
        self.callee_symbols = std::mem::take(&mut child.callee_symbols);
        self.externs = std::mem::take(&mut child.externs);
        self.lambdas = std::mem::take(&mut child.lambdas);
        let (params, ret) = lowered;
        let name = format!("{}/fn{index}", self.ws.qualified_name(self.symbol));
        let mut func = child.finish_func(params, ret, name.into());
        let captures = func.params[l.params.len()..].to_vec();
        super::slices::read_kept(&mut func, &captures);
        func
    }

    /// The parameters of a function value, then its captures, and its body, which
    /// returns `Unit` at its end as the bytecode's does. Returns the parameters and the
    /// result's kind.
    fn lambda_params_and_body(
        &mut self,
        l: &'a ast::Lambda,
        fty: &'a FnTy,
        names: &'a [Box<str>],
        kinds: &[Kind],
    ) -> (Vec<Val>, Kind) {
        let mut params = Vec::with_capacity(l.params.len() + names.len());
        for ((name, _), ty) in l.params.iter().zip(&fty.params) {
            let kind = self.kind_of_type(ty);
            let v = self.new_val(kind);
            params.push(v);
            self.vars.push(Var {
                name: name.text.to_string(),
                kind,
                value: v,
            });
        }
        for (name, &kind) in names.iter().zip(kinds) {
            let v = self.new_val(kind);
            params.push(v);
            self.vars.push(Var {
                name: name.to_string(),
                kind,
                value: v,
            });
        }
        let ret = self.kind_of_type(&fty.ret);
        self.block(&l.body);
        if self.cur.is_some() {
            if ret != Kind::Unit {
                // `RET001`.
                self.bug("the end of a function value's body that does not return `Unit`");
            }
            let end = Span::new(l.body.span.end as usize - 1, l.body.span.end as usize);
            let unit = self.value(Op::Const(Const::Unit), Kind::Unit, end);
            self.end(End::Return(unit));
        }
        (params, ret)
    }

    /// The named function `func` as a function value.
    fn func_ref(&mut self, func: SymbolId, span: Span) -> Val {
        let is_extern =
            matches!(&self.ws.ifaces[func as usize], Some(Iface::Function(sig)) if sig.is_extern);
        if is_extern {
            if !self.externs.iter().any(|c| c.symbol == func) {
                self.externs.push(Callee {
                    symbol: func,
                    name: self.ws.qualified_name(func).into(),
                });
            }
        } else {
            self.add_callee(func);
        }
        self.value(Op::FuncRef(func), Kind::Value, span)
    }

    /// A call of a function value, as the bytecode compiles it: the value, then the
    /// arguments left to right, each boxed, then a step and the call. The result is
    /// unboxed to the call's kind.
    fn call_value(&mut self, callee: ExprId, args: &[ExprId], kind: Kind, span: Span) -> Val {
        // The checker records no type for a callee that is a name.
        let f = match &self.ex(callee).kind {
            ExprKind::Name(n) => {
                let i = self.local(&n.text);
                self.vars[i].value
            }
            _ => self.expr(callee),
        };
        let mut vals = Vec::with_capacity(args.len());
        for &a in args {
            let v = self.expr(a);
            vals.push(self.boxed(v, span));
        }
        self.emit(Op::Step, None, span);
        let v = self.value(
            Op::CallValue {
                f,
                args: vals,
                lent: false,
            },
            Kind::Value,
            span,
        );
        self.unboxed(v, kind, span)
    }

    fn new_val(&mut self, kind: Kind) -> Val {
        self.kinds.push(kind);
        Val(self.kinds.len() as u32 - 1)
    }

    fn new_block(&mut self) -> usize {
        self.blocks.push(Building {
            params: Vec::new(),
            insts: Vec::new(),
            end: None,
            inlined: self.context,
        });
        self.blocks.len() - 1
    }

    fn ex(&self, id: ExprId) -> &'a ast::Expr {
        &self.f.exprs[id.0 as usize]
    }

    fn ty(&self, id: ExprId) -> &'a Ty {
        &self.ann.tys[id.0 as usize]
    }

    fn source(&self, span: Span) -> &'a str {
        self.source
            .text
            .get(span.start as usize..span.end as usize)
            .unwrap_or("?")
    }

    /// The kind of expression `id`.
    fn kind(&self, id: ExprId) -> Kind {
        self.kind_of_type(self.ty(id))
    }

    /// The kind of a value of type `t`. `kind_of` holds every type but `Ty::Error` and a
    /// name that is not a type, which the checker reports, and lists and maps of them.
    fn kind_of_type(&self, t: &Ty) -> Kind {
        kind_of(self.ws, t).unwrap_or_else(|| self.bug(format!("a value of type {t:?}")))
    }

    /// The variable `name`, innermost first. The checker resolves every name that
    /// lowering reads as a local to a local in scope.
    fn local(&self, name: &str) -> usize {
        self.lookup(name)
            .unwrap_or_else(|| self.bug(format!("`{name}` is not a local in scope")))
    }

    /// An owned copy of the number, `Bool`, or `Unit` `v`, or `v` itself when it is
    /// owned already.
    fn boxed(&mut self, v: Val, span: Span) -> Val {
        if self.kinds[v.0 as usize] == Kind::Value {
            return v;
        }
        self.value(Op::Box { a: v }, Kind::Value, span)
    }

    /// The value of kind `kind` in the owned value `v`: `v` itself when `kind` is owned.
    fn unboxed(&mut self, v: Val, kind: Kind, span: Span) -> Val {
        if kind == Kind::Value {
            return v;
        }
        self.value(Op::Unbox { a: v, kind }, kind, span)
    }

    /// The element of `list` at `index`, of kind `kind`: read as the number itself from a
    /// list that is stored flat, else as an owned value, unboxed.
    fn list_item(&mut self, list: Val, index: Val, kind: Kind, span: Span) -> Val {
        if kind.is_flat() {
            return self.value(Op::ListGet { list, index }, kind, span);
        }
        let element = self.value(Op::Index { list, index }, Kind::Value, span);
        self.unboxed(element, kind, span)
    }

    /// Adds an instruction to the current block and returns the value it defines.
    fn emit(&mut self, op: Op, kind: Option<Kind>, span: Span) -> Option<Val> {
        let dst = kind.map(|k| self.new_val(k));
        let cur = self
            .cur
            .expect("instructions are added only on a reachable path");
        self.blocks[cur].insts.push(Inst { dst, op, span });
        dst
    }

    fn value(&mut self, op: Op, kind: Kind, span: Span) -> Val {
        self.emit(op, Some(kind), span)
            .expect("a kind gives a value")
    }

    fn end(&mut self, end: End) {
        let cur = self
            .cur
            .take()
            .expect("a block ends only on a reachable path");
        self.blocks[cur].end = Some(end);
    }

    fn enter(&mut self, block: usize) {
        self.cur = Some(block);
    }

    /// The current values of the first `n` variables.
    fn snapshot(&self, n: usize) -> Vec<Val> {
        self.vars[..n].iter().map(|v| v.value).collect()
    }

    fn restore(&mut self, values: &[Val]) {
        self.vars.truncate(values.len());
        for (var, &v) in self.vars.iter_mut().zip(values) {
            var.value = v;
        }
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        self.vars.iter().rposition(|v| v.name == name)
    }

    /// Ends the current block with a jump to `join`, made when the join is finished.
    fn jump_to(&mut self, join: &mut Join, extra: Vec<Val>) {
        let from = self.cur.expect("a jump is made only on a reachable path");
        let vars = self.snapshot(join.vars);
        self.end(End::Jump(placeholder()));
        join.edges.push(Edge {
            from,
            side: 0,
            vars,
            extra,
        });
    }

    /// Ends the current block with a branch on `cond`. The side `join_side` goes to
    /// `join` with `extra`; the other side goes to a new block, which becomes the current
    /// block.
    fn branch_to(&mut self, cond: Val, join: &mut Join, join_side: usize, extra: Vec<Val>) {
        let from = self.cur.expect("a branch is made only on a reachable path");
        let vars = self.snapshot(join.vars);
        let other = self.new_block();
        let target = Target {
            block: BlockId(other as u32),
            args: Vec::new(),
        };
        let (then, els) = if join_side == 0 {
            (placeholder(), target)
        } else {
            (target, placeholder())
        };
        self.end(End::Branch { cond, then, els });
        join.edges.push(Edge {
            from,
            side: join_side,
            vars,
            extra,
        });
        self.enter(other);
    }

    /// Ends the current block with a branch on `cond` to two new blocks, and returns them.
    fn branch(&mut self, cond: Val) -> (usize, usize) {
        let then = self.new_block();
        let els = self.new_block();
        self.end(End::Branch {
            cond,
            then: Target {
                block: BlockId(then as u32),
                args: Vec::new(),
            },
            els: Target {
                block: BlockId(els as u32),
                args: Vec::new(),
            },
        });
        (then, els)
    }

    /// Makes the joining block when at least one path reaches it, and makes it the
    /// current block. A variable whose value differs between the paths becomes a
    /// parameter; each extra value always does. Returns the parameters for the extra
    /// values.
    fn finish(&mut self, join: Join) -> Vec<Val> {
        if join.edges.is_empty() {
            self.cur = None;
            return Vec::new();
        }
        let block = self.new_block();
        let mut differ = Vec::new();
        for i in 0..join.vars {
            let first = join.edges[0].vars[i];
            if join.edges.iter().all(|e| e.vars[i] == first) {
                self.vars[i].value = first;
            } else {
                let p = self.new_val(self.vars[i].kind);
                self.blocks[block].params.push(p);
                self.vars[i].value = p;
                differ.push(i);
            }
        }
        self.vars.truncate(join.vars);
        let extra: Vec<Val> = join
            .extra
            .iter()
            .map(|&k| {
                let p = self.new_val(k);
                self.blocks[block].params.push(p);
                p
            })
            .collect();
        for e in join.edges {
            let mut args: Vec<Val> = differ.iter().map(|&i| e.vars[i]).collect();
            args.extend(e.extra);
            let target = Target {
                block: BlockId(block as u32),
                args,
            };
            match self.blocks[e.from].end.as_mut() {
                Some(End::Jump(t)) => *t = target,
                Some(End::Branch { then, .. }) if e.side == 0 => *then = target,
                Some(End::Branch { els, .. }) => *els = target,
                _ => unreachable!("an edge comes from a jump or a branch"),
            }
        }
        self.enter(block);
        extra
    }

    /// The values of the parameters of `sig`, each a variable in scope.
    fn params(&mut self, sig: &FnSig) -> Vec<Val> {
        let mut params = Vec::with_capacity(sig.params.len());
        for (name, ty) in &sig.params {
            let kind = self.kind_of_type(ty);
            let v = self.new_val(kind);
            params.push(v);
            self.vars.push(Var {
                name: name.to_string(),
                kind,
                value: v,
            });
        }
        params
    }

    /// The typed forms of the function values from index `from`, which lowering has made
    /// by now. The checker rejects code that follows a `return`, `break`, or `continue`
    /// (`RET002`) and an arm that follows one matching every value (`MAT003`), so every
    /// function value is in code that lowering reaches.
    fn made_lambdas(&mut self, from: usize) -> Vec<Func> {
        let lambdas = std::mem::take(&mut self.lambdas);
        (lambdas.into_iter().enumerate().skip(from))
            .map(|(i, form)| {
                form.unwrap_or_else(|| {
                    self.bug(format!("function value {i} is in code that does not run"))
                })
            })
            .collect()
    }

    /// The function body: `requires` checks, the statements, the implicit return of a
    /// `Unit` function, and the `ensures` checks. A law's `requires` lines are not
    /// checks: they are lines of its tests (`lower_tests`).
    fn body(&mut self, body: &'a ast::Block, ret: Kind, law: bool) {
        if entry_lines(self.f, law).is_some() {
            // The `requires` lines twice (plan 097): with their checks for every way
            // into the function but a proved call, and with checks that are proved for
            // a call whose `requires` sites the engine proved. Both sides run the same
            // instructions, so the steps, the effects, and every other stop are the
            // same; `prove::drop_checks` then removes the proved checks.
            let (checked, proved) = (self.new_block(), self.new_block());
            let to = |block: usize| Target {
                block: BlockId(block as u32),
                args: Vec::new(),
            };
            self.end(End::Entry {
                checked: to(checked),
                proved: to(proved),
            });
            let entry_vars = self.snapshot(self.vars.len());
            let mut join = Join {
                vars: self.vars.len(),
                extra: Vec::new(),
                edges: Vec::new(),
            };
            for (side, is_proved) in [(checked, false), (proved, true)] {
                self.restore(&entry_vars);
                self.enter(side);
                for &r in &self.f.requires {
                    if self.cur.is_none() {
                        break;
                    }
                    self.contract(r, "requires", is_proved);
                }
                if self.cur.is_some() {
                    self.jump_to(&mut join, Vec::new());
                }
            }
            self.restore(&entry_vars);
            self.finish(join);
        } else if !law {
            for &r in &self.f.requires {
                self.contract(r, "requires", false);
            }
        }
        if !self.f.ensures.is_empty() || !self.inout_params.is_empty() {
            self.epilogue = Some(Join {
                vars: self.vars.len(),
                extra: vec![ret],
                edges: Vec::new(),
            });
        }
        self.block(body);
        if self.cur.is_some() {
            if ret != Kind::Unit {
                // `RET001`.
                self.bug("the end of a body that does not return `Unit`");
            }
            let end = Span::new(body.span.end as usize - 1, body.span.end as usize);
            let unit = self.value(Op::Const(Const::Unit), Kind::Unit, end);
            self.ret(unit);
        }
        if let Some(join) = self.epilogue.take() {
            let result = self.finish(join);
            if self.cur.is_none() {
                return;
            }
            if !self.f.ensures.is_empty() {
                self.vars.push(Var {
                    name: "result".into(),
                    kind: ret,
                    value: result[0],
                });
                for &e in &self.f.ensures {
                    self.contract(e, "ensures", false);
                }
            }
            if self.inout_params.is_empty() {
                self.end(End::Return(result[0]));
            } else {
                let end = Span::new(
                    body.span.end.saturating_sub(1) as usize,
                    body.span.end as usize,
                );
                let mut vals = Vec::with_capacity(1 + self.inout_params.len());
                vals.push(self.boxed(result[0], end));
                let inout_params = self.inout_params.clone();
                for pidx in inout_params {
                    let v = self.vars[pidx as usize].value;
                    vals.push(self.boxed(v, end));
                }
                let rec = self.value(Op::MakeRecord { fields: vals }, Kind::Value, end);
                self.end(End::Return(rec));
            }
        }
    }

    /// A `requires` or `ensures` check, with the bytecode's message. `proved` for a
    /// `requires` line on the side of the entry that proved calls take.
    fn contract(&mut self, cond: ExprId, kind: &str, proved: bool) {
        let span = self.ex(cond).span;
        let c = self.expr(cond);
        let message = format!("`{kind} {}` failed", self.source(span));
        self.emit(
            Op::Check {
                cond: c,
                message: message.into(),
                proved,
            },
            None,
            span,
        );
    }

    /// Returns `v`, through the `ensures` checks when there are any.
    fn ret(&mut self, v: Val) {
        match self.epilogue.take() {
            Some(mut join) => {
                self.jump_to(&mut join, vec![v]);
                self.epilogue = Some(join);
            }
            None => self.end(End::Return(v)),
        }
    }

    fn block(&mut self, b: &'a ast::Block) {
        let mark = self.vars.len();
        for s in &b.stmts {
            if self.cur.is_none() {
                // The rest of the block is not reached.
                break;
            }
            self.stmt(s);
        }
        self.vars.truncate(mark);
    }

    /// The value of an arm of a `match` value or a branch of an `if` value. A value block
    /// (`ExprKind::Block`) runs its statements in a scope of their own, then gives its
    /// value, or `Unit` when it ends in a statement; `None` when no path reaches its end
    /// (`Annotations::diverging`).
    fn arm_value(&mut self, e: ExprId) -> Option<Val> {
        let expr = self.ex(e);
        let ExprKind::Block(b, value) = &expr.kind else {
            return Some(self.expr(e));
        };
        let mark = self.vars.len();
        for s in &b.stmts {
            if self.cur.is_none() {
                break;
            }
            self.stmt(s);
        }
        let v = match (self.cur, value) {
            (None, _) => None,
            (Some(_), Some(v)) => Some(self.expr(*v)),
            (Some(_), None) => Some(self.value(Op::Const(Const::Unit), Kind::Unit, expr.span)),
        };
        self.vars.truncate(mark);
        v
    }

    /// An `if` value: each branch's value, or none from a branch that never ends.
    /// Out of line, so that the frame of `expr` stays as it was.
    #[inline(never)]
    fn if_value(&mut self, c: ExprId, a: ExprId, b: ExprId, kind: Kind) -> Val {
        let cv = self.expr(c);
        let (t, f) = self.branch(cv);
        let mut join = Join {
            vars: self.vars.len(),
            extra: vec![kind],
            edges: Vec::new(),
        };
        let before = self.snapshot(self.vars.len());
        self.enter(t);
        if let Some(av) = self.arm_value(a) {
            self.jump_to(&mut join, vec![av]);
        }
        self.restore(&before);
        self.enter(f);
        if let Some(bv) = self.arm_value(b) {
            self.jump_to(&mut join, vec![bv]);
        }
        self.restore(&before);
        self.finish(join)[0]
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Let { name, value, .. } => {
                let kind = self.kind(*value);
                let v = self.expr(*value);
                if &*name.text != "_" {
                    self.vars.push(Var {
                        name: name.text.to_string(),
                        kind,
                        value: v,
                    });
                }
            }
            Stmt::Assign { target, value, .. } => {
                let v = self.expr(*value);
                if let Some(span) = self.add_local_span(&target.text, *value) {
                    let cur = self.cur.expect("an addition leaves the path reachable");
                    let add = self.blocks[cur]
                        .insts
                        .last_mut()
                        .expect("the addition is the last instruction");
                    debug_assert_eq!(add.dst, Some(v));
                    add.span = span;
                }
                let i = self.local(&target.text);
                self.vars[i].value = v;
            }
            Stmt::If {
                cond, then, els, ..
            } => self.if_stmt(*cond, then, els.as_deref()),
            Stmt::While { cond, body, .. } => self.while_loop(*cond, body),
            Stmt::Break { .. } => {
                let mut l = self
                    .loops
                    .pop()
                    .expect("the checker allows `break` only in a loop");
                self.jump_to(&mut l.exit, Vec::new());
                self.loops.push(l);
            }
            Stmt::Continue { span } => {
                let mut l = self
                    .loops
                    .pop()
                    .expect("the checker allows `continue` only in a loop");
                match &mut l.next {
                    Some(next) => self.jump_to(next, Vec::new()),
                    None => self.back_edge(l.header, &l.assigned, *span),
                }
                self.loops.push(l);
            }
            Stmt::Return { value, span } => {
                let v = match value {
                    Some(v) => self.expr(*v),
                    None => self.value(Op::Const(Const::Unit), Kind::Unit, *span),
                };
                self.ret(v);
            }
            Stmt::Expr { expr, .. } => {
                self.expr(*expr);
            }
            Stmt::For {
                name, iter, body, ..
            } => self.for_loop(name, *iter, body),
            Stmt::Match {
                scrut, arms, span, ..
            } => {
                let arms: Vec<_> = arms
                    .iter()
                    .map(|a| (&a.pat, ArmBody::Block(&a.body)))
                    .collect();
                self.match_on(*scrut, &arms, None, *span);
            }
            Stmt::Select { select, .. } => {
                self.select(select, None, |l, b| {
                    l.block(b);
                    l.cur.is_some().then(Vec::new)
                });
            }
            Stmt::Consume { .. } | Stmt::Lemma { .. } => {}
        }
    }

    /// A `select` statement or value (plan 095), as `Gen::select` in `src/compile.rs`
    /// compiles it: the operands of every arm in written order, a step, the `Select`, and
    /// the number of the arm it took (`Selected`); then, for each arm in order, a test of
    /// that number, the arm's name, and its body. `body` lowers an arm's body and gives
    /// the values the arm passes on (its value, for a `select` used as a value), or
    /// `None` when no path reaches the body's end. A `wait` arm starts with a step and a
    /// `Wait`, which reads the result of the task the `Select` found finished. After the
    /// arms come the stops of the `send` arms whose channel is closed. Returns the value
    /// of a `select` value.
    fn select<B>(
        &mut self,
        s: &'a ast::Select<B>,
        value: Option<Kind>,
        mut body: impl FnMut(&mut Self, &'a B) -> Option<Vec<Val>>,
    ) -> Option<Val> {
        let span = s.kw;
        let i64 = Kind::Int(IntKind::I64);
        // The operations, each with the span of its call and the kind of its result.
        let mut arms = Vec::new();
        let mut spans = Vec::new();
        let mut results = Vec::new();
        let mut last = (SelectLast::None, None);
        // Each written arm: its place among the operations, or `None` for `after` and
        // `otherwise`, and its span.
        let mut heads: Vec<(Option<usize>, Span)> = Vec::new();
        for arm in &s.arms {
            match arm.on {
                ast::SelectOn::Call(call) => {
                    let (ExprKind::Call { args, .. }, Res::Call(func)) =
                        (&self.ex(call).kind, &self.ann.res[call.0 as usize])
                    else {
                        self.bug("an arm of a `select` the checker did not resolve");
                    };
                    let cspan = self.ex(call).span;
                    let mut vals = Vec::with_capacity(args.len());
                    for &a in args {
                        vals.push(self.expr(a));
                    }
                    let arm = match (self.ws.call_kind(*func), &vals[..]) {
                        (CallKind::Channel(ChannelOp::Receive), &[chan]) => {
                            SelectArm::Receive { chan }
                        }
                        (CallKind::Channel(ChannelOp::Send), &[chan, v]) => SelectArm::Send {
                            chan,
                            value: self.boxed(v, cspan),
                        },
                        (CallKind::Wait, &[task]) => SelectArm::Wait { task },
                        (CallKind::NetSelect(crate::compile::NetSelectOp::Accept), &[sock]) => {
                            SelectArm::NetAccept { sock }
                        }
                        (CallKind::NetSelect(crate::compile::NetSelectOp::Read), &[sock, max]) => {
                            SelectArm::NetRead {
                                sock,
                                max: self.boxed(max, cspan),
                            }
                        }
                        (
                            CallKind::NetSelect(crate::compile::NetSelectOp::UdpRecv),
                            &[sock, max],
                        ) => SelectArm::UdpRecv {
                            sock,
                            max: self.boxed(max, cspan),
                        },
                        // `SEL001`.
                        _ => self.bug(
                            "an arm of a `select` that is no `receive`, `send`, `wait`, `net_accept`, `net_read`, or `udp_recv`",
                        ),
                    };
                    heads.push((Some(arms.len()), cspan));
                    arms.push(arm);
                    spans.push(cspan);
                    results.push(self.kind(call));
                }
                ast::SelectOn::After(ms) => {
                    let ms = self.expr(ms);
                    last = (SelectLast::After(ms), Some(arm.span));
                    heads.push((None, arm.span));
                }
                ast::SelectOn::Otherwise => {
                    last = (SelectLast::Otherwise, Some(arm.span));
                    heads.push((None, arm.span));
                }
            }
        }
        let operations = arms.len();
        self.emit(Op::Step, None, span);
        let op = Op::Select {
            arms: arms.clone().into(),
            last: last.0,
            at: spans.iter().copied().chain(last.1).collect(),
        };
        let got = self.value(op, Kind::Value, span);
        let number = self.value(Op::Selected, i64, span);
        let mut end = Join {
            vars: self.vars.len(),
            extra: value.into_iter().collect(),
            edges: Vec::new(),
        };
        let before = self.snapshot(self.vars.len());
        // Goes on at a block for the arm when `number` is `n`, and leaves the block for
        // the other numbers as the one to go on from after the arm.
        let test = |l: &mut Self, n: i64, at: Span| -> usize {
            let k = l.value(Op::Const(Const::Int(n)), i64, at);
            let eq = Op::Compare {
                kind: i64,
                rel: Rel::Eq,
                a: number,
                b: k,
            };
            let hit = l.value(eq, Kind::Bool, at);
            let (then, els) = l.branch(hit);
            l.enter(then);
            els
        };
        for (arm, &(operation, at)) in s.arms.iter().zip(&heads) {
            let els = test(self, operation.unwrap_or(operations) as i64, at);
            let name = arm.bind.as_ref().filter(|n| &*n.text != "_");
            let bound = match operation.map(|k| (arms[k], results[k])) {
                Some((
                    SelectArm::Receive { .. }
                    | SelectArm::NetAccept { .. }
                    | SelectArm::NetRead { .. }
                    | SelectArm::UdpRecv { .. },
                    kind,
                )) => Some((kind, got)),
                Some((SelectArm::Wait { task }, kind)) => {
                    self.emit(Op::Step, None, at);
                    Some((kind, self.value(Op::Wait { task }, kind, at)))
                }
                Some((SelectArm::Send { .. }, _)) | None => None,
            };
            if let (Some(n), Some((kind, value))) = (name, bound) {
                self.vars.push(Var {
                    name: n.text.to_string(),
                    kind,
                    value,
                });
            }
            if let Some(extra) = body(self, &arm.body) {
                self.jump_to(&mut end, extra);
            }
            self.restore(&before);
            self.enter(els);
        }
        for (place, arm) in arms.iter().enumerate() {
            if matches!(arm, SelectArm::Send { .. }) {
                let at = spans[place];
                let els = test(self, crate::compile::select_closed(operations, place), at);
                self.end(End::Stop {
                    message: crate::channel::SEND_CLOSED.into(),
                    span: at,
                });
                self.enter(els);
            }
        }
        // `Select` gives one of the numbers tested above.
        self.end(End::Stop {
            message: NO_SELECT_ARM.into(),
            span,
        });
        self.restore(&before);
        self.finish(end).first().copied()
    }

    /// The span the bytecode gives an overflow in `target = value` when it is not the
    /// span of the `+`. For `x = x + -k` on an `I64`, the checker gives the literal `k`
    /// no type, so the bytecode compiler does not use its typed instructions for the
    /// expression (`lowerable` in `src/compile.rs`). It then merges the stack form into
    /// `AddLocal`, whose overflow error reports the span of `x`.
    fn add_local_span(&self, target: &str, value: ExprId) -> Option<Span> {
        let ExprKind::Binary(BinOp::Add, l, r) = &self.ex(value).kind else {
            return None;
        };
        let ExprKind::Name(n) = &self.ex(*l).kind else {
            return None;
        };
        let ExprKind::Unary(UnOp::Neg, k) = &self.ex(*r).kind else {
            return None;
        };
        let i64 = Ty::Int(IntKind::I64);
        let fused = *n.text == *target
            && matches!(self.ex(*k).kind, ExprKind::Int(_))
            && *self.ty(value) == i64
            && *self.ty(*k) != i64;
        fused.then_some(self.ex(*l).span)
    }

    fn if_stmt(&mut self, cond: ExprId, then: &'a ast::Block, els: Option<&'a ast::Else>) {
        let c = self.expr(cond);
        let mut join = Join {
            vars: self.vars.len(),
            extra: Vec::new(),
            edges: Vec::new(),
        };
        let before = self.snapshot(self.vars.len());
        match els {
            None => {
                // The false side goes straight to the join.
                self.branch_to(c, &mut join, 1, Vec::new());
                self.block(then);
                if self.cur.is_some() {
                    self.jump_to(&mut join, Vec::new());
                }
            }
            Some(e) => {
                let (t, f) = self.branch(c);
                self.enter(t);
                self.block(then);
                if self.cur.is_some() {
                    self.jump_to(&mut join, Vec::new());
                }
                self.restore(&before);
                self.enter(f);
                match e {
                    ast::Else::Block(b) => self.block(b),
                    ast::Else::If(s) => self.stmt(s),
                }
                if self.cur.is_some() {
                    self.jump_to(&mut join, Vec::new());
                }
            }
        }
        self.restore(&before);
        self.finish(join);
    }

    /// `while cond { body }`. The header tests the condition; the variables the condition
    /// or the body assigns (including via value blocks or `inout` calls) are its
    /// parameters. The jump back from the end of the body and from each `continue` counts
    /// a step, as the bytecode's backward jump does.
    fn while_loop(&mut self, cond: ExprId, body: &'a ast::Block) {
        let assigned = self.assigned_in(body, Some(self.ex(cond).span));
        let header = self.new_block();
        let args: Vec<Val> = assigned.iter().map(|&i| self.vars[i].value).collect();
        self.end(End::Jump(Target {
            block: BlockId(header as u32),
            args,
        }));
        self.enter(header);
        for &i in &assigned {
            let p = self.new_val(self.vars[i].kind);
            self.blocks[header].params.push(p);
            self.vars[i].value = p;
        }
        let span = self.ex(cond).span;
        let c = self.expr(cond);
        let mut exit = Join {
            vars: self.vars.len(),
            extra: Vec::new(),
            edges: Vec::new(),
        };
        let at_header = self.snapshot(self.vars.len());
        self.branch_to(c, &mut exit, 1, Vec::new());
        self.loops.push(Loop {
            header,
            assigned: assigned.clone(),
            exit,
            next: None,
        });
        self.block(body);
        if self.cur.is_some() {
            self.back_edge(header, &assigned, span);
        }
        let l = self.loops.pop().expect("pushed above");
        self.restore(&at_header);
        self.finish(l.exit);
    }

    /// `for name in iter { body }`, as the bytecode compiles it: the list is evaluated
    /// once and held, and an index goes from 0 while it is below the list's length,
    /// read again before each element. The end of the body and each `continue` go to
    /// the step to the next element, which counts a step on its jump back. A loop over a
    /// `list_range` call makes no list: the index goes from the range's start to its end,
    /// and is the element.
    fn for_loop(&mut self, name: &'a ast::Ident, iter: ExprId, body: &'a ast::Block) {
        let span = self.ex(iter).span;
        let item = match self.ty(iter) {
            Ty::List(t) => self.kind_of_type(t),
            // `TYP008`.
            other => self.bug(format!("a `for` over {other:?}")),
        };
        let i64 = Kind::Int(IntKind::I64);
        let range = range_bounds(self.f, self.ann, |id| self.ws.call_kind(id), iter);
        let (first, over) = if let Some([start, end]) = range {
            let start = self.expr(start);
            let end = self.expr(end);
            self.emit(Op::Step, None, span);
            (start, Over::Range { end })
        } else {
            let list = self.expr(iter);
            let zero = self.value(Op::Const(Const::Int(0)), i64, span);
            (zero, Over::List(list))
        };
        let outer = self.vars.len();
        // A name no program can write, so `lookup` never finds it.
        self.vars.push(Var {
            name: "$index".into(),
            kind: i64,
            value: first,
        });
        let mut assigned = self.assigned_in(body, None);
        assigned.push(outer);
        let header = self.new_block();
        let args: Vec<Val> = assigned.iter().map(|&i| self.vars[i].value).collect();
        self.end(End::Jump(Target {
            block: BlockId(header as u32),
            args,
        }));
        self.enter(header);
        for &i in &assigned {
            let p = self.new_val(self.vars[i].kind);
            self.blocks[header].params.push(p);
            self.vars[i].value = p;
        }
        let index = self.vars[outer].value;
        let end = match over {
            Over::Range { end } => end,
            Over::List(list) => self.value(Op::ListLen { list }, i64, span),
        };
        let more = self.value(
            Op::Compare {
                kind: i64,
                rel: Rel::Lt,
                a: index,
                b: end,
            },
            Kind::Bool,
            span,
        );
        let mut exit = Join {
            vars: outer,
            extra: Vec::new(),
            edges: Vec::new(),
        };
        let at_header = self.snapshot(self.vars.len());
        self.branch_to(more, &mut exit, 1, Vec::new());
        let element = match over {
            Over::Range { .. } => index,
            Over::List(list) => self.list_item(list, index, item, name.span),
        };
        let next = Join {
            vars: self.vars.len(),
            extra: Vec::new(),
            edges: Vec::new(),
        };
        if &*name.text != "_" {
            self.vars.push(Var {
                name: name.text.to_string(),
                kind: item,
                value: element,
            });
        }
        self.loops.push(Loop {
            header,
            assigned: assigned.clone(),
            exit,
            next: Some(next),
        });
        self.block(body);
        let mut l = self.loops.pop().expect("pushed above");
        let mut next = l.next.take().expect("set above");
        if self.cur.is_some() {
            self.jump_to(&mut next, Vec::new());
        }
        self.finish(next);
        if self.cur.is_some() {
            let one = self.value(Op::Const(Const::Int(1)), i64, span);
            let index = self.vars[outer].value;
            // The header found the index below a number of its own kind, so one more
            // fits. The engine does not read the addition: its span is the empty one
            // where the list's expression starts, which no site has, and `prove::mark`
            // leaves the flag of such an instruction as it is.
            let after = self.value(
                Op::IntArith {
                    kind: IntKind::I64,
                    op: Arith::Add,
                    a: index,
                    b: one,
                    proved: Proved {
                        overflow: true,
                        ..Proved::NONE
                    },
                },
                i64,
                Span {
                    start: span.start,
                    end: span.start,
                },
            );
            self.vars[outer].value = after;
            self.back_edge(header, &assigned, span);
        }
        self.restore(&at_header);
        self.finish(l.exit);
        self.vars.truncate(outer);
    }

    /// Counts a step and jumps back to the loop's header.
    fn back_edge(&mut self, header: usize, assigned: &[usize], span: Span) {
        self.emit(Op::Step, None, span);
        let args = assigned.iter().map(|&i| self.vars[i].value).collect();
        self.end(End::Jump(Target {
            block: BlockId(header as u32),
            args,
        }));
    }

    /// The variables in scope that `body` (and optionally `extra_span`, such as a `while`
    /// condition) assigns, at any depth, in scope order. A variable that the body
    /// declares again is its own.
    fn assigned_in(&self, body: &ast::Block, extra_span: Option<Span>) -> Vec<usize> {
        fn scan_block<'b>(
            l: &Lowerer,
            b: &'b ast::Block,
            declared: &mut Vec<&'b str>,
            out: &mut BTreeSet<usize>,
        ) {
            let mark = declared.len();
            for s in &b.stmts {
                scan_stmt(l, s, declared, out);
            }
            declared.truncate(mark);
        }
        fn scan_stmt<'b>(
            l: &Lowerer,
            s: &'b Stmt,
            declared: &mut Vec<&'b str>,
            out: &mut BTreeSet<usize>,
        ) {
            match s {
                Stmt::Let { name, .. } => declared.push(&name.text),
                Stmt::Assign { target, .. } => {
                    if !declared.contains(&&*target.text)
                        && let Some(i) = l.lookup(&target.text)
                    {
                        out.insert(i);
                    }
                }
                Stmt::If { then, els, .. } => {
                    scan_block(l, then, declared, out);
                    match els.as_deref() {
                        Some(ast::Else::Block(b)) => scan_block(l, b, declared, out),
                        Some(ast::Else::If(s)) => scan_stmt(l, s, declared, out),
                        None => {}
                    }
                }
                Stmt::While { body, .. } | Stmt::For { body, .. } => {
                    scan_block(l, body, declared, out)
                }
                Stmt::Match { arms, .. } => {
                    for a in arms {
                        scan_block(l, &a.body, declared, out);
                    }
                }
                Stmt::Select { select, .. } => {
                    for a in &select.arms {
                        scan_block(l, &a.body, declared, out);
                    }
                }
                Stmt::Break { .. }
                | Stmt::Continue { .. }
                | Stmt::Return { .. }
                | Stmt::Expr { .. }
                | Stmt::Consume { .. }
                | Stmt::Lemma { .. } => {}
            }
        }
        let mut out = BTreeSet::new();
        scan_block(self, body, &mut Vec::new(), &mut out);
        // A value block inside an expression of the body can assign too. No name is
        // declared twice while in scope (`NAM006`), so a name it assigns that is in scope
        // here is that variable.
        let within = |s: Span| {
            (body.span.start <= s.start && s.end <= body.span.end)
                || extra_span.is_some_and(|r| r.start <= s.start && s.end <= r.end)
        };
        for &(span, b) in self.source.value_blocks.iter() {
            if within(span) {
                scan_block(self, b, &mut Vec::new(), &mut out);
            }
        }
        // Any `inout` argument of a call inside the loop body mutates that outer local.
        for e in &self.f.exprs {
            if within(e.span)
                && !within_any(e.span, &self.source.erased_lemmas)
                && let ExprKind::Call {
                    args, inout_args, ..
                } = &e.kind
            {
                for &idx in inout_args {
                    if let Some(&arg_id) = args.get(idx as usize)
                        && let ExprKind::Name(n) = &self.f.exprs[arg_id.0 as usize].kind
                        && let Some(i) = self.lookup(&n.text)
                    {
                        out.insert(i);
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    fn expr(&mut self, id: ExprId) -> Val {
        let kind = self.kind(id);
        let e = self.ex(id);
        let span = e.span;
        match &e.kind {
            ExprKind::Int(v) => {
                if !matches!(kind, Kind::Int(_)) {
                    self.bug("an integer literal whose type is not an integer type");
                }
                self.value(Op::Const(Const::Int(*v as i64)), kind, span)
            }
            ExprKind::Float(v) => self.value(Op::Const(Const::F64(*v)), kind, span),
            ExprKind::Bool(b) => self.value(Op::Const(Const::Bool(*b)), kind, span),
            ExprKind::Unit => self.value(Op::Const(Const::Unit), kind, span),
            ExprKind::Name(n) => match &self.ann.res[id.0 as usize] {
                Res::Variant(tag) => self.make_variant(id, *tag, Vec::new(), span),
                Res::FuncRef(func) => self.func_ref(*func, span),
                _ => {
                    let i = self.local(&n.text);
                    self.vars[i].value
                }
            },
            ExprKind::Call { args, .. } => self.call(id, args, kind, span),
            ExprKind::If(c, a, b) => self.if_value(*c, *a, *b, kind),
            ExprKind::Block(..) => self
                .arm_value(id)
                .unwrap_or_else(|| self.bug("a block that never ends where a value is used")),
            ExprKind::Unary(UnOp::BitNot, x) => {
                let Kind::Int(k) = kind else {
                    // `TYP008`.
                    self.bug("`~` of a value that is not an integer");
                };
                let a = self.expr(*x);
                self.value(Op::IntNot { kind: k, a }, kind, span)
            }
            ExprKind::Unary(UnOp::Neg, x) => match (&self.ex(*x).kind, kind) {
                // The bytecode compiler folds a negated literal, so it never overflows.
                (ExprKind::Int(v), Kind::Int(_)) => {
                    let c = (*v as i128).wrapping_neg() as i64;
                    self.value(Op::Const(Const::Int(c)), kind, span)
                }
                (ExprKind::Float(v), Kind::F64) => {
                    self.value(Op::Const(Const::F64(-v)), kind, span)
                }
                (_, Kind::Int(k)) => {
                    let a = self.expr(*x);
                    self.value(
                        Op::IntNeg {
                            kind: k,
                            a,
                            proved: false,
                        },
                        kind,
                        span,
                    )
                }
                (_, Kind::F64) => {
                    let a = self.expr(*x);
                    self.value(Op::F64Neg { a }, kind, span)
                }
                // `TYP008`.
                _ => self.bug("`-` of a value that is not a number"),
            },
            ExprKind::Unary(UnOp::Not, x) => {
                let a = self.expr(*x);
                self.value(Op::Not { a }, kind, span)
            }
            ExprKind::Binary(op, l, r) => self.binary(*op, *l, *r, kind, span),
            ExprKind::Text(t) => self.const_value(Value::text(t), span),
            ExprKind::Format(parts) => {
                if parts.is_empty() {
                    return self.const_value(Value::text(""), span);
                }
                let mut acc: Option<Val> = None;
                for part in parts {
                    let piece = match part {
                        FormatPart::Literal(s) => self.const_value(Value::text(s), span),
                        FormatPart::Expr(sub) => {
                            let sspan = self.ex(*sub).span;
                            let v = self.expr(*sub);
                            let syms = self.ann.format_syms;
                            match self.ty(*sub) {
                                Ty::Text => v,
                                Ty::Bool => {
                                    let (t_block, f_block) = self.branch(v);
                                    let mut join = Join {
                                        vars: self.vars.len(),
                                        extra: vec![Kind::Value],
                                        edges: Vec::new(),
                                    };
                                    let before = self.snapshot(self.vars.len());
                                    self.enter(t_block);
                                    let tv = self.const_value(Value::text("true"), sspan);
                                    self.jump_to(&mut join, vec![tv]);
                                    self.restore(&before);
                                    self.enter(f_block);
                                    let fv = self.const_value(Value::text("false"), sspan);
                                    self.jump_to(&mut join, vec![fv]);
                                    self.restore(&before);
                                    self.finish(join)[0]
                                }
                                Ty::Int(IntKind::I64) => {
                                    let func = syms.text_of_int.expect("text_of_int resolved");
                                    self.call_format_extern(func, v, Kind::Value, sspan)
                                }
                                Ty::Int(k @ (IntKind::U8 | IntKind::I32 | IntKind::U32)) => {
                                    let widen = match k {
                                        IntKind::U8 => syms.int_of_u8,
                                        IntKind::I32 => syms.int_of_i32,
                                        IntKind::U32 => syms.int_of_u32,
                                        _ => None,
                                    }
                                    .expect("widen helper resolved");
                                    let fmt = syms.text_of_int.expect("text_of_int resolved");
                                    let wide = self.call_format_extern(
                                        widen,
                                        v,
                                        Kind::Int(IntKind::I64),
                                        sspan,
                                    );
                                    self.call_format_extern(fmt, wide, Kind::Value, sspan)
                                }
                                Ty::F64 => {
                                    let func = syms.text_of_f64.expect("text_of_f64 resolved");
                                    self.call_format_extern(func, v, Kind::Value, sspan)
                                }
                                other => self.bug(format!("unsupported format type {other:?}")),
                            }
                        }
                    };
                    acc = Some(match acc {
                        None => piece,
                        Some(prev) => {
                            self.value(Op::Concat { a: prev, b: piece }, Kind::Value, span)
                        }
                    });
                }
                acc.expect("non-empty format parts")
            }
            ExprKind::Bytes(b) => {
                self.const_value(Value::Bytes(crate::value::Bytes::from_slice(b)), span)
            }
            ExprKind::Byte(b) => self.value(Op::Const(Const::Int(i64::from(*b))), kind, span),
            ExprKind::List(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for &i in items {
                    let v = self.expr(i);
                    vals.push(self.boxed(v, span));
                }
                self.value(Op::MakeList { items: vals }, kind, span)
            }
            ExprKind::Index(base, index) if *self.ty(*base) == Ty::Bytes => {
                let bytes = self.expr(*base);
                let index = self.expr(*index);
                self.value(Op::BytesGet { bytes, index }, kind, span)
            }
            ExprKind::Index(base, index) => {
                let list = self.expr(*base);
                let index = self.expr(*index);
                self.list_item(list, index, kind, span)
            }
            ExprKind::Field(base, name) => match &self.ann.res[id.0 as usize] {
                Res::Variant(tag) => self.make_variant(id, *tag, Vec::new(), span),
                Res::NominalValue => self.expr(*base),
                Res::Field(index) => self.field(id, *base, *index, kind, span),
                Res::FuncRef(func) => self.func_ref(*func, span),
                _ => self.bug(format!("`.{}` that the checker did not resolve", name.text)),
            },
            ExprKind::Record { fields, base, .. } => {
                let Res::Record(order, total) = &self.ann.res[id.0 as usize] else {
                    self.bug("a record literal the checker did not resolve");
                };
                match base {
                    Some(b) => self.update_record(*b, fields, order, span),
                    None => self.make_record(fields, order, *total, span),
                }
            }
            ExprKind::Match(scrut, arms) => {
                let arms: Vec<_> = arms.iter().map(|(p, e)| (p, ArmBody::Value(*e))).collect();
                self.match_on(*scrut, &arms, Some(kind), span)
                    .expect("a `match` value gives a value")
            }
            ExprKind::Lambda(l) => self.lambda(id, l, span),
            ExprKind::Try(inner) => self.try_value(*inner, kind, span),
            ExprKind::Spawn(call) => self.spawn(*call, span),
            ExprKind::Select(s) => self
                .select(s, Some(kind), |l, e| l.arm_value(*e).map(|v| vec![v]))
                .unwrap_or_else(|| self.bug("a `select` value whose every arm never ends")),
        }
    }

    /// The case `tag` with `values`, already owned. An `Err` made here starts the run's
    /// last `Err` path, as `emit_call` in `src/compile.rs` does: tag 1 is `Err` only in a
    /// `Result`.
    fn make_variant(&mut self, id: ExprId, tag: u16, values: Vec<Val>, span: Span) -> Val {
        let v = self.value(Op::MakeVariant { tag, values }, Kind::Value, span);
        if tag == 1 && matches!(self.ty(id), Ty::Result(..)) {
            self.emit(Op::ErrMade { a: v }, None, span);
        }
        v
    }

    /// `base.f`, field `index` of a record. The field is moved out where the bytecode
    /// moves it (`TakeField`) when no other variable holds the same record: in the
    /// typed form two names can hold one value without a second reference, and the
    /// bytecode's analysis looks only at the name it reads.
    fn field(&mut self, id: ExprId, base: ExprId, index: u16, kind: Kind, span: Span) -> Val {
        let taken = match &self.ex(base).kind {
            ExprKind::Name(n) if self.field_takes.contains(&id) && may_hold_list(self.ty(id)) => {
                self.lookup(&n.text).map(|i| self.vars[i].value)
            }
            _ => None,
        };
        let alone = |v: Val| self.vars.iter().filter(|var| var.value == v).count() == 1;
        let v = match taken {
            Some(record) if alone(record) => {
                self.value(Op::TakeField { record, index }, Kind::Value, span)
            }
            _ => {
                let record = self.expr(base);
                if kind != Kind::Value {
                    return self.value(Op::FieldNumber { record, index }, kind, span);
                }
                self.value(Op::Field { record, index }, Kind::Value, span)
            }
        };
        self.unboxed(v, kind, span)
    }

    /// A record literal without a base: the fields in written order, then the record in
    /// declaration order.
    fn make_record(
        &mut self,
        fields: &[(ast::Ident, ExprId)],
        order: &[u16],
        total: u16,
        span: Span,
    ) -> Val {
        let mut slots: Vec<Option<Val>> = vec![None; total as usize];
        for ((_, e), &decl) in fields.iter().zip(order) {
            let v = self.expr(*e);
            slots[decl as usize] = Some(self.boxed(v, span));
        }
        let fields = slots
            .into_iter()
            .collect::<Option<Vec<Val>>>()
            // `TYP006`.
            .unwrap_or_else(|| self.bug("a record literal without every field"));
        self.value(Op::MakeRecord { fields }, Kind::Value, span)
    }

    /// `T { ..base, f: v }`: the record to copy first, or last when it is a plain local
    /// (`liveness::record_base_last`, which the bytecode compiler follows), then the
    /// written fields in written order.
    fn update_record(
        &mut self,
        base: ExprId,
        fields: &[(ast::Ident, ExprId)],
        order: &[u16],
        span: Span,
    ) -> Val {
        let last = crate::liveness::record_base_last(self.f, self.ann, base, fields);
        let first = if last { None } else { Some(self.expr(base)) };
        // A number goes to the update as it is: the update boxes it into its field.
        let values: Vec<Val> = fields.iter().map(|(_, e)| self.expr(*e)).collect();
        let base = match first {
            Some(b) => b,
            None => self.expr(base),
        };
        self.value(
            Op::UpdateRecord {
                base,
                values,
                positions: order.into(),
            },
            Kind::Value,
            span,
        )
    }

    /// `inner?`, as the bytecode compiles it: on tag 0 (`Ok` or `Some`) its value; on the
    /// other tag, the `?` passes an `Err` at its own position, the last character, and
    /// the function returns the value through its `ensures` checks.
    fn try_value(&mut self, inner: ExprId, kind: Kind, span: Span) -> Val {
        let v = self.expr(inner);
        let ok = self.value(Op::TagIs { a: v, tag: 0 }, Kind::Bool, span);
        let (then, els) = self.branch(ok);
        self.enter(els);
        if matches!(self.ty(inner), Ty::Result(..)) {
            let question = Span::new(span.end.saturating_sub(1) as usize, span.end as usize);
            self.emit(Op::ErrPassed { a: v }, None, question);
        }
        self.ret(v);
        self.enter(then);
        self.path_kind(Scrut::Value(v), &[0], kind, span)
    }

    /// A `match` statement or value, as `match_stmt` and `match_expr` in
    /// `src/compile.rs` compile it: the scrutinee once, then each arm's tests, outer case
    /// first, its bindings, and its body. A failed test goes to the next arm. The last arm
    /// has no tests: the checker refuses a `match` that leaves a value out, and one it
    /// cannot decide (`MAT006`), so every value that comes to the last arm matches it.
    /// Bytecode keeps those tests and stops after them. Returns the value of a `match`
    /// value.
    fn match_on(
        &mut self,
        scrut: ExprId,
        arms: &[(&'a Pattern, ArmBody<'a>)],
        value: Option<Kind>,
        span: Span,
    ) -> Option<Val> {
        let s = match self.received(scrut, arms) {
            Some(s) => s,
            None => Scrut::Value(self.expr(scrut)),
        };
        let mut end = Join {
            vars: self.vars.len(),
            extra: value.into_iter().collect(),
            edges: Vec::new(),
        };
        let before = self.snapshot(self.vars.len());
        for (i, (pat, body)) in arms.iter().enumerate() {
            if self.cur.is_none() {
                // An earlier arm matches every value.
                break;
            }
            let mut fails = Join {
                vars: self.vars.len(),
                extra: Vec::new(),
                edges: Vec::new(),
            };
            if i + 1 < arms.len() {
                self.pattern_tests(pat, s, &mut Vec::new(), &mut fails);
            }
            self.pattern_binds(pat, s, &mut Vec::new());
            match body {
                ArmBody::Block(b) => {
                    self.block(b);
                    if self.cur.is_some() {
                        self.jump_to(&mut end, Vec::new());
                    }
                }
                ArmBody::Value(e) => {
                    if let Some(v) = self.arm_value(*e) {
                        self.jump_to(&mut end, vec![v]);
                    }
                }
            }
            self.restore(&before);
            self.finish(fails);
        }
        if self.cur.is_some() {
            self.end(End::Stop {
                message: NO_ARM.into(),
                span,
            });
        }
        self.restore(&before);
        self.finish(end).first().copied()
    }

    /// The scrutinee of a `match` on `receive<T>(c)` whose patterns only test its case and
    /// read the value of `Some` (no pattern names the `Option` itself), received without
    /// an `Option` (`Op::Receive`): the channel, then a step and the operation, as `call`
    /// lowers a `receive`. `None` for any other `match`.
    fn received(&mut self, scrut: ExprId, arms: &[(&'a Pattern, ArmBody<'a>)]) -> Option<Scrut> {
        let e = self.ex(scrut);
        let (ExprKind::Call { args, .. }, Res::Call(func)) =
            (&e.kind, &self.ann.res[scrut.0 as usize])
        else {
            return None;
        };
        fn names_whole(p: &Pattern) -> bool {
            match &p.kind {
                PatKind::Bind(_) => true,
                PatKind::Or(alts) => alts.iter().any(names_whole),
                _ => false,
            }
        }
        let (&[chan], span) = (&args[..], e.span) else {
            return None;
        };
        if self.ws.call_kind(*func) != CallKind::Channel(ChannelOp::Receive)
            || arms.iter().any(|(p, _)| names_whole(p))
        {
            return None;
        }
        let chan = self.expr(chan);
        self.emit(Op::Step, None, span);
        let value = self.value(Op::Receive { chan }, Kind::Value, span);
        let found = self.value(Op::Received, Kind::Bool, span);
        Some(Scrut::Received { found, value })
    }

    /// The value at `path` inside the scrutinee `s`: each step reads one value of a case,
    /// from `s` again each time, as `load_path` in `src/compile.rs` does. The first step
    /// into a value received without an `Option` is the value itself.
    fn path_value(&mut self, s: Scrut, path: &[u16], span: Span) -> Val {
        let (mut v, path) = match (s, path) {
            (Scrut::Value(v), _) => (v, path),
            (Scrut::Received { value, .. }, [0, rest @ ..]) => (value, rest),
            (Scrut::Received { .. }, _) => self.bug("a path into a received value not in `Some`"),
        };
        for &index in path {
            v = self.value(Op::Payload { a: v, index }, Kind::Value, span);
        }
        v
    }

    /// The value at `path` inside the scrutinee `s`, of kind `kind`: the last step reads a
    /// number, `Bool`, or `Unit` as itself (`PayloadNumber`). With an empty path, the
    /// scrutinee itself, unboxed to `kind`.
    fn path_kind(&mut self, s: Scrut, path: &[u16], kind: Kind, span: Span) -> Val {
        match path.split_last() {
            Some((_, [])) if matches!(s, Scrut::Received { .. }) => {
                let v = self.path_value(s, path, span);
                self.unboxed(v, kind, span)
            }
            Some((&index, outer)) if kind != Kind::Value => {
                let a = self.path_value(s, outer, span);
                self.value(Op::PayloadNumber { a, index }, kind, span)
            }
            _ => {
                let v = self.path_value(s, path, span);
                // A scrutinee that is a number is not boxed.
                if self.kinds[v.0 as usize] == kind {
                    return v;
                }
                self.unboxed(v, kind, span)
            }
        }
    }

    /// The tests of `pat` on the value at `path`, outer cases first, in the order of
    /// `pattern_tests` in `src/compile.rs`. Each failed test goes to `fails`.
    fn pattern_tests(&mut self, pat: &'a Pattern, s: Scrut, path: &mut Vec<u16>, fails: &mut Join) {
        let span = pat.span;
        let cond = match &pat.kind {
            PatKind::Wild | PatKind::Bind(_) => return,
            PatKind::Or(alts) => {
                // Each alternative but the last goes to the next one when it fails; the
                // last one fails the whole pattern.
                let Some((last, first)) = alts.split_last() else {
                    self.bug("an empty `|` pattern");
                };
                let mut matched = Join {
                    vars: self.vars.len(),
                    extra: Vec::new(),
                    edges: Vec::new(),
                };
                for alt in first {
                    let mut next = Join {
                        vars: self.vars.len(),
                        extra: Vec::new(),
                        edges: Vec::new(),
                    };
                    self.pattern_tests(alt, s, path, &mut next);
                    self.jump_to(&mut matched, Vec::new());
                    self.finish(next);
                    if self.cur.is_none() {
                        // The alternative matches every value.
                        break;
                    }
                }
                if self.cur.is_some() {
                    self.pattern_tests(last, s, path, fails);
                    self.jump_to(&mut matched, Vec::new());
                }
                self.finish(matched);
                return;
            }
            PatKind::Ctor { args, .. } => {
                let Some(&tag) = self.ann.patterns.get(&span.start) else {
                    self.bug("a case pattern the checker did not resolve");
                };
                let is = match (s, &path[..]) {
                    // `Some` is tag 0 and `None` tag 1.
                    (Scrut::Received { found, .. }, []) => match tag {
                        0 => found,
                        _ => self.value(Op::Not { a: found }, Kind::Bool, span),
                    },
                    _ => {
                        let v = self.path_value(s, path, span);
                        self.value(Op::TagIs { a: v, tag }, Kind::Bool, span)
                    }
                };
                self.branch_to(is, fails, 1, Vec::new());
                for (i, a) in args.iter().enumerate() {
                    path.push(i as u16);
                    self.pattern_tests(a, s, path, fails);
                    path.pop();
                }
                return;
            }
            PatKind::Int { value, negative } => {
                // A `U64` above `i64::MAX` is held as its bit pattern.
                let bits = if *negative {
                    (*value as i128).wrapping_neg() as i64
                } else {
                    *value as i64
                };
                self.literal_test(s, path, Const::Int(bits), Value::Int(bits), span)
            }
            PatKind::Bool(b) => self.literal_test(s, path, Const::Bool(*b), Value::Bool(*b), span),
            PatKind::Text(t) => {
                let v = self.path_value(s, path, span);
                let text = self.const_value(Value::text(t), span);
                self.value(
                    Op::CompareValue {
                        rel: Rel::Eq,
                        a: v,
                        b: text,
                    },
                    Kind::Bool,
                    span,
                )
            }
        };
        self.branch_to(cond, fails, 1, Vec::new());
    }

    /// Whether the value at `path` equals the integer or `Bool` literal: compared as a
    /// number when it is the scrutinee itself, else as an owned value, as the bytecode's
    /// `Eq` compares it.
    fn literal_test(&mut self, s: Scrut, path: &[u16], c: Const, v: Value, span: Span) -> Val {
        if let (Scrut::Value(s), []) = (s, path)
            && self.kinds[s.0 as usize] != Kind::Value
        {
            let kind = self.kinds[s.0 as usize];
            let b = self.value(Op::Const(c), kind, span);
            return self.value(
                Op::Compare {
                    kind,
                    rel: Rel::Eq,
                    a: s,
                    b,
                },
                Kind::Bool,
                span,
            );
        }
        let a = self.path_value(s, path, span);
        let b = self.const_value(v, span);
        self.value(Op::CompareValue { rel: Rel::Eq, a, b }, Kind::Bool, span)
    }

    /// The bindings of `pat`, as `pattern_binds` in `src/compile.rs` makes them: each
    /// name gets the value at its path. A name for the whole scrutinee is the scrutinee
    /// itself.
    fn pattern_binds(&mut self, pat: &'a Pattern, s: Scrut, path: &mut Vec<u16>) {
        match &pat.kind {
            PatKind::Bind(n) => {
                let Some(ty) = self.ann.bindings.get(&n.span.start) else {
                    self.bug(format!(
                        "the binding `{}` the checker did not resolve",
                        n.text
                    ));
                };
                let kind = self.kind_of_type(ty);
                let v = self.path_kind(s, path, kind, n.span);
                self.vars.push(Var {
                    name: n.text.to_string(),
                    kind,
                    value: v,
                });
            }
            PatKind::Ctor { args, .. } => {
                for (i, a) in args.iter().enumerate() {
                    path.push(i as u16);
                    self.pattern_binds(a, s, path);
                    path.pop();
                }
            }
            _ => {}
        }
    }

    /// Defines a copy of the constant `v`, kept once in `Func::values`.
    fn const_value(&mut self, v: Value, span: Span) -> Val {
        let i = match self.values.iter().position(|x| *x == v) {
            Some(i) => i,
            None => {
                self.values.push(v);
                self.values.len() - 1
            }
        };
        self.value(Op::ConstValue(i as u32), Kind::Value, span)
    }

    /// A call: the arguments left to right, a step, then the call, as in the bytecode.
    fn call(&mut self, id: ExprId, args: &[ExprId], kind: Kind, span: Span) -> Val {
        let func = match &self.ann.res[id.0 as usize] {
            Res::Call(func) => *func,
            Res::CallValue => {
                let ExprKind::Call { callee, .. } = &self.ex(id).kind else {
                    unreachable!("a call of a function value is a call");
                };
                return self.call_value(*callee, args, kind, span);
            }
            Res::Variant(tag) => {
                let tag = *tag;
                let mut vals = Vec::with_capacity(args.len());
                for &a in args {
                    let v = self.expr(a);
                    vals.push(self.boxed(v, span));
                }
                return self.make_variant(id, tag, vals, span);
            }
            Res::Refine(range) => {
                let range = *range;
                let x = self.expr(args[0]);
                let kind = self.kind(args[0]);
                let mut join = Join {
                    vars: self.vars.len(),
                    extra: vec![Kind::Value],
                    edges: Vec::new(),
                };
                let none = self.make_variant(id, 1, Vec::new(), span);
                for (rel, limit) in [(Rel::Ge, range.lo), (Rel::Le, range.hi)] {
                    let b = self.value(Op::Const(Const::Int(limit)), kind, span);
                    let ok = self.value(Op::Compare { kind, rel, a: x, b }, Kind::Bool, span);
                    self.branch_to(ok, &mut join, 1, vec![none]);
                }
                let boxed = self.boxed(x, span);
                let some = self.make_variant(id, 0, vec![boxed], span);
                self.jump_to(&mut join, vec![some]);
                return self.finish(join)[0];
            }
            // A nominal value is the value it wraps.
            Res::Nominal => match args {
                [a] => return self.expr(*a),
                // `TYP002`.
                _ => self.bug("a nominal value of more than one value"),
            },
            _ => self.bug("a call the checker did not resolve"),
        };
        let Some(Iface::Function(sig)) = &self.ws.ifaces[func as usize] else {
            self.bug(format!(
                "a call of `{}`, which is not a function",
                self.ws.qualified_name(func)
            ));
        };
        match self.ws.call_kind(func) {
            CallKind::ListUpdate { set } => return self.list_update(args, set, span),
            CallKind::MapUpdate { get_or, set } => {
                return self.map_update(args, get_or, set, span);
            }
            CallKind::Wait => {
                let [task] = args else {
                    // `TYP002`.
                    self.bug("`wait` with other than one argument");
                };
                let task = self.expr(*task);
                self.emit(Op::Step, None, span);
                return self.value(Op::Wait { task }, kind, span);
            }
            CallKind::Channel(op) => {
                let mut vals = Vec::with_capacity(args.len());
                for &a in args {
                    vals.push(self.expr(a));
                }
                let op = match (op, &vals[..]) {
                    (ChannelOp::Make, &[capacity]) => Op::MakeChannel { capacity },
                    (ChannelOp::Send, &[chan, v]) => {
                        // The value is of the type parameter: owned, as a generic call
                        // passes it.
                        let value = self.boxed(v, span);
                        Op::Channel {
                            op,
                            chan,
                            value: Some(value),
                        }
                    }
                    (ChannelOp::Receive | ChannelOp::Close, &[chan]) => Op::Channel {
                        op,
                        chan,
                        value: None,
                    },
                    // `TYP002`.
                    _ => self.bug("a channel function with another number of arguments"),
                };
                self.emit(Op::Step, None, span);
                return self.value(op, kind, span);
            }
            CallKind::Body | CallKind::Extern | CallKind::NetSelect(_) | CallKind::ListRange => {}
        }
        if !sig.is_extern {
            // A generic function has one typed form, which holds a value of a type
            // parameter as an owned value: a number, `Bool`, or `Unit` the call passes
            // for one is boxed, and one it returns is unboxed.
            let mut vals = Vec::with_capacity(args.len());
            for (&a, (_, t)) in args.iter().zip(&sig.params) {
                let v = self.expr(a);
                vals.push(match kind_of(self.ws, t) {
                    Some(Kind::Value) => self.boxed(v, span),
                    _ => v,
                });
            }
            self.emit(Op::Step, None, span);
            self.add_callee(func);
            let op = Op::Call {
                func,
                args: vals,
                borrows: Borrows::NONE,
                proved: false,
            };
            if !sig.inout.is_empty() {
                let rec = self.value(op, Kind::Value, span);
                let inout = sig.inout.clone();
                for (j, pidx) in inout.into_iter().enumerate() {
                    if let ExprKind::Name(n) = &self.ex(args[pidx as usize]).kind
                        && let Some(vi) = self.lookup(&n.text)
                    {
                        let var_kind = self.vars[vi].kind;
                        let field_idx = (1 + j) as u16;
                        let updated = if var_kind == Kind::Unit {
                            self.value(Op::Const(Const::Unit), Kind::Unit, span)
                        } else if var_kind == Kind::Value {
                            self.value(
                                Op::Field {
                                    record: rec,
                                    index: field_idx,
                                },
                                Kind::Value,
                                span,
                            )
                        } else {
                            self.value(
                                Op::FieldNumber {
                                    record: rec,
                                    index: field_idx,
                                },
                                var_kind,
                                span,
                            )
                        };
                        self.vars[vi].value = updated;
                    }
                }
                return if kind == Kind::Unit {
                    self.value(Op::Const(Const::Unit), Kind::Unit, span)
                } else if kind == Kind::Value {
                    self.value(
                        Op::Field {
                            record: rec,
                            index: 0,
                        },
                        Kind::Value,
                        span,
                    )
                } else {
                    self.value(
                        Op::FieldNumber {
                            record: rec,
                            index: 0,
                        },
                        kind,
                        span,
                    )
                };
            }
            return match kind_of(self.ws, &sig.ret) {
                Some(Kind::Value) => {
                    let v = self.value(op, Kind::Value, span);
                    self.unboxed(v, kind, span)
                }
                _ => self.value(op, kind, span),
            };
        }
        let header = self.ws.headers[func as usize].as_ref();
        if !header.is_some_and(|h| Some(h.module) == self.ws.prelude) && sig.extern_c.is_none() {
            // `EXT001`: only the prelude declares bare `extern` functions.
            self.bug(format!(
                "a call of `{}`, an `extern` function outside the prelude",
                self.ws.qualified_name(func)
            ));
        }
        if let Some(builtin) = header.and_then(|h| Builtin::of(&h.name))
            && sig.effects.0 == 0
        {
            let mut vals = Vec::with_capacity(args.len());
            for &a in args {
                vals.push(self.expr(a));
            }
            self.emit(Op::Step, None, span);
            return self.value(
                Op::CallBuiltin {
                    builtin,
                    args: vals,
                },
                kind,
                span,
            );
        }
        if sig.extern_c.is_none()
            && let Some(v) = self.list_op(header.map(|h| &*h.name), args, span)
        {
            return v;
        }
        // The type arguments the bytecode passes: only those of a function whose type
        // parameter has a bound, such as `list_sort`. The argument and result kinds come
        // from the types of the expressions, which `expr` checks.
        let types: Box<[Ty]> = self.ann.call_types.get(&id.0).cloned().unwrap_or_default();
        // A parameter whose type is a type parameter takes an owned value, which the
        // runtime reads as any type.
        let mut vals = Vec::with_capacity(args.len());
        for (&a, (_, t)) in args.iter().zip(&sig.params) {
            let v = self.expr(a);
            vals.push(match t {
                Ty::Param(_) => self.boxed(v, span),
                _ => v,
            });
        }
        self.emit(Op::Step, None, span);
        if !self.externs.iter().any(|c| c.symbol == func) {
            self.externs.push(Callee {
                symbol: func,
                name: self.ws.qualified_name(func).into(),
            });
        }
        let (builtin, borrows) = extern_call(self.ws, func);
        let op = Op::CallExtern {
            func,
            types,
            args: vals,
            builtin,
            borrows,
        };
        match sig.ret {
            Ty::Param(_) => {
                let v = self.value(op, Kind::Value, span);
                self.unboxed(v, kind, span)
            }
            _ => self.value(op, kind, span),
        }
    }

    /// Lowers a single-argument prelude formatting helper (`text_of_int`, `text_of_f64`,
    /// `int_of_u8`, `int_of_i32`, `int_of_u32`) for `ExprKind::Format`, matching bytecode steps.
    fn call_format_extern(&mut self, func: SymbolId, arg: Val, kind: Kind, span: Span) -> Val {
        self.emit(Op::Step, None, span);
        if !self.externs.iter().any(|c| c.symbol == func) {
            self.externs.push(Callee {
                symbol: func,
                name: self.ws.qualified_name(func).into(),
            });
        }
        let (builtin, borrows) = extern_call(self.ws, func);
        let op = Op::CallExtern {
            func,
            types: Box::new([]),
            args: vec![arg],
            builtin,
            borrows,
        };
        self.value(op, kind, span)
    }

    /// `spawn f(args)`, as the bytecode compiles it: the arguments in order, each boxed
    /// where `f` takes a value of a type parameter, as for a call, then a step and the
    /// task's call, which defines the task.
    fn spawn(&mut self, call: ExprId, span: Span) -> Val {
        let (ExprKind::Call { args, .. }, Res::Call(func)) =
            (&self.ex(call).kind, &self.ann.res[call.0 as usize])
        else {
            self.bug("a `spawn` of a call the checker did not resolve");
        };
        let func = *func;
        let Some(Iface::Function(sig)) = &self.ws.ifaces[func as usize] else {
            self.bug(format!(
                "a `spawn` of `{}`, which is not a function",
                self.ws.qualified_name(func)
            ));
        };
        let mut vals = Vec::with_capacity(args.len());
        for (&a, (_, t)) in args.iter().zip(&sig.params) {
            let v = self.expr(a);
            vals.push(match kind_of(self.ws, t) {
                Some(Kind::Value) => self.boxed(v, span),
                _ => v,
            });
        }
        let Some(ret) = kind_of(self.ws, &sig.ret) else {
            self.bug("a `spawn` of a function whose result has no kind");
        };
        self.emit(Op::Step, None, span);
        self.add_callee(func);
        let op = Op::Spawn {
            func,
            args: vals,
            ret,
        };
        self.value(op, Kind::Value, span)
    }

    /// A prelude function that is an instruction (`has_instruction`): the arguments in
    /// order, a step, then the instruction, as for the call it stands for. The element
    /// of a list stored flat is the number itself; any other is an owned value, boxed
    /// as `CallExtern` boxes an argument of a type parameter. `None` for any other
    /// prelude function, which is called through `CallExtern`.
    fn list_op(&mut self, name: Option<&str>, args: &[ExprId], span: Span) -> Option<Val> {
        let name = name?;
        if !has_instruction(name) {
            return None;
        }
        let flat = match args.first().map(|&a| self.ty(a)) {
            Some(Ty::List(t)) => self.kind_of_type(t).is_flat(),
            _ => false,
        };
        let mut vals: Vec<Val> = args.iter().map(|&a| self.expr(a)).collect();
        if matches!(name, "list_set" | "list_push") && !flat {
            let item = vals.pop()?;
            vals.push(self.boxed(item, span));
        }
        self.emit(Op::Step, None, span);
        let (op, kind) = instruction(name, &vals)?;
        Some(self.value(op, kind, span))
    }

    /// `list_update(items, index, f)`, as the bytecode compiles it (`list_update` in
    /// `src/compile.rs`): the arguments in order, then the element moved out of the list,
    /// `f` of it, and the result put back. The list the take changes is a `Dup` of the
    /// argument, so no other place holds it: two names can hold one value in the typed
    /// form without a second reference, and the hole must not be seen through the other.
    /// When the argument is not used again, it is dropped after the `Dup`, so the list
    /// has one reference and changes in place.
    fn list_update(&mut self, args: &[ExprId], set: SymbolId, span: Span) -> Val {
        let [items, index, f] = args else {
            // `TYP002`.
            self.bug("`list_update` with other than three arguments");
        };
        let list = self.expr(*items);
        let index = self.expr(*index);
        let f = self.callable(*f);
        if !self.ws.compile_options.update_ops {
            // `list_set(items, index, f(items[index]))`.
            let element = self.value(Op::Index { list, index }, Kind::Value, span);
            self.emit(Op::Step, None, span);
            let new = self.call_callable(f, vec![element], span);
            return self.call_extern_plain(set, vec![list, index, new], span);
        }
        let list = self.value(Op::Dup { a: list }, Kind::Value, span);
        let element = self.value(Op::ListTakeAt { list, index }, Kind::Value, span);
        self.emit(Op::Step, None, span);
        let new = self.call_callable(f, vec![element], span);
        self.value(
            Op::ListPutAt {
                list,
                index,
                value: new,
            },
            Kind::Value,
            span,
        )
    }

    /// `map_update(map, key, default, f)`, as the bytecode compiles it: the arguments in
    /// order, then the key's value moved out of the map, or `default`, `f` of it, and the
    /// result put back for the key. The map follows the rule of `list_update`.
    fn map_update(&mut self, args: &[ExprId], get_or: SymbolId, set: SymbolId, span: Span) -> Val {
        let [map, key, default, f] = args else {
            // `TYP002`.
            self.bug("`map_update` with other than four arguments");
        };
        let map = self.expr(*map);
        let key = self.expr(*key);
        let key = self.boxed(key, span);
        let default = self.expr(*default);
        let default = self.boxed(default, span);
        let f = self.callable(*f);
        if !self.ws.compile_options.update_ops {
            // `map_set(map, key, f(map_get_or(map, key, default)))`.
            let old = self.call_extern_plain(get_or, vec![map, key, default], span);
            self.emit(Op::Step, None, span);
            let new = self.call_callable(f, vec![old], span);
            return self.call_extern_plain(set, vec![map, key, new], span);
        }
        let map = self.value(Op::Dup { a: map }, Kind::Value, span);
        let old = self.value(Op::MapTakeAt { map, key, default }, Kind::Value, span);
        self.emit(Op::Step, None, span);
        let new = self.call_callable(f, vec![old], span);
        self.value(
            Op::MapPutAt {
                map,
                key,
                value: new,
            },
            Kind::Value,
            span,
        )
    }

    /// A step and a call of the prelude function `func` without type arguments, which
    /// returns an owned value: `list_set`, `map_get_or`, or `map_set` in the plain
    /// forms of `list_update` and `map_update`.
    fn call_extern_plain(&mut self, func: SymbolId, args: Vec<Val>, span: Span) -> Val {
        self.emit(Op::Step, None, span);
        if !self.externs.iter().any(|c| c.symbol == func) {
            self.externs.push(Callee {
                symbol: func,
                name: self.ws.qualified_name(func).into(),
            });
        }
        let (builtin, borrows) = extern_call(self.ws, func);
        let op = Op::CallExtern {
            func,
            types: Box::default(),
            args,
            builtin,
            borrows,
        };
        self.value(op, Kind::Value, span)
    }

    /// Adds `func`, a function with a body, to the functions this definition calls or
    /// names.
    fn add_callee(&mut self, func: SymbolId) {
        if self.callee_symbols.insert(func) {
            self.callees.push(Callee {
                symbol: func,
                name: self.ws.qualified_name(func).into(),
            });
        }
    }

    fn binary(&mut self, op: BinOp, l: ExprId, r: ExprId, kind: Kind, span: Span) -> Val {
        if matches!(op, BinOp::And | BinOp::Or) {
            // `a && b` is `a` when `a` is false, else `b`; `a || b` is `a` when `a` is
            // true. `b` runs only when needed.
            let a = self.expr(l);
            let mut join = Join {
                vars: self.vars.len(),
                extra: vec![Kind::Bool],
                edges: Vec::new(),
            };
            let side = if op == BinOp::And { 1 } else { 0 };
            self.branch_to(a, &mut join, side, vec![a]);
            let b = self.expr(r);
            self.jump_to(&mut join, vec![b]);
            return self.finish(join)[0];
        }
        let operand = self.kind(l);
        let a = self.expr(l);
        let b = self.expr(r);
        if operand == Kind::Value {
            let bytes_order = *self.ty(l) == Ty::Bytes && !matches!(op, BinOp::Eq | BinOp::Ne);
            if *self.ty(l) != Ty::Text && !bytes_order {
                let rel = match op {
                    BinOp::Eq => Rel::Eq,
                    BinOp::Ne => Rel::Ne,
                    // `TYP008`.
                    _ => self.bug("an order or arithmetic on owned values that are not text"),
                };
                return self.value(Op::CompareValue { rel, a, b }, kind, span);
            }
            let op = match op {
                BinOp::Add => Op::Concat { a, b },
                BinOp::Lt => Op::CompareText { rel: Rel::Lt, a, b },
                BinOp::Le => Op::CompareText { rel: Rel::Le, a, b },
                BinOp::Gt => Op::CompareText { rel: Rel::Gt, a, b },
                BinOp::Ge => Op::CompareText { rel: Rel::Ge, a, b },
                BinOp::Eq => Op::CompareText { rel: Rel::Eq, a, b },
                BinOp::Ne => Op::CompareText { rel: Rel::Ne, a, b },
                // `TYP008`.
                _ => self.bug("arithmetic on text other than `+`"),
            };
            return self.value(op, kind, span);
        }
        if let Some(bit) = crate::compile::BitOp::of(op) {
            let Kind::Int(k) = operand else {
                // `TYP008`.
                self.bug("a bit operator on a value that is not an integer");
            };
            return self.value(
                Op::IntBit {
                    kind: k,
                    op: bit,
                    a,
                    b,
                    proved: false,
                },
                kind,
                span,
            );
        }
        let arith = match op {
            BinOp::Add => Some(Arith::Add),
            BinOp::Sub => Some(Arith::Sub),
            BinOp::Mul => Some(Arith::Mul),
            BinOp::Div => Some(Arith::Div),
            BinOp::Rem => Some(Arith::Rem),
            _ => None,
        };
        let op = match (arith, operand) {
            (Some(op), Kind::Int(k)) => Op::IntArith {
                kind: k,
                op,
                a,
                b,
                proved: Proved::NONE,
            },
            (Some(op), Kind::F64) => Op::F64Arith { op, a, b },
            // `TYP008`.
            (Some(_), _) => self.bug("arithmetic on a value that is not a number"),
            (None, _) => {
                let rel = match op {
                    BinOp::Lt => Rel::Lt,
                    BinOp::Le => Rel::Le,
                    BinOp::Gt => Rel::Gt,
                    BinOp::Ge => Rel::Ge,
                    BinOp::Eq => Rel::Eq,
                    BinOp::Ne => Rel::Ne,
                    BinOp::And | BinOp::Or => unreachable!("handled above"),
                    _ => unreachable!("arithmetic is handled above"),
                };
                Op::Compare {
                    kind: operand,
                    rel,
                    a,
                    b,
                }
            }
        };
        self.value(op, kind, span)
    }
}

/// The target of a jump to a joining block that is not made yet.
fn placeholder() -> Target {
    Target {
        block: BlockId(u32::MAX),
        args: Vec::new(),
    }
}
