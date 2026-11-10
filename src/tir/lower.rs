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
//! treats owned values like numbers, then `own::insert` adds the `Dup` and `Drop`
//! instructions of the ownership rule.
//!
//! A function value written in the definition gets a typed form of its own, kept in
//! `Func::lambdas` by the index its bytecode has in `Chunk::lambdas`. If one has no typed
//! form, the definition has none.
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

use super::{Block, BlockId, Builtin, Callee, Const, End, Func, Inst, Kind, Op, Target, Val};
use crate::ast::{self, BinOp, ExprId, ExprKind, FnDef, PatKind, Pattern, Stmt, UnOp};
use crate::check::{Annotations, FnTy, Iface, IntKind, Res, SymbolId, Ty};
use crate::compile::{Arith, CallKind, Chunk, Rel};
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
    if !ws.compile_options.typed_arith {
        return Err("the bytecode compiler does not use typed instructions".into());
    }
    let chunk = ws.chunk_ref(id).ok_or("it has no bytecode")?;
    for c in std::iter::once(chunk).chain(chunk.lambdas.iter().map(|c| &**c)) {
        if c.consts.len() >= BYTECODE_ROOM || c.nlocals as usize >= BYTECODE_ROOM {
            return Err(format!(
                "its bytecode has {} constants and {} locals; from {BYTECODE_ROOM} on, the \
                 bytecode reports some errors at other positions",
                c.consts.len(),
                c.nlocals
            ));
        }
    }
    let ret =
        kind_of(ws, &sig.ret).ok_or_else(|| format!("it returns {}", type_name(ws, &sig.ret)))?;
    let last_reads = crate::liveness::last_reads(f, ann);
    let field_takes = crate::liveness::field_takes(f, ann, &last_reads);
    let order = Rc::new(lambda_indexes(f));
    let mut l = Lowerer::new(ws, f, ann, &entry.text, chunk, order, field_takes);
    l.lambdas = (0..l.order.len()).map(|_| None).collect();
    let mut params = Vec::with_capacity(sig.params.len());
    for (name, ty) in &sig.params {
        let kind = kind_of(ws, ty)
            .ok_or_else(|| format!("its parameter `{name}` is {}", type_name(ws, ty)))?;
        let v = l.new_val(kind);
        params.push(v);
        l.vars.push(Var {
            name: name.to_string(),
            kind,
            value: v,
        });
    }
    l.body(ret)?;
    // A function value in code that does not run is never made, so it has no form.
    let mut lambdas = std::mem::take(&mut l.lambdas)
        .into_iter()
        .collect::<Option<Vec<Func>>>()
        .ok_or("it has a function value in code that does not run")?;
    let mut func = l.finish_func(params, ret, ws.qualified_name(id).into());
    for lambda in &mut lambdas {
        lambda.callees = func.callees.clone();
        lambda.externs = func.externs.clone();
    }
    func.lambdas = lambdas;
    Ok(func)
}

/// The index of each function value of `f` in `Chunk::lambdas`. The bytecode compiler
/// numbers them in the order it compiles them: the `requires` lines, the body, then the
/// `ensures` lines, each in written order, a function value before the ones written
/// inside it. The function values of `example` lines come after those and have no
/// typed form.
fn lambda_indexes(f: &FnDef) -> HashMap<ExprId, u32> {
    let within = |inner: Span, outer: Span| outer.start <= inner.start && inner.end <= outer.end;
    let span_of = |e: ExprId| f.exprs[e.0 as usize].span;
    let mut found: Vec<(u32, u32, ExprId)> = Vec::new();
    for (i, e) in f.exprs.iter().enumerate() {
        if !matches!(e.kind, ExprKind::Lambda(_)) {
            continue;
        }
        let section = if f.requires.iter().any(|&r| within(e.span, span_of(r))) {
            0
        } else if f.body.as_ref().is_some_and(|b| within(e.span, b.span)) {
            1
        } else if f.ensures.iter().any(|&r| within(e.span, span_of(r))) {
            2
        } else {
            continue;
        };
        found.push((section, e.span.start, ExprId(i as u32)));
    }
    found.sort_by_key(|&(section, start, _)| (section, start));
    found
        .into_iter()
        .enumerate()
        .map(|(i, (_, _, id))| (id, i as u32))
        .collect()
}

/// Whether a value of type `t` is an owned value (`Kind::Value`) when the typed form
/// holds it: text, a list, a map, an `Option`, a `Result`, a record, a union, a function
/// value, a type parameter, or a nominal type over one of those. This is the one list of the owned
/// types. A generic function has one typed form, so a value of a type parameter is an
/// owned value whatever type a call gives it.
pub(super) fn owned_type(ws: &Workspace, t: &Ty) -> bool {
    match t {
        Ty::Text
        | Ty::List(_)
        | Ty::Map(..)
        | Ty::Option(_)
        | Ty::Result(..)
        | Ty::Fn(_)
        | Ty::Param(_) => true,
        Ty::Named(id, _) => match &ws.ifaces[*id as usize] {
            Some(Iface::Record { .. } | Iface::Union { .. }) => true,
            Some(Iface::Nominal { inner }) => owned_type(ws, inner),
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
        Ty::Named(id, _) if let Some(Iface::Nominal { inner }) = &ws.ifaces[*id as usize] => {
            kind_of(ws, inner)
        }
        t if owned_type(ws, t) => Some(Kind::Value),
        _ => None,
    }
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

/// A short description of the part of type `t` that the typed form does not hold, for
/// the reason a function does not qualify.
fn type_name(ws: &Workspace, t: &Ty) -> String {
    match t {
        Ty::List(item) => format!("a list of {}", type_name(ws, item)),
        Ty::Map(key, value) if kind_of(ws, key).is_some() => {
            format!("a map to {}", type_name(ws, value))
        }
        Ty::Map(key, _) => format!("a map from {}", type_name(ws, key)),
        Ty::Named(id, _) if let Some(Iface::Nominal { inner }) = &ws.ifaces[*id as usize] => {
            format!("a nominal type over {}", type_name(ws, inner))
        }
        Ty::Fn(_) => "a function value".into(),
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
    /// The symbols in `callees`, so that adding one does not search the list.
    callee_symbols: HashSet<SymbolId>,
    externs: Vec<Callee>,
    /// The constants of `Op::ConstValue`.
    values: Vec<Value>,
    /// The field reads that the bytecode compiles to `TakeField`, before its type test
    /// (`liveness::field_takes`).
    field_takes: HashSet<ExprId>,
    /// The definition's bytecode, whose function values the typed ones match.
    chunk: &'a Chunk,
    /// The index of each function value of the definition (`lambda_indexes`).
    order: Rc<HashMap<ExprId, u32>>,
    /// The typed forms of the definition's function values made so far, by index. The
    /// definition and its function values share this list and `callees` and `externs`.
    lambdas: Vec<Option<Func>>,
}

/// The body of an arm of a `match`: a block for a statement, a value for an
/// expression.
enum ArmBody<'a> {
    Block(&'a ast::Block),
    Value(ExprId),
}

impl<'a> Lowerer<'a> {
    fn new(
        ws: &'a Workspace,
        f: &'a FnDef,
        ann: &'a Annotations,
        text: &'a str,
        chunk: &'a Chunk,
        order: Rc<HashMap<ExprId, u32>>,
        field_takes: HashSet<ExprId>,
    ) -> Self {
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
            callee_symbols: HashSet::new(),
            externs: Vec::new(),
            values: Vec::new(),
            field_takes,
            chunk,
            order,
            lambdas: Vec::new(),
        }
    }

    /// The typed form of what was lowered, with the `Dup` and `Drop` instructions of the
    /// ownership rule, checked by `verify`.
    ///
    /// Panics when `verify` rejects it: that is a bug in this lowering.
    fn finish_func(self, params: Vec<Val>, ret: Kind, name: Box<str>) -> Func {
        let mut func = Func {
            symbol: self.chunk.symbol,
            name,
            params,
            ret,
            kinds: self.kinds,
            blocks: self
                .blocks
                .into_iter()
                .map(|b| Block {
                    params: b.params,
                    insts: b.insts,
                    end: b.end.expect("every block lowering creates ends"),
                })
                .collect(),
            callees: self.callees,
            externs: self.externs,
            values: self.values,
            text: self.text.into(),
            lambdas: Vec::new(),
        };
        super::own::insert(&mut func);
        if let Err(e) = super::verify(&func) {
            panic!(
                "the typed form of `{}` is not well formed: {e}\n{func}",
                func.name
            );
        }
        func
    }

    /// `fn(params) -> T { body }`: the typed form of the function value, kept by its
    /// index, and the value made from its captures. The captures are read in the order
    /// the bytecode pushes them; the value's own form takes them after its parameters.
    fn lambda(&mut self, id: ExprId, l: &'a ast::Lambda, span: Span) -> Result<Val, String> {
        let Ty::Fn(fty) = self.ty(id) else {
            return Err("it makes a function value the checker did not resolve".into());
        };
        let names: &'a [Box<str>] = self.ann.captures.get(&id.0).map_or(&[], Vec::as_slice);
        let mut captures = Vec::with_capacity(names.len());
        let mut kinds = Vec::with_capacity(names.len());
        for c in names {
            let i = self
                .lookup(c)
                .ok_or_else(|| format!("it captures `{c}`, which is not a local"))?;
            kinds.push(self.vars[i].kind);
            let v = self.vars[i].value;
            captures.push(self.boxed(v, span));
        }
        let index = *self
            .order
            .get(&id)
            .ok_or("it has a function value the bytecode does not number")?;
        let nparams = self.chunk.lambdas.get(index as usize).map(|c| c.nparams);
        assert_eq!(
            nparams,
            Some(l.params.len() as u16),
            "function value {index} of `{}` is not the bytecode's",
            self.ws.qualified_name(self.chunk.symbol)
        );
        let func = self.lambda_form(index, l, fty, names, &kinds)?;
        self.lambdas[index as usize] = Some(func);
        Ok(self.value(Op::MakeClosure { index, captures }, Kind::Value, span))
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
    ) -> Result<Func, String> {
        let last_reads = crate::liveness::last_reads_in(self.f, self.ann, &l.body);
        let field_takes = crate::liveness::field_takes_in(self.f, self.ann, &l.body, &last_reads);
        let mut child = Lowerer::new(
            self.ws,
            self.f,
            self.ann,
            self.text,
            self.chunk,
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
        let (params, ret) = lowered?;
        let name = format!("{}/fn{index}", self.ws.qualified_name(self.chunk.symbol));
        Ok(child.finish_func(params, ret, name.into()))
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
    ) -> Result<(Vec<Val>, Kind), String> {
        let mut params = Vec::with_capacity(l.params.len() + names.len());
        for ((name, _), ty) in l.params.iter().zip(&fty.params) {
            let kind = kind_of(self.ws, ty).ok_or_else(|| {
                format!(
                    "a function value's parameter `{}` is {}",
                    name.text,
                    type_name(self.ws, ty)
                )
            })?;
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
        let ret = kind_of(self.ws, &fty.ret)
            .ok_or_else(|| format!("a function value returns {}", type_name(self.ws, &fty.ret)))?;
        self.block(&l.body)?;
        if self.cur.is_some() {
            if ret != Kind::Unit {
                return Err("the end of a function value's body can be reached".into());
            }
            let end = Span::new(l.body.span.end as usize - 1, l.body.span.end as usize);
            let unit = self.value(Op::Const(Const::Unit), Kind::Unit, end);
            self.end(End::Return(unit));
        }
        Ok((params, ret))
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
    fn call_value(
        &mut self,
        callee: ExprId,
        args: &[ExprId],
        kind: Kind,
        span: Span,
    ) -> Result<Val, String> {
        // The checker records no type for a callee that is a name.
        let f = match &self.ex(callee).kind {
            ExprKind::Name(n) => {
                let i = self
                    .lookup(&n.text)
                    .ok_or_else(|| format!("it calls `{}`, which is not a local", n.text))?;
                self.vars[i].value
            }
            _ => self.expr(callee)?,
        };
        let mut vals = Vec::with_capacity(args.len());
        for &a in args {
            let v = self.expr(a)?;
            vals.push(self.boxed(v, span));
        }
        self.emit(Op::Step, None, span);
        let v = self.value(Op::CallValue { f, args: vals }, Kind::Value, span);
        Ok(self.unboxed(v, kind, span))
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
        self.kind_of_type(self.ty(id))
    }

    /// The kind of a value of type `t`, or why the function does not qualify.
    fn kind_of_type(&self, t: &Ty) -> Result<Kind, String> {
        kind_of(self.ws, t).ok_or_else(|| format!("it uses {}", type_name(self.ws, t)))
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
            Stmt::Match {
                scrut, arms, span, ..
            } => {
                let arms: Vec<_> = arms
                    .iter()
                    .map(|a| (&a.pat, ArmBody::Block(&a.body)))
                    .collect();
                self.match_on(*scrut, &arms, None, *span)?;
            }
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
            Ty::List(t) => self.kind_of_type(t)?,
            other => return Err(format!("it goes through {}", type_name(self.ws, other))),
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
                Res::Variant(tag) => self.make_variant(id, *tag, Vec::new(), span),
                Res::FuncRef(func) => self.func_ref(*func, span),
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
            ExprKind::Text(t) => self.const_value(Value::text(t), span),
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
            ExprKind::Field(base, name) => match &self.ann.res[id.0 as usize] {
                Res::Variant(tag) => self.make_variant(id, *tag, Vec::new(), span),
                Res::NominalValue => self.expr(*base)?,
                Res::Field(index) => self.field(id, *base, *index, kind, span)?,
                Res::FuncRef(func) => self.func_ref(*func, span),
                _ => return Err(format!("it uses `{}` as a value", name.text)),
            },
            ExprKind::Record { fields, base, .. } => {
                let Res::Record(order, total) = &self.ann.res[id.0 as usize] else {
                    return Err("it makes a record the checker did not resolve".into());
                };
                match base {
                    Some(b) => self.update_record(*b, fields, order, span)?,
                    None => self.make_record(fields, order, *total, span)?,
                }
            }
            ExprKind::Match(scrut, arms) => {
                let arms: Vec<_> = arms.iter().map(|(p, e)| (p, ArmBody::Value(*e))).collect();
                self.match_on(*scrut, &arms, Some(kind), span)?
                    .expect("a `match` value gives a value")
            }
            ExprKind::Lambda(l) => self.lambda(id, l, span)?,
            ExprKind::Try(inner) => self.try_value(*inner, kind, span)?,
        })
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
    fn field(
        &mut self,
        id: ExprId,
        base: ExprId,
        index: u16,
        kind: Kind,
        span: Span,
    ) -> Result<Val, String> {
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
                let record = self.expr(base)?;
                self.value(Op::Field { record, index }, Kind::Value, span)
            }
        };
        Ok(self.unboxed(v, kind, span))
    }

    /// A record literal without a base: the fields in written order, then the record in
    /// declaration order.
    fn make_record(
        &mut self,
        fields: &[(ast::Ident, ExprId)],
        order: &[u16],
        total: u16,
        span: Span,
    ) -> Result<Val, String> {
        let mut slots: Vec<Option<Val>> = vec![None; total as usize];
        for ((_, e), &decl) in fields.iter().zip(order) {
            let v = self.expr(*e)?;
            slots[decl as usize] = Some(self.boxed(v, span));
        }
        let fields = slots
            .into_iter()
            .collect::<Option<Vec<Val>>>()
            .ok_or("it makes a record without every field")?;
        Ok(self.value(Op::MakeRecord { fields }, Kind::Value, span))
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
    ) -> Result<Val, String> {
        let last = crate::liveness::record_base_last(self.f, self.ann, base);
        let first = if last { None } else { Some(self.expr(base)?) };
        let mut values = Vec::with_capacity(fields.len());
        for (_, e) in fields {
            let v = self.expr(*e)?;
            values.push(self.boxed(v, span));
        }
        let base = match first {
            Some(b) => b,
            None => self.expr(base)?,
        };
        Ok(self.value(
            Op::UpdateRecord {
                base,
                values,
                positions: order.into(),
            },
            Kind::Value,
            span,
        ))
    }

    /// `inner?`, as the bytecode compiles it: on tag 0 (`Ok` or `Some`) its value; on the
    /// other tag, the `?` passes an `Err` at its own position, the last character, and
    /// the function returns the value through its `ensures` checks.
    fn try_value(&mut self, inner: ExprId, kind: Kind, span: Span) -> Result<Val, String> {
        let v = self.expr(inner)?;
        let ok = self.value(Op::TagIs { a: v, tag: 0 }, Kind::Bool, span);
        let (then, els) = self.branch(ok);
        self.enter(els);
        if matches!(self.ty(inner), Ty::Result(..)) {
            let question = Span::new(span.end.saturating_sub(1) as usize, span.end as usize);
            self.emit(Op::ErrPassed { a: v }, None, question);
        }
        self.ret(v);
        self.enter(then);
        let p = self.value(Op::Payload { a: v, index: 0 }, Kind::Value, span);
        Ok(self.unboxed(p, kind, span))
    }

    /// A `match` statement or value, as `match_stmt` and `match_expr` in
    /// `src/compile.rs` compile it: the scrutinee once, then each arm's tests, outer case
    /// first, its bindings, and its body. A failed test goes to the next arm. After the
    /// last arm the program stops. Returns the value of a `match` value.
    fn match_on(
        &mut self,
        scrut: ExprId,
        arms: &[(&'a Pattern, ArmBody<'a>)],
        value: Option<Kind>,
        span: Span,
    ) -> Result<Option<Val>, String> {
        let s = self.expr(scrut)?;
        let mut end = Join {
            vars: self.vars.len(),
            extra: value.into_iter().collect(),
            edges: Vec::new(),
        };
        let before = self.snapshot(self.vars.len());
        for (pat, body) in arms {
            if self.cur.is_none() {
                // An earlier arm matches every value.
                break;
            }
            let mut fails = Join {
                vars: self.vars.len(),
                extra: Vec::new(),
                edges: Vec::new(),
            };
            self.pattern_tests(pat, s, &mut Vec::new(), &mut fails)?;
            self.pattern_binds(pat, s, &mut Vec::new())?;
            match body {
                ArmBody::Block(b) => {
                    self.block(b)?;
                    if self.cur.is_some() {
                        self.jump_to(&mut end, Vec::new());
                    }
                }
                ArmBody::Value(e) => {
                    let v = self.expr(*e)?;
                    self.jump_to(&mut end, vec![v]);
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
        Ok(self.finish(end).first().copied())
    }

    /// The value at `path` inside the scrutinee `s`: each step reads one value of a case,
    /// from `s` again each time, as `load_path` in `src/compile.rs` does.
    fn path_value(&mut self, s: Val, path: &[u16], span: Span) -> Val {
        let mut v = s;
        for &index in path {
            v = self.value(Op::Payload { a: v, index }, Kind::Value, span);
        }
        v
    }

    /// The tests of `pat` on the value at `path`, outer cases first, in the order of
    /// `pattern_tests` in `src/compile.rs`. Each failed test goes to `fails`.
    fn pattern_tests(
        &mut self,
        pat: &'a Pattern,
        s: Val,
        path: &mut Vec<u16>,
        fails: &mut Join,
    ) -> Result<(), String> {
        let span = pat.span;
        let cond = match &pat.kind {
            PatKind::Wild | PatKind::Bind(_) => return Ok(()),
            PatKind::Or(alts) => {
                // Each alternative but the last goes to the next one when it fails; the
                // last one fails the whole pattern.
                let (last, first) = alts.split_last().ok_or("it has an empty or-pattern")?;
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
                    self.pattern_tests(alt, s, path, &mut next)?;
                    self.jump_to(&mut matched, Vec::new());
                    self.finish(next);
                    if self.cur.is_none() {
                        // The alternative matches every value.
                        break;
                    }
                }
                if self.cur.is_some() {
                    self.pattern_tests(last, s, path, fails)?;
                    self.jump_to(&mut matched, Vec::new());
                }
                self.finish(matched);
                return Ok(());
            }
            PatKind::Ctor { args, .. } => {
                let tag = *self
                    .ann
                    .patterns
                    .get(&span.start)
                    .ok_or("it has a pattern the checker did not resolve")?;
                let v = self.path_value(s, path, span);
                let is = self.value(Op::TagIs { a: v, tag }, Kind::Bool, span);
                self.branch_to(is, fails, 1, Vec::new());
                for (i, a) in args.iter().enumerate() {
                    path.push(i as u16);
                    self.pattern_tests(a, s, path, fails)?;
                    path.pop();
                }
                return Ok(());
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
        Ok(())
    }

    /// Whether the value at `path` equals the integer or `Bool` literal: compared as a
    /// number when it is the scrutinee itself, else as an owned value, as the bytecode's
    /// `Eq` compares it.
    fn literal_test(&mut self, s: Val, path: &[u16], c: Const, v: Value, span: Span) -> Val {
        let kind = self.kinds[s.0 as usize];
        if path.is_empty() && kind != Kind::Value {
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
    fn pattern_binds(
        &mut self,
        pat: &'a Pattern,
        s: Val,
        path: &mut Vec<u16>,
    ) -> Result<(), String> {
        match &pat.kind {
            PatKind::Bind(n) => {
                let ty = self
                    .ann
                    .bindings
                    .get(&n.span.start)
                    .ok_or("it binds a name the checker did not resolve")?;
                let kind = self.kind_of_type(ty)?;
                let v = self.path_value(s, path, n.span);
                let v = self.unboxed(v, kind, n.span);
                self.vars.push(Var {
                    name: n.text.to_string(),
                    kind,
                    value: v,
                });
            }
            PatKind::Ctor { args, .. } => {
                for (i, a) in args.iter().enumerate() {
                    path.push(i as u16);
                    self.pattern_binds(a, s, path)?;
                    path.pop();
                }
            }
            _ => {}
        }
        Ok(())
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
    fn call(&mut self, id: ExprId, args: &[ExprId], kind: Kind, span: Span) -> Result<Val, String> {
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
                    let v = self.expr(a)?;
                    vals.push(self.boxed(v, span));
                }
                return Ok(self.make_variant(id, tag, vals, span));
            }
            // A nominal value is the value it wraps.
            Res::Nominal => match args {
                [a] => return self.expr(*a),
                _ => return Err("it builds a nominal value from more than one value".into()),
            },
            _ => return Err("it builds a value with a call the checker did not resolve".into()),
        };
        let Some(Iface::Function(sig)) = &self.ws.ifaces[func as usize] else {
            return Err(format!(
                "it calls `{}`, which has no signature",
                self.ws.qualified_name(func)
            ));
        };
        match self.ws.call_kind(func) {
            CallKind::ListUpdate { set } => return self.list_update(args, set, span),
            CallKind::MapUpdate { get_or, set } => {
                return self.map_update(args, get_or, set, span);
            }
            CallKind::Body | CallKind::Extern => {}
        }
        if !sig.is_extern {
            // A generic function has one typed form, which holds a value of a type
            // parameter as an owned value: a number, `Bool`, or `Unit` the call passes
            // for one is boxed, and one it returns is unboxed.
            let mut vals = Vec::with_capacity(args.len());
            for (&a, (_, t)) in args.iter().zip(&sig.params) {
                let v = self.expr(a)?;
                vals.push(match kind_of(self.ws, t) {
                    Some(Kind::Value) => self.boxed(v, span),
                    _ => v,
                });
            }
            self.emit(Op::Step, None, span);
            self.add_callee(func);
            let op = Op::Call { func, args: vals };
            return Ok(match kind_of(self.ws, &sig.ret) {
                Some(Kind::Value) => {
                    let v = self.value(op, Kind::Value, span);
                    self.unboxed(v, kind, span)
                }
                _ => self.value(op, kind, span),
            });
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

    /// `list_update(items, index, f)`, as the bytecode compiles it (`list_update` in
    /// `src/compile.rs`): the arguments in order, then the element moved out of the list,
    /// `f` of it, and the result put back. The list the take changes is a `Dup` of the
    /// argument, so no other place holds it: two names can hold one value in the typed
    /// form without a second reference, and the hole must not be seen through the other.
    /// When the argument is not used again, it is dropped after the `Dup`, so the list
    /// has one reference and changes in place.
    fn list_update(&mut self, args: &[ExprId], set: SymbolId, span: Span) -> Result<Val, String> {
        let [items, index, f] = args else {
            return Err("it calls `list_update` with other than three arguments".into());
        };
        let list = self.expr(*items)?;
        let index = self.expr(*index)?;
        let f = self.expr(*f)?;
        if !self.ws.compile_options.update_ops {
            // `list_set(items, index, f(items[index]))`.
            let element = self.value(Op::Index { list, index }, Kind::Value, span);
            self.emit(Op::Step, None, span);
            let new = self.value(
                Op::CallValue {
                    f,
                    args: vec![element],
                },
                Kind::Value,
                span,
            );
            return Ok(self.call_extern_plain(set, vec![list, index, new], span));
        }
        let list = self.value(Op::Dup { a: list }, Kind::Value, span);
        let element = self.value(Op::ListTakeAt { list, index }, Kind::Value, span);
        self.emit(Op::Step, None, span);
        let new = self.value(
            Op::CallValue {
                f,
                args: vec![element],
            },
            Kind::Value,
            span,
        );
        Ok(self.value(
            Op::ListPutAt {
                list,
                index,
                value: new,
            },
            Kind::Value,
            span,
        ))
    }

    /// `map_update(map, key, default, f)`, as the bytecode compiles it: the arguments in
    /// order, then the key's value moved out of the map, or `default`, `f` of it, and the
    /// result put back for the key. The map follows the rule of `list_update`.
    fn map_update(
        &mut self,
        args: &[ExprId],
        get_or: SymbolId,
        set: SymbolId,
        span: Span,
    ) -> Result<Val, String> {
        let [map, key, default, f] = args else {
            return Err("it calls `map_update` with other than four arguments".into());
        };
        let map = self.expr(*map)?;
        let key = self.expr(*key)?;
        let key = self.boxed(key, span);
        let default = self.expr(*default)?;
        let default = self.boxed(default, span);
        let f = self.expr(*f)?;
        if !self.ws.compile_options.update_ops {
            // `map_set(map, key, f(map_get_or(map, key, default)))`.
            self.emit(Op::Step, None, span);
            self.add_callee(get_or);
            let old = self.value(
                Op::Call {
                    func: get_or,
                    args: vec![map, key, default],
                },
                Kind::Value,
                span,
            );
            self.emit(Op::Step, None, span);
            let new = self.value(Op::CallValue { f, args: vec![old] }, Kind::Value, span);
            return Ok(self.call_extern_plain(set, vec![map, key, new], span));
        }
        let map = self.value(Op::Dup { a: map }, Kind::Value, span);
        let old = self.value(Op::MapTakeAt { map, key, default }, Kind::Value, span);
        self.emit(Op::Step, None, span);
        let new = self.value(Op::CallValue { f, args: vec![old] }, Kind::Value, span);
        Ok(self.value(
            Op::MapPutAt {
                map,
                key,
                value: new,
            },
            Kind::Value,
            span,
        ))
    }

    /// A step and a call of the prelude function `func` without type arguments, which
    /// returns an owned value: `list_set` or `map_set` in the plain forms of
    /// `list_update` and `map_update`.
    fn call_extern_plain(&mut self, func: SymbolId, args: Vec<Val>, span: Span) -> Val {
        self.emit(Op::Step, None, span);
        if !self.externs.iter().any(|c| c.symbol == func) {
            self.externs.push(Callee {
                symbol: func,
                name: self.ws.qualified_name(func).into(),
            });
        }
        let op = Op::CallExtern {
            func,
            types: Box::default(),
            args,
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
                let rel = match op {
                    BinOp::Eq => Rel::Eq,
                    BinOp::Ne => Rel::Ne,
                    _ => return Err("it orders or adds owned values that are not text".into()),
                };
                return Ok(self.value(Op::CompareValue { rel, a, b }, kind, span));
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
