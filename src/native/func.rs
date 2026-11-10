//! Function code: a whole chunk as arm64 machine code.
//!
//! Each instruction becomes a short piece of code. A jump is a machine jump, after a
//! call that counts a step or tests the condition when the instruction needs one.
//! Every other instruction is a call of its runtime function in `rt.rs`. A call, a
//! return, and a number loop continue at the address their runtime function returns,
//! so a Rift call does not use the machine stack, and one entry from Rust runs calls
//! of any depth.
//!
//! Registers: `x19` holds the machine pointer and `x20` the address of the runtime
//! function table, for the whole run. The entry saves them, with `x29` and `x30`, and
//! the exit restores them. Every chunk's exit undoes the same entry, so the code of
//! one chunk can exit a run that entered through another.

use super::arm64::{Asm, Label, X};
use super::mem::{Enter, ExecMem};
use super::rt::{Rt, table_address};
use crate::compile::{Chunk, Num, Op};
use crate::native::depth::UNREACHABLE;

/// The machine pointer, for the whole run.
const MACHINE: X = X(19);
/// The address of the runtime function table, for the whole run.
const TABLE: X = X(20);
/// The address of the runtime function being called.
const CALLEE: X = X(16);

/// The function code of one chunk, in its own mapping of executable memory.
pub struct FuncCode {
    mem: ExecMem,
    /// The word where the code of each instruction starts.
    starts: Box<[u32]>,
}

impl std::fmt::Debug for FuncCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FuncCode")
            .field("instructions", &self.starts.len())
            .finish()
    }
}

impl FuncCode {
    /// The function code of `chunk`, built the first time it is asked for. `None` when
    /// it cannot be built, for example because the system gives no executable memory.
    pub fn of(chunk: &Chunk) -> Option<&FuncCode> {
        chunk
            .func_code
            .get_or_init(|| FuncCode::build(chunk))
            .as_ref()
    }

    fn build(chunk: &Chunk) -> Option<FuncCode> {
        let (words, starts) = generate(chunk)?;
        let mem = ExecMem::new(&words)?;
        Some(FuncCode { mem, starts })
    }

    /// The entry, which takes the machine pointer and the address to start at.
    pub fn enter(&self) -> Enter {
        self.mem.enter(0)
    }

    /// The address of the code of instruction `pc`.
    pub fn address(&self, pc: usize) -> *const u8 {
        self.mem.address(self.starts[pc] as usize)
    }
}

/// The code of `chunk` and the word where each instruction's code starts. `None` when
/// a branch is too far for its instruction.
fn generate(chunk: &Chunk) -> Option<(Vec<u32>, Box<[u32]>)> {
    let mut a = Asm::new();
    let labels = chunk.code.iter().map(|_| a.label()).collect();
    let exit = a.label();
    let mut g = Gen { a, labels, exit };
    g.entry();
    let mut starts = Vec::with_capacity(chunk.code.len());
    for (k, &op) in chunk.code.iter().enumerate() {
        starts.push(u32::try_from(g.a.position()).ok()?);
        g.a.bind(g.labels[k]);
        if chunk.depths.before[k] == UNREACHABLE {
            g.call(Rt::Unreachable, k, &[]);
            g.a.b(g.exit);
        } else {
            g.op(k, op);
        }
    }
    g.exit();
    let words = g.a.finish()?;
    Some((words, starts.into_boxed_slice()))
}

struct Gen {
    a: Asm,
    /// The label of each instruction.
    labels: Vec<Label>,
    /// The shared exit, which returns the status in `x0`.
    exit: Label,
}

impl Gen {
    /// `Enter(m, at)`: saves the registers the code uses, loads the machine pointer and
    /// the table address, and jumps to `at`.
    fn entry(&mut self) {
        self.a.push_x(X(29), X(30));
        self.a.mov_from_sp(X(29));
        self.a.push_x(MACHINE, TABLE);
        self.a.mov(MACHINE, X(0));
        self.a.mov_imm(TABLE, table_address());
        self.a.br(X(1));
    }

    /// Restores the registers the entry saved and returns the status in `x0`.
    fn exit(&mut self) {
        self.a.bind(self.exit);
        self.a.pop_x(MACHINE, TABLE);
        self.a.pop_x(X(29), X(30));
        self.a.ret();
    }

    /// Calls runtime function `rt` with the machine, `k`, and `args`.
    fn call(&mut self, rt: Rt, k: usize, args: &[u64]) {
        self.a.mov(X(0), MACHINE);
        self.a.mov_imm(X(1), k as u64);
        for (i, &v) in args.iter().enumerate() {
            self.a.mov_imm(X(2 + i as u8), v);
        }
        self.a.ldr_x(CALLEE, TABLE, rt as u32);
        self.a.blr(CALLEE);
    }

    /// Calls `rt` and goes to the exit unless the status is "continue".
    fn call_checked(&mut self, rt: Rt, k: usize, args: &[u64]) {
        self.call(rt, k, args);
        self.a.cbnz(X(0), self.exit);
    }

    /// Calls `rt` and continues at the address it returns.
    fn call_and_go(&mut self, rt: Rt, k: usize) {
        self.call_checked(rt, k, &[]);
        self.a.br(X(1));
    }

    /// The code of instruction `k`.
    fn op(&mut self, k: usize, op: Op) {
        match op {
            // Only a loop's `Jump` goes backward, and it counts a step.
            Op::Jump(t) if t as usize > k => self.a.b(self.labels[t as usize]),
            Op::Jump(t) => {
                self.call_checked(Rt::Jump, k, &[]);
                self.a.b(self.labels[t as usize]);
            }
            Op::JumpNative(_) => self.call_and_go(Rt::JumpNative, k),
            Op::JumpIfFalse(t)
            | Op::JumpIfTrue(t)
            | Op::JumpUnlessI64 { target: t, .. }
            | Op::JumpUnlessTag { target: t, .. }
            | Op::JumpUnlessI64L { target: t, .. }
            | Op::JumpUnlessF64L { target: t, .. } => {
                self.call_checked(Rt::Branch, k, &[]);
                self.a.cbnz(X(1), self.labels[t as usize]);
            }
            Op::Call { .. } => self.call_and_go(Rt::Call, k),
            Op::CallValue(_) => self.call_and_go(Rt::CallValue, k),
            Op::Return => self.call_and_go(Rt::Ret, k),
            Op::Load(s) => self.call_checked(Rt::Load, k, &[s as u64]),
            Op::Store(s) => self.call_checked(Rt::Store, k, &[s as u64]),
            Op::Take(s) => self.call_checked(Rt::Take, k, &[s as u64]),
            Op::Const(i) => self.call_checked(Rt::Const, k, &[i as u64]),
            Op::FieldLocal { slot, index } => {
                self.call_checked(Rt::FieldLocal, k, &[slot as u64, index as u64])
            }
            Op::I64Bin { .. }
            | Op::F64Bin { .. }
            | Op::Add(Num::I64)
            | Op::Add(Num::F64)
            | Op::Sub(Num::F64) => self.call_checked(Rt::Arith, k, &[]),
            Op::Index => self.call_checked(Rt::Index, k, &[]),
            Op::CallExtern { .. } => self.call_checked(Rt::CallExtern, k, &[]),
            _ => self.call_checked(Rt::DoOp, k, &[]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::{Rel, Src};
    use crate::native::depth::depths;

    fn chunk(code: Vec<Op>, nlocals: u32) -> Chunk {
        let mut c = Chunk {
            symbol: 0,
            spans: vec![Default::default(); code.len()],
            code,
            consts: vec![crate::value::Value::Int(1)],
            messages: Vec::new(),
            types: Vec::new(),
            updates: Vec::new(),
            nparams: 0,
            nlocals,
            lambdas: Vec::new(),
            examples: Vec::new(),
            native: std::sync::OnceLock::new(),
            func_code: std::sync::OnceLock::new(),
            depths: Default::default(),
        };
        c.depths = depths(&c).unwrap();
        c
    }

    /// The target of the branch in `word` at word `at`, when it is `b`, `b.cond`,
    /// `cbz`, or `cbnz`.
    fn branch_target(word: u32, at: usize) -> Option<usize> {
        let signed = |bits: u32, n: u32| ((bits << (32 - n)) as i32 >> (32 - n)) as isize;
        let delta = if word & 0xFC00_0000 == 0x1400_0000 {
            signed(word & 0x03FF_FFFF, 26)
        } else if word & 0xFF00_0010 == 0x5400_0000 || word & 0x7E00_0000 == 0x3400_0000 {
            signed((word >> 5) & 0x7FFFF, 19)
        } else {
            return None;
        };
        Some((at as isize + delta) as usize)
    }

    /// `while i < 10 { i = i + 1 }`, then `if b { 1 } else { 2 }`, with a call, a
    /// return, and an instruction after the return that no path reaches.
    fn sample() -> Chunk {
        chunk(
            vec![
                Op::JumpUnlessI64L {
                    rel: Rel::Lt,
                    a: Src::local(0),
                    b: Src::constant(0),
                    target: 3,
                },
                Op::I64Bin {
                    op: crate::compile::Arith::Add,
                    dst: 0,
                    a: Src::local(0),
                    b: Src::constant(0),
                },
                Op::Jump(0),
                Op::Load(1),
                Op::JumpIfFalse(7),
                Op::Const(0),
                Op::Jump(8),
                Op::Const(0),
                Op::Call { func: 3, argc: 1 },
                Op::Return,
                Op::Unit,
                Op::Return,
            ],
            2,
        )
    }

    #[test]
    fn every_instruction_has_a_start_after_the_entry_in_order() {
        let c = sample();
        let (words, starts) = generate(&c).unwrap();
        assert_eq!(starts.len(), c.code.len());
        // The entry: two pairs saved, two moves, the table address in one to four
        // words, and `br`.
        assert!((6..=9).contains(&starts[0]), "{}", starts[0]);
        assert!(starts.windows(2).all(|w| w[0] < w[1]));
        assert!((*starts.last().unwrap() as usize) < words.len());
    }

    #[test]
    fn every_jump_goes_to_the_start_of_its_target_or_the_exit() {
        let c = sample();
        let (words, starts) = generate(&c).unwrap();
        // The exit is the last four words: two pairs restored, then `ret`.
        let exit = words.len() - 3;
        assert_eq!(words[words.len() - 1], 0xd65f03c0);
        for (k, op) in c.code.iter().enumerate() {
            let from = starts[k] as usize;
            let to = starts.get(k + 1).map_or(exit, |&s| s as usize);
            let targets: Vec<usize> = (from..to)
                .filter_map(|at| branch_target(words[at], at))
                .collect();
            let jump = match *op {
                Op::Jump(t) | Op::JumpIfFalse(t) | Op::JumpUnlessI64L { target: t, .. } => {
                    Some(starts[t as usize] as usize)
                }
                _ => None,
            };
            for &t in &targets {
                assert!(
                    Some(t) == jump || t == exit,
                    "instruction {k} ({op:?}) branches to word {t}"
                );
            }
            if let Some(j) = jump {
                assert!(targets.contains(&j), "instruction {k} ({op:?}) never jumps");
            }
            // A forward `Jump` is a single `b`; everything else calls the runtime.
            let forward = matches!(*op, Op::Jump(t) if t as usize > k);
            assert_eq!(to - from == 1, forward, "instruction {k} ({op:?})");
        }
    }

    #[test]
    fn an_unreachable_instruction_calls_the_runtime_and_exits() {
        let c = sample();
        assert_eq!(c.depths.before[10], UNREACHABLE);
        let (words, starts) = generate(&c).unwrap();
        let at = starts[11] as usize - 1;
        assert_eq!(branch_target(words[at], at), Some(words.len() - 3));
    }

    #[test]
    fn a_chunk_without_executable_memory_has_no_code() {
        let c = sample();
        let _limit = crate::native::mem::tests::limit_mappings(0);
        assert!(FuncCode::of(&c).is_none());
        // The chunk keeps that answer.
        drop(_limit);
        assert!(FuncCode::of(&c).is_none());
        assert!(FuncCode::of(&sample()).is_some());
    }
}
