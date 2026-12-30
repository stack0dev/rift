//! Finds the last read of each variable, so the compiler can move the value out of the
//! slot instead of copying the reference.
//!
//! A list or map changes in place only when one reference to it exists. In
//! `items = list_set<I64>(items, 0, list_length<I64>(items))`, the second read of `items`
//! is its last before the assignment; moving it out leaves the call the only reference.
//!
//! The analysis runs backwards over the body and finds, for each read, whether any path
//! from it reads the variable again before writing it. Loops repeat until the set of
//! variables live at the loop head stops growing. Names can be reused in scopes that
//! do not overlap; each declaration is a write, so the analysis can work by name.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::check::{Annotations, Res};

/// A set of variables, by the numbers `Analysis::number` gives their names: a bit each,
/// the first 64 in a word of their own, so the sets of most functions allocate nothing.
#[derive(Clone, Default)]
struct Live {
    first: u64,
    rest: Vec<u64>,
}

impl Live {
    /// Adds a variable. Returns whether the set did not have it.
    fn insert(&mut self, n: usize) -> bool {
        let bit = 1 << (n % 64);
        let word = match (n / 64).checked_sub(1) {
            None => &mut self.first,
            Some(i) => {
                if self.rest.len() <= i {
                    self.rest.resize(i + 1, 0);
                }
                &mut self.rest[i]
            }
        };
        let new = *word & bit == 0;
        *word |= bit;
        new
    }

    fn remove(&mut self, n: usize) {
        let word = match (n / 64).checked_sub(1) {
            None => Some(&mut self.first),
            Some(i) => self.rest.get_mut(i),
        };
        if let Some(word) = word {
            *word &= !(1 << (n % 64));
        }
    }

    /// Adds every variable of `other`.
    fn add(&mut self, other: &Live) {
        self.first |= other.first;
        if self.rest.len() < other.rest.len() {
            self.rest.resize(other.rest.len(), 0);
        }
        for (word, more) in self.rest.iter_mut().zip(&other.rest) {
            *word |= more;
        }
    }

    /// Whether the set has every variable of `other`.
    fn holds(&self, other: &Live) -> bool {
        let word = |i: usize| self.rest.get(i).copied().unwrap_or(0);
        other.first & !self.first == 0
            && (other.rest.iter().enumerate()).all(|(i, more)| more & !word(i) == 0)
    }
}

/// The variable reads in `f` after which no path reads the variable again before it is
/// written. Reads in `ensures` clauses are not included.
pub fn last_reads(f: &FnDef, ann: &Annotations) -> HashSet<ExprId> {
    last_uses(f, ann).0
}

/// What `last_uses` finds: the reads and the captures.
pub type LastUses = (HashSet<ExprId>, HashSet<(ExprId, Box<str>)>);

/// `last_reads`, and the captures in `f` after which no path reads the variable again
/// before it is written, as the function value's id and the captured name.
pub fn last_uses(f: &FnDef, ann: &Annotations) -> LastUses {
    let a = analyze(f, ann);
    (a.last, a.last_captures)
}

/// How many statements the analysis of `f` visits, each visit of a statement in a loop
/// that settles again counted. `tests/liveness.rs` and `tests/review_live.rs` read it to
/// check that nested loops settle in a few passes each.
#[doc(hidden)]
pub fn statements_visited(f: &FnDef, ann: &Annotations) -> u64 {
    analyze(f, ann).visits
}

fn analyze<'a>(f: &'a FnDef, ann: &'a Annotations) -> Analysis<'a> {
    let mut a = Analysis::new(f, ann);
    let Some(body) = &f.body else {
        return a;
    };
    // `ensures` reads the parameters after `return`, and `inout` parameters are packed
    // into the return value, so all of them stay live at `return` and `?`.
    let mut ensured = Live::default();
    for &e in &f.ensures {
        a.record = false;
        ensured = a.expr(e, ensured);
    }
    let result = a.number("result");
    ensured.remove(result);
    for &i in &f.inout_params {
        if let Some((p, _)) = f.params.get(i as usize) {
            let n = a.number(&p.text);
            ensured.insert(n);
        }
    }
    a.record = true;
    a.at_return = ensured.clone();
    let mut live = a.block(body, ensured);
    for &r in f.requires.iter().rev() {
        live = a.expr(r, live);
    }
    a
}

/// Whether the record a record update copies is evaluated after its written fields
/// instead of before them. It is when the record is a plain local variable that none of
/// the written field expressions assign or pass as `inout`: reading an unmodified local
/// has no effect and cannot fail, so the order cannot be observed, and reading it last
/// lets that read be the variable's last, so the update can happen in place.
/// The compiler, typed lowering, and this analysis must agree on the order.
pub fn record_base_last(
    f: &FnDef,
    ann: &Annotations,
    base: ExprId,
    fields: &[(Ident, ExprId)],
) -> bool {
    let ExprKind::Name(n) = &f.exprs[base.0 as usize].kind else {
        return false;
    };
    if !matches!(ann.res[base.0 as usize], Res::None) {
        return false;
    }
    !fields
        .iter()
        .any(|(_, v)| expr_writes_local(f, *v, &n.text))
}

fn expr_writes_local(f: &FnDef, id: ExprId, name: &str) -> bool {
    match &f.exprs[id.0 as usize].kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Text(_)
        | ExprKind::Byte(_)
        | ExprKind::Bytes(_)
        | ExprKind::Bool(_)
        | ExprKind::Name(_)
        | ExprKind::Unit
        | ExprKind::Lambda(_) => false,
        ExprKind::Field(x, _) | ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Spawn(x) => {
            expr_writes_local(f, *x, name)
        }
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            expr_writes_local(f, *l, name) || expr_writes_local(f, *r, name)
        }
        ExprKind::List(items) => items.iter().any(|&x| expr_writes_local(f, x, name)),
        ExprKind::Format(parts) => parts.iter().any(|p| match p {
            FormatPart::Expr(x) => expr_writes_local(f, *x, name),
            FormatPart::Literal(_) => false,
        }),
        ExprKind::Record { base, fields, .. } => {
            base.is_some_and(|b| expr_writes_local(f, b, name))
                || fields.iter().any(|(_, v)| expr_writes_local(f, *v, name))
        }
        ExprKind::Call {
            callee,
            args,
            inout_args,
            ..
        } => {
            expr_writes_local(f, *callee, name)
                || args.iter().any(|&a| expr_writes_local(f, a, name))
                || inout_args.iter().any(|&i| {
                    args.get(i as usize).is_some_and(|&arg_id| {
                        matches!(&f.exprs[arg_id.0 as usize].kind, ExprKind::Name(n) if &*n.text == name)
                    })
                })
        }
        ExprKind::If(c, a, b) => {
            expr_writes_local(f, *c, name)
                || expr_writes_local(f, *a, name)
                || expr_writes_local(f, *b, name)
        }
        ExprKind::Match(s, arms) => {
            expr_writes_local(f, *s, name)
                || arms.iter().any(|(_, v)| expr_writes_local(f, *v, name))
        }
        ExprKind::Select(sel) => sel.arms.iter().any(|arm| {
            let head = match arm.on {
                SelectOn::Call(e) | SelectOn::After(e) => expr_writes_local(f, e, name),
                SelectOn::Otherwise => false,
            };
            head || expr_writes_local(f, arm.body, name)
        }),
        ExprKind::Block(b, v) => {
            block_writes_local(f, b, name) || v.is_some_and(|x| expr_writes_local(f, x, name))
        }
    }
}

fn block_writes_local(f: &FnDef, b: &Block, name: &str) -> bool {
    b.stmts.iter().any(|st| stmt_writes_local(f, st, name))
}

fn stmt_writes_local(f: &FnDef, st: &Stmt, name: &str) -> bool {
    match st {
        Stmt::Let { value, .. } => expr_writes_local(f, *value, name),
        Stmt::Assign { target, value, .. } => {
            &*target.text == name || expr_writes_local(f, *value, name)
        }
        Stmt::If {
            cond, then, els, ..
        } => {
            expr_writes_local(f, *cond, name)
                || block_writes_local(f, then, name)
                || match els.as_deref() {
                    Some(Else::Block(b)) => block_writes_local(f, b, name),
                    Some(Else::If(s)) => stmt_writes_local(f, s, name),
                    None => false,
                }
        }
        Stmt::While { cond, body, .. } => {
            expr_writes_local(f, *cond, name) || block_writes_local(f, body, name)
        }
        Stmt::For { iter, body, .. } => {
            expr_writes_local(f, *iter, name) || block_writes_local(f, body, name)
        }
        Stmt::Match { scrut, arms, .. } => {
            expr_writes_local(f, *scrut, name)
                || arms.iter().any(|a| block_writes_local(f, &a.body, name))
        }
        Stmt::Select { select, .. } => select.arms.iter().any(|arm| {
            let head = match arm.on {
                SelectOn::Call(e) | SelectOn::After(e) => expr_writes_local(f, e, name),
                SelectOn::Otherwise => false,
            };
            head || block_writes_local(f, &arm.body, name)
        }),
        Stmt::Return { value, .. } => value.is_some_and(|v| expr_writes_local(f, v, name)),
        Stmt::Expr { expr, .. } => expr_writes_local(f, *expr, name),
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Consume { .. } | Stmt::Lemma { .. } => {
            false
        }
    }
}

/// The last reads in the body of a function value written in `f`. Its parameters and
/// captures are its own locals, and nothing is live when it returns.
pub fn last_reads_in(f: &FnDef, ann: &Annotations, body: &Block) -> HashSet<ExprId> {
    last_uses_in(f, ann, body).0
}

/// `last_uses` for the body of a function value written in `f`.
pub fn last_uses_in(f: &FnDef, ann: &Annotations, body: &Block) -> LastUses {
    let mut a = Analysis::new(f, ann);
    a.block(body, Live::default());
    (a.last, a.last_captures)
}

struct LoopEdges {
    /// Live where `continue` goes.
    head: Live,
    /// Live where `break` goes.
    after: Live,
}

struct Analysis<'a> {
    f: &'a FnDef,
    ann: &'a Annotations,
    loops: Vec<LoopEdges>,
    /// Live when the function returns: what `ensures` reads.
    at_return: Live,
    /// Whether to record last reads. Off while a loop is still settling.
    record: bool,
    last: HashSet<ExprId>,
    /// Captures that are the last read of the variable, by function value and name.
    last_captures: HashSet<(ExprId, Box<str>)>,
    /// The last settled head of each loop, by the loop's start offset. An enclosing
    /// loop's live sets only grow while it settles, so an inner loop can start from its
    /// previous result instead of from scratch; nested loops then cost no more than
    /// a few passes each.
    heads: HashMap<u32, Live>,
    /// The number of each name seen so far (`Live`).
    numbers: HashMap<&'a str, usize>,
    /// How many statements the analysis visited (`statements_visited`).
    visits: u64,
}

impl<'a> Analysis<'a> {
    fn new(f: &'a FnDef, ann: &'a Annotations) -> Analysis<'a> {
        Analysis {
            f,
            ann,
            loops: Vec::new(),
            at_return: Live::default(),
            record: true,
            last: HashSet::new(),
            last_captures: HashSet::new(),
            heads: HashMap::new(),
            numbers: HashMap::new(),
            visits: 0,
        }
    }

    /// The number of the variables called `name`.
    fn number(&mut self, name: &'a str) -> usize {
        let next = self.numbers.len();
        *self.numbers.entry(name).or_insert(next)
    }

    fn ex(&self, id: ExprId) -> &'a Expr {
        &self.f.exprs[id.0 as usize]
    }

    fn block(&mut self, b: &'a Block, mut live: Live) -> Live {
        for s in b.stmts.iter().rev() {
            live = self.stmt(s, live);
        }
        live
    }

    fn stmt(&mut self, s: &'a Stmt, out: Live) -> Live {
        self.visits += 1;
        match s {
            Stmt::Let { name, value, .. } => {
                let mut live = out;
                live.remove(self.number(&name.text));
                self.expr(*value, live)
            }
            Stmt::Assign { target, value, .. } => {
                let mut live = out;
                live.remove(self.number(&target.text));
                self.expr(*value, live)
            }
            Stmt::If {
                cond, then, els, ..
            } => {
                let mut live = self.block(then, out.clone());
                let other = match els.as_deref() {
                    None => out,
                    Some(Else::Block(b)) => self.block(b, out),
                    Some(Else::If(s)) => self.stmt(s, out),
                };
                live.add(&other);
                self.expr(*cond, live)
            }
            Stmt::While {
                cond, body, span, ..
            } => {
                // head = live before the condition. The condition leads to the body or out.
                self.settle(span.start, out.clone(), |a, head| {
                    let mut after_cond = a.loop_body(body, head.clone(), out.clone());
                    after_cond.add(&out);
                    a.expr(*cond, after_cond)
                })
            }
            Stmt::For {
                name,
                iter,
                body,
                span,
            } => {
                // head = live where each iteration starts, before the element is bound.
                let head = self.settle(span.start, out.clone(), |a, head| {
                    let mut live = a.loop_body(body, head.clone(), out.clone());
                    live.remove(a.number(&name.text));
                    live.add(&out);
                    live
                });
                self.expr(*iter, head)
            }
            Stmt::Break { .. } => self.loops.last().map_or(out, |l| l.after.clone()),
            Stmt::Continue { .. } => self.loops.last().map_or(out, |l| l.head.clone()),
            Stmt::Match { scrut, arms, .. } => {
                let mut live = Live::default();
                for arm in arms {
                    let mut arm_live = self.block(&arm.body, out.clone());
                    for b in arm.pat.binds() {
                        arm_live.remove(self.number(&b.text));
                    }
                    live.add(&arm_live);
                }
                self.expr(*scrut, live)
            }
            Stmt::Return { value, .. } => {
                let live = self.at_return.clone();
                match value {
                    Some(v) => self.expr(*v, live),
                    None => live,
                }
            }
            Stmt::Expr { expr, .. } => self.expr(*expr, out),
            Stmt::Select { select, .. } => {
                let mut live = Live::default();
                for arm in &select.arms {
                    let mut arm_live = self.block(&arm.body, out.clone());
                    if let Some(b) = &arm.bind {
                        arm_live.remove(self.number(&b.text));
                    }
                    live.add(&arm_live);
                }
                self.select_heads(select, live)
            }
            Stmt::Consume { .. } | Stmt::Lemma { .. } => out,
        }
    }

    /// Live before the heads of the arms of a `select`, which run in written order before
    /// any arm's body, given `live` after them: the channel of a `receive`, the channel
    /// and the value of a `send`, the task of a `wait`, the time of an `after`.
    fn select_heads<B>(&mut self, s: &'a Select<B>, mut live: Live) -> Live {
        for arm in s.arms.iter().rev() {
            match arm.on {
                SelectOn::Call(e) | SelectOn::After(e) => live = self.expr(e, live),
                SelectOn::Otherwise => {}
            }
        }
        live
    }

    /// Live at the start of a loop body whose next iteration starts with `head` live and
    /// whose `break` leaves with `after` live.
    fn loop_body(&mut self, body: &'a Block, head: Live, after: Live) -> Live {
        self.loops.push(LoopEdges {
            head: head.clone(),
            after,
        });
        let live = self.block(body, head);
        self.loops.pop();
        live
    }

    /// Repeats `step` from `start` until the live set at the loop head stops growing,
    /// then runs it once more with recording on, if it was on. `step` only adds to its
    /// input, so this ends.
    fn settle(&mut self, at: u32, start: Live, step: impl Fn(&mut Self, &Live) -> Live) -> Live {
        let record = self.record;
        self.record = false;
        let mut head = start;
        if let Some(previous) = self.heads.get(&at) {
            head.add(previous);
        }
        loop {
            let next = step(self, &head);
            if head.holds(&next) {
                break;
            }
            head = next;
        }
        self.heads.insert(at, head.clone());
        self.record = record;
        if record {
            let again = step(self, &head);
            debug_assert!(head.holds(&again));
        }
        head
    }

    /// Live before evaluating `id`, given `out` live after it. Visits the parts in
    /// reverse of the order the compiler evaluates them.
    fn expr(&mut self, id: ExprId, out: Live) -> Live {
        match &self.ex(id).kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Text(_)
            | ExprKind::Byte(_)
            | ExprKind::Bytes(_)
            | ExprKind::Bool(_)
            | ExprKind::Unit => out,
            ExprKind::Name(n) => {
                if matches!(
                    self.ann.res[id.0 as usize],
                    Res::Variant(_) | Res::FuncRef(_)
                ) {
                    return out;
                }
                let mut live = out;
                if live.insert(self.number(&n.text)) && self.record {
                    self.last.insert(id);
                }
                live
            }
            ExprKind::Field(base, _) => match self.ann.res[id.0 as usize] {
                Res::Variant(_) | Res::FuncRef(_) => out,
                _ => self.expr(*base, out),
            },
            ExprKind::Call {
                callee,
                args,
                inout_args,
                ..
            } => {
                // `inout` arguments are overwritten immediately when the call returns,
                // so their prior value is not live past the call.
                let mut after = out;
                for &i in inout_args {
                    if let Some(&arg_id) = args.get(i as usize)
                        && let ExprKind::Name(n) = &self.ex(arg_id).kind
                    {
                        after.remove(self.number(&n.text));
                    }
                }
                let live = self.exprs(args, after);
                // A function value in a local is read before its arguments.
                if matches!(self.ann.res[id.0 as usize], Res::CallValue) {
                    self.expr(*callee, live)
                } else {
                    live
                }
            }
            // `x?` may return, where what `ensures` reads is live.
            ExprKind::Try(inner) => {
                let mut live = out;
                live.add(&self.at_return);
                self.expr(*inner, live)
            }
            // Creating a function value reads its captures. Its body runs later, with
            // its own copies, and is analyzed on its own.
            ExprKind::Lambda(_) => {
                let mut live = out;
                if let Some(names) = self.ann.captures.get(&id.0) {
                    for n in names {
                        // A capture of a name that is not live after the function value
                        // is the last read of it. `names` holds a name once.
                        if live.insert(self.number(n)) && self.record {
                            self.last_captures.insert((id, n.clone()));
                        }
                    }
                }
                live
            }
            ExprKind::List(items) => self.exprs(items, out),
            ExprKind::Format(parts) => {
                let mut live = out;
                for p in parts.iter().rev() {
                    if let FormatPart::Expr(x) = p {
                        live = self.expr(*x, live);
                    }
                }
                live
            }
            ExprKind::Index(base, index) => {
                let live = self.expr(*index, out);
                self.expr(*base, live)
            }
            ExprKind::Record { fields, base, .. } => {
                let mut live = out;
                let last = base.filter(|b| record_base_last(self.f, self.ann, *b, fields));
                if let Some(b) = last {
                    live = self.expr(b, live);
                }
                for (_, v) in fields.iter().rev() {
                    live = self.expr(*v, live);
                }
                match base {
                    Some(b) if last.is_none() => self.expr(*b, live),
                    _ => live,
                }
            }
            ExprKind::Match(scrut, arms) => {
                let mut live = Live::default();
                for (pat, value) in arms {
                    let mut arm_live = self.expr(*value, out.clone());
                    for b in pat.binds() {
                        arm_live.remove(self.number(&b.text));
                    }
                    live.add(&arm_live);
                }
                self.expr(*scrut, live)
            }
            ExprKind::Select(s) => {
                let mut live = Live::default();
                for arm in &s.arms {
                    let mut arm_live = self.expr(arm.body, out.clone());
                    if let Some(b) = &arm.bind {
                        arm_live.remove(self.number(&b.text));
                    }
                    live.add(&arm_live);
                }
                self.select_heads(s, live)
            }
            ExprKind::If(c, a, b) => {
                let mut live = self.expr(*a, out.clone());
                live.add(&self.expr(*b, out));
                self.expr(*c, live)
            }
            ExprKind::Block(b, value) => {
                let live = match value {
                    Some(v) => self.expr(*v, out),
                    None => out,
                };
                self.block(b, live)
            }
            ExprKind::Unary(_, x) | ExprKind::Spawn(x) => self.expr(*x, out),
            ExprKind::Binary(op, l, r) => {
                let after_left = if matches!(op, BinOp::And | BinOp::Or) {
                    // The right side may not run, so what is live after the left side
                    // includes what is live after the whole expression.
                    let mut live = self.expr(*r, out.clone());
                    live.add(&out);
                    live
                } else {
                    self.expr(*r, out)
                };
                self.expr(*l, after_left)
            }
        }
    }

    fn exprs(&mut self, items: &[ExprId], mut live: Live) -> Live {
        for &i in items.iter().rev() {
            live = self.expr(i, live);
        }
        live
    }
}

/// The field reads `v.f` that can move the field's value out of the record in `v`
/// instead of sharing it. The compiler also requires that the type of `v.f` can hold a
/// list or map.
///
/// A field read `v.f` qualifies only when all of these hold. `S` is the innermost
/// statement that contains the read.
///
/// 1. `v` is a local variable and the read is exactly `v.f`: one field of the variable.
///    Not `v.f.g`, not a field of a call result, not a nominal `.value`.
/// 2. Some other name read of `v` inside `S` is in `last_reads`, so the value of `v` is
///    not read after `S` before `v` is written. When the read of `v.f` is itself the
///    last read, the compiler moves the whole variable out instead, which also releases
///    the other fields.
/// 3. Every other read of `v` inside `S` is a field read `v.g` of a different field, a
///    read of `v.f` that runs before this one, or the base of a record update
///    `T { ..v, ... }` that writes `f`. Any other read disqualifies: `v` passed or
///    returned whole, compared, used as a `match` or `for` subject, captured by a
///    function value written in `S`, a later read of `v.f`, or the base of an update
///    that does not write `f`.
/// 4. `S` is not a `for`, `while`, `if`, or `match` statement. Only `const`, `var`,
///    assignment, `return`, and expression statements qualify. A statement inside a loop
///    or branch body is its own `S`.
/// 5. Inside `S`, the read of `v.f` and every read under rule 3 run unconditionally:
///    none is inside an arm of an `if` or `match` value, the right side of `&&` or `||`,
///    or a function value body.
/// 6. If the statement can return before the update, `v` is neither an `inout`
///    parameter nor a parameter that an `ensures` clause can read. Both can
///    observe the old record when `?` or a nested `return` skips the update.
///
/// After the take, field `f` of the record in `v` holds `Unit`. By rules 2 and 3, the
/// rest of `S` reads only other fields or overwrites `f`, and after `S` the value is
/// dead. An expression kind this scan does not know counts as a whole read.
pub fn field_takes(f: &FnDef, ann: &Annotations, last_reads: &HashSet<ExprId>) -> HashSet<ExprId> {
    match &f.body {
        Some(body) => field_takes_in(f, ann, body, last_reads),
        None => HashSet::new(),
    }
}

/// The same for the body of a function value written in `f`. Function values written
/// inside it are scanned when they are compiled.
pub fn field_takes_in(
    f: &FnDef,
    ann: &Annotations,
    body: &Block,
    last_reads: &HashSet<ExprId>,
) -> HashSet<ExprId> {
    let mut scan = TakeScan {
        f,
        ann,
        last_reads,
        takes: HashSet::new(),
    };
    scan.block(body);
    scan.takes
}

/// How a statement reads a variable.
enum Role<'a> {
    /// Any read the rule does not allow next to a take.
    Whole,
    /// `v.f`, with the field expression's id and the field's position.
    Field(ExprId, u16),
    /// The base of `T { ..v, ... }`, with the positions of the written fields.
    Update(&'a [u16]),
}

struct Use<'a> {
    name: &'a str,
    /// The `Name` expression that reads the variable.
    read: ExprId,
    role: Role<'a>,
    /// Whether the read may not run when the statement runs.
    conditional: bool,
}

#[derive(Default)]
struct StatementUses<'a> {
    /// In the order in which they run, but for the base of an update that is read last.
    reads: Vec<Use<'a>>,
    may_return: bool,
}

struct TakeScan<'a> {
    f: &'a FnDef,
    ann: &'a Annotations,
    last_reads: &'a HashSet<ExprId>,
    takes: HashSet<ExprId>,
}

impl<'a> TakeScan<'a> {
    fn ex(&self, id: ExprId) -> &'a Expr {
        &self.f.exprs[id.0 as usize]
    }

    fn block(&mut self, b: &'a Block) {
        for s in &b.stmts {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Let { value, .. } | Stmt::Assign { value, .. } => self.statement(&[*value]),
            Stmt::Return { value, .. } => self.statement(value.as_slice()),
            Stmt::Expr { expr, .. } => self.statement(&[*expr]),
            Stmt::If { then, els, .. } => {
                self.block(then);
                match els.as_deref() {
                    None => {}
                    Some(Else::Block(b)) => self.block(b),
                    Some(Else::If(s)) => self.stmt(s),
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => self.block(body),
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    self.block(&arm.body);
                }
            }
            // As a `match` statement: only the statements of its arms are candidates.
            Stmt::Select { select, .. } => {
                for arm in &select.arms {
                    self.block(&arm.body);
                }
            }
            Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Consume { .. }
            | Stmt::Lemma { .. } => {}
        }
    }

    /// Applies the rule to one statement whose expressions are `roots`.
    fn statement(&mut self, roots: &[ExprId]) {
        let mut statement = StatementUses::default();
        for &r in roots {
            self.uses(r, false, &mut statement);
        }
        let uses = statement.reads;
        let mut names: Vec<&str> = uses.iter().map(|u| u.name).collect();
        names.sort_unstable();
        names.dedup();
        for name in names {
            if statement.may_return && self.read_on_return(name) {
                continue;
            }
            let mine: Vec<&Use> = uses.iter().filter(|u| u.name == name).collect();
            let plain = mine
                .iter()
                .all(|u| !u.conditional && !matches!(u.role, Role::Whole));
            let last = mine.iter().any(|u| self.last_reads.contains(&u.read));
            if !plain || !last {
                continue;
            }
            for (at, u) in mine.iter().enumerate() {
                let Role::Field(read, field) = u.role else {
                    continue;
                };
                // The compiler moves the whole variable out at its last read, which
                // also releases the other fields.
                if self.last_reads.contains(&u.read) {
                    continue;
                }
                let other_last = mine
                    .iter()
                    .any(|o| o.read != u.read && self.last_reads.contains(&o.read));
                if !other_last {
                    continue;
                }
                let read_again = mine[at + 1..]
                    .iter()
                    .any(|o| matches!(o.role, Role::Field(_, g) if g == field));
                let updates_write = mine
                    .iter()
                    .all(|o| !matches!(o.role, Role::Update(w) if !w.contains(&field)));
                if !read_again && updates_write {
                    self.takes.insert(read);
                }
            }
        }
    }

    fn read_on_return(&self, name: &str) -> bool {
        let f = self.f;
        if f.inout_params.is_empty() && f.ensures.is_empty() {
            return false;
        }
        f.params.iter().enumerate().any(|(i, (p, _))| {
            p.text.as_ref() == name
                && (!f.ensures.is_empty() || f.inout_params.contains(&(i as u16)))
        })
    }

    /// Adds the variable reads in `id` to `out`. `conditional` is whether `id` may not
    /// run when its statement runs.
    fn uses(&self, id: ExprId, conditional: bool, out: &mut StatementUses<'a>) {
        match &self.ex(id).kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Text(_)
            | ExprKind::Byte(_)
            | ExprKind::Bytes(_)
            | ExprKind::Bool(_)
            | ExprKind::Unit => {}
            ExprKind::Name(n) => {
                if !matches!(
                    self.ann.res[id.0 as usize],
                    Res::Variant(_) | Res::FuncRef(_)
                ) {
                    out.reads.push(Use {
                        name: &n.text,
                        read: id,
                        role: Role::Whole,
                        conditional,
                    });
                }
            }
            ExprKind::Field(base, _) => match self.ann.res[id.0 as usize] {
                Res::Variant(_) | Res::FuncRef(_) => {}
                Res::Field(i) => match self.local(*base) {
                    Some(name) => out.reads.push(Use {
                        name,
                        read: *base,
                        role: Role::Field(id, i),
                        conditional,
                    }),
                    None => self.uses(*base, conditional, out),
                },
                _ => self.uses(*base, conditional, out),
            },
            ExprKind::Call { callee, args, .. } => {
                // A function value is read before the arguments.
                if matches!(self.ann.res[id.0 as usize], Res::CallValue) {
                    self.uses(*callee, conditional, out);
                }
                for &a in args {
                    self.uses(a, conditional, out);
                }
            }
            ExprKind::Try(inner) => {
                out.may_return = true;
                self.uses(*inner, conditional, out);
            }
            // Creating a function value reads its captures. Its body is not scanned here.
            ExprKind::Lambda(_) => {
                for name in self.ann.captures.get(&id.0).into_iter().flatten() {
                    out.reads.push(Use {
                        name,
                        read: id,
                        role: Role::Whole,
                        conditional: true,
                    });
                }
            }
            ExprKind::List(items) => {
                for &i in items {
                    self.uses(i, conditional, out);
                }
            }
            ExprKind::Format(parts) => {
                for p in parts {
                    if let FormatPart::Expr(x) = p {
                        self.uses(*x, conditional, out);
                    }
                }
            }
            ExprKind::Index(base, index) => {
                self.uses(*base, conditional, out);
                self.uses(*index, conditional, out);
            }
            ExprKind::Record { fields, base, .. } => {
                if let Some(b) = base {
                    match (self.local(*b), &self.ann.res[id.0 as usize]) {
                        (Some(name), Res::Record(order, _))
                            if record_base_last(self.f, self.ann, *b, fields) =>
                        {
                            out.reads.push(Use {
                                name,
                                read: *b,
                                role: Role::Update(order),
                                conditional,
                            });
                        }
                        _ => self.uses(*b, conditional, out),
                    }
                }
                for (_, v) in fields {
                    self.uses(*v, conditional, out);
                }
            }
            ExprKind::Match(scrut, arms) => {
                self.uses(*scrut, conditional, out);
                for (_, value) in arms {
                    self.uses(*value, true, out);
                }
            }
            ExprKind::If(c, a, b) => {
                self.uses(*c, conditional, out);
                self.uses(*a, true, out);
                self.uses(*b, true, out);
            }
            // The heads of the arms of a `select` all run; one arm's value does.
            ExprKind::Select(s) => {
                for arm in &s.arms {
                    match arm.on {
                        SelectOn::Call(e) | SelectOn::After(e) => self.uses(e, conditional, out),
                        SelectOn::Otherwise => {}
                    }
                }
                for arm in &s.arms {
                    self.uses(arm.body, true, out);
                }
            }
            // The block of an arm or a branch runs only when it is chosen.
            ExprKind::Block(b, value) => {
                self.block_uses(b, out);
                if let Some(v) = value {
                    self.uses(*v, true, out);
                }
            }
            ExprKind::Unary(_, x) | ExprKind::Spawn(x) => self.uses(*x, conditional, out),
            ExprKind::Binary(op, l, r) => {
                self.uses(*l, conditional, out);
                self.uses(*r, conditional || matches!(op, BinOp::And | BinOp::Or), out);
            }
        }
    }

    /// Adds the variable reads of every statement of `b`, each as one that may not run.
    fn block_uses(&self, b: &'a Block, out: &mut StatementUses<'a>) {
        for s in &b.stmts {
            self.stmt_uses(s, out);
        }
    }

    /// `block_uses` of one statement.
    fn stmt_uses(&self, s: &'a Stmt, out: &mut StatementUses<'a>) {
        match s {
            Stmt::Let { value, .. } | Stmt::Assign { value, .. } => self.uses(*value, true, out),
            Stmt::Return { value, .. } => {
                out.may_return = true;
                if let Some(v) = value {
                    self.uses(*v, true, out);
                }
            }
            Stmt::Expr { expr, .. } => self.uses(*expr, true, out),
            Stmt::If {
                cond, then, els, ..
            } => {
                self.uses(*cond, true, out);
                self.block_uses(then, out);
                match els.as_deref() {
                    None => {}
                    Some(Else::Block(b)) => self.block_uses(b, out),
                    Some(Else::If(s)) => self.stmt_uses(s, out),
                }
            }
            Stmt::While { cond, body, .. } => {
                self.uses(*cond, true, out);
                self.block_uses(body, out);
            }
            Stmt::For { iter, body, .. } => {
                self.uses(*iter, true, out);
                self.block_uses(body, out);
            }
            Stmt::Match { scrut, arms, .. } => {
                self.uses(*scrut, true, out);
                for arm in arms {
                    self.block_uses(&arm.body, out);
                }
            }
            Stmt::Select { select, .. } => {
                for arm in &select.arms {
                    match arm.on {
                        SelectOn::Call(e) | SelectOn::After(e) => self.uses(e, true, out),
                        SelectOn::Otherwise => {}
                    }
                    self.block_uses(&arm.body, out);
                }
            }
            Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Consume { .. }
            | Stmt::Lemma { .. } => {}
        }
    }

    /// The name, if `id` reads a local variable.
    fn local(&self, id: ExprId) -> Option<&'a str> {
        match &self.ex(id).kind {
            ExprKind::Name(n) if matches!(self.ann.res[id.0 as usize], Res::None) => Some(&n.text),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Live;

    #[test]
    fn a_set_of_variables_past_the_first_word_is_a_set() {
        let numbers = [0, 1, 63, 64, 65, 127, 128, 200];
        let mut a = Live::default();
        for n in numbers {
            assert!(a.insert(n));
            assert!(!a.insert(n));
        }
        let mut b = Live::default();
        b.insert(2);
        assert!(!a.holds(&b) && !b.holds(&a));
        b.remove(300);
        b.add(&a);
        assert!(b.holds(&a) && !a.holds(&b));
        for n in numbers {
            a.remove(n);
            assert!(!a.holds(&b) && b.holds(&a), "{n}");
        }
        // A set that had a large number and one that never did are the same set.
        let empty = Live::default();
        assert!(empty.holds(&a) && a.holds(&empty));
    }
}
