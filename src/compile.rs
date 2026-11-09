//! Compiles one checked function body to stack bytecode. The compiler reads the
//! checker's `Annotations` for every type, field position, variant tag, and call
//! target, so it never resolves a name itself.

use std::collections::HashMap;

use crate::ast::*;
use crate::check::{Annotations, IntKind, Res, SymbolId, Ty};
use crate::liveness;
use crate::span::Span;
use crate::value::Value;

/// The number type an arithmetic or comparison instruction works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Num {
    I32,
    I64,
    U8,
    U32,
    U64,
    F64,
}

impl Num {
    pub fn name(self) -> &'static str {
        match self {
            Num::I32 => "I32",
            Num::I64 => "I64",
            Num::U8 => "U8",
            Num::U32 => "U32",
            Num::U64 => "U64",
            Num::F64 => "F64",
        }
    }

    fn of(t: &Ty) -> Num {
        match t {
            Ty::Int(IntKind::I32) => Num::I32,
            Ty::Int(IntKind::I64) => Num::I64,
            Ty::Int(IntKind::U8) => Num::U8,
            Ty::Int(IntKind::U32) => Num::U32,
            Ty::Int(IntKind::U64) => Num::U64,
            Ty::F64 => Num::F64,
            other => panic!("arithmetic on {other:?}; the checker should prevent this"),
        }
    }
}

/// `Op::CallExtern::types` for a call without recorded type arguments.
pub const NO_TYPES: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rel {
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Const(u32),
    Unit,
    True,
    False,
    Load(u32),
    /// Pushes a local's value and leaves `Unit` in the slot, so the value has one fewer
    /// reference. Used at a variable's last read and for record literal temporaries.
    Take(u32),
    Store(u32),
    Pop,
    Dup,
    Add(Num),
    Sub(Num),
    Mul(Num),
    Div(Num),
    Rem(Num),
    Neg(Num),
    Lt(Num),
    Le(Num),
    Gt(Num),
    Ge(Num),
    Eq,
    Ne,
    Not,
    Concat,
    /// Pops two texts and pushes how they order, by Unicode code point.
    CompareText(Rel),
    Jump(u32),
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    Call {
        func: SymbolId,
        argc: u16,
    },
    /// A prelude function. `types` indexes `Chunk::types`, the call's type arguments,
    /// or is `NO_TYPES` when the function does not need them.
    CallExtern {
        func: SymbolId,
        argc: u16,
        types: u32,
    },
    Return,
    MakeRecord(u16),
    Field(u16),
    MakeVariant {
        tag: u16,
        n: u16,
    },
    /// Pops a variant and pushes whether its tag is this tag.
    TagIs(u16),
    /// Pops a variant and pushes its n-th value.
    Payload(u16),
    /// Stops the program with `messages[i]`.
    Trap(u32),
    /// Pops n values and pushes a list of them, in order.
    MakeList(u32),
    /// Pops an index and a list and pushes the element. Stops the program when the
    /// index is outside the list.
    Index,
    /// Pops a list and pushes its length.
    ListLen,
}

/// Bytecode for one function. `spans[i]` is the source of `code[i]`, relative to the
/// definition's text.
#[derive(Debug)]
pub struct Chunk {
    pub symbol: SymbolId,
    pub code: Vec<Op>,
    pub spans: Vec<Span>,
    pub consts: Vec<Value>,
    pub messages: Vec<String>,
    /// Type arguments of calls to prelude functions that need them, like `list_sort`.
    pub types: Vec<Box<[Ty]>>,
    pub nparams: u16,
    pub nlocals: u32,
}

struct Gen<'a> {
    f: &'a FnDef,
    ann: &'a Annotations,
    text: &'a str,
    is_extern: &'a dyn Fn(SymbolId) -> bool,
    code: Vec<Op>,
    spans: Vec<Span>,
    consts: Vec<Value>,
    messages: Vec<String>,
    types: Vec<Box<[Ty]>>,
    /// Names in scope and their slots. Slots are never reused.
    scope: Vec<Local<'a>>,
    nlocals: u32,
    /// Where `return` stores its value when `ensures` must run first.
    result_slot: Option<u32>,
    /// Jumps from each `return` to the `ensures` checks.
    to_epilogue: Vec<usize>,
    /// For each enclosing loop, the jumps that `break` and `continue` emitted.
    loops: Vec<LoopJumps>,
    /// Variable reads after which the variable is not read again; see `liveness`.
    last_reads: std::collections::HashSet<ExprId>,
}

/// A slot with a name in scope. Hidden slots, such as a `for` loop's list, have names
/// that start with `$`.
struct Local<'a> {
    name: &'a str,
    slot: u32,
    /// Whether the slot can hold a list or map, directly or inside another value. Such a
    /// slot is emptied when its scope ends, so its value does not keep a list or map
    /// shared and a later `list_push` or `map_set` does not copy it.
    clear: bool,
}

/// Whether a value of type `t` can hold a list or map.
fn may_hold_list(t: &Ty) -> bool {
    !matches!(
        t,
        Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::F64 | Ty::Text | Ty::Error
    )
}

#[derive(Default)]
struct LoopJumps {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    /// The scope length when the loop body started. `break` and `continue` empty the
    /// slots above it.
    scope: usize,
}

/// Compiles a function whose body checked clean. `text` is the definition's source.
pub fn compile(
    symbol: SymbolId,
    f: &FnDef,
    ann: &Annotations,
    text: &str,
    is_extern: &dyn Fn(SymbolId) -> bool,
) -> Chunk {
    let mut g = Gen {
        f,
        ann,
        text,
        is_extern,
        code: Vec::new(),
        spans: Vec::new(),
        consts: Vec::new(),
        messages: Vec::new(),
        types: Vec::new(),
        scope: Vec::new(),
        nlocals: 0,
        result_slot: None,
        to_epilogue: Vec::new(),
        loops: Vec::new(),
        last_reads: liveness::last_reads(f, ann),
    };
    for (p, _) in &f.params {
        g.declare(&p.text, false);
    }
    for &r in &f.requires {
        g.contract(r, "requires");
    }
    if !f.ensures.is_empty() {
        g.result_slot = Some(g.declare("$result", false));
    }
    let body = f.body.as_ref().expect("extern functions have no bytecode");
    g.block(body);
    // A `Unit` function can end without `return`.
    let end = Span::new(body.span.end as usize - 1, body.span.end as usize);
    g.emit(Op::Unit, end);
    g.ret(end);
    if let Some(slot) = g.result_slot {
        let epilogue = g.code.len();
        for j in std::mem::take(&mut g.to_epilogue) {
            g.patch(j, epilogue);
        }
        g.scope.push(Local {
            name: "result",
            slot,
            clear: false,
        });
        for &e in &f.ensures {
            g.contract(e, "ensures");
        }
        g.emit(Op::Load(slot), end);
        g.emit(Op::Return, end);
    }
    Chunk {
        symbol,
        code: g.code,
        spans: g.spans,
        consts: g.consts,
        messages: g.messages,
        types: g.types,
        nparams: f.params.len() as u16,
        nlocals: g.nlocals,
    }
}

impl<'a> Gen<'a> {
    fn emit(&mut self, op: Op, span: Span) -> usize {
        self.code.push(op);
        self.spans.push(span);
        self.code.len() - 1
    }

    fn patch(&mut self, at: usize, target: usize) {
        let t = target as u32;
        self.code[at] = match self.code[at] {
            Op::Jump(_) => Op::Jump(t),
            Op::JumpIfFalse(_) => Op::JumpIfFalse(t),
            Op::JumpIfTrue(_) => Op::JumpIfTrue(t),
            other => panic!("patching {other:?}, which is not a jump"),
        };
    }

    fn here(&self) -> usize {
        self.code.len()
    }

    fn constant(&mut self, v: Value, span: Span) {
        let i = self.consts.len() as u32;
        self.consts.push(v);
        self.emit(Op::Const(i), span);
    }

    fn trap(&mut self, message: String, span: Span) {
        let i = self.messages.len() as u32;
        self.messages.push(message);
        self.emit(Op::Trap(i), span);
    }

    fn declare(&mut self, name: &'a str, clear: bool) -> u32 {
        let slot = self.nlocals;
        self.nlocals += 1;
        self.scope.push(Local { name, slot, clear });
        slot
    }

    /// Ends the scope of every local after `mark`, emptying the slots that can hold a list.
    fn end_scope(&mut self, mark: usize, span: Span) {
        let ended: Vec<u32> = self.scope[mark..]
            .iter()
            .filter(|l| l.clear)
            .map(|l| l.slot)
            .collect();
        for slot in ended.into_iter().rev() {
            self.clear(slot, span);
        }
        self.scope.truncate(mark);
    }

    fn slot(&self, name: &str) -> u32 {
        self.scope
            .iter()
            .rev()
            .find(|l| l.name == name)
            .map(|l| l.slot)
            .unwrap_or_else(|| panic!("`{name}` is not in scope; the checker should prevent this"))
    }

    fn source(&self, span: Span) -> &'a str {
        self.text
            .get(span.start as usize..span.end as usize)
            .unwrap_or("?")
    }

    fn ex(&self, id: ExprId) -> &'a Expr {
        &self.f.exprs[id.0 as usize]
    }

    fn ty(&self, id: ExprId) -> &'a Ty {
        &self.ann.tys[id.0 as usize]
    }

    fn res(&self, id: ExprId) -> &'a Res {
        &self.ann.res[id.0 as usize]
    }

    /// A `requires` or `ensures` check: stops the program when the condition is false.
    fn contract(&mut self, cond: ExprId, kind: &str) {
        let span = self.ex(cond).span;
        self.expr(cond);
        let skip = self.emit(Op::JumpIfTrue(0), span);
        let msg = format!("`{kind} {}` failed", self.source(span));
        self.trap(msg, span);
        let after = self.here();
        self.patch(skip, after);
    }

    /// Returns the value on top of the stack, running `ensures` checks first.
    fn ret(&mut self, span: Span) {
        match self.result_slot {
            Some(slot) => {
                self.emit(Op::Store(slot), span);
                let j = self.emit(Op::Jump(0), span);
                self.to_epilogue.push(j);
            }
            None => {
                self.emit(Op::Return, span);
            }
        }
    }

    fn block(&mut self, b: &'a Block) {
        let mark = self.scope.len();
        for s in &b.stmts {
            self.stmt(s);
        }
        let end = Span::new(b.span.end.saturating_sub(1) as usize, b.span.end as usize);
        self.end_scope(mark, end);
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Let {
                name, value, span, ..
            } => {
                self.expr(*value);
                if &*name.text == "_" {
                    self.emit(Op::Pop, *span);
                } else {
                    let clear = may_hold_list(self.ty(*value));
                    let slot = self.declare(&name.text, clear);
                    self.emit(Op::Store(slot), *span);
                }
            }
            Stmt::Assign {
                target,
                value,
                span,
            } => {
                let slot = self.slot(&target.text);
                self.expr(*value);
                self.emit(Op::Store(slot), *span);
            }
            Stmt::If {
                cond, then, els, ..
            } => {
                let span = self.ex(*cond).span;
                self.expr(*cond);
                let to_else = self.emit(Op::JumpIfFalse(0), span);
                self.block(then);
                match els.as_deref() {
                    None => {
                        let after = self.here();
                        self.patch(to_else, after);
                    }
                    Some(e) => {
                        let to_end = self.emit(Op::Jump(0), span);
                        let else_start = self.here();
                        self.patch(to_else, else_start);
                        match e {
                            Else::Block(b) => self.block(b),
                            Else::If(s) => self.stmt(s),
                        }
                        let after = self.here();
                        self.patch(to_end, after);
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                let span = self.ex(*cond).span;
                let start = self.here();
                self.expr(*cond);
                let to_end = self.emit(Op::JumpIfFalse(0), span);
                let mark = self.scope.len();
                self.open_loop(mark);
                self.block(body);
                self.emit(Op::Jump(start as u32), span);
                let after = self.here();
                self.patch(to_end, after);
                self.end_loop(start, after);
            }
            Stmt::For {
                name, iter, body, ..
            } => {
                let span = self.ex(*iter).span;
                let outer = self.scope.len();
                self.expr(*iter);
                let list = self.declare("$list", true);
                self.emit(Op::Store(list), span);
                let index = self.declare("$index", false);
                self.constant(Value::Int(0), span);
                self.emit(Op::Store(index), span);
                let start = self.here();
                self.emit(Op::Load(index), span);
                self.emit(Op::Load(list), span);
                self.emit(Op::ListLen, span);
                self.emit(Op::Lt(Num::I64), span);
                let to_end = self.emit(Op::JumpIfFalse(0), span);
                let mark = self.scope.len();
                self.emit(Op::Load(list), name.span);
                self.emit(Op::Load(index), name.span);
                self.emit(Op::Index, name.span);
                self.open_loop(mark);
                if &*name.text == "_" {
                    self.emit(Op::Pop, name.span);
                } else {
                    let clear = match self.ty(*iter) {
                        Ty::List(t) => may_hold_list(t),
                        _ => true,
                    };
                    let slot = self.declare(&name.text, clear);
                    self.emit(Op::Store(slot), name.span);
                }
                self.block(body);
                self.end_scope(mark, span);
                let next = self.here();
                self.emit(Op::Load(index), span);
                self.constant(Value::Int(1), span);
                self.emit(Op::Add(Num::I64), span);
                self.emit(Op::Store(index), span);
                self.emit(Op::Jump(start as u32), span);
                let after = self.here();
                self.patch(to_end, after);
                self.end_loop(next, after);
                self.end_scope(outer, span);
            }
            Stmt::Break { span } => {
                self.clear_loop_scope(*span);
                let j = self.emit(Op::Jump(0), *span);
                self.loops
                    .last_mut()
                    .expect("the checker allows `break` only in a loop")
                    .breaks
                    .push(j);
            }
            Stmt::Continue { span } => {
                self.clear_loop_scope(*span);
                let j = self.emit(Op::Jump(0), *span);
                self.loops
                    .last_mut()
                    .expect("the checker allows `continue` only in a loop")
                    .continues
                    .push(j);
            }
            Stmt::Match {
                scrut, arms, span, ..
            } => self.match_stmt(*scrut, arms, *span),
            Stmt::Return { value, span } => {
                match value {
                    Some(v) => self.expr(*v),
                    None => {
                        self.emit(Op::Unit, *span);
                    }
                }
                self.ret(*span);
            }
            Stmt::Expr { expr, span } => {
                self.expr(*expr);
                self.emit(Op::Pop, *span);
            }
        }
    }

    fn open_loop(&mut self, scope: usize) {
        self.loops.push(LoopJumps {
            scope,
            ..LoopJumps::default()
        });
    }

    fn clear(&mut self, slot: u32, span: Span) {
        self.emit(Op::Unit, span);
        self.emit(Op::Store(slot), span);
    }

    /// Empties the slots declared inside the innermost loop's body, which `break` and
    /// `continue` leave. A `for` loop's own list is declared before the body: it stays
    /// for `continue`, and `break` jumps to the code that empties it.
    fn clear_loop_scope(&mut self, span: Span) {
        let from = self.loops.last().map_or(self.scope.len(), |l| l.scope);
        let slots: Vec<u32> = self.scope[from..]
            .iter()
            .filter(|l| l.clear)
            .map(|l| l.slot)
            .collect();
        for slot in slots.into_iter().rev() {
            self.clear(slot, span);
        }
    }

    /// Points the innermost loop's `continue` jumps at `next` and its `break` jumps at
    /// `after`.
    fn end_loop(&mut self, next: usize, after: usize) {
        let jumps = self.loops.pop().expect("a loop is open");
        for j in jumps.continues {
            self.patch(j, next);
        }
        for j in jumps.breaks {
            self.patch(j, after);
        }
    }

    fn emit_call(&mut self, id: ExprId, argc: u16, span: Span) {
        match self.res(id) {
            Res::Call(func) => {
                let op = if (self.is_extern)(*func) {
                    let types = match self.ann.call_types.get(&id.0) {
                        Some(t) => {
                            self.types.push(t.clone());
                            (self.types.len() - 1) as u32
                        }
                        None => NO_TYPES,
                    };
                    Op::CallExtern {
                        func: *func,
                        argc,
                        types,
                    }
                } else {
                    Op::Call { func: *func, argc }
                };
                self.emit(op, span);
            }
            Res::Variant(tag) => {
                self.emit(Op::MakeVariant { tag: *tag, n: argc }, span);
            }
            Res::Nominal => {}
            other => panic!("call resolved to {other:?}"),
        }
    }

    /// Pushes the value at `path` inside the match temporary: each step takes one value
    /// out of a case.
    fn load_path(&mut self, tmp: u32, path: &[u16], span: Span) {
        self.emit(Op::Load(tmp), span);
        for &i in path {
            self.emit(Op::Payload(i), span);
        }
    }

    /// Emits the tests of `pat`, outer cases first, so a value is read only after its
    /// case is known. Each failed test jumps to a jump in `fails`.
    fn pattern_tests(
        &mut self,
        pat: &Pattern,
        tmp: u32,
        path: &mut Vec<u16>,
        fails: &mut Vec<usize>,
    ) {
        let span = pat.span;
        match &pat.kind {
            PatKind::Wild | PatKind::Bind(_) => return,
            PatKind::Ctor { args, .. } => {
                let tag = *self
                    .ann
                    .patterns
                    .get(&span.start)
                    .expect("the checker records every pattern's tag");
                self.load_path(tmp, path, span);
                self.emit(Op::TagIs(tag), span);
                fails.push(self.emit(Op::JumpIfFalse(0), span));
                for (i, a) in args.iter().enumerate() {
                    path.push(i as u16);
                    self.pattern_tests(a, tmp, path, fails);
                    path.pop();
                }
                return;
            }
            PatKind::Int { value, negative } => {
                self.load_path(tmp, path, span);
                // A `U64` above `i64::MAX` is stored as its bit pattern.
                let v = if *negative {
                    (*value as i128).wrapping_neg() as i64
                } else {
                    *value as i64
                };
                self.constant(Value::Int(v), span);
            }
            PatKind::Text(t) => {
                self.load_path(tmp, path, span);
                self.constant(Value::text(t), span);
            }
            PatKind::Bool(b) => {
                self.load_path(tmp, path, span);
                self.emit(if *b { Op::True } else { Op::False }, span);
            }
        }
        self.emit(Op::Eq, span);
        fails.push(self.emit(Op::JumpIfFalse(0), span));
    }

    /// Stores each value that `pat` binds in a new local.
    fn pattern_binds(&mut self, pat: &'a Pattern, tmp: u32, path: &mut Vec<u16>) {
        match &pat.kind {
            PatKind::Bind(n) => {
                self.load_path(tmp, path, n.span);
                let clear = self
                    .ann
                    .bindings
                    .get(&n.span.start)
                    .is_none_or(may_hold_list);
                let slot = self.declare(&n.text, clear);
                self.emit(Op::Store(slot), n.span);
            }
            PatKind::Ctor { args, .. } => {
                for (i, a) in args.iter().enumerate() {
                    path.push(i as u16);
                    self.pattern_binds(a, tmp, path);
                    path.pop();
                }
            }
            _ => {}
        }
    }

    fn match_stmt(&mut self, scrut: ExprId, arms: &'a [Arm], span: Span) {
        let outer = self.scope.len();
        self.expr(scrut);
        let tmp = self.declare("$match", true);
        self.emit(Op::Store(tmp), span);
        let mut to_end = Vec::new();
        for arm in arms {
            let mark = self.scope.len();
            let pspan = arm.pat.span;
            let mut fails = Vec::new();
            self.pattern_tests(&arm.pat, tmp, &mut Vec::new(), &mut fails);
            self.pattern_binds(&arm.pat, tmp, &mut Vec::new());
            self.block(&arm.body);
            self.end_scope(mark, pspan);
            to_end.push(self.emit(Op::Jump(0), pspan));
            let next = self.here();
            for j in fails {
                self.patch(j, next);
            }
        }
        // The checker proves the match is exhaustive.
        self.trap("no `match` arm matched".into(), span);
        let after = self.here();
        for j in to_end {
            self.patch(j, after);
        }
        self.end_scope(outer, span);
    }

    fn expr(&mut self, id: ExprId) {
        let e = self.ex(id);
        let span = e.span;
        match &e.kind {
            ExprKind::Int(v) => self.constant(Value::Int(*v as i64), span),
            ExprKind::Float(v) => self.constant(Value::F64(*v), span),
            ExprKind::Text(t) => self.constant(Value::text(t), span),
            ExprKind::Bool(true) => {
                self.emit(Op::True, span);
            }
            ExprKind::Bool(false) => {
                self.emit(Op::False, span);
            }
            ExprKind::Name(n) => match self.res(id) {
                Res::Variant(tag) => {
                    self.emit(Op::MakeVariant { tag: *tag, n: 0 }, span);
                }
                _ => {
                    let slot = self.slot(&n.text);
                    // Moving the value out at its last read leaves one fewer reference,
                    // so a list or map passed on can change in place.
                    if self.last_reads.contains(&id) && may_hold_list(self.ty(id)) {
                        self.emit(Op::Take(slot), span);
                    } else {
                        self.emit(Op::Load(slot), span);
                    }
                }
            },
            ExprKind::Field(base, _) => match self.res(id) {
                Res::Variant(tag) => {
                    self.emit(Op::MakeVariant { tag: *tag, n: 0 }, span);
                }
                Res::Field(i) => {
                    self.expr(*base);
                    self.emit(Op::Field(*i), span);
                }
                Res::NominalValue => self.expr(*base),
                other => panic!("field access resolved to {other:?}"),
            },
            ExprKind::Call { args, .. } => {
                for &a in args {
                    self.expr(a);
                }
                self.emit_call(id, args.len() as u16, span);
            }
            ExprKind::List(items) => {
                for &i in items {
                    self.expr(i);
                }
                self.emit(Op::MakeList(items.len() as u32), span);
            }
            ExprKind::Index(base, index) => {
                self.expr(*base);
                self.expr(*index);
                self.emit(Op::Index, span);
            }
            ExprKind::Record { fields, .. } => {
                let Res::Record(order, total) = self.res(id) else {
                    panic!("record literal without a resolution");
                };
                // Evaluate in written order, then build in declaration order.
                let mut slots: HashMap<u16, u32> = HashMap::new();
                for ((_, v), &decl) in fields.iter().zip(order.iter()) {
                    self.expr(*v);
                    let slot = self.nlocals;
                    self.nlocals += 1;
                    self.emit(Op::Store(slot), span);
                    slots.insert(decl, slot);
                }
                for decl in 0..*total {
                    let slot = slots[&decl];
                    self.emit(Op::Take(slot), span);
                }
                self.emit(Op::MakeRecord(*total), span);
            }
            ExprKind::Unary(UnOp::Neg, x) => {
                if let ExprKind::Int(v) = self.ex(*x).kind {
                    self.constant(Value::Int((v as i128).wrapping_neg() as i64), span);
                } else {
                    self.expr(*x);
                    let n = Num::of(self.ty(id));
                    self.emit(Op::Neg(n), span);
                }
            }
            ExprKind::Unary(UnOp::Not, x) => {
                self.expr(*x);
                self.emit(Op::Not, span);
            }
            ExprKind::Binary(op, l, r) => self.binary(*op, *l, *r, span),
        }
    }

    fn binary(&mut self, op: BinOp, l: ExprId, r: ExprId, span: Span) {
        match op {
            BinOp::And | BinOp::Or => {
                self.expr(l);
                self.emit(Op::Dup, span);
                let skip = if op == BinOp::And {
                    self.emit(Op::JumpIfFalse(0), span)
                } else {
                    self.emit(Op::JumpIfTrue(0), span)
                };
                self.emit(Op::Pop, span);
                self.expr(r);
                let after = self.here();
                self.patch(skip, after);
                return;
            }
            _ => {}
        }
        self.expr(l);
        self.expr(r);
        let lt = self.ty(l);
        let instr = match op {
            BinOp::Add if *lt == Ty::Text => Op::Concat,
            BinOp::Add => Op::Add(Num::of(lt)),
            BinOp::Sub => Op::Sub(Num::of(lt)),
            BinOp::Mul => Op::Mul(Num::of(lt)),
            BinOp::Div => Op::Div(Num::of(lt)),
            BinOp::Rem => Op::Rem(Num::of(lt)),
            BinOp::Lt if *lt == Ty::Text => Op::CompareText(Rel::Lt),
            BinOp::Le if *lt == Ty::Text => Op::CompareText(Rel::Le),
            BinOp::Gt if *lt == Ty::Text => Op::CompareText(Rel::Gt),
            BinOp::Ge if *lt == Ty::Text => Op::CompareText(Rel::Ge),
            BinOp::Lt => Op::Lt(Num::of(lt)),
            BinOp::Le => Op::Le(Num::of(lt)),
            BinOp::Gt => Op::Gt(Num::of(lt)),
            BinOp::Ge => Op::Ge(Num::of(lt)),
            BinOp::Eq => Op::Eq,
            BinOp::Ne => Op::Ne,
            BinOp::And | BinOp::Or => unreachable!("handled above"),
        };
        self.emit(instr, span);
    }
}
