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

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::check::{Annotations, Res};

type Live<'a> = BTreeSet<&'a str>;

/// The variable reads in `f` after which no path reads the variable again before it is
/// written. Reads in `ensures` clauses are not included.
pub fn last_reads(f: &FnDef, ann: &Annotations) -> HashSet<ExprId> {
    let Some(body) = &f.body else {
        return HashSet::new();
    };
    let mut a = Analysis::new(f, ann);
    // `ensures` reads the parameters after `return`, so they stay live there.
    let mut ensured = Live::new();
    for &e in &f.ensures {
        a.record = false;
        ensured = a.expr(e, ensured);
    }
    ensured.remove("result");
    a.record = true;
    a.at_return = ensured.clone();
    let mut live = a.block(body, ensured);
    for &r in f.requires.iter().rev() {
        live = a.expr(r, live);
    }
    a.last
}

/// Whether the record a record update copies is evaluated after its written fields
/// instead of before them. It is when the record is a plain local variable: reading a
/// local has no effect and cannot fail, so the order cannot be observed, and reading
/// it last lets that read be the variable's last, so the update can happen in place.
/// The compiler and this analysis must agree on the order.
pub fn record_base_last(f: &FnDef, ann: &Annotations, base: ExprId) -> bool {
    matches!(f.exprs[base.0 as usize].kind, ExprKind::Name(_))
        && matches!(ann.res[base.0 as usize], Res::None)
}

/// The last reads in the body of a function value written in `f`. Its parameters and
/// captures are its own locals, and nothing is live when it returns.
pub fn last_reads_in(f: &FnDef, ann: &Annotations, body: &Block) -> HashSet<ExprId> {
    let mut a = Analysis::new(f, ann);
    a.block(body, Live::new());
    a.last
}

struct LoopEdges<'a> {
    /// Live where `continue` goes.
    head: Live<'a>,
    /// Live where `break` goes.
    after: Live<'a>,
}

struct Analysis<'a> {
    f: &'a FnDef,
    ann: &'a Annotations,
    loops: Vec<LoopEdges<'a>>,
    /// Live when the function returns: what `ensures` reads.
    at_return: Live<'a>,
    /// Whether to record last reads. Off while a loop is still settling.
    record: bool,
    last: HashSet<ExprId>,
    /// The last settled head of each loop, by the loop's start offset. An enclosing
    /// loop's live sets only grow while it settles, so an inner loop can start from its
    /// previous result instead of from scratch; nested loops then cost no more than
    /// a few passes each.
    heads: HashMap<u32, Live<'a>>,
}

impl<'a> Analysis<'a> {
    fn new(f: &'a FnDef, ann: &'a Annotations) -> Analysis<'a> {
        Analysis {
            f,
            ann,
            loops: Vec::new(),
            at_return: Live::new(),
            record: true,
            last: HashSet::new(),
            heads: HashMap::new(),
        }
    }

    fn ex(&self, id: ExprId) -> &'a Expr {
        &self.f.exprs[id.0 as usize]
    }

    fn block(&mut self, b: &'a Block, mut live: Live<'a>) -> Live<'a> {
        for s in b.stmts.iter().rev() {
            live = self.stmt(s, live);
        }
        live
    }

    fn stmt(&mut self, s: &'a Stmt, out: Live<'a>) -> Live<'a> {
        match s {
            Stmt::Let { name, value, .. } => {
                let mut live = out;
                live.remove(&*name.text);
                self.expr(*value, live)
            }
            Stmt::Assign { target, value, .. } => {
                let mut live = out;
                live.remove(&*target.text);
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
                live.extend(other);
                self.expr(*cond, live)
            }
            Stmt::While {
                cond, body, span, ..
            } => {
                // head = live before the condition. The condition leads to the body or out.
                self.settle(span.start, out.clone(), |a, head| {
                    let mut after_cond = a.loop_body(body, head.clone(), out.clone());
                    after_cond.extend(out.iter().copied());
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
                    live.remove(&*name.text);
                    live.extend(out.iter().copied());
                    live
                });
                self.expr(*iter, head)
            }
            Stmt::Break { .. } => self.loops.last().map_or(out, |l| l.after.clone()),
            Stmt::Continue { .. } => self.loops.last().map_or(out, |l| l.head.clone()),
            Stmt::Match { scrut, arms, .. } => {
                let mut live = Live::new();
                for arm in arms {
                    let mut arm_live = self.block(&arm.body, out.clone());
                    for b in arm.pat.binds() {
                        arm_live.remove(&*b.text);
                    }
                    live.extend(arm_live);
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
        }
    }

    /// Live at the start of a loop body whose next iteration starts with `head` live and
    /// whose `break` leaves with `after` live.
    fn loop_body(&mut self, body: &'a Block, head: Live<'a>, after: Live<'a>) -> Live<'a> {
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
    fn settle(
        &mut self,
        at: u32,
        start: Live<'a>,
        step: impl Fn(&mut Self, &Live<'a>) -> Live<'a>,
    ) -> Live<'a> {
        let record = self.record;
        self.record = false;
        let mut head = start;
        if let Some(previous) = self.heads.get(&at) {
            head.extend(previous.iter().copied());
        }
        loop {
            let next = step(self, &head);
            if next == head {
                break;
            }
            head = next;
        }
        self.heads.insert(at, head.clone());
        self.record = record;
        if record {
            let again = step(self, &head);
            debug_assert_eq!(again, head);
        }
        head
    }

    /// Live before evaluating `id`, given `out` live after it. Visits the parts in
    /// reverse of the order the compiler evaluates them.
    fn expr(&mut self, id: ExprId, out: Live<'a>) -> Live<'a> {
        match &self.ex(id).kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Text(_)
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
                if live.insert(&*n.text) && self.record {
                    self.last.insert(id);
                }
                live
            }
            ExprKind::Field(base, _) => match self.ann.res[id.0 as usize] {
                Res::Variant(_) | Res::FuncRef(_) => out,
                _ => self.expr(*base, out),
            },
            ExprKind::Call { callee, args, .. } => {
                let live = self.exprs(args, out);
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
                live.extend(self.at_return.iter().copied());
                self.expr(*inner, live)
            }
            // Creating a function value reads its captures. Its body runs later, with
            // its own copies, and is analyzed on its own.
            ExprKind::Lambda(_) => {
                let mut live = out;
                if let Some(names) = self.ann.captures.get(&id.0) {
                    live.extend(names.iter().map(|n| &**n));
                }
                live
            }
            ExprKind::List(items) => self.exprs(items, out),
            ExprKind::Index(base, index) => {
                let live = self.expr(*index, out);
                self.expr(*base, live)
            }
            ExprKind::Record { fields, base, .. } => {
                let mut live = out;
                let last = base.filter(|b| record_base_last(self.f, self.ann, *b));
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
                let mut live = Live::new();
                for (pat, value) in arms {
                    let mut arm_live = self.expr(*value, out.clone());
                    for b in pat.binds() {
                        arm_live.remove(&*b.text);
                    }
                    live.extend(arm_live);
                }
                self.expr(*scrut, live)
            }
            ExprKind::If(c, a, b) => {
                let mut live = self.expr(*a, out.clone());
                live.extend(self.expr(*b, out));
                self.expr(*c, live)
            }
            ExprKind::Unary(_, x) => self.expr(*x, out),
            ExprKind::Binary(op, l, r) => {
                let after_left = if matches!(op, BinOp::And | BinOp::Or) {
                    // The right side may not run, so what is live after the left side
                    // includes what is live after the whole expression.
                    let mut live = self.expr(*r, out.clone());
                    live.extend(out);
                    live
                } else {
                    self.expr(*r, out)
                };
                self.expr(*l, after_left)
            }
        }
    }

    fn exprs(&mut self, items: &[ExprId], mut live: Live<'a>) -> Live<'a> {
        for &i in items.iter().rev() {
            live = self.expr(i, live);
        }
        live
    }
}
