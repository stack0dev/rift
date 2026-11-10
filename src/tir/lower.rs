//! Builds the typed form of one function from its checked source.
//!
//! A function has a typed form when it has no type parameters; its parameters, result,
//! locals, and every expression are integers, `F64`, `Bool`, `Unit`, `Text`, or lists
//! and maps of those; and it uses only literals, names, unary and binary operators,
//! `if`, `while`, `for`, `let`, `var`, assignment, `return`, `break`, `continue`,
//! `requires`, `ensures`, list literals, `list[index]`, and calls of other functions and
//! of the prelude functions the runtime implements whose parameters and result have
//! those types. It may have effects. Whether the functions it calls have a typed form
//! is decided per run (`NumberFunctions`).
//!
//! Text, lists, and maps are owned values (`Kind::Value`). Lowering treats them like
//! numbers, then `own::insert` adds the `Dup` and `Drop` instructions of the ownership
//! rule.
//!
//! The order of operations, of possible errors, and of step counts follows the bytecode
//! compiler (`src/compile.rs`) exactly.
//!
//! Values that differ by path are found with the standard method for structured code:
//! each variable's current value is kept while lowering. Where paths join, a variable
//! whose value differs between the incoming paths becomes a parameter of the joining
//! block. A variable assigned inside a loop is a parameter of the loop's first block.

use std::collections::BTreeSet;

use super::{Block, BlockId, Builtin, Callee, Const, End, Func, Inst, Kind, Op, Target, Val};
use crate::ast::{self, BinOp, ExprId, ExprKind, FnDef, Stmt, UnOp};
use crate::check::{Annotations, Iface, IntKind, Res, SymbolId, Ty};
use crate::compile::{Arith, Rel};
use crate::span::Span;
use crate::store::Workspace;
use crate::value::Value;

/// The bytecode compiler stops using its typed number instructions in a chunk with this
/// many constants or locals (`LOWER_ROOM` in `src/compile.rs`). It then turns `x = x + k`
/// into `AddLocal`, whose overflow error reports the span of `x`. A function whose chunk
/// is that large has no typed form, so its errors stay the bytecode's.
const BYTECODE_ROOM: usize = 0x2000;

/// Builds the typed form of function `id` and checks it with `verify`. `Err` says why
/// the function has no typed form by itself. The workspace must have no errors.
///
/// Panics when `verify` rejects the result: that is a bug in this lowering.
pub fn lower(ws: &Workspace, id: SymbolId) -> Result<Func, String> {
    let entry = ws
        .defs
        .get(id as usize)
        .and_then(Option::as_ref)
        .ok_or("it is not a definition")?;
    let f = match entry.parsed.as_ref().map(|d| &d.kind) {
        Some(ast::DefKind::Function(f)) if !f.is_extern => f,
        _ => return Err("it is not a function with a body".into()),
    };
    let ann = entry.ann.as_ref().ok_or("its body was not checked")?;
    let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] else {
        return Err("it has no signature".into());
    };
    if !sig.tparams.is_empty() {
        return Err("it has type parameters".into());
    }
    if !ws.compile_options.typed_arith {
        return Err("the bytecode compiler does not use typed instructions".into());
    }
    let chunk = ws.chunk_ref(id).ok_or("it has no bytecode")?;
    if chunk.consts.len() >= BYTECODE_ROOM || chunk.nlocals as usize >= BYTECODE_ROOM {
        return Err(format!(
            "its bytecode has {} constants and {} locals; from {BYTECODE_ROOM} on, the \
             bytecode reports some errors at other positions",
            chunk.consts.len(),
            chunk.nlocals
        ));
    }
    let ret = kind_of(&sig.ret).ok_or_else(|| format!("it returns {}", type_name(&sig.ret)))?;
    let mut l = Lowerer::new(ws, f, ann, &entry.text);
    let mut params = Vec::with_capacity(sig.params.len());
    for (name, ty) in &sig.params {
        let kind =
            kind_of(ty).ok_or_else(|| format!("its parameter `{name}` is {}", type_name(ty)))?;
        let v = l.new_val(kind);
        params.push(v);
        l.vars.push(Var {
            name: name.to_string(),
            kind,
            value: v,
        });
    }
    l.body(ret)?;
    let mut func = Func {
        symbol: id,
        name: ws.qualified_name(id).into(),
        params,
        ret,
        kinds: l.kinds,
        blocks: l
            .blocks
            .into_iter()
            .map(|b| Block {
                params: b.params,
                insts: b.insts,
                end: b.end.expect("every block lowering creates ends"),
            })
            .collect(),
        callees: l.callees,
        externs: l.externs,
        values: l.values,
        text: entry.text.as_str().into(),
    };
    super::own::insert(&mut func);
    if let Err(e) = super::verify(&func) {
        panic!(
            "the typed form of `{}` is not well formed: {e}\n{func}",
            func.name
        );
    }
    Ok(func)
}

/// The kind of a value of type `t`, when the typed form holds it: a number, `Bool`, or
/// `Unit` as itself, and `Text`, or a list or map of types it holds, as an owned value.
pub(super) fn kind_of(t: &Ty) -> Option<Kind> {
    match t {
        Ty::Int(k) => Some(Kind::Int(*k)),
        Ty::F64 => Some(Kind::F64),
        Ty::Bool => Some(Kind::Bool),
        Ty::Unit => Some(Kind::Unit),
        Ty::Text => Some(Kind::Value),
        Ty::List(item) => kind_of(item).map(|_| Kind::Value),
        Ty::Map(key, value) => kind_of(key).and(kind_of(value)).map(|_| Kind::Value),
        _ => None,
    }
}

/// A short description of the part of type `t` that the typed form does not hold, for
/// the reason a function does not qualify.
fn type_name(t: &Ty) -> String {
    match t {
        Ty::List(item) => format!("a list of {}", type_name(item)),
        Ty::Map(key, value) if kind_of(key).is_some() => format!("a map to {}", type_name(value)),
        Ty::Map(key, _) => format!("a map from {}", type_name(key)),
        Ty::Option(_) => "an `Option`".into(),
        Ty::Result(..) => "a `Result`".into(),
        Ty::Fn(_) => "a function value".into(),
        Ty::Named(..) => "a record, union, or nominal type".into(),
        Ty::Param(_) => "a type parameter".into(),
        _ => "a type the typed form does not hold".into(),
    }
}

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

struct Lowerer<'a> {
    ws: &'a Workspace,
    f: &'a FnDef,
    ann: &'a Annotations,
    text: &'a str,
    kinds: Vec<Kind>,
    blocks: Vec<Building>,
    /// The block being built, or `None` after a `return`, `break`, or `continue`.
    cur: Option<usize>,
    /// The variables in scope, innermost last.
    vars: Vec<Var>,
    loops: Vec<Loop>,
    /// Where `return` goes when there are `ensures` checks.
    epilogue: Option<Join>,
    callees: Vec<Callee>,
    externs: Vec<Callee>,
    /// The constants of `Op::ConstValue`.
    values: Vec<Value>,
}

impl<'a> Lowerer<'a> {
    fn new(ws: &'a Workspace, f: &'a FnDef, ann: &'a Annotations, text: &'a str) -> Self {
        Lowerer {
            ws,
            f,
            ann,
            text,
            kinds: Vec::new(),
            blocks: vec![Building {
                params: Vec::new(),
                insts: Vec::new(),
                end: None,
            }],
            cur: Some(0),
            vars: Vec::new(),
            loops: Vec::new(),
            epilogue: None,
            callees: Vec::new(),
            externs: Vec::new(),
            values: Vec::new(),
        }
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
        self.text
            .get(span.start as usize..span.end as usize)
            .unwrap_or("?")
    }

    /// The kind of expression `id`, or why the function does not qualify.
    fn kind(&self, id: ExprId) -> Result<Kind, String> {
        let t = self.ty(id);
        kind_of(t).ok_or_else(|| format!("it uses {}", type_name(t)))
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

    /// The function body: `requires` checks, the statements, the implicit return of a
    /// `Unit` function, and the `ensures` checks.
    fn body(&mut self, ret: Kind) -> Result<(), String> {
        for &r in &self.f.requires {
            self.contract(r, "requires")?;
        }
        if !self.f.ensures.is_empty() {
            self.epilogue = Some(Join {
                vars: self.vars.len(),
                extra: vec![ret],
                edges: Vec::new(),
            });
        }
        let body = self
            .f
            .body
            .as_ref()
            .ok_or("it is not a function with a body")?;
        self.block(body)?;
        if self.cur.is_some() {
            if ret != Kind::Unit {
                return Err("the end of its body can be reached".into());
            }
            let end = Span::new(body.span.end as usize - 1, body.span.end as usize);
            let unit = self.value(Op::Const(Const::Unit), Kind::Unit, end);
            self.ret(unit);
        }
        if let Some(join) = self.epilogue.take() {
            let result = self.finish(join);
            if self.cur.is_none() {
                return Ok(());
            }
            self.vars.push(Var {
                name: "result".into(),
                kind: ret,
                value: result[0],
            });
            for &e in &self.f.ensures {
                self.contract(e, "ensures")?;
            }
            self.end(End::Return(result[0]));
        }
        Ok(())
    }

    /// A `requires` or `ensures` check, with the bytecode's message.
    fn contract(&mut self, cond: ExprId, kind: &str) -> Result<(), String> {
        let span = self.ex(cond).span;
        let c = self.expr(cond)?;
        let message = format!("`{kind} {}` failed", self.source(span));
        self.emit(
            Op::Check {
                cond: c,
                message: message.into(),
            },
            None,
            span,
        );
        Ok(())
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

    fn block(&mut self, b: &'a ast::Block) -> Result<(), String> {
        let mark = self.vars.len();
        for s in &b.stmts {
            if self.cur.is_none() {
                // The rest of the block is not reached.
                break;
            }
            self.stmt(s)?;
        }
        self.vars.truncate(mark);
        Ok(())
    }

    fn stmt(&mut self, s: &'a Stmt) -> Result<(), String> {
        match s {
            Stmt::Let { name, value, .. } => {
                let kind = self.kind(*value)?;
                let v = self.expr(*value)?;
                if &*name.text != "_" {
                    self.vars.push(Var {
                        name: name.text.to_string(),
                        kind,
                        value: v,
                    });
                }
            }
            Stmt::Assign { target, value, .. } => {
                let v = self.expr(*value)?;
                if let Some(span) = self.add_local_span(&target.text, *value) {
                    let cur = self.cur.expect("an addition leaves the path reachable");
                    let add = self.blocks[cur]
                        .insts
                        .last_mut()
                        .expect("the addition is the last instruction");
                    debug_assert_eq!(add.dst, Some(v));
                    add.span = span;
                }
                let i = self
                    .lookup(&target.text)
                    .ok_or_else(|| format!("it assigns `{}`, which is not a local", target.text))?;
                self.vars[i].value = v;
            }
            Stmt::If {
                cond, then, els, ..
            } => self.if_stmt(*cond, then, els.as_deref())?,
            Stmt::While { cond, body, .. } => self.while_loop(*cond, body)?,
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
                    Some(v) => self.expr(*v)?,
                    None => self.value(Op::Const(Const::Unit), Kind::Unit, *span),
                };
                self.ret(v);
            }
            Stmt::Expr { expr, .. } => {
                self.expr(*expr)?;
            }
            Stmt::For {
                name, iter, body, ..
            } => self.for_loop(name, *iter, body)?,
            Stmt::Match { .. } => return Err("it uses `match`".into()),
        }
        Ok(())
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

    fn if_stmt(
        &mut self,
        cond: ExprId,
        then: &'a ast::Block,
        els: Option<&'a ast::Else>,
    ) -> Result<(), String> {
        let c = self.expr(cond)?;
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
                self.block(then)?;
                if self.cur.is_some() {
                    self.jump_to(&mut join, Vec::new());
                }
            }
            Some(e) => {
                let (t, f) = self.branch(c);
                self.enter(t);
                self.block(then)?;
                if self.cur.is_some() {
                    self.jump_to(&mut join, Vec::new());
                }
                self.restore(&before);
                self.enter(f);
                match e {
                    ast::Else::Block(b) => self.block(b)?,
                    ast::Else::If(s) => self.stmt(s)?,
                }
                if self.cur.is_some() {
                    self.jump_to(&mut join, Vec::new());
                }
            }
        }
        self.restore(&before);
        self.finish(join);
        Ok(())
    }

    /// `while cond { body }`. The header tests the condition; the variables the body
    /// assigns are its parameters. The jump back from the end of the body and from each
    /// `continue` counts a step, as the bytecode's backward jump does.
    fn while_loop(&mut self, cond: ExprId, body: &'a ast::Block) -> Result<(), String> {
        let assigned = self.assigned_in(body);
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
        let c = self.expr(cond)?;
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
        self.block(body)?;
        if self.cur.is_some() {
            self.back_edge(header, &assigned, span);
        }
        let l = self.loops.pop().expect("pushed above");
        self.restore(&at_header);
        self.finish(l.exit);
        Ok(())
    }

    /// `for name in iter { body }`, as the bytecode compiles it: the list is evaluated
    /// once and held, and an index goes from 0 while it is below the list's length,
    /// read again before each element. The end of the body and each `continue` go to
    /// the step to the next element, which counts a step on its jump back.
    fn for_loop(
        &mut self,
        name: &'a ast::Ident,
        iter: ExprId,
        body: &'a ast::Block,
    ) -> Result<(), String> {
        let span = self.ex(iter).span;
        let item = match self.ty(iter) {
            Ty::List(t) => kind_of(t).ok_or_else(|| format!("it uses {}", type_name(t)))?,
            other => return Err(format!("it goes through {}", type_name(other))),
        };
        let list = self.expr(iter)?;
        let outer = self.vars.len();
        let i64 = Kind::Int(IntKind::I64);
        let zero = self.value(Op::Const(Const::Int(0)), i64, span);
        // A name no program can write, so `lookup` never finds it.
        self.vars.push(Var {
            name: "$index".into(),
            kind: i64,
            value: zero,
        });
        let mut assigned = self.assigned_in(body);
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
        let len = self.value(Op::ListLen { list }, i64, span);
        let more = self.value(
            Op::Compare {
                kind: i64,
                rel: Rel::Lt,
                a: index,
                b: len,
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
        let element = self.value(Op::Index { list, index }, Kind::Value, name.span);
        let element = self.unboxed(element, item, name.span);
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
        self.block(body)?;
        let mut l = self.loops.pop().expect("pushed above");
        let mut next = l.next.take().expect("set above");
        if self.cur.is_some() {
            self.jump_to(&mut next, Vec::new());
        }
        self.finish(next);
        if self.cur.is_some() {
            let one = self.value(Op::Const(Const::Int(1)), i64, span);
            let index = self.vars[outer].value;
            let after = self.value(
                Op::IntArith {
                    kind: IntKind::I64,
                    op: Arith::Add,
                    a: index,
                    b: one,
                },
                i64,
                span,
            );
            self.vars[outer].value = after;
            self.back_edge(header, &assigned, span);
        }
        self.restore(&at_header);
        self.finish(l.exit);
        self.vars.truncate(outer);
        Ok(())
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

    /// The variables in scope that `body` assigns, at any depth, in scope order. A
    /// variable that the body declares again is its own.
    fn assigned_in(&self, body: &ast::Block) -> Vec<usize> {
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
                Stmt::Break { .. }
                | Stmt::Continue { .. }
                | Stmt::Return { .. }
                | Stmt::Expr { .. } => {}
            }
        }
        let mut out = BTreeSet::new();
        scan_block(self, body, &mut Vec::new(), &mut out);
        out.into_iter().collect()
    }

    fn expr(&mut self, id: ExprId) -> Result<Val, String> {
        let kind = self.kind(id)?;
        let e = self.ex(id);
        let span = e.span;
        Ok(match &e.kind {
            ExprKind::Int(v) => {
                if !matches!(kind, Kind::Int(_)) {
                    return Err("it has an integer literal that is not an integer".into());
                }
                self.value(Op::Const(Const::Int(*v as i64)), kind, span)
            }
            ExprKind::Float(v) => self.value(Op::Const(Const::F64(*v)), kind, span),
            ExprKind::Bool(b) => self.value(Op::Const(Const::Bool(*b)), kind, span),
            ExprKind::Unit => self.value(Op::Const(Const::Unit), kind, span),
            ExprKind::Name(n) => match &self.ann.res[id.0 as usize] {
                Res::Variant(_) | Res::FuncRef(_) => {
                    return Err(format!("it uses `{}` as a value", n.text));
                }
                _ => {
                    let i = self
                        .lookup(&n.text)
                        .ok_or_else(|| format!("it reads `{}`, which is not a local", n.text))?;
                    self.vars[i].value
                }
            },
            ExprKind::Call { args, .. } => self.call(id, args, kind, span)?,
            ExprKind::If(c, a, b) => {
                let cv = self.expr(*c)?;
                let (t, f) = self.branch(cv);
                let mut join = Join {
                    vars: self.vars.len(),
                    extra: vec![kind],
                    edges: Vec::new(),
                };
                self.enter(t);
                let av = self.expr(*a)?;
                self.jump_to(&mut join, vec![av]);
                self.enter(f);
                let bv = self.expr(*b)?;
                self.jump_to(&mut join, vec![bv]);
                self.finish(join)[0]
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
                    let a = self.expr(*x)?;
                    self.value(Op::IntNeg { kind: k, a }, kind, span)
                }
                (_, Kind::F64) => {
                    let a = self.expr(*x)?;
                    self.value(Op::F64Neg { a }, kind, span)
                }
                _ => return Err("it negates a value that is not a number".into()),
            },
            ExprKind::Unary(UnOp::Not, x) => {
                let a = self.expr(*x)?;
                self.value(Op::Not { a }, kind, span)
            }
            ExprKind::Binary(op, l, r) => self.binary(*op, *l, *r, kind, span)?,
            ExprKind::Text(t) => {
                let text = Value::text(t);
                let i = match self.values.iter().position(|v| *v == text) {
                    Some(i) => i,
                    None => {
                        self.values.push(text);
                        self.values.len() - 1
                    }
                };
                self.value(Op::ConstValue(i as u32), kind, span)
            }
            ExprKind::List(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for &i in items {
                    let v = self.expr(i)?;
                    vals.push(self.boxed(v, span));
                }
                self.value(Op::MakeList { items: vals }, kind, span)
            }
            ExprKind::Index(base, index) => {
                let list = self.expr(*base)?;
                let index = self.expr(*index)?;
                let element = self.value(Op::Index { list, index }, Kind::Value, span);
                self.unboxed(element, kind, span)
            }
            ExprKind::Field(..) => return Err("it reads a field".into()),
            ExprKind::Record { .. } => return Err("it makes a record".into()),
            ExprKind::Match(..) => return Err("it uses `match`".into()),
            ExprKind::Lambda(_) => return Err("it makes a function value".into()),
            ExprKind::Try(_) => return Err("it uses `?`".into()),
        })
    }

    /// A call: the arguments left to right, a step, then the call, as in the bytecode.
    fn call(&mut self, id: ExprId, args: &[ExprId], kind: Kind, span: Span) -> Result<Val, String> {
        let func = match &self.ann.res[id.0 as usize] {
            Res::Call(func) => *func,
            Res::CallValue => return Err("it calls a function value".into()),
            _ => return Err("it builds a value with a call".into()),
        };
        let Some(Iface::Function(sig)) = &self.ws.ifaces[func as usize] else {
            return Err(format!(
                "it calls `{}`, which has no signature",
                self.ws.qualified_name(func)
            ));
        };
        if !sig.is_extern {
            let mut vals = Vec::with_capacity(args.len());
            for &a in args {
                vals.push(self.expr(a)?);
            }
            self.emit(Op::Step, None, span);
            if !self.callees.iter().any(|c| c.symbol == func) {
                self.callees.push(Callee {
                    symbol: func,
                    name: self.ws.qualified_name(func).into(),
                });
            }
            return Ok(self.value(Op::Call { func, args: vals }, kind, span));
        }
        let header = self.ws.headers[func as usize].as_ref();
        if !header.is_some_and(|h| Some(h.module) == self.ws.prelude) {
            return Err(format!(
                "it calls `{}`, which the typed form does not run",
                self.ws.qualified_name(func)
            ));
        }
        if let Some(builtin) = header.and_then(|h| Builtin::of(&h.name))
            && sig.effects.0 == 0
        {
            let mut vals = Vec::with_capacity(args.len());
            for &a in args {
                vals.push(self.expr(a)?);
            }
            self.emit(Op::Step, None, span);
            return Ok(self.value(
                Op::CallBuiltin {
                    builtin,
                    args: vals,
                },
                kind,
                span,
            ));
        }
        // The type arguments the bytecode passes: only those of a function whose type
        // parameter has a bound, such as `list_sort`. The argument and result kinds come
        // from the types of the expressions, which `expr` checks.
        let types: Box<[Ty]> = self.ann.call_types.get(&id.0).cloned().unwrap_or_default();
        // A parameter whose type is a type parameter takes an owned value, which the
        // runtime reads as any type.
        let mut vals = Vec::with_capacity(args.len());
        for (&a, (_, t)) in args.iter().zip(&sig.params) {
            let v = self.expr(a)?;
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
        let op = Op::CallExtern {
            func,
            types,
            args: vals,
        };
        Ok(match sig.ret {
            Ty::Param(_) => {
                let v = self.value(op, Kind::Value, span);
                self.unboxed(v, kind, span)
            }
            _ => self.value(op, kind, span),
        })
    }

    fn binary(
        &mut self,
        op: BinOp,
        l: ExprId,
        r: ExprId,
        kind: Kind,
        span: Span,
    ) -> Result<Val, String> {
        if matches!(op, BinOp::And | BinOp::Or) {
            // `a && b` is `a` when `a` is false, else `b`; `a || b` is `a` when `a` is
            // true. `b` runs only when needed.
            let a = self.expr(l)?;
            let mut join = Join {
                vars: self.vars.len(),
                extra: vec![Kind::Bool],
                edges: Vec::new(),
            };
            let side = if op == BinOp::And { 1 } else { 0 };
            self.branch_to(a, &mut join, side, vec![a]);
            let b = self.expr(r)?;
            self.jump_to(&mut join, vec![b]);
            return Ok(self.finish(join)[0]);
        }
        let operand = self.kind(l)?;
        let a = self.expr(l)?;
        let b = self.expr(r)?;
        if operand == Kind::Value {
            if *self.ty(l) != Ty::Text {
                return Err("it compares lists or maps".into());
            }
            let op = match op {
                BinOp::Add => Op::Concat { a, b },
                BinOp::Lt => Op::CompareText { rel: Rel::Lt, a, b },
                BinOp::Le => Op::CompareText { rel: Rel::Le, a, b },
                BinOp::Gt => Op::CompareText { rel: Rel::Gt, a, b },
                BinOp::Ge => Op::CompareText { rel: Rel::Ge, a, b },
                BinOp::Eq => Op::CompareText { rel: Rel::Eq, a, b },
                BinOp::Ne => Op::CompareText { rel: Rel::Ne, a, b },
                _ => return Err("it does arithmetic on text".into()),
            };
            return Ok(self.value(op, kind, span));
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
            (Some(op), Kind::Int(k)) => Op::IntArith { kind: k, op, a, b },
            (Some(op), Kind::F64) => Op::F64Arith { op, a, b },
            (Some(_), _) => return Err("it does arithmetic on a value that is not a number".into()),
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
        Ok(self.value(op, kind, span))
    }
}

/// The target of a jump to a joining block that is not made yet.
fn placeholder() -> Target {
    Target {
        block: BlockId(u32::MAX),
        args: Vec::new(),
    }
}
