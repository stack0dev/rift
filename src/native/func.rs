//! Function code: a whole chunk as arm64 machine code.
//!
//! Each instruction becomes a short piece of code. A jump is a machine jump, after a
//! call that counts a step or tests the condition when the instruction needs one. The
//! typed number instructions on local slots are inline machine code (`num.rs`) that
//! reads and writes the slots' values through `value::layout`. Where such an
//! instruction would stop the program, it branches to a short block after the last
//! instruction that calls its runtime function, which runs the whole instruction again
//! and stops the program with the interpreter's message. Every other instruction is a
//! call of its runtime function in `rt.rs`. A call, a return, and a number loop
//! continue at the address their runtime function returns, so a Rift call does not use
//! the machine stack, and one entry from Rust runs calls of any depth.
//!
//! Registers: `x19` holds the machine pointer and `x20` the address of the runtime
//! function table, for the whole run. `x21` holds the address of the current frame's
//! slot 0, loaded from the machine's frame address at the entry, at instruction 0 of
//! every chunk, and at the instruction after every `Call` and `CallValue`: those are
//! the only places where the current frame or the stack's address can have changed. A
//! return goes to the instruction after a call. The entry saves these registers, with
//! `x22`, `x29`, and `x30`, and the exit restores them. Every chunk's exit undoes the
//! same entry, so the code of one chunk can exit a run that entered through another.

use super::Kind;
use super::arm64::{Asm, D, INDEX_LIMIT, Label, X};
use super::loops::move_kinds;
use super::mem::{Enter, ExecMem};
use super::num::{self, F2, Operands};
use super::rt::{Rt, table_address};
use crate::compile::{Arith, Chunk, Num, Op, Src};
use crate::native::depth::UNREACHABLE;
use crate::value::{Value, layout};
use crate::vm::FRAME_ADDRESS_OFFSET;

/// The machine pointer, for the whole run.
const MACHINE: X = X(19);
/// The address of the runtime function table, for the whole run.
const TABLE: X = X(20);
/// The address of the current frame's slot 0.
const FRAME: X = X(21);
/// The entry saves it with `FRAME`, so the stack stays 16-byte aligned.
const PAIRED: X = X(22);
/// The address of the runtime function being called.
const CALLEE: X = X(16);
/// Holds the tag an inline instruction writes.
const TAG: X = X(9);

/// The bytes in one offset unit of the load and store forms.
const WORD: usize = std::mem::size_of::<u64>();

/// `Machine::frame_address` as an offset for `ldr_x` and `str_x`.
const FRAME_ADDRESS: u32 = {
    assert!(FRAME_ADDRESS_OFFSET.is_multiple_of(WORD));
    assert!(FRAME_ADDRESS_OFFSET / WORD < INDEX_LIMIT as usize);
    (FRAME_ADDRESS_OFFSET / WORD) as u32
};

// An inline instruction writes a number as a whole word at `PAYLOAD` and its tag as a
// whole word at `TAG`. arm64 is little-endian, so the tag is the low byte of that word,
// and the other bytes of the word are padding in an `Int` or an `F64`.
const _: () = {
    assert!(layout::SIZE.is_multiple_of(WORD));
    assert!(layout::TAG.is_multiple_of(WORD) && layout::PAYLOAD.is_multiple_of(WORD));
    assert!(layout::TAG + WORD <= layout::PAYLOAD && layout::PAYLOAD + WORD <= layout::SIZE);
};

/// The offset for `ldr_x` and `str_x` from `FRAME` of the word at byte `field` of local
/// `slot`, or `None` when the instruction cannot reach it.
fn slot_word(slot: u16, field: usize) -> Option<u32> {
    let word = (slot as usize * layout::SIZE + field) / WORD;
    u32::try_from(word).ok().filter(|&w| w < INDEX_LIMIT)
}

/// Whether the load and store forms reach the number of every local in `slots` and of
/// every local operand in `srcs`. The number is after the tag in a slot.
fn reach(slots: &[u16], srcs: &[Src]) -> bool {
    let local = srcs
        .iter()
        .filter(|s| !s.is_const())
        .map(|s| s.index() as u16);
    slots
        .iter()
        .copied()
        .chain(local)
        .all(|slot| slot_word(slot, layout::PAYLOAD).is_some())
}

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
        let (words, starts, _) = generate(chunk)?;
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

/// The code of `chunk`, the word where each instruction's code starts, and the word
/// where the blocks for failed checks start, after the last instruction. `None` when a
/// branch is too far for its instruction.
fn generate(chunk: &Chunk) -> Option<(Vec<u32>, Box<[u32]>, usize)> {
    let mut a = Asm::new();
    let labels = chunk.code.iter().map(|_| a.label()).collect();
    let exit = a.label();
    let mut g = Gen {
        a,
        labels,
        exit,
        consts: &chunk.consts,
        move_kinds: move_kinds(&chunk.code, &chunk.consts),
        failed: Vec::new(),
    };
    g.entry();
    let mut starts = Vec::with_capacity(chunk.code.len());
    for (k, &op) in chunk.code.iter().enumerate() {
        starts.push(u32::try_from(g.a.position()).ok()?);
        g.a.bind(g.labels[k]);
        let after_call = k > 0 && matches!(chunk.code[k - 1], Op::Call { .. } | Op::CallValue(_));
        if k == 0 || after_call {
            g.load_frame();
        }
        if chunk.depths.before[k] == UNREACHABLE {
            g.call(Rt::Unreachable, k, &[]);
            g.a.b(g.exit);
        } else {
            g.op(k, op);
        }
    }
    let tail = g.a.position();
    g.failed_checks();
    g.exit();
    let words = g.a.finish()?;
    Some((words, starts.into_boxed_slice(), tail))
}

struct Gen<'c> {
    a: Asm,
    /// The label of each instruction.
    labels: Vec<Label>,
    /// The shared exit, which returns the status in `x0`.
    exit: Label,
    consts: &'c [Value],
    /// The kind each `MoveNum` copies, by instruction, when it is known.
    move_kinds: Vec<Option<Kind>>,
    /// The block for each check that can fail: its label, the instruction, and the
    /// runtime function that runs the instruction.
    failed: Vec<(Label, usize, Rt)>,
}

/// The slots of function code are in the current frame, at `FRAME`.
impl Operands for Gen<'_> {
    fn asm(&mut self) -> &mut Asm {
        &mut self.a
    }

    fn consts(&self) -> &[Value] {
        self.consts
    }

    fn x_local(&mut self, slot: u16, scratch: X) -> X {
        self.a.ldr_x(scratch, FRAME, number_word(slot));
        scratch
    }

    fn d_local(&mut self, slot: u16, scratch: D) -> D {
        self.a.ldr_d(scratch, FRAME, number_word(slot));
        scratch
    }

    /// The slot held a number or `Unit`, so nothing needs releasing.
    fn put_x(&mut self, dst: u16, r: X) {
        self.a.str_x(r, FRAME, number_word(dst));
        self.put_tag(dst, layout::TAG_INT);
    }

    fn put_d(&mut self, dst: u16, r: D) {
        self.a.str_d(r, FRAME, number_word(dst));
        self.put_tag(dst, layout::TAG_F64);
    }

    fn result_d(&self, _dst: u16) -> D {
        F2
    }
}

/// The offset of the number in local `slot`, which `reach` has checked.
fn number_word(slot: u16) -> u32 {
    slot_word(slot, layout::PAYLOAD).expect("`reach` checks every slot")
}

impl Gen<'_> {
    /// `Enter(m, at)`: saves the registers the code uses, loads the machine pointer, the
    /// table address, and the frame address, and jumps to `at`.
    fn entry(&mut self) {
        self.a.push_x(X(29), X(30));
        self.a.mov_from_sp(X(29));
        self.a.push_x(MACHINE, TABLE);
        self.a.push_x(FRAME, PAIRED);
        self.a.mov(MACHINE, X(0));
        self.a.mov_imm(TABLE, table_address());
        self.load_frame();
        self.a.br(X(1));
    }

    /// Restores the registers the entry saved and returns the status in `x0`.
    fn exit(&mut self) {
        self.a.bind(self.exit);
        self.a.pop_x(FRAME, PAIRED);
        self.a.pop_x(MACHINE, TABLE);
        self.a.pop_x(X(29), X(30));
        self.a.ret();
    }

    /// Loads the machine's frame address into `FRAME`.
    fn load_frame(&mut self) {
        self.a.ldr_x(FRAME, MACHINE, FRAME_ADDRESS);
    }

    /// Calls runtime function `rt` with the machine, `k`, and `args`. In a debug build
    /// the code first stores `FRAME` as the machine's frame address, and the runtime
    /// function checks it.
    fn call(&mut self, rt: Rt, k: usize, args: &[u64]) {
        if cfg!(debug_assertions) {
            self.a.str_x(FRAME, MACHINE, FRAME_ADDRESS);
        }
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

    /// Writes `tag` as the tag of local `dst`.
    fn put_tag(&mut self, dst: u16, tag: u8) {
        let at = slot_word(dst, layout::TAG).expect("the tag is before the number");
        self.a.mov_imm(TAG, tag as u64);
        self.a.str_x(TAG, FRAME, at);
    }

    /// A label for a failed check of instruction `k`, whose block calls `rt`.
    fn failed_check(&mut self, k: usize, rt: Rt) -> Label {
        let l = self.a.label();
        self.failed.push((l, k, rt));
        l
    }

    /// The block of each failed check: it calls the runtime function, which runs the
    /// instruction from its operands, which nothing has changed, and stops the program.
    /// The code continues after the instruction if the function does not stop it.
    fn failed_checks(&mut self) {
        for (l, k, rt) in std::mem::take(&mut self.failed) {
            self.a.bind(l);
            self.call_checked(rt, k, &[]);
            self.a.b(self.labels[k + 1]);
        }
    }

    /// The code of instruction `k`.
    fn op(&mut self, k: usize, op: Op) {
        match op {
            // The typed number instructions, inline when every local is in reach.
            Op::I64Bin { op, dst, a, b } if reach(&[dst], &[a, b]) => {
                let fail = self.failed_check(k, Rt::Arith);
                num::i64_bin(self, op, dst, a, b, fail);
            }
            Op::F64Bin { op, dst, a, b } if op != Arith::Rem && reach(&[dst], &[a, b]) => {
                num::f64_bin(self, op, dst, a, b);
            }
            Op::I64Neg { dst, a } if reach(&[dst], &[a]) => {
                let fail = self.failed_check(k, Rt::DoOp);
                num::i64_neg(self, dst, a, fail);
            }
            Op::F64Neg { dst, a } if reach(&[dst], &[a]) => num::f64_neg(self, dst, a),
            Op::MoveNum { dst, src } if reach(&[dst], &[src]) && self.move_kinds[k].is_some() => {
                let kind = self.move_kinds[k].expect("the guard checks the kind");
                num::move_num(self, kind, dst, src);
            }
            Op::JumpUnlessI64L { rel, a, b, target } if reach(&[], &[a, b]) => {
                let to = self.labels[target as usize];
                num::jump_unless_i64(self, rel, a, b, to);
            }
            Op::JumpUnlessF64L { rel, a, b, target } if reach(&[], &[a, b]) => {
                let to = self.labels[target as usize];
                num::jump_unless_f64(self, rel, a, b, to);
            }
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

    /// The word where the shared exit starts: three pairs restored, then `ret`.
    fn exit_of(words: &[u32]) -> usize {
        assert_eq!(words[words.len() - 1], 0xd65f03c0);
        words.len() - 4
    }

    /// How many runtime functions `words` call: each call is `blr x16`.
    fn calls(words: &[u32]) -> usize {
        words.iter().filter(|&&w| w == 0xd63f0200).count()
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
        let (words, starts, _) = generate(&c).unwrap();
        assert_eq!(starts.len(), c.code.len());
        // The entry: three pairs saved, two moves, the table address in one to four
        // words, the frame address, and `br`. Instruction 0 loads the frame address.
        assert!((8..=11).contains(&starts[0]), "{}", starts[0]);
        assert!(starts.windows(2).all(|w| w[0] < w[1]));
        assert!((*starts.last().unwrap() as usize) < words.len());
    }

    #[test]
    fn every_jump_goes_to_the_start_of_its_target_the_exit_or_a_failed_check() {
        let c = sample();
        let (words, starts, tail) = generate(&c).unwrap();
        let exit = exit_of(&words);
        for (k, op) in c.code.iter().enumerate() {
            let from = starts[k] as usize;
            let to = starts.get(k + 1).map_or(tail, |&s| s as usize);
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
                    Some(t) == jump || t == exit || (tail..exit).contains(&t),
                    "instruction {k} ({op:?}) branches to word {t}"
                );
            }
            if let Some(j) = jump {
                assert!(targets.contains(&j), "instruction {k} ({op:?}) never jumps");
            }
            // The first instruction and the one after a call load the frame address.
            let reload = k == 0 || matches!(c.code[k - 1], Op::Call { .. });
            if reload {
                let mut a = Asm::new();
                a.ldr_x(FRAME, MACHINE, FRAME_ADDRESS);
                assert_eq!(words[from..from + 1], a.finish().unwrap()[..], "{k}");
            }
            // A forward `Jump` is a single `b`, and the typed number instructions are
            // inline; everything else calls the runtime once.
            let forward = matches!(*op, Op::Jump(t) if t as usize > k);
            if forward {
                assert_eq!(to - from, 1 + reload as usize, "instruction {k} ({op:?})");
            }
            let inline = matches!(op, Op::JumpUnlessI64L { .. } | Op::I64Bin { .. });
            let expected = if forward || inline { 0 } else { 1 };
            assert_eq!(
                calls(&words[from..to]),
                expected,
                "instruction {k} ({op:?})"
            );
        }
        // One block for the add's overflow: it calls the runtime, exits unless the
        // status is "continue", and goes on after the add.
        let block = &words[tail..exit];
        assert_eq!(calls(block), 1);
        let targets: Vec<usize> = (tail..exit)
            .filter_map(|at| branch_target(words[at], at))
            .collect();
        assert_eq!(targets, [exit, starts[2] as usize]);
    }

    /// The code of `op` as instruction 1 of a chunk with `nlocals` locals and `consts`,
    /// between `Unit` and `Return`.
    fn code_of(nlocals: u32, consts: Vec<Value>, op: Op) -> Vec<u32> {
        let mut c = chunk(vec![Op::Unit, op, Op::Return], nlocals);
        c.consts = consts;
        let (words, starts, _) = generate(&c).unwrap();
        words[starts[1] as usize..starts[2] as usize].to_vec()
    }

    #[test]
    fn an_instruction_with_a_slot_out_of_reach_calls_the_runtime() {
        use crate::compile::Arith;
        let add = |dst: u16| Op::I64Bin {
            op: Arith::Add,
            dst,
            a: Src::local(0),
            b: Src::constant(0),
        };
        let consts = vec![Value::Int(1)];
        // Slot 2047's number is at byte 32,760, the last offset a load reaches.
        assert_eq!(calls(&code_of(2100, consts.clone(), add(2047))), 0);
        assert_eq!(calls(&code_of(2100, consts.clone(), add(2048))), 1);
        let jump = |a: usize| Op::JumpUnlessI64L {
            rel: Rel::Lt,
            a: Src::local(a),
            b: Src::constant(0),
            target: 2,
        };
        assert_eq!(calls(&code_of(2100, consts.clone(), jump(2047))), 0);
        assert_eq!(calls(&code_of(2100, consts, jump(2048))), 1);
    }

    #[test]
    fn a_move_whose_kind_is_unknown_calls_the_runtime() {
        let consts = vec![Value::F64(0.5)];
        let from_constant = Op::MoveNum {
            dst: 1,
            src: Src::constant(0),
        };
        assert_eq!(calls(&code_of(2, consts.clone(), from_constant)), 0);
        // Nothing else in the chunk gives slot 0 a kind.
        let from_slot = Op::MoveNum {
            dst: 1,
            src: Src::local(0),
        };
        assert_eq!(calls(&code_of(2, consts.clone(), from_slot)), 1);
        // An F64 remainder has no inline code.
        let rem = Op::F64Bin {
            op: crate::compile::Arith::Rem,
            dst: 1,
            a: Src::local(0),
            b: Src::constant(0),
        };
        assert_eq!(calls(&code_of(2, consts, rem)), 1);
    }

    #[test]
    fn an_unreachable_instruction_calls_the_runtime_and_exits() {
        let c = sample();
        assert_eq!(c.depths.before[10], UNREACHABLE);
        let (words, starts, _) = generate(&c).unwrap();
        let at = starts[11] as usize - 1;
        assert_eq!(branch_target(words[at], at), Some(exit_of(&words)));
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
