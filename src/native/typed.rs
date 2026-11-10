//! Machine code built from the typed form (`src/tir/`), for a call graph of number
//! functions whose values are all `I64`, `F64`, `Bool`, or `Unit`.
//!
//! All functions of one graph are compiled together into one mapping, so a call is a
//! `bl` to a known place. A function follows the arm64 calling convention: integer and
//! `Bool` arguments in `x0` to `x7` and `F64` arguments in `d0` to `d7`, each in order,
//! `Unit` in none; the result in `x0` or `d0`. A `Bool` is 0 or 1 in a 64-bit register.
//!
//! Registers `x19` to `x22` hold the run's state in all of this code and are never used
//! for values: `x19` the context pointer (`typed_rt::Context`), `x20` the steps left,
//! `x21` the calls that may still start, and `x22` the stop flag, which is zero while
//! the program runs. `x18` is never used.
//!
//! Rift's rules: integer arithmetic uses the checked sequences of `num.rs`; a `Step`
//! stops the program when `x20` is zero and else subtracts one; a call stops it when
//! `x21` is zero, else subtracts one, calls, and adds one back, then tests `x22`. A
//! check that fails branches to an out-of-line block that calls `rt_stop` with its
//! place in `TypedCode::sites`, sets `x22`, and returns through the epilogue. After a
//! call that returns with `x22` set, the caller calls `rt_frame` to add its own frame,
//! and returns too. So a stop builds the same call stack as the typed interpreter.

use std::collections::HashMap;

use super::arm64::{Asm, Cond, D, Label, SP, X};
use super::mem::{ExecMem, TypedEnter};
use super::num::{self, F0, F1, F2, Operands, T0, T1, T2, T3};
use super::regs::{self, Assignment, Loc};
use super::typed_rt::{
    self, ARGS, CALLS_LEFT, OPERANDS, RESULT_D, RESULT_X, SAVED_SP, STEPS_LEFT, Site, SiteKind,
};
use crate::check::{IntKind, SymbolId};
use crate::compile::{Arith, Rel, Src};
use crate::tir::{Builtin, Const, End, Func, Inst, Kind, Op, Target, Val};
use crate::value::Value;
use crate::vm::{self, MAX_FRAMES};

/// The context pointer.
pub const CONTEXT: X = X(19);
/// The steps left.
pub const STEPS: X = X(20);
/// The calls that may still start.
pub const CALLS: X = X(21);
/// The stop flag.
pub const STOP: X = X(22);
/// Holds the address of a function the code calls through a register.
const TARGET: X = X(16);
const SCRATCH: X = X(9);
const FP: X = X(29);
const LR: X = X(30);

/// Room on the stack for the runtime functions that the code calls.
const RUNTIME_ROOM: usize = 1 << 20;
/// A graph whose code could need a larger stack runs in the typed interpreter.
const STACK_LIMIT: usize = 1 << 30;

/// The machine code of one call graph of number functions.
pub struct TypedCode {
    mem: ExecMem,
    funcs: HashMap<SymbolId, Sig>,
    sites: Vec<Site>,
    stack_size: usize,
}

/// Where a function of the graph starts, and its signature.
pub struct Sig {
    word: usize,
    pub params: Vec<Kind>,
    pub ret: Kind,
}

/// The code of a graph before it is mapped.
struct Generated {
    words: Vec<u32>,
    funcs: HashMap<SymbolId, Sig>,
    sites: Vec<Site>,
    stack_size: usize,
}

impl TypedCode {
    /// The code of the functions in `graph`, which holds every function they call.
    /// `None` when one of them has a value of another kind or more than eight
    /// arguments of a kind, when the code could need a stack over 1 GB, or when it
    /// cannot be built, for example because the system gives no executable memory.
    pub fn build(graph: &[&Func]) -> Option<TypedCode> {
        let g = generate(graph)?;
        let mem = ExecMem::new(&g.words)?;
        Some(TypedCode {
            mem,
            funcs: g.funcs,
            sites: g.sites,
            stack_size: g.stack_size,
        })
    }

    /// The bytes of stack the code needs at most.
    pub fn stack_size(&self) -> usize {
        self.stack_size
    }

    pub(super) fn enter(&self) -> TypedEnter {
        self.mem.typed_enter(0)
    }

    pub(super) fn sites(&self) -> &[Site] {
        &self.sites
    }

    /// The signature of function `symbol` of the graph, and the address of its code.
    pub(super) fn func(&self, symbol: SymbolId) -> (&Sig, *const u8) {
        let sig = &self.funcs[&symbol];
        (sig, self.mem.address(sig.word))
    }
}

/// The words of the code of `graph`: the entry stub, then each function.
fn generate(graph: &[&Func]) -> Option<Generated> {
    if !graph.iter().all(|f| fits(f)) {
        return None;
    }
    let assignments: Vec<Assignment> = graph.iter().map(|f| regs::assign(f)).collect();
    let frame = assignments.iter().map(frame_bytes).max().unwrap_or(0);
    let stack_size = frame.checked_mul(MAX_FRAMES)?.checked_add(RUNTIME_ROOM)?;
    if stack_size > STACK_LIMIT {
        return None;
    }
    let mut a = Asm::new();
    stub(&mut a);
    let labels: HashMap<SymbolId, Label> = graph.iter().map(|f| (f.symbol, a.label())).collect();
    let mut sites = Vec::new();
    let mut funcs = HashMap::new();
    for (f, asg) in graph.iter().zip(assignments) {
        let sig = Sig {
            word: a.position(),
            params: f.params.iter().map(|&p| f.kind(p)).collect(),
            ret: f.ret,
        };
        funcs.insert(f.symbol, sig);
        a.bind(labels[&f.symbol]);
        FnGen::new(&mut a, f, &labels, &mut sites, asg)?.emit();
    }
    Some(Generated {
        words: a.finish()?,
        funcs,
        sites,
        stack_size,
    })
}

/// Whether machine code can run `f`: every value is `I64`, `F64`, `Bool`, or `Unit`,
/// every instruction is one of those on numbers, and at most eight arguments go in each
/// kind of register. A function with an owned value or a call of another built-in runs
/// in the typed interpreter.
fn fits(f: &Func) -> bool {
    let kinds = f.kinds.iter().all(|k| {
        matches!(
            k,
            Kind::Int(IntKind::I64) | Kind::F64 | Kind::Bool | Kind::Unit
        )
    });
    let ops = f.blocks.iter().flat_map(|b| &b.insts).all(|i| {
        matches!(
            i.op,
            Op::Const(_)
                | Op::IntArith { .. }
                | Op::IntNeg { .. }
                | Op::F64Arith { .. }
                | Op::F64Neg { .. }
                | Op::Compare { .. }
                | Op::Not { .. }
                | Op::Call { .. }
                | Op::CallBuiltin { .. }
                | Op::Step
                | Op::Check { .. }
        )
    });
    let floats = f.params.iter().filter(|&&p| f.kind(p) == Kind::F64).count();
    let ints = f
        .params
        .iter()
        .filter(|&&p| matches!(f.kind(p), Kind::Int(_) | Kind::Bool))
        .count();
    kinds && ops && floats <= 8 && ints <= 8 && f.kinds.len() < Src::LIMIT
}

/// The bytes a function's frame takes: the saved `x29` and `x30`, the callee-saved
/// registers it uses, and its slots, rounded up to keep `sp` 16-byte aligned.
fn frame_bytes(asg: &Assignment) -> usize {
    16 + saved_bytes(asg) as usize + (asg.slots as usize * 8).next_multiple_of(16)
}

/// The bytes of the callee-saved registers, which come in pairs.
fn saved_bytes(asg: &Assignment) -> u32 {
    8 * (asg.saved_x.len() + asg.saved_d.len()) as u32
}

/// The entry stub, `TypedEnter(cx, at, top)`: saves the registers it changes, switches
/// `sp` to `top`, loads the counters and the arguments from the context, calls `at`,
/// stores the results and the counters, switches back, and returns the stop flag.
pub fn stub(a: &mut Asm) {
    a.push_x(FP, LR);
    a.mov_from_sp(FP);
    a.push_x(CONTEXT, STEPS);
    a.push_x(CALLS, STOP);
    a.mov(CONTEXT, X(0));
    a.mov(TARGET, X(1));
    a.mov_from_sp(SCRATCH);
    a.str_x(SCRATCH, CONTEXT, SAVED_SP);
    a.mov_to_sp(X(2));
    a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
    a.ldr_x(CALLS, CONTEXT, CALLS_LEFT);
    a.movz(STOP, 0, 0);
    for i in 0..8 {
        a.ldr_x(X(i), CONTEXT, ARGS + i as u32);
    }
    for i in 0..8 {
        a.ldr_d(D(i), CONTEXT, ARGS + 8 + i as u32);
    }
    a.blr(TARGET);
    a.str_x(X(0), CONTEXT, RESULT_X);
    a.str_d(D(0), CONTEXT, RESULT_D);
    a.str_x(STEPS, CONTEXT, STEPS_LEFT);
    a.str_x(CALLS, CONTEXT, CALLS_LEFT);
    a.ldr_x(SCRATCH, CONTEXT, SAVED_SP);
    a.mov_to_sp(SCRATCH);
    a.mov(X(0), STOP);
    a.pop_x(CALLS, STOP);
    a.pop_x(CONTEXT, STEPS);
    a.pop_x(FP, LR);
    a.ret();
}

/// Code after the function's blocks, reached only when the program stops.
enum Cold {
    /// Calls `rt_stop` for the site, after storing the operands in the context.
    Stop { site: u64, operands: Vec<Val> },
    /// A callee stopped: calls `rt_frame` for the site.
    Frame { site: u64 },
    /// A runtime function recorded the stop already.
    Stopped,
}

/// The code generator of one function.
struct FnGen<'g> {
    a: &'g mut Asm,
    f: &'g Func,
    labels: &'g HashMap<SymbolId, Label>,
    sites: &'g mut Vec<Site>,
    asg: Assignment,
    blocks: Vec<Label>,
    epilogue: Label,
    cold: Vec<(Label, Cold)>,
}

impl Operands for FnGen<'_> {
    fn asm(&mut self) -> &mut Asm {
        self.a
    }

    /// Constants are values of their own in the typed form.
    fn consts(&self) -> &[Value] {
        &[]
    }

    fn x_local(&mut self, slot: u16, scratch: X) -> X {
        self.read_x(Val(slot as u32), scratch)
    }

    fn d_local(&mut self, slot: u16, scratch: D) -> D {
        self.read_d(Val(slot as u32), scratch)
    }

    fn put_x(&mut self, dst: u16, r: X) {
        self.write_x(Val(dst as u32), r);
    }

    fn put_d(&mut self, dst: u16, r: D) {
        self.write_d(Val(dst as u32), r);
    }

    fn result_d(&self, dst: u16) -> D {
        match self.loc(Val(dst as u32)) {
            Some(Loc::D(r)) => D(r),
            _ => F2,
        }
    }
}

/// The operand of a `num.rs` sequence for value `v`. `fits` keeps every value below
/// `Src::LIMIT`.
fn src(v: Val) -> Src {
    Src::local(v.0 as usize)
}

fn slot(v: Val) -> u16 {
    v.0 as u16
}

/// The condition that holds after `cmp a, b` when `a rel b` holds.
fn int_cond(rel: Rel) -> Cond {
    match rel {
        Rel::Lt => Cond::Lt,
        Rel::Le => Cond::Le,
        Rel::Gt => Cond::Gt,
        Rel::Ge => Cond::Ge,
        Rel::Eq => Cond::Eq,
        Rel::Ne => Cond::Ne,
    }
}

/// The condition that holds after `fcmp a, b` when `a rel b` holds. Each is false when
/// the operands are unordered, except `Ne`, so a comparison with NaN is false except
/// `Ne`.
fn f64_cond(rel: Rel) -> Cond {
    match rel {
        Rel::Lt => Cond::Mi,
        Rel::Le => Cond::Ls,
        Rel::Gt => Cond::Gt,
        Rel::Ge => Cond::Ge,
        Rel::Eq => Cond::Eq,
        Rel::Ne => Cond::Ne,
    }
}

impl<'g> FnGen<'g> {
    fn new(
        a: &'g mut Asm,
        f: &'g Func,
        labels: &'g HashMap<SymbolId, Label>,
        sites: &'g mut Vec<Site>,
        asg: Assignment,
    ) -> Option<FnGen<'g>> {
        let blocks = f.blocks.iter().map(|_| a.label()).collect();
        let epilogue = a.label();
        // Every function a call names is in the graph.
        let calls_known = f.callees.iter().all(|c| labels.contains_key(&c.symbol));
        calls_known.then_some(FnGen {
            a,
            f,
            labels,
            sites,
            asg,
            blocks,
            epilogue,
            cold: Vec::new(),
        })
    }

    fn loc(&self, v: Val) -> Option<Loc> {
        self.asg.locs[v.0 as usize]
    }

    /// The register that holds integer or `Bool` value `v`: its own register, or
    /// `scratch` after loading it. `Unit` is 0.
    fn read_x(&mut self, v: Val, scratch: X) -> X {
        match self.loc(v) {
            Some(Loc::X(r)) => X(r),
            Some(Loc::Slot(s)) => {
                self.a.ldr_x(scratch, SP, s);
                scratch
            }
            None => {
                self.a.movz(scratch, 0, 0);
                scratch
            }
            Some(Loc::D(_)) => unreachable!("{v} is not an integer"),
        }
    }

    /// The register that holds `F64` value `v`, as `read_x` does for integers.
    fn read_d(&mut self, v: Val, scratch: D) -> D {
        match self.loc(v) {
            Some(Loc::D(r)) => D(r),
            Some(Loc::Slot(s)) => {
                self.a.ldr_d(scratch, SP, s);
                scratch
            }
            _ => unreachable!("{v} is not an F64"),
        }
    }

    /// Where to compute integer value `v`: its own register, or `scratch`.
    fn dst_x(&self, v: Val, scratch: X) -> X {
        match self.loc(v) {
            Some(Loc::X(r)) => X(r),
            _ => scratch,
        }
    }

    fn dst_d(&self, v: Val, scratch: D) -> D {
        match self.loc(v) {
            Some(Loc::D(r)) => D(r),
            _ => scratch,
        }
    }

    /// Puts the integer in `r` where value `v` lives.
    fn write_x(&mut self, v: Val, r: X) {
        match self.loc(v) {
            Some(Loc::X(t)) if t != r.0 => self.a.mov(X(t), r),
            Some(Loc::Slot(s)) => self.a.str_x(r, SP, s),
            Some(Loc::X(_)) | None => {}
            Some(Loc::D(_)) => unreachable!("{v} is not an integer"),
        }
    }

    fn write_d(&mut self, v: Val, r: D) {
        match self.loc(v) {
            Some(Loc::D(t)) if t != r.0 => self.a.fmov(D(t), r),
            Some(Loc::Slot(s)) => self.a.str_d(r, SP, s),
            Some(Loc::D(_)) | None => {}
            Some(Loc::X(_)) => unreachable!("{v} is not an F64"),
        }
    }

    /// A new site of this function, and its index.
    fn site(&mut self, span: crate::span::Span, kind: SiteKind) -> u64 {
        self.sites.push(Site {
            func: self.f.symbol,
            span,
            kind,
        });
        self.sites.len() as u64 - 1
    }

    /// A label for a block after the function's blocks that stops the program at
    /// `span` with `kind`, after storing `operands` in the context.
    fn stop_at(&mut self, span: crate::span::Span, kind: SiteKind, operands: Vec<Val>) -> Label {
        let site = self.site(span, kind);
        let l = self.a.label();
        self.cold.push((l, Cold::Stop { site, operands }));
        l
    }

    fn emit(mut self) {
        self.prologue();
        for bi in 0..self.f.blocks.len() {
            self.a.bind(self.blocks[bi]);
            let block = &self.f.blocks[bi];
            for inst in &block.insts {
                self.inst(inst);
            }
            self.end(bi, &block.end);
        }
        for (l, cold) in std::mem::take(&mut self.cold) {
            self.a.bind(l);
            self.cold(cold);
        }
        self.epilogue();
    }

    /// Saves `x29`, `x30`, and the callee-saved registers the function uses, makes room
    /// for the slots, and moves the arguments to where the parameters live.
    fn prologue(&mut self) {
        self.a.push_x(FP, LR);
        self.a.mov_from_sp(FP);
        for pair in self.asg.saved_x.chunks(2) {
            self.a.push_x(X(pair[0]), X(pair[1]));
        }
        for pair in self.asg.saved_d.chunks(2) {
            self.a.push_d(D(pair[0]), D(pair[1]));
        }
        let room = frame_bytes(&self.asg) as u32 - 16 - saved_bytes(&self.asg);
        if room >= 4096 {
            self.a.sub_imm_lsl12(SP, SP, room >> 12);
        }
        if room & 0xfff != 0 {
            self.a.sub_imm(SP, SP, room & 0xfff);
        }
        let moves = arg_regs(self.f.params.iter().map(|&p| (self.f.kind(p), self.loc(p))));
        regs::emit_all(self.a, &moves);
    }

    /// Restores what the prologue saved and returns.
    fn epilogue(&mut self) {
        self.a.bind(self.epilogue);
        self.a.sub_imm(SP, FP, saved_bytes(&self.asg));
        for pair in self.asg.saved_d.chunks(2).rev() {
            self.a.pop_d(D(pair[0]), D(pair[1]));
        }
        for pair in self.asg.saved_x.chunks(2).rev() {
            self.a.pop_x(X(pair[0]), X(pair[1]));
        }
        self.a.pop_x(FP, LR);
        self.a.ret();
    }

    fn cold(&mut self, cold: Cold) {
        match cold {
            Cold::Stop { site, operands } => {
                for (i, v) in operands.into_iter().enumerate() {
                    let r = self.read_x(v, T0);
                    self.a.str_x(r, CONTEXT, OPERANDS + i as u32);
                }
                self.call_runtime(typed_rt::stop_address(), site);
                self.a.movz(STOP, 1, 0);
            }
            Cold::Frame { site } => self.call_runtime(typed_rt::frame_address(), site),
            Cold::Stopped => self.a.movz(STOP, 1, 0),
        }
        self.a.b(self.epilogue);
    }

    /// Calls the runtime function at `address` with the context and `site`.
    fn call_runtime(&mut self, address: u64, site: u64) {
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        self.a.mov_imm(TARGET, address);
        self.a.blr(TARGET);
    }

    fn inst(&mut self, inst: &Inst) {
        let span = inst.span;
        let dst = inst.dst;
        let out = || dst.expect("the instruction has a result");
        match &inst.op {
            Op::Const(c) => self.constant(out(), *c),
            Op::IntArith { op, a, b, .. } => {
                let fail = self.stop_at(span, SiteKind::Arith(*op), vec![*a, *b]);
                num::i64_bin(self, *op, slot(out()), src(*a), src(*b), fail);
            }
            Op::IntNeg { a, .. } => {
                let fail = self.stop_at(span, SiteKind::Neg, vec![*a]);
                num::i64_neg(self, slot(out()), src(*a), fail);
            }
            Op::F64Arith {
                op: Arith::Rem,
                a,
                b,
            } => {
                let moves = [(self.loc(*a), D(0)), (self.loc(*b), D(1))]
                    .map(|(from, to)| (from.expect("an F64 has a place"), Loc::D(to.0)));
                regs::emit_all(self.a, &moves);
                self.a.mov_imm(TARGET, typed_rt::f64_rem_address());
                self.a.blr(TARGET);
                self.write_d(out(), D(0));
            }
            Op::F64Arith { op, a, b } => num::f64_bin(self, *op, slot(out()), src(*a), src(*b)),
            Op::F64Neg { a } => num::f64_neg(self, slot(out()), src(*a)),
            Op::Compare { kind, rel, a, b } => self.compare(out(), *kind, *rel, *a, *b),
            Op::Not { a } => {
                let x = self.read_x(*a, T0);
                let r = self.dst_x(out(), T2);
                self.a.eor_one(r, x);
                self.write_x(out(), r);
            }
            Op::Call { func, args } => self.call(span, dst, *func, args),
            Op::CallBuiltin { builtin, args } => self.builtin(span, out(), *builtin, args[0]),
            Op::Step => {
                let l = self.stop_at(span, SiteKind::Steps, Vec::new());
                self.a.cbz(STEPS, l);
                self.a.sub_imm(STEPS, STEPS, 1);
            }
            Op::Check { cond, message } => {
                let l = self.stop_at(span, SiteKind::Check(message.clone()), Vec::new());
                let c = self.read_x(*cond, T0);
                self.a.cbz(c, l);
            }
            Op::CallExtern { .. }
            | Op::ConstValue(_)
            | Op::Dup { .. }
            | Op::Drop { .. }
            | Op::Box { .. }
            | Op::Unbox { .. }
            | Op::MakeList { .. }
            | Op::Index { .. }
            | Op::ListLen { .. }
            | Op::Concat { .. }
            | Op::CompareText { .. } => unreachable!("`fits` refuses {:?}", inst.op),
        }
    }

    fn constant(&mut self, v: Val, c: Const) {
        match c {
            Const::Int(i) => {
                let r = self.dst_x(v, T2);
                self.a.mov_imm(r, i as u64);
                self.write_x(v, r);
            }
            Const::Bool(b) => {
                let r = self.dst_x(v, T2);
                self.a.movz(r, b as u16, 0);
                self.write_x(v, r);
            }
            Const::F64(f) => {
                let r = self.dst_d(v, F2);
                self.a.mov_imm(T3, f.to_bits());
                self.a.fmov_from_x(r, T3);
                self.write_d(v, r);
            }
            Const::Unit => {}
        }
    }

    fn compare(&mut self, v: Val, kind: Kind, rel: Rel, a: Val, b: Val) {
        let r = self.dst_x(v, T2);
        match kind {
            Kind::F64 => {
                let x = self.read_d(a, F0);
                let y = self.read_d(b, F1);
                self.a.fcmp(x, y);
                self.a.cset(r, f64_cond(rel));
            }
            Kind::Unit => {
                self.a.movz(r, vm::holds(rel, 0, 0) as u16, 0);
            }
            Kind::Int(_) | Kind::Bool => {
                let x = self.read_x(a, T0);
                let y = self.read_x(b, T1);
                self.a.cmp(x, y);
                self.a.cset(r, int_cond(rel));
            }
            Kind::Value => unreachable!("`fits` refuses an owned value"),
        }
        self.write_x(v, r);
    }

    /// A call of another function of the graph.
    fn call(&mut self, span: crate::span::Span, dst: Option<Val>, func: SymbolId, args: &[Val]) {
        let nesting = self.stop_at(span, SiteKind::Nesting, Vec::new());
        self.a.cbz(CALLS, nesting);
        self.a.sub_imm(CALLS, CALLS, 1);
        let moves: Vec<(Loc, Loc)> = arg_regs(args.iter().map(|&v| (self.f.kind(v), self.loc(v))))
            .into_iter()
            .map(|(reg, place)| (place, reg))
            .collect();
        regs::emit_all(self.a, &moves);
        self.a.bl(self.labels[&func]);
        self.a.add_imm(CALLS, CALLS, 1);
        let site = self.site(span, SiteKind::Frame);
        let unwind = self.a.label();
        self.cold.push((unwind, Cold::Frame { site }));
        self.a.cbnz(STOP, unwind);
        let v = dst.expect("a call defines a value");
        match self.f.kind(v) {
            Kind::F64 => self.write_d(v, D(0)),
            Kind::Unit => {}
            _ => self.write_x(v, X(0)),
        }
    }

    fn builtin(&mut self, span: crate::span::Span, v: Val, builtin: Builtin, arg: Val) {
        match builtin {
            Builtin::IntOfF64 => {
                let from = self.loc(arg).expect("an F64 has a place");
                regs::emit_all(self.a, &[(from, Loc::D(0))]);
                let site = self.site(span, SiteKind::IntOfF64);
                self.call_runtime(typed_rt::int_of_f64_address(), site);
                let stopped = self.a.label();
                self.cold.push((stopped, Cold::Stopped));
                self.a.cbnz(X(0), stopped);
                self.write_x(v, X(1));
            }
            Builtin::F64OfInt => {
                let x = self.read_x(arg, T0);
                let r = self.dst_d(v, F2);
                self.a.scvtf(r, x);
                self.write_d(v, r);
            }
            _ => {
                let x = self.read_d(arg, F0);
                let r = self.dst_d(v, F2);
                match builtin {
                    Builtin::F64Sqrt => self.a.fsqrt(r, x),
                    Builtin::F64Abs => self.a.fabs(r, x),
                    Builtin::F64Floor => self.a.frintm(r, x),
                    Builtin::F64Ceil => self.a.frintp(r, x),
                    Builtin::F64Round => self.a.frinta(r, x),
                    Builtin::IntOfF64 | Builtin::F64OfInt => unreachable!("handled above"),
                }
                self.write_d(v, r);
            }
        }
    }

    fn end(&mut self, bi: usize, end: &End) {
        let next = bi + 1;
        match end {
            End::Return(v) => {
                match self.f.kind(*v) {
                    Kind::F64 => {
                        let r = self.read_d(*v, D(0));
                        if r != D(0) {
                            self.a.fmov(D(0), r);
                        }
                    }
                    Kind::Unit => {}
                    _ => {
                        let r = self.read_x(*v, X(0));
                        if r != X(0) {
                            self.a.mov(X(0), r);
                        }
                    }
                }
                self.a.b(self.epilogue);
            }
            End::Jump(t) => {
                self.pass(t);
                if t.block.0 as usize != next {
                    self.a.b(self.blocks[t.block.0 as usize]);
                }
            }
            End::Branch { cond, then, els } => {
                let c = self.read_x(*cond, T0);
                let els_moves = self.target_moves(els);
                let els_edge = (!els_moves.is_empty()).then(|| self.a.label());
                self.a
                    .cbz(c, els_edge.unwrap_or(self.blocks[els.block.0 as usize]));
                self.pass(then);
                if then.block.0 as usize != next || els_edge.is_some() {
                    self.a.b(self.blocks[then.block.0 as usize]);
                }
                if let Some(l) = els_edge {
                    self.a.bind(l);
                    regs::emit_all(self.a, &els_moves);
                    if els.block.0 as usize != next {
                        self.a.b(self.blocks[els.block.0 as usize]);
                    }
                }
            }
        }
    }

    /// The moves that pass a jump's arguments to its block's parameters.
    fn target_moves(&self, t: &Target) -> Vec<(Loc, Loc)> {
        let params = &self.f.blocks[t.block.0 as usize].params;
        t.args
            .iter()
            .zip(params)
            .filter_map(|(&a, &p)| Some((self.loc(a)?, self.loc(p)?)))
            .collect()
    }

    fn pass(&mut self, t: &Target) {
        let moves = self.target_moves(t);
        regs::emit_all(self.a, &moves);
    }
}

/// The moves between the argument registers and the places of values of `kinds`, in
/// order: integers and `Bool`s take `x0` up, `F64`s `d0` up, and `Unit` none. Each is
/// `(register, place)`; a call reverses them.
fn arg_regs(values: impl Iterator<Item = (Kind, Option<Loc>)>) -> Vec<(Loc, Loc)> {
    let (mut x, mut d) = (0u8, 0u8);
    let mut out = Vec::new();
    for (kind, loc) in values {
        let reg = match kind {
            Kind::Unit => continue,
            Kind::F64 => {
                d += 1;
                Loc::D(d - 1)
            }
            _ => {
                x += 1;
                Loc::X(x - 1)
            }
        };
        out.push((reg, loc.expect("a value that is not Unit has a place")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// `bench/lang/rift/fib.rift`'s `fib`.
    const FIB: &str = "module t

function fib(n: I64) -> I64 {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
";

    /// Whether `w` is `bl`, `blr`, or a load or store with `sp` as its base.
    fn is_bl(w: u32) -> bool {
        w & 0xFC00_0000 == 0x9400_0000
    }

    fn is_blr(w: u32) -> bool {
        w & 0xFFFF_FC1F == 0xD63F_0000
    }

    /// The code of `fib` as assembler lines, for `clang -c` and `otool -tv`:
    /// `cargo test --release --lib the_code_of_fib -- --nocapture`.
    #[test]
    fn the_code_of_fib_calls_itself_twice_and_keeps_every_value_in_a_register() {
        let (ws, _) = Workspace::build(vec![("t.rift".into(), FIB.into())], 1);
        let id = ws.lookup("t", "fib").unwrap();
        let g = generate(&[ws.typed(id).unwrap()]).unwrap();
        let words = &g.words[g.funcs[&id].word..];
        for w in words {
            println!("  .inst 0x{w:08x}");
        }
        assert_eq!(words.iter().filter(|&&w| is_bl(w)).count(), 2);
        // Out of line: the overflow of `<`'s operands never stops, but `-`, `-`, `+`,
        // two steps, two nested-call checks, and two unwinds each call the runtime.
        assert_eq!(words.iter().filter(|&&w| is_blr(w)).count(), 9);
        // No slot: nothing is loaded from or stored at `sp` but the saved pairs.
        let slot_access = |w: u32| {
            let base = (w >> 5) & 31;
            let unsigned_offset = matches!(w & 0xFFC0_0000, 0xF940_0000 | 0xF900_0000);
            unsigned_offset && base == 31
        };
        assert!(!words.iter().any(|&w| slot_access(w)));
        assert_eq!(g.stack_size, 32 * MAX_FRAMES + RUNTIME_ROOM);
    }

    #[test]
    fn a_graph_with_an_owned_value_or_another_built_in_has_no_machine_code() {
        let src = "module t

function size(s: Text) -> I64 {
  return text_length(s)
}

function clock() -> I64
effects { clock }
{
  return now_ms() % 7
}
";
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        for name in ["size", "clock"] {
            let f = ws.typed(ws.lookup("t", name).unwrap()).unwrap();
            assert!(!fits(f), "{name}");
            assert!(generate(&[f]).is_none(), "{name}");
        }
        // `clock` holds only numbers, but calls a built-in the code does not run.
        let clock = ws.typed(ws.lookup("t", "clock").unwrap()).unwrap();
        assert!(!clock.holds_owned());
        let fib = Workspace::build(vec![("t.rift".into(), FIB.into())], 1).0;
        assert!(fits(fib.typed(fib.lookup("t", "fib").unwrap()).unwrap()));
    }
}
