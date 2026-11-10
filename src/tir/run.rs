//! Runs functions in the typed form on raw numbers. It is the reference that machine
//! code built from the form is tested against, and is not meant to be fast.
//!
//! Each value is one 64-bit word: an integer as `Value::Int` holds it, an `F64` as its
//! bits, a `Bool` as 0 or 1, `Unit` as 0. Arithmetic, comparisons, built-ins, step
//! counting, and the nested-call limit call the bytecode interpreter's own functions
//! (`src/vm.rs`), so the results and the error messages are the same.
//!
//! Calls do not use the Rust stack: the interpreter keeps its own frames, so a run can
//! nest as deeply as the bytecode interpreter allows.

use super::{Const, End, Func, Kind, Op, Target, Val};
use crate::check::{IntKind, SymbolId};
use crate::compile::Num;
use crate::span::Span;
use crate::value::Value;
use crate::vm;

/// What a run counts, carried in from the caller and back out.
#[derive(Clone, Copy, Debug)]
pub struct Counters {
    /// Steps counted so far, in the whole program.
    pub steps: u64,
    pub max_steps: u64,
    /// Frames running, in the whole program, including the function being entered.
    pub depth: usize,
}

/// A run-time error: the message and the typed frames, innermost first, each with the
/// span of the instruction it was running.
#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub message: String,
    pub frames: Vec<(SymbolId, Span)>,
}

/// A caller waiting for a call to return.
struct Frame<'w> {
    func: &'w Func,
    block: usize,
    /// The index of the call instruction.
    inst: usize,
    /// Where the caller's values start in `Interpreter::values`.
    base: usize,
}

/// The interpreter's stacks, kept between calls so a run allocates them once.
#[derive(Default)]
pub struct Interpreter<'w> {
    frames: Vec<Frame<'w>>,
    /// Every frame's values, by `Val`, the outermost first.
    values: Vec<u64>,
    /// The arguments of the jump or call being made.
    args: Vec<u64>,
}

/// The word for a `Value` of a number, `Bool`, or `Unit`.
pub fn word(v: &Value) -> u64 {
    match v {
        Value::Int(i) => *i as u64,
        Value::F64(f) => f.to_bits(),
        Value::Bool(b) => *b as u64,
        Value::Unit => 0,
        other => panic!("{other:?} is not a number; the typed form holds only numbers"),
    }
}

/// The `Value` of a word of kind `kind`.
pub fn value(kind: Kind, w: u64) -> Value {
    match kind {
        Kind::Int(_) => Value::Int(w as i64),
        Kind::F64 => Value::F64(f64::from_bits(w)),
        Kind::Bool => Value::Bool(w != 0),
        Kind::Unit => Value::Unit,
        Kind::Value => panic!("an owned value is not held as a word"),
    }
}

fn num(k: IntKind) -> Num {
    match k {
        IntKind::I32 => Num::I32,
        IntKind::I64 => Num::I64,
        IntKind::U8 => Num::U8,
        IntKind::U32 => Num::U32,
        IntKind::U64 => Num::U64,
    }
}

fn f(w: u64) -> f64 {
    f64::from_bits(w)
}

impl<'w> Interpreter<'w> {
    /// Calls `entry` with `args`, one word per parameter, and returns the result's word.
    /// `callee` gives the typed form of each function a call names. The caller has
    /// counted the step of this call and checked its nesting.
    pub fn call(
        &mut self,
        entry: &'w Func,
        args: &[u64],
        callee: &dyn Fn(SymbolId) -> &'w Func,
        counters: &mut Counters,
    ) -> Result<u64, Stop> {
        self.frames.clear();
        self.values.clear();
        self.values.resize(entry.kinds.len(), 0);
        for (p, &w) in entry.params.iter().zip(args) {
            self.values[p.0 as usize] = w;
        }
        let (mut func, mut base, mut block, mut inst) = (entry, 0, 0, 0);
        loop {
            let b = &func.blocks[block];
            let Some(i) = b.insts.get(inst) else {
                match &b.end {
                    End::Jump(t) => block = self.enter(func, base, t),
                    End::Branch { cond, then, els } => {
                        let t = if self.get(base, *cond) != 0 {
                            then
                        } else {
                            els
                        };
                        block = self.enter(func, base, t);
                    }
                    End::Return(v) => {
                        let w = self.get(base, *v);
                        let Some(caller) = self.frames.pop() else {
                            return Ok(w);
                        };
                        counters.depth -= 1;
                        self.values.truncate(base);
                        (func, base, block, inst) =
                            (caller.func, caller.base, caller.block, caller.inst);
                        let dst = func.blocks[block].insts[inst]
                            .dst
                            .expect("a call defines a value");
                        self.set(base, dst, w);
                        inst += 1;
                        continue;
                    }
                }
                inst = 0;
                continue;
            };
            let result = match &i.op {
                Op::Call { func: id, args } => {
                    if let Err(m) = vm::check_nesting(counters.depth) {
                        return Err(self.stop(m, func, block, inst));
                    }
                    counters.depth += 1;
                    let g = callee(*id);
                    self.args.clear();
                    let values = &self.values;
                    self.args
                        .extend(args.iter().map(|&a| values[base + a.0 as usize]));
                    self.frames.push(Frame {
                        func,
                        block,
                        inst,
                        base,
                    });
                    base += func.kinds.len();
                    self.values.resize(base + g.kinds.len(), 0);
                    for (p, &w) in g.params.iter().zip(&self.args) {
                        self.values[base + p.0 as usize] = w;
                    }
                    (func, block, inst) = (g, 0, 0);
                    continue;
                }
                op => self.op(op, base, counters),
            };
            match result {
                Ok(Some(w)) => self.set(base, i.dst.expect("the instruction has a result"), w),
                Ok(None) => {}
                Err(m) => return Err(self.stop(m, func, block, inst)),
            }
            inst += 1;
        }
    }

    fn get(&self, base: usize, v: Val) -> u64 {
        self.values[base + v.0 as usize]
    }

    fn set(&mut self, base: usize, v: Val, w: u64) {
        self.values[base + v.0 as usize] = w;
    }

    /// Passes a jump's arguments to its block's parameters and returns the block.
    fn enter(&mut self, func: &Func, base: usize, t: &Target) -> usize {
        self.args.clear();
        let values = &self.values;
        self.args
            .extend(t.args.iter().map(|&a| values[base + a.0 as usize]));
        let to = t.block.0 as usize;
        for (p, &w) in func.blocks[to].params.iter().zip(&self.args) {
            self.values[base + p.0 as usize] = w;
        }
        to
    }

    /// Runs one instruction other than a call. Returns the word of its result, if it has
    /// one, or the message of the error that stops the program.
    fn op(&self, op: &Op, base: usize, counters: &mut Counters) -> Result<Option<u64>, String> {
        let get = |v: Val| self.get(base, v);
        Ok(Some(match op {
            Op::Const(c) => match *c {
                Const::Int(v) => v as u64,
                Const::F64(v) => v.to_bits(),
                Const::Bool(b) => b as u64,
                Const::Unit => 0,
            },
            Op::IntArith { kind, op, a, b } => {
                let (x, y) = (get(*a) as i64, get(*b) as i64);
                let r = match kind {
                    IntKind::I64 => vm::i64_arith(*op, x, y).map_err(str::to_string),
                    k => vm::int_arith(*op, num(*k), x, y),
                };
                r? as u64
            }
            Op::IntNeg { kind, a } => {
                let x = get(*a) as i64;
                let r = match kind {
                    IntKind::I64 => vm::i64_neg(x).map_err(str::to_string),
                    k => vm::int_neg(num(*k), x),
                };
                r? as u64
            }
            Op::F64Arith { op, a, b } => vm::f64_arith(*op, f(get(*a)), f(get(*b))).to_bits(),
            Op::F64Neg { a } => (-f(get(*a))).to_bits(),
            Op::Compare { kind, rel, a, b } => {
                let (x, y) = (get(*a), get(*b));
                let holds = match kind {
                    Kind::Int(IntKind::I64) => vm::holds(*rel, x as i64, y as i64),
                    Kind::Int(k) => vm::int_holds(*rel, num(*k), x as i64, y as i64),
                    Kind::F64 => vm::holds(*rel, f(x), f(y)),
                    Kind::Bool | Kind::Unit => vm::holds(*rel, x, y),
                    Kind::Value => unreachable!("`verify` rejects a compare of owned values"),
                };
                holds as u64
            }
            Op::Not { a } => (get(*a) == 0) as u64,
            Op::CallBuiltin { builtin, args } => {
                let arg = value(builtin.param(), get(args[0]));
                word(&vm::number_builtin(*builtin, &arg)?)
            }
            Op::Step => {
                vm::take_step(&mut counters.steps, counters.max_steps)?;
                return Ok(None);
            }
            Op::Check { cond, message } => {
                if get(*cond) == 0 {
                    return Err(message.to_string());
                }
                return Ok(None);
            }
            Op::Call { .. } => unreachable!("`call` runs calls itself"),
            op => unreachable!("lowering does not make {op:?} yet"),
        }))
    }

    /// The error `message` at instruction `inst` of `block`, with the frames of the
    /// callers.
    fn stop(&self, message: String, func: &Func, block: usize, inst: usize) -> Stop {
        let span = |f: &Func, b: usize, i: usize| f.blocks[b].insts[i].span;
        let mut frames = vec![(func.symbol, span(func, block, inst))];
        frames.extend(
            self.frames
                .iter()
                .rev()
                .map(|c| (c.func.symbol, span(c.func, c.block, c.inst))),
        );
        Stop { message, frames }
    }
}
