//! x86_64 (System V AMD64) native machine code built from the typed form (`src/tir/`).
//!
//! Shares `store.rs`, `mem.rs`, `switch.rs`, and `typed_rt.rs` with the arm64 backend
//! (`typed.rs`), implementing the identical batch compilation, value entry, proved-call
//! entry, stack floor, step/nesting/audit-proofs, and runtime ABI contracts on both
//! x86_64 Linux and x86_64 macOS.
//!
//! Register conventions across all generated Rift functions:
//! - Pinned state (System V callee-saved, preserved across every C runtime call):
//!   - `r12`: `cx: *mut RawContext`
//!   - `r13`: `steps_left: u64`
//!   - `r14`: `calls_left: u64`
//!   - `r15`: `stop_flag: u64` (`0` = running, `1` = stopped)
//! - Internal Rift-to-Rift calling convention:
//!   - The first 8 integer/`Bool`/owned-slot-pointer parameters in `rdi, rsi, rdx, rcx, r8, r9, r10, r11`
//!   - The first 8 `F64` parameters in `xmm0..xmm7`
//!   - The parameters beyond those registers in 8-byte words at the caller's `rsp`
//!     before the `call`, which the callee reads from `[rbp + 16]` up (`args.rs`)
//!   - Owned result slot pointer in `rax`
//!   - Return value in `rax` (integer/`Bool`) or `xmm0` (`F64`), stop flag in `r15`
//! - Stack alignment: `rsp` is 16-byte aligned before every `call` instruction.
//!
//! No `unsafe` lives in this module.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::args::{self, Place};
use super::store::{Batch, BatchId, EntryCode, TableStarts, Tables, table_index};
use super::typed_rt::{
    self, ARGS, CALLS_LEFT, CAPTURES, ENTRIES, Frames, MEMORY_ARGS, MEMORY_END, OPERANDS,
    RESULT_ADDRESS, RESULT_D, RESULT_X, SAVED_SP, STACK_FLOOR, STEPS_LEFT, Site, SiteKind,
};
use super::x64::{
    Asm, Cond, Label, R8, R9, R10, R11, R12, R13, R14, R15, RAX, RBP, RBX, RCX, RDI, RDX, RSI, RSP,
    Reg, XMM0, XMM1, XMM2, XMM3, XMM4, XMM5, XMM6, XMM7, XMM8, XMM9, XMM10, XMM11, XMM12, XMM13,
    XMM14, XMM15, Xmm,
};
use crate::check::{IntKind, SymbolId};
use crate::compile::{Arith, BitOp, Rel};
use crate::stops;
use crate::tir::{Borrows, Builtin, Const, End, Func, Inst, Kind, Op, Part, Proved, Target, Val};
use crate::value::{Value, layout};
use crate::vm::{self, MAX_FRAMES};

const VALUE_SIZE: u32 = layout::SIZE as u32;
const TAG_OFF: i32 = layout::TAG as i32;
const PAYLOAD_OFF: i32 = layout::PAYLOAD as i32;
const BOOL_OFF: i32 = layout::BOOL as i32;
const BOOL_SHIFT: u8 = (8 * (layout::BOOL % 8)) as u8;
const VARIANT_TAG_OFF: i32 = layout::VARIANT_TAG as i32;
const PLAIN_TAG: u8 = layout::TAG_F64;

const LIST_COUNT_OFF: i32 = layout::LIST_COUNT as i32;
const LIST_LEN_OFF: i32 = layout::LIST_LEN as i32;
const LIST_CAP_OFF: i32 = layout::LIST_CAP as i32;
const LIST_KIND_OFF: i32 = layout::LIST_KIND as i32;
const LIST_DATA_OFF: i32 = layout::LIST_DATA as i32;
const THIN_COUNT_OFF: i32 = layout::THIN_COUNT as i32;
const THIN_DATA_OFF: i32 = layout::THIN_DATA as i32;

const CX: Reg = R12;
const STEPS: Reg = R13;
const CALLS: Reg = R14;
const STOP: Reg = R15;

/// Internal Rift-to-Rift integer/pointer parameter registers (8, matching arm64 `x0..x7`).
const INT_ARGS: [Reg; 8] = [RDI, RSI, RDX, RCX, R8, R9, R10, R11];
/// System V AMD64 C ABI integer/pointer parameter registers (6).
const C_INT_ARGS: [Reg; 6] = [RDI, RSI, RDX, RCX, R8, R9];
/// Internal & C ABI `F64` parameter registers (8).
const F64_ARGS: [Xmm; 8] = [XMM0, XMM1, XMM2, XMM3, XMM4, XMM5, XMM6, XMM7];

/// Byte offset before a function with `End::Entry` where its proved-call jump sits:
/// one 5-byte `jmp rel32` (`E9 xx xx xx xx`).
const PROVED_ENTRY: u64 = 5;

/// Maximum frame size we compile natively (larger frames fall back to `tir`).
const MAX_FRAME_BYTES: u32 = 1 << 20;

/// Maximum native stack reservation per run (1 GB).
const MAX_STACK: usize = 1 << 30;
/// Headroom reserved above frames for runtime Rust calls (8 MB, matching arm64).
const RUNTIME_STACK: usize = 8 << 20;

#[inline]
fn cx_off(word: u32) -> i32 {
    (word * 8) as i32
}

#[inline]
fn align16(n: u32) -> u32 {
    (n + 15) & !15
}

// ============================================================================
// Public interface shared with `store.rs` and `mod.rs`
// ============================================================================

pub(super) type Key = (SymbolId, Option<u32>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    Function,
    Lambda,
    Line,
    LineLambda,
}

#[derive(Clone, Copy)]
pub(super) struct Item<'f> {
    key: Key,
    func: &'f Func,
    kind: ItemKind,
}

pub(super) fn function_items(f: &Func) -> Vec<Item<'_>> {
    let mut out = Vec::with_capacity(1 + f.lambdas.len());
    out.push(Item {
        key: (f.symbol, None),
        func: f,
        kind: ItemKind::Function,
    });
    for (k, lam) in f.lambdas.iter().enumerate() {
        out.push(Item {
            key: (f.symbol, Some(k as u32)),
            func: lam,
            kind: ItemKind::Lambda,
        });
    }
    out
}

pub(super) fn tests_items<'f>(owner: &'f Func, first: usize, lines: &[&'f Func]) -> Vec<Item<'f>> {
    let s = owner.symbol;
    let lambdas = owner
        .lambdas
        .iter()
        .enumerate()
        .skip(first)
        .map(|(i, l)| Item {
            key: (s, Some(i as u32)),
            func: l,
            kind: ItemKind::LineLambda,
        });
    let base = owner.lambdas.len();
    let lines = lines.iter().enumerate().map(|(k, l)| Item {
        key: (s, Some((base + k) as u32)),
        func: l,
        kind: ItemKind::Line,
    });
    lambdas.chain(lines).collect()
}

/// Frame layout for one TIR function on x86_64.
///
/// Layout from `rsp` upward (total `size` is a multiple of 16, `rbp = rsp + size`,
/// saved `rbp` at `[rbp]` and return address at `[rbp + 8]`):
/// - `[rsp + 0 .. out_args_bytes)`: outgoing C stack args (for 7+ int-arg `entries!`, e.g. `array_slice`)
///   and the arguments that calls and `spawn`s pass in memory (`args::most_words_passed`)
/// - `[rsp + owned_base .. owned_base + owned_count * 16)`: owned 16-byte `Value` slots
///   (including the scratch `arg_area` immediately after user owned slots so one
///   `rt_drop_slots` drops everything on stop/panic)
/// - `[rsp + borrowed_base .. borrowed_base + borrowed_count * 16)`: borrowed 16-byte `Value` slots
/// - `[rsp + word_base .. word_base + word_count * 8)`: 8-byte slots for numbers/`Bool`,
///   saved owned result pointer (when `ret == Kind::Value`), and jump-move scratch
///
/// Allocatable caller-saved XMMs (preserved across cold slow paths via `save_area`).
const CALLER_XMMS: [Xmm; 14] = [
    XMM2, XMM3, XMM4, XMM5, XMM6, XMM7, XMM8, XMM9, XMM10, XMM11, XMM12, XMM13, XMM14, XMM15,
];

struct Frame {
    /// Total bytes subtracted from `rsp` (`% 16 == 0`).
    size: u32,
    /// The bytes above the return address of the arguments the function takes in memory.
    incoming: u32,
    /// Offset of first owned 16-byte slot (also start of `rt_drop_slots` region).
    owned_base: u32,
    /// Number of owned slots (user owned slots + `arg_area_slots`).
    total_owned: u32,
    /// Offset of `arg_area` (contiguous scratch 16-byte slots inside `owned` region).
    arg_area_base: u32,
    /// Offset of saved owned result pointer (`rax` on entry) if `ret == Kind::Value`.
    result_ptr_off: Option<i32>,
    /// Offset of saved callee-saved `rbx` if this function allocates `rbx`.
    rbx_save_off: Option<i32>,
    /// Base offset of caller-saved register save area (used by cold slow paths).
    save_area_off: i32,
    /// Base offset of 4-word scratch save area (`RAX, RDX, RSI, RDI`) used only by debug checks.
    debug_save_off: i32,
    /// Subset of `CALLER_GPRS` allocated in this function.
    used_caller_gprs: Vec<Reg>,
    /// Subset of `CALLER_XMMS` allocated in this function.
    used_caller_xmms: Vec<Xmm>,
    /// Offset of 8-byte scratch word used to break cycles in jump argument moves.
    cycle_word_off: i32,
    /// Offset of 16-byte scratch slot used to break cycles in borrowed jump moves.
    cycle_borrow_off: i32,
    /// Offset of 16-byte scratch slot used to break cycles in owned jump moves (inside owned region).
    cycle_owned_off: i32,
    /// Where each `Val` lives in this frame.
    locs: Vec<ValLoc>,
    list_loops: Vec<ListLoop>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValLoc {
    Unit,
    Reg(Reg),
    Xmm(Xmm),
    Word(i32),
    Owned(i32),
    Borrowed(i32),
    /// Borrowed value whose 64-bit payload pointer lives in a GPR, with a backing
    /// 16-byte borrowed slot offset for cold slow paths and debug invariant checks.
    BorrowedReg(Reg, i32),
}

/// Whether `op` makes a real call that does not preserve caller-saved allocatable regs
/// (`R8..R11` and `XMM2..XMM9`). `Op::Step` and the inline fast-path ops preserve them
/// in their cold slow paths instead.
fn is_real_call(op: &Op) -> bool {
    matches!(
        op,
        Op::Call { .. }
            | Op::CallLambda { .. }
            | Op::CallValue { .. }
            | Op::CallExtern { .. }
            | Op::Spawn { .. }
            | Op::Wait { .. }
            | Op::MakeChannel { .. }
            | Op::Channel { .. }
            | Op::Receive { .. }
            | Op::Select { .. }
            | Op::ConstValue(_)
            | Op::MakeList { .. }
            | Op::MakeRecord { .. }
            | Op::MakeVariant { .. }
            | Op::MakeClosure { .. }
            | Op::FuncRef(_)
            | Op::Concat { .. }
            | Op::CompareText { .. }
            | Op::CompareValue { .. }
            | Op::BytesPush { .. }
            | Op::ErrMade { .. }
            | Op::ErrPassed { .. }
            | Op::MapTakeAt { .. }
            | Op::MapPutAt { .. }
            | Op::F64Arith { op: Arith::Rem, .. }
            | Op::CallBuiltin {
                builtin: Builtin::F64Round
                    | Builtin::F64Floor
                    | Builtin::F64Ceil
                    | Builtin::IntOfF64,
                ..
            }
    )
}

/// The owned container operand changed in place by `op` (may share its slot with `dst`).
fn in_place_container(op: &Op) -> Option<Val> {
    match op {
        Op::ListSet { list, .. }
        | Op::ListPush { list, .. }
        | Op::ListPutAt { list, .. }
        | Op::ElementUpdate { list, .. } => Some(*list),
        Op::UpdateRecord { base, .. } => Some(*base),
        Op::MapPutAt { map, .. } => Some(*map),
        _ => None,
    }
}

impl Frame {
    fn build(f: &Func) -> Option<Frame> {
        if !args::fits(f) {
            return None;
        }
        let n_vals = f.kinds.len();
        // Check which Val ids are borrowed (Op::Borrow or borrowed parameters).
        let mut is_borrowed = vec![false; n_vals];
        for (i, &p) in f.params.iter().enumerate() {
            if f.kind(p) == Kind::Value && f.borrows.has(i) {
                is_borrowed[p.0 as usize] = true;
            }
        }
        let constants = f.constants_in_place();
        for v in constants.iter() {
            is_borrowed[v.0 as usize] = true;
        }
        // Compute max scratch arg_area slots needed and detect Op::Borrow outputs.
        let mut max_arg_area: u32 = 2; // at least 2 for Wait / ListSet / ListPush boxing
        let mut out_words: u32 = args::most_words_passed(f);

        for b in &f.blocks {
            for inst in &b.insts {
                if let Op::Borrow { .. } = inst.op
                    && let Some(d) = inst.dst
                {
                    is_borrowed[d.0 as usize] = true;
                }
                match &inst.op {
                    Op::MakeList { items } => {
                        max_arg_area = max_arg_area.max(items.len() as u32);
                    }
                    Op::MakeRecord { fields } => {
                        max_arg_area = max_arg_area.max(fields.len() as u32);
                    }
                    Op::MakeVariant { values, .. } => {
                        max_arg_area = max_arg_area.max(values.len() as u32);
                    }
                    Op::UpdateRecord { values, .. } | Op::ElementUpdate { values, .. } => {
                        max_arg_area = max_arg_area.max(values.len() as u32);
                    }
                    Op::MakeClosure { captures, .. } => {
                        max_arg_area = max_arg_area.max(captures.len() as u32);
                    }
                    Op::CallValue { args, .. } => {
                        max_arg_area = max_arg_area.max(args.len() as u32);
                    }
                    Op::CallExtern { args, builtin, .. } => {
                        let entry = builtin.and_then(typed_rt::entry);
                        if let Some(e) = entry {
                            // Count int/ptr C ABI args: cx + site + non-F64 params + out(if Value).
                            let n_int = 2
                                + e.params
                                    .iter()
                                    .filter(|p| !matches!(p, vm::Param::F64))
                                    .count()
                                + usize::from(e.ret == Kind::Value);
                            if n_int > 6 {
                                out_words = out_words.max((n_int - 6) as u32);
                            }
                        } else {
                            max_arg_area = max_arg_area.max(args.len() as u32);
                        }
                    }
                    _ => {}
                }
            }
        }
        // Propagate borrowed status across block params.
        let mut changed = true;
        while changed {
            changed = false;
            for b in &f.blocks {
                let mut check_target = |t: &Target| {
                    let dst_params = &f.blocks[t.block.0 as usize].params;
                    for (&a, &p) in t.args.iter().zip(dst_params) {
                        if is_borrowed[a.0 as usize] && !is_borrowed[p.0 as usize] {
                            is_borrowed[p.0 as usize] = true;
                            changed = true;
                        }
                    }
                };
                match &b.end {
                    End::Entry { checked, proved } => {
                        check_target(checked);
                        check_target(proved);
                    }
                    End::Jump(t) => check_target(t),
                    End::Branch { then, els, .. } => {
                        check_target(then);
                        check_target(els);
                    }
                    End::Return(_) | End::Stop { .. } => {}
                }
            }
        }

        // Plan 072: identify borrowed values whose every use only reads the 64-bit
        // payload word (or is a list op whose cold slow path can materialize `TAG_LIST`).
        let mut payload_only = is_borrowed.clone();
        // A constant read in place is always in its slot.
        for v in constants.iter() {
            payload_only[v.0 as usize] = false;
        }
        for b in &f.blocks {
            for inst in &b.insts {
                let allowed_operand = match &inst.op {
                    Op::FieldNumber { record, .. } => Some(*record),
                    Op::PayloadNumber { a, .. } => Some(*a),
                    Op::ListLen { list } | Op::ListGet { list, .. } | Op::Index { list, .. } => {
                        Some(*list)
                    }
                    Op::Borrow { holder, .. } => Some(*holder),
                    Op::BytesLen { bytes }
                    | Op::BytesGet { bytes, .. }
                    | Op::BytesRead { bytes, .. } => Some(*bytes),
                    _ => None,
                };
                inst.op.each_operand(|v, _| {
                    if Some(v) != allowed_operand {
                        payload_only[v.0 as usize] = false;
                    }
                });
            }
            if let End::Return(v) = &b.end {
                payload_only[v.0 as usize] = false;
            }
        }
        // Propagate `!payload_only` backwards across jump edges so a `BorrowedReg`
        // never flows into a block param that needs the full 16-byte `Borrowed` slot.
        let mut p_changed = true;
        while p_changed {
            p_changed = false;
            for b in &f.blocks {
                let mut check_t = |t: &Target| {
                    let dst_params = &f.blocks[t.block.0 as usize].params;
                    for (&a, &dp) in t.args.iter().zip(dst_params) {
                        if payload_only[a.0 as usize] && !payload_only[dp.0 as usize] {
                            payload_only[a.0 as usize] = false;
                            p_changed = true;
                        }
                    }
                };
                match &b.end {
                    End::Entry { checked, proved } => {
                        check_t(checked);
                        check_t(proved);
                    }
                    End::Jump(t) => check_t(t),
                    End::Branch { then, els, .. } => {
                        check_t(then);
                        check_t(els);
                    }
                    End::Return(_) | End::Stop { .. } => {}
                }
            }
        }

        // Compute conservative live intervals, call positions, and coalescing hints.
        let live = crate::tir::liveness(f);
        let mut start = vec![u32::MAX; n_vals];
        let mut end = vec![0u32; n_vals];
        let mut call_positions: Vec<u32> = Vec::new();
        let mut hints: Vec<Vec<Val>> = vec![Vec::new(); n_vals];
        let mut in_place_pairs: HashSet<(u32, u32)> = HashSet::new();

        let touch = |v: Val, p: u32, start: &mut [u32], end: &mut [u32]| {
            let i = v.0 as usize;
            if p < start[i] {
                start[i] = p;
            }
            if p > end[i] {
                end[i] = p;
            }
        };

        for &p in &f.params {
            touch(p, 0, &mut start, &mut end);
        }
        let mut block_starts = Vec::with_capacity(f.blocks.len());
        let mut pos = 1u32;
        for (bi, b) in f.blocks.iter().enumerate() {
            block_starts.push(pos);
            let b_start = pos;
            for &p in &b.params {
                touch(p, b_start, &mut start, &mut end);
            }
            for v in live.live_in[bi].iter() {
                touch(v, b_start, &mut start, &mut end);
            }
            pos += 1;
            for inst in &b.insts {
                let p = pos;
                if let Some(d) = inst.dst {
                    touch(d, p, &mut start, &mut end);
                    if let Some(container) = in_place_container(&inst.op)
                        && !is_borrowed[container.0 as usize]
                        && !is_borrowed[d.0 as usize]
                    {
                        in_place_pairs.insert((container.0, d.0));
                        in_place_pairs.insert((d.0, container.0));
                        hints[container.0 as usize].push(d);
                        hints[d.0 as usize].push(container);
                    }
                }
                inst.op.each_operand(|v, _| {
                    touch(v, p, &mut start, &mut end);
                });
                if is_real_call(&inst.op) {
                    call_positions.push(p);
                }
                pos += 1;
            }
            let b_end = pos;
            for v in live.live_out[bi].iter() {
                touch(v, b_end, &mut start, &mut end);
            }
            let mut add_target = |t: &Target, start: &mut [u32], end: &mut [u32]| {
                let dst_params = &f.blocks[t.block.0 as usize].params;
                for (&a, &dp) in t.args.iter().zip(dst_params) {
                    touch(a, b_end, start, end);
                    if a != dp {
                        hints[a.0 as usize].push(dp);
                        hints[dp.0 as usize].push(a);
                    }
                }
            };
            match &b.end {
                End::Entry { checked, proved } => {
                    add_target(checked, &mut start, &mut end);
                    add_target(proved, &mut start, &mut end);
                }
                End::Jump(t) => add_target(t, &mut start, &mut end),
                End::Branch { cond, then, els } => {
                    touch(*cond, b_end, &mut start, &mut end);
                    add_target(then, &mut start, &mut end);
                    add_target(els, &mut start, &mut end);
                }
                End::Return(v) => touch(*v, b_end, &mut start, &mut end),
                End::Stop { .. } => {}
            }
            pos += 1;
        }

        // Helper: does `v`'s interval cross any real call strictly (`start < c < end`)?
        let crosses_call = |i: usize| -> bool {
            let (s, e) = (start[i], end[i]);
            if s >= e || call_positions.is_empty() {
                return false;
            }
            // Binary search first call > s.
            let idx = call_positions.partition_point(|&c| c <= s);
            idx < call_positions.len() && call_positions[idx] < e
        };

        // O(1)-per-slot linear-scan allocation for GPRs (`Int`/`Bool`), XMMs (`F64`),
        // spilled `Word` slots, and coalesced `Owned` slots. Because values are visited in
        // non-decreasing `start` order, tracking `(last_start, max_end, last_val)` per
        // register/slot is exact and stays fast even on functions with thousands of values.
        let mut gpr_assigned: Vec<Option<Reg>> = vec![None; n_vals];
        let mut xmm_assigned: Vec<Option<Xmm>> = vec![None; n_vals];
        let mut word_slot_of: Vec<Option<u32>> = vec![None; n_vals];
        let mut owned_slot_of: Vec<Option<u32>> = vec![None; n_vals];

        let mut used_rbx = false;
        let mut used_caller_gprs: Vec<Reg> = Vec::new();
        let mut used_caller_xmms: Vec<Xmm> = Vec::new();

        // GPR linear scan (pool: caller-saved R8..R11 + callee-saved RBX).
        // Allocates both `Int`/`Bool` values and `payload_only` borrowed pointers.
        {
            let mut order: Vec<usize> = (0..n_vals)
                .filter(|&i| {
                    start[i] != u32::MAX
                        && (matches!(f.kinds[i], Kind::Int(_) | Kind::Bool) || payload_only[i])
                })
                .collect();
            order.sort_by_key(|&i| (start[i], end[i], i));
            let pool: [Reg; 5] = [R8, R9, R10, R11, RBX];
            // `(last_start, max_end)` per register; `(u32::MAX, 0)` means unused.
            let mut state: [(u32, u32); 5] = [(u32::MAX, 0); 5];
            let free = |st: (u32, u32), s: u32| -> bool { st.0 != s && st.1 <= s };
            for i in order {
                let (s, e) = (start[i], end[i]);
                let xcall = crosses_call(i);
                let allowed: &[usize] = if xcall { &[4] } else { &[0, 1, 2, 3, 4] };
                let mut picked: Option<usize> = None;
                for &h in &hints[i] {
                    if let Some(r) = gpr_assigned[h.0 as usize]
                        && let Some(&pi) = allowed.iter().find(|&&pi| pool[pi] == r)
                        && free(state[pi], s)
                    {
                        picked = Some(pi);
                        break;
                    }
                }
                if picked.is_none() {
                    picked = allowed.iter().copied().find(|&pi| free(state[pi], s));
                }
                if let Some(pi) = picked {
                    let r = pool[pi];
                    gpr_assigned[i] = Some(r);
                    state[pi] = (s, state[pi].1.max(e));
                    if r == RBX {
                        used_rbx = true;
                    } else if !used_caller_gprs.contains(&r) {
                        used_caller_gprs.push(r);
                    }
                }
            }
        }

        // XMM linear scan (pool: caller-saved XMM2..XMM15, only for non-call-crossing F64s).
        {
            let mut f_order: Vec<usize> = (0..n_vals)
                .filter(|&i| start[i] != u32::MAX && f.kinds[i] == Kind::F64 && !crosses_call(i))
                .collect();
            f_order.sort_by_key(|&i| (start[i], end[i], i));
            let mut state: [(u32, u32); CALLER_XMMS.len()] = [(u32::MAX, 0); CALLER_XMMS.len()];
            let free = |st: (u32, u32), s: u32| -> bool { st.0 != s && st.1 <= s };
            for i in f_order {
                let (s, e) = (start[i], end[i]);
                let mut picked: Option<usize> = None;
                for &h in &hints[i] {
                    if let Some(x) = xmm_assigned[h.0 as usize]
                        && let Some(pi) = CALLER_XMMS.iter().position(|&cx| cx == x)
                        && free(state[pi], s)
                    {
                        picked = Some(pi);
                        break;
                    }
                }
                if picked.is_none() {
                    picked = (0..CALLER_XMMS.len()).find(|&pi| free(state[pi], s));
                }
                if let Some(pi) = picked {
                    let x = CALLER_XMMS[pi];
                    xmm_assigned[i] = Some(x);
                    state[pi] = (s, state[pi].1.max(e));
                    if !used_caller_xmms.contains(&x) {
                        used_caller_xmms.push(x);
                    }
                }
            }
        }

        // Spilled `Word` slot reuse (keeps frame sizes tiny for functions with thousands of values).
        {
            let mut w_order: Vec<usize> = (0..n_vals)
                .filter(|&i| {
                    start[i] != u32::MAX
                        && matches!(f.kinds[i], Kind::Int(_) | Kind::Bool | Kind::F64)
                        && gpr_assigned[i].is_none()
                        && xmm_assigned[i].is_none()
                })
                .collect();
            w_order.sort_by_key(|&i| (start[i], end[i], i));
            let mut w_state: Vec<(u32, u32)> = Vec::new();
            let free = |st: (u32, u32), s: u32| -> bool { st.0 != s && st.1 <= s };
            for i in w_order {
                let (s, e) = (start[i], end[i]);
                let mut picked: Option<usize> = None;
                for &h in &hints[i] {
                    if let Some(sl) = word_slot_of[h.0 as usize]
                        && free(w_state[sl as usize], s)
                    {
                        picked = Some(sl as usize);
                        break;
                    }
                }
                if picked.is_none() {
                    picked = w_state.iter().position(|&st| free(st, s));
                }
                let slot = match picked {
                    Some(sl) => sl,
                    None => {
                        w_state.push((u32::MAX, 0));
                        w_state.len() - 1
                    }
                };
                word_slot_of[i] = Some(slot as u32);
                w_state[slot] = (s, w_state[slot].1.max(e));
            }
        }

        // Owned-slot coalescing for in-place loops and sequential owned temporaries.
        {
            let mut o_order: Vec<usize> = (0..n_vals)
                .filter(|&i| start[i] != u32::MAX && f.kinds[i] == Kind::Value && !is_borrowed[i])
                .collect();
            o_order.sort_by_key(|&i| (start[i], end[i], i));
            // Per owned slot: `(last_start, max_end, last_val_at_max_end)`.
            let mut o_state: Vec<(u32, u32, Option<u32>)> = Vec::new();
            let owned_free = |st: (u32, u32, Option<u32>), v: u32, s: u32| -> bool {
                if st.0 == s || st.1 > s {
                    return false;
                }
                if st.1 < s {
                    return true;
                }
                // `st.1 == s`: allowed ONLY for an explicit in-place container handoff.
                st.2.is_some_and(|u| in_place_pairs.contains(&(u, v)))
            };
            for i in o_order {
                let (s, e) = (start[i], end[i]);
                let v = i as u32;
                let mut picked: Option<usize> = None;
                for &h in &hints[i] {
                    if let Some(sl) = owned_slot_of[h.0 as usize]
                        && owned_free(o_state[sl as usize], v, s)
                    {
                        picked = Some(sl as usize);
                        break;
                    }
                }
                if picked.is_none() {
                    picked = o_state.iter().position(|&st| owned_free(st, v, s));
                }
                let slot = match picked {
                    Some(sl) => sl,
                    None => {
                        o_state.push((u32::MAX, 0, None));
                        o_state.len() - 1
                    }
                };
                owned_slot_of[i] = Some(slot as u32);
                let prev = o_state[slot];
                let (new_end, new_last) = if e > prev.1 {
                    (e, Some(v))
                } else if e == prev.1 {
                    (e, None)
                } else {
                    (prev.1, prev.2)
                };
                o_state[slot] = (s, new_end, new_last);
            }
        }

        // Assign final slot indices for everything not placed in a register or coalesced slot.
        let mut owned_idx = owned_slot_of
            .iter()
            .filter_map(|&s| s)
            .max()
            .map_or(0, |m| m + 1);
        let mut borrowed_idx = 0u32;
        let mut word_idx = word_slot_of
            .iter()
            .filter_map(|&s| s)
            .max()
            .map_or(0, |m| m + 1);
        let mut raw_locs = Vec::with_capacity(n_vals);
        for (i, &k) in f.kinds.iter().enumerate() {
            match k {
                Kind::Unit => raw_locs.push((0u8, 0u32)),
                Kind::Int(_) | Kind::Bool => {
                    if let Some(r) = gpr_assigned[i] {
                        raw_locs.push((4, r.0 as u32));
                    } else if let Some(sl) = word_slot_of[i] {
                        raw_locs.push((1, sl));
                    } else {
                        raw_locs.push((1, word_idx));
                        word_idx += 1;
                    }
                }
                Kind::F64 => {
                    if let Some(x) = xmm_assigned[i] {
                        raw_locs.push((5, x.0 as u32));
                    } else if let Some(sl) = word_slot_of[i] {
                        raw_locs.push((1, sl));
                    } else {
                        raw_locs.push((1, word_idx));
                        word_idx += 1;
                    }
                }
                Kind::Value => {
                    if is_borrowed[i] {
                        let sl = borrowed_idx;
                        borrowed_idx += 1;
                        if payload_only[i]
                            && let Some(r) = gpr_assigned[i]
                        {
                            raw_locs.push((6, (sl << 8) | (r.0 as u32)));
                        } else {
                            raw_locs.push((3, sl));
                        }
                    } else if let Some(sl) = owned_slot_of[i] {
                        raw_locs.push((2, sl));
                    } else {
                        raw_locs.push((2, owned_idx));
                        owned_idx += 1;
                    }
                }
            }
        }

        let out_args_bytes = args::memory_bytes(out_words);
        let owned_base = out_args_bytes;
        let cycle_owned_idx = owned_idx;
        let user_owned_plus_cycle = owned_idx + 1;
        let arg_area_base = owned_base + user_owned_plus_cycle * VALUE_SIZE;
        let total_owned = user_owned_plus_cycle + max_arg_area;
        let borrowed_base = owned_base + total_owned * VALUE_SIZE;
        let cycle_borrow_idx = borrowed_idx;
        let total_borrowed = borrowed_idx + 1;
        let word_base = borrowed_base + total_borrowed * VALUE_SIZE;
        let result_ptr_idx = if f.ret == Kind::Value {
            let idx = word_idx;
            word_idx += 1;
            Some(idx)
        } else {
            None
        };
        let mut locs = Vec::with_capacity(raw_locs.len());
        for (tag, idx) in raw_locs {
            locs.push(match tag {
                0 => ValLoc::Unit,
                1 => ValLoc::Word((word_base + idx * 8) as i32),
                2 => ValLoc::Owned((owned_base + idx * VALUE_SIZE) as i32),
                3 => ValLoc::Borrowed((borrowed_base + idx * VALUE_SIZE) as i32),
                4 => ValLoc::Reg(Reg(idx as u8)),
                6 => ValLoc::BorrowedReg(
                    Reg((idx & 0xff) as u8),
                    (borrowed_base + (idx >> 8) * VALUE_SIZE) as i32,
                ),
                _ => ValLoc::Xmm(Xmm(idx as u8)),
            });
        }

        // Each cache register must be free across the whole copy, including jump moves.
        // Cold calls save it with the registers used by ordinary values.
        let mut list_loops = list_loops(f, &locs, &live);
        for lp in &mut list_loops {
            let lo = block_starts[lp.header];
            let hi = block_starts.get(lp.last + 1).copied().unwrap_or(pos);
            let mut free = [R10, R11, RBX, R8, R9].into_iter().filter(|&r| {
                !gpr_assigned
                    .iter()
                    .enumerate()
                    .any(|(i, assigned)| *assigned == Some(r) && start[i] < hi && end[i] >= lo)
            });
            for list in &mut lp.lists {
                list.base = free.next();
                if !list.pushes {
                    list.len = free.next();
                }
                for r in [list.base, list.len].into_iter().flatten() {
                    if r == RBX {
                        used_rbx = true;
                    } else if !used_caller_gprs.contains(&r) {
                        used_caller_gprs.push(r);
                    }
                }
            }
        }
        let rbx_save_idx = if used_rbx {
            let idx = word_idx;
            word_idx += 1;
            Some(idx)
        } else {
            None
        };
        let cycle_word_idx = word_idx;
        word_idx += 1;
        let save_area_idx = word_idx;
        let save_words = (used_caller_gprs.len() + used_caller_xmms.len()) as u32;
        word_idx += save_words;
        let debug_save_idx = word_idx;
        if cfg!(debug_assertions) {
            word_idx += 4;
        }

        let total_bytes = align16(word_base + word_idx * 8);
        if total_bytes > MAX_FRAME_BYTES {
            return None;
        }

        Some(Frame {
            size: total_bytes,
            incoming: args::memory_bytes(args::words_taken(f)),
            owned_base,
            total_owned,
            arg_area_base,
            result_ptr_off: result_ptr_idx.map(|i| (word_base + i * 8) as i32),
            rbx_save_off: rbx_save_idx.map(|i| (word_base + i * 8) as i32),
            save_area_off: (word_base + save_area_idx * 8) as i32,
            debug_save_off: (word_base + debug_save_idx * 8) as i32,
            used_caller_gprs,
            used_caller_xmms,
            cycle_word_off: (word_base + cycle_word_idx * 8) as i32,
            cycle_borrow_off: (borrowed_base + cycle_borrow_idx * VALUE_SIZE) as i32,
            cycle_owned_off: (owned_base + cycle_owned_idx * VALUE_SIZE) as i32,
            locs,
            list_loops,
        })
    }

    /// Bytes this function's frame uses on the stack (including saved `rbp` and return
    /// address), with the arguments it takes in memory. A function that calls it has those
    /// in its own frame too; the entry stub and a value entry count them only here.
    fn stack_bytes(&self) -> u32 {
        self.size + 16 + self.incoming
    }

    fn loc(&self, v: Val) -> ValLoc {
        self.locs[v.0 as usize]
    }

    fn slot_off(&self, v: Val) -> i32 {
        match self.loc(v) {
            ValLoc::Owned(off) | ValLoc::Borrowed(off) => off,
            other => panic!("expected owned/borrowed slot for {v:?}, got {other:?}"),
        }
    }

    fn any_slot_off(&self, v: Val) -> i32 {
        match self.loc(v) {
            ValLoc::Owned(off) | ValLoc::Borrowed(off) | ValLoc::BorrowedReg(_, off) => off,
            other => panic!("expected value slot for {v:?}, got {other:?}"),
        }
    }

    fn arg_off(&self, i: u32) -> i32 {
        (self.arg_area_base + i * VALUE_SIZE) as i32
    }
}

struct PreparedItem<'f> {
    item: Item<'f>,
    frame: Frame,
    numbers: bool,
    captures: Option<u32>,
}

pub(super) struct Prepared<'f> {
    items: Vec<PreparedItem<'f>>,
    named: Vec<SymbolId>,
    deepest: u32,
    frame: u32,
    no_owned: bool,
    lambdas: u32,
    first_line_lambda: u32,
    line_keys: Vec<Key>,
}

impl<'f> Prepared<'f> {
    pub(super) fn named(&self) -> &[SymbolId] {
        &self.named
    }

    pub(super) fn deepest(&self) -> u32 {
        self.deepest
    }

    pub(super) fn frame(&self) -> u32 {
        self.frame
    }

    pub(super) fn holds_no_owned(&self) -> bool {
        self.no_owned
    }

    pub(super) fn set_numbers(&mut self, lines: bool, function: &dyn Fn(SymbolId) -> bool) {
        for p in &mut self.items {
            p.numbers = match p.item.kind {
                ItemKind::Line => lines,
                ItemKind::Function | ItemKind::Lambda | ItemKind::LineLambda => {
                    function(p.item.func.symbol)
                }
            };
        }
    }

    pub(super) fn lambdas(&self) -> u32 {
        self.lambdas
    }

    pub(super) fn first_line_lambda(&self) -> u32 {
        self.first_line_lambda
    }

    pub(super) fn line_key(&self, k: usize) -> Key {
        self.line_keys[k]
    }

    fn frame_of(&self, key: Key) -> u32 {
        self.items
            .iter()
            .find(|p| p.item.key == key)
            .map_or(0, |p| p.frame.stack_bytes())
    }
}

pub(super) fn prepare<'f>(mut items: Vec<Item<'f>>, names: &[SymbolId]) -> Option<Prepared<'f>> {
    let is_lambda = |i: &Item| matches!(i.kind, ItemKind::Lambda | ItemKind::LineLambda);
    let lambdas = items.iter().filter(|i| is_lambda(i)).count() as u32;
    let first_line_lambda = items
        .iter()
        .find(|i| i.kind == ItemKind::LineLambda)
        .and_then(|i| i.key.1)
        .unwrap_or(0);
    items.retain(|i| i.func.has_code());

    let mut named: Vec<SymbolId> = Vec::new();
    let mut lambda_captures: HashMap<Key, u32> = HashMap::new();
    for item in &items {
        for b in &item.func.blocks {
            for inst in &b.insts {
                match &inst.op {
                    Op::FuncRef(s) if names.contains(s) => {
                        if !named.contains(s) {
                            named.push(*s);
                        }
                    }
                    Op::MakeClosure { index, captures } => {
                        let n = u32::try_from(captures.len()).ok()?;
                        let key = (item.func.symbol, Some(*index));
                        match lambda_captures.get(&key) {
                            Some(&m) if m != n => return None,
                            Some(_) => {}
                            None => {
                                lambda_captures.insert(key, n);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let mut prepared = Vec::with_capacity(items.len());
    let mut deepest = 0u32;
    let mut line_keys = Vec::new();

    for item in items {
        let frame = Frame::build(item.func)?;
        let bytes = frame.stack_bytes();
        if item.kind == ItemKind::Line {
            line_keys.push(item.key);
        }
        let captures = lambda_captures.get(&item.key).copied();
        if let Some(n) = captures {
            if n as usize > item.func.params.len() {
                return None;
            }
            deepest = deepest.max(bytes + value_entry_bytes(n));
        } else {
            deepest = deepest.max(bytes);
        }
        prepared.push(PreparedItem {
            item,
            frame,
            numbers: false,
            captures,
        });
    }

    // Verify every made lambda lives in this unit.
    for key in lambda_captures.keys() {
        if !prepared.iter().any(|p| p.item.key == *key) {
            return None;
        }
    }

    let main = prepared.iter().find(|p| p.item.kind == ItemKind::Function);
    let main_frame = main.map_or(0, |p| p.frame.stack_bytes());
    let no_owned = match main {
        Some(p) => !p.item.func.holds_owned(),
        None => prepared
            .iter()
            .filter(|p| p.item.kind == ItemKind::Line)
            .all(|p| !p.item.func.holds_owned()),
    };

    Some(Prepared {
        items: prepared,
        named,
        deepest,
        frame: main_frame,
        no_owned,
        lambdas,
        first_line_lambda,
        line_keys,
    })
}

/// The bytes a value entry's frame takes, without the arguments it passes in memory,
/// which its target's frame counts (`Frame::stack_bytes`).
pub(super) fn value_entry_bytes(captures: u32) -> u32 {
    16 + align16(captures * VALUE_SIZE + 32)
}

pub(super) fn stack_size(deepest: u32) -> Option<usize> {
    let frames = (deepest as usize).checked_mul(MAX_FRAMES + 2)?;
    let total = frames.checked_add(RUNTIME_STACK)?;
    (total <= MAX_STACK).then_some(total)
}

pub(super) struct UnitWords {
    pub starts: HashMap<Key, usize>,
    pub entries: HashMap<Key, usize>,
    pub words: usize,
}

pub(super) struct Generated {
    pub words: Vec<u8>,
    pub far: Vec<(usize, u64)>,
    pub sites: Vec<Site>,
    pub values: Vec<Value>,
    pub positions: Vec<Box<[u16]>>,
    /// Where the entries of each part of the batch start in the three tables. This
    /// backend makes a batch as one part.
    pub parts: Vec<TableStarts>,
    pub units: Vec<UnitWords>,
    pub named: Vec<(usize, usize)>,
    /// The items `RIFT_DUMP_CODE` names: `(name, start_byte, end_byte)`.
    pub dumped: Vec<(Box<str>, usize, usize)>,
}

/// The function whose machine code `RIFT_DUMP_CODE=module.function` asks for, read once.
fn dump_name() -> Option<&'static str> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        std::env::var("RIFT_DUMP_CODE")
            .ok()
            .filter(|n| !n.is_empty())
    })
    .as_deref()
}

/// Writes the x86_64 machine code of each item in `g.dumped` to stderr as `.byte` lines
/// (`cc -c code.s -o code.o && otool -tv code.o` or `objdump -d code.o`).
pub(super) fn write_dump(g: &Generated, base: u64) {
    use std::fmt::Write;
    for (name, start, end) in &g.dumped {
        let mut text = String::new();
        let at = base + *start as u64;
        let _ = writeln!(text, "// {name}: {} bytes at {at:#x}", end - start);
        for chunk in g.words[*start..*end].chunks(8) {
            text.push_str("  .byte ");
            for (i, &b) in chunk.iter().enumerate() {
                if i > 0 {
                    text.push_str(", ");
                }
                let _ = write!(text, "{b:#04x}");
            }
            text.push('\n');
        }
        eprint!("{text}");
    }
}

pub struct TypedCode {
    tables: Arc<Tables>,
    batch: Arc<Batch>,
    starts: HashMap<Key, usize>,
    lines: Key,
    stack_size: usize,
}

impl TypedCode {
    pub fn build(graph: &[&Func], lines: &[&Func], lines_numbers: bool) -> Option<TypedCode> {
        let names: Vec<SymbolId> = graph.iter().map(|f| f.symbol).collect();
        let mut items: Vec<Item> = graph.iter().flat_map(|f| function_items(f)).collect();
        if !lines.is_empty() {
            let owner = graph[0];
            items.extend(tests_items(owner, owner.lambdas.len(), lines));
        }
        let mut unit = prepare(items, &names)?;
        let numbers = number_graphs(graph);
        unit.set_numbers(lines_numbers, &|s| numbers.contains(&s));
        let named = unit.named().to_vec();
        let deepest = named
            .iter()
            .map(|&s| unit.frame_of((s, None)) + value_entry_bytes(0))
            .fold(unit.deepest(), u32::max);
        let stack_size = stack_size(deepest)?;
        let by_symbol: HashMap<SymbolId, &Func> = graph.iter().map(|f| (f.symbol, *f)).collect();
        let named_funcs: Vec<(SymbolId, &Func)> =
            named.iter().map(|&s| (s, by_symbol[&s])).collect();
        let units = std::slice::from_ref(&unit);
        let generated = generate(
            0,
            units,
            &numbers,
            &HashMap::new(),
            &named_funcs,
            false,
            spawns(&unit),
            1,
        )?;
        let out = &generated.units[0];
        let starts = out.starts.clone();
        let lambdas: Vec<(SymbolId, Vec<Option<usize>>)> = graph
            .iter()
            .filter(|f| !f.lambdas.is_empty())
            .map(|f| {
                let all = (0..f.lambdas.len() as u32)
                    .map(|k| out.entries.get(&(f.symbol, Some(k))).copied())
                    .collect();
                (f.symbol, all)
            })
            .collect();
        let named_entries: Vec<(SymbolId, usize)> = named
            .iter()
            .zip(&generated.named)
            .map(|(&s, &(off, _))| (s, off))
            .collect();
        let (tables, batch) = super::store::single_batch(generated, &lambdas, &named_entries)?;
        let lines_key = (graph[0].symbol, Some((graph[0].lambdas.len()) as u32));
        Some(TypedCode {
            tables,
            batch,
            starts,
            lines: lines_key,
            stack_size,
        })
    }

    pub fn stack_size(&self) -> usize {
        self.stack_size
    }

    pub fn entry(&self, symbol: SymbolId, line: Option<u32>) -> EntryCode {
        let key = match (line, self.lines) {
            (None, _) => (symbol, None),
            (Some(k), (first, Some(n))) if first == symbol => (symbol, Some(n + k)),
            _ => panic!("symbol {symbol} has no lines in this graph"),
        };
        let address = self.batch.address(self.starts[&key]);
        EntryCode::new(
            self.tables.clone(),
            self.batch.clone(),
            address,
            self.stack_size,
        )
    }
}

fn number_graphs(graph: &[&Func]) -> HashSet<SymbolId> {
    let mut by: HashMap<SymbolId, &Func> = HashMap::new();
    let mut ok: HashMap<SymbolId, bool> = HashMap::new();
    for &f in graph {
        by.insert(f.symbol, f);
        let own = !f.holds_owned();
        ok.insert(f.symbol, own);
    }
    let mut changed = true;
    while changed {
        changed = false;
        for &f in graph {
            if !ok[&f.symbol] {
                continue;
            }
            for c in &f.callees {
                if !ok.get(&c.symbol).copied().unwrap_or(false) {
                    ok.insert(f.symbol, false);
                    changed = true;
                    break;
                }
            }
        }
    }
    ok.into_iter().filter_map(|(s, v)| v.then_some(s)).collect()
}

// ============================================================================
// Batch linker & entry stub
// ============================================================================

struct Linker {
    labels: HashMap<Key, Label>,
    proved: HashMap<SymbolId, Label>,
    /// Whether code tests a count for a loan before it changes it (`crate::loan`).
    lends: bool,
    outside: HashMap<SymbolId, u64>,
    veneers: Vec<(SymbolId, bool, Label)>,
    far: Vec<(usize, u64)>,
}

impl Linker {
    fn call(&mut self, a: &mut Asm, func: SymbolId, proved: bool) {
        if proved && let Some(&lbl) = self.proved.get(&func) {
            a.call_label(lbl);
            return;
        }
        if let Some(&lbl) = self.labels.get(&(func, None)) {
            a.call_label(lbl);
            return;
        }
        let target = self.outside[&func];
        let dest = if proved {
            target - PROVED_ENTRY
        } else {
            target
        };
        let veneer = match self
            .veneers
            .iter()
            .find(|&&(s, p, _)| s == func && p == proved)
        {
            Some(&(_, _, l)) => l,
            None => {
                let l = a.label();
                self.veneers.push((func, proved, l));
                l
            }
        };
        let op_at = a.call_label(veneer);
        self.far.push((op_at, dest));
    }

    fn call_key(&mut self, a: &mut Asm, key: Key) {
        if let Some(&lbl) = self.labels.get(&key) {
            a.call_label(lbl);
            return;
        }
        let (func, None) = key else {
            panic!("missing lambda label {key:?}");
        };
        self.call(a, func, false);
    }

    fn emit_veneers(&self, a: &mut Asm) {
        for &(func, proved, lbl) in &self.veneers {
            a.bind(lbl);
            let target = self.outside[&func];
            let dest = if proved {
                target - PROVED_ENTRY
            } else {
                target
            };
            // `r11` is not used by `value_entry`? Wait: `r11` IS INT_ARGS[7]!
            // Use `mov rax`? No, `rax` holds owned result pointer!
            // Push target on stack and `ret` — preserves ALL 16 registers cleanly!
            // Actually `rbx` is callee-saved, wait: we can do:
            //   movabs r11, dest? No, if 8 int args are passed, r11 holds arg 7!
            //   Look: `lea rsp, [rsp-8]; mov [rsp], imm` doesn't exist for 64-bit imm.
            //   Even simpler: save `rax`? Wait: in a veneer we can do:
            //     sub rsp, 8; push rax; movabs rax, dest; mov [rsp+8], rax; pop rax; ret
            //   Wait: `call` pushed retaddr at `[rsp]`, so `sub rsp, 8` puts dest slot at `[rsp]`,
            //   `push rax` puts old rax at `[rsp]`, `[rsp+8]` is dest slot, `pop rax` restores rax,
            //   `ret` jumps to `dest` with `rsp` back to original retaddr! ZERO clobbered regs!!
            a.sub_ri(RSP, 8);
            a.push(RAX);
            a.mov_imm(RAX, dest);
            a.mov_mr(RSP, 8, RAX);
            a.pop(RAX);
            a.ret();
        }
    }
}

/// Entry stub at byte 0 of every batch (`TypedEnter(rdi=cx, rsi=at, rdx=top) -> rax`).
fn emit_stub(a: &mut Asm) {
    let switch_lbl = a.label();
    let no_room = a.label();
    let back = a.label();

    // Save callee-saved regs; on entry rsp % 16 == 8, 6 pushes (48) + sub 8 -> rsp % 16 == 0.
    a.push(RBP);
    a.mov_rr(RBP, RSP);
    a.push(RBX);
    a.push(R12);
    a.push(R13);
    a.push(R14);
    a.push(R15);
    a.sub_ri(RSP, 8);

    a.mov_rr(CX, RDI);
    a.mov_rr(RBX, RSI);
    a.mov_mr(CX, cx_off(SAVED_SP), RSP);

    a.test_rr(RDX, RDX);
    a.jcc(Cond::Ne, switch_lbl);
    // `top == 0`: stay on caller's stack if `rsp >= Context::stack_floor`.
    a.mov_rr(RDX, RSP);
    a.mov_rm(RAX, CX, cx_off(STACK_FLOOR));
    a.cmp_rr(RDX, RAX);
    a.jcc(Cond::B, no_room);

    a.bind(switch_lbl);
    a.mov_rr(RSP, RDX);
    // The arguments passed in memory: pairs of words from the last to the first, so the
    // first is at `rsp` for the call.
    let (copied, copy) = (a.label(), a.label());
    a.mov_rm(RAX, CX, cx_off(MEMORY_END));
    a.test_rr(RAX, RAX);
    a.jcc(Cond::E, copied);
    a.mov_rm(RDX, CX, cx_off(MEMORY_ARGS));
    a.bind(copy);
    a.sub_ri(RAX, 16);
    a.mov_rm(RCX, RAX, 8);
    a.push(RCX);
    a.mov_rm(RCX, RAX, 0);
    a.push(RCX);
    a.cmp_rr(RAX, RDX);
    a.jcc(Cond::Ne, copy);
    a.bind(copied);
    a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
    a.mov_rm(CALLS, CX, cx_off(CALLS_LEFT));
    a.xor32_rr(STOP, STOP);

    for (i, &r) in INT_ARGS.iter().enumerate() {
        a.mov_rm(r, CX, cx_off(ARGS + i as u32));
    }
    for (i, &x) in F64_ARGS.iter().enumerate() {
        a.movsd_xm(x, CX, cx_off(ARGS + 8 + i as u32));
    }
    a.mov_rm(RAX, CX, cx_off(RESULT_ADDRESS));
    a.call_r(RBX);

    a.mov_mr(CX, cx_off(RESULT_X), RAX);
    a.movsd_mx(CX, cx_off(RESULT_D), XMM0);
    a.mov_mr(CX, cx_off(STEPS_LEFT), STEPS);
    a.mov_mr(CX, cx_off(CALLS_LEFT), CALLS);
    a.mov_rm(RSP, CX, cx_off(SAVED_SP));
    a.mov_rr(RAX, STOP);

    a.bind(back);
    a.add_ri(RSP, 8);
    a.pop(R15);
    a.pop(R14);
    a.pop(R13);
    a.pop(R12);
    a.pop(RBX);
    a.pop(RBP);
    a.ret();

    a.bind(no_room);
    a.mov_imm(RAX, typed_rt::NO_ROOM);
    a.jmp(back);
}

/// Emits the value entry for `target` (called via `Op::CallValue`).
/// Inputs: `rdi = arg_area`, `rsi = f_slot`, `rdx` = 1 when the call only borrows the
/// function value, else 0, `rax = out_slot`. `typed::value_entry` has the rules of the
/// captures.
fn emit_value_entry(a: &mut Asm, target: &Func, link: &mut Linker, key: Key, captures: u32) {
    let declared = target.params.len() - captures as usize;
    let in_place = args::reads_captures(target, captures);
    // The captures the entry copies.
    let captures = if in_place { 0 } else { captures };
    // The arguments passed in memory are at `rsp`, and the captures above them.
    let passed = args::memory_bytes(args::words_taken(target));
    let room = passed + align16(captures * VALUE_SIZE + 32);
    let captures_off = passed as i32;
    let area_off = captures_off + (captures * VALUE_SIZE) as i32;
    let out_off = area_off + 8;
    let saved_res_off = area_off + 16;

    // Puts the address of the first capture's slot in `r`.
    let slots = |a: &mut Asm, r: Reg| match captures_off {
        0 => a.mov_rr(r, RSP),
        off => a.lea(r, RSP, off),
    };

    let epilogue = a.label();
    let stopped = a.label();

    a.push(RBP);
    a.mov_rr(RBP, RSP);
    a.sub_ri(RSP, room as i32);
    a.mov_mr(RSP, area_off, RDI);
    a.mov_mr(RSP, out_off, RAX);

    // Zero capture slots to `Unit`.
    for i in 0..captures {
        a.mov_mi(RSP, captures_off + (i * VALUE_SIZE) as i32 + TAG_OFF, 0);
    }

    if in_place {
        // Every other caller-saved register gets an argument or the area. The stop flag
        // is 0 here and is written again below.
        a.mov_rm(STOP, CX, cx_off(CAPTURES));
    } else {
        // `rt_captures(cx, f_slot, captures_slots, captures, lent) -> u64`. `rsi` still
        // holds `f_slot`.
        a.mov_rr(RDI, CX);
        a.mov_rr(R8, RDX);
        slots(a, RDX);
        a.mov_imm(RCX, captures as u64);
        a.mov_imm(RAX, typed_rt::captures_address());
        a.call_r(RAX);
        a.test_rr(RAX, RAX);
        a.jcc(Cond::Ne, stopped);
    }

    // Prepare target's parameters. Use `rbx` temporarily? No, `rbx` is callee-saved — use
    // `saved_res_off` or load from `[rsp + area_off]` using `rax` as temp before loading `rax` last!
    // Careful: `INT_ARGS` uses `rdi, rsi, rdx, rcx, r8, r9, r10, r11`, so `rax` is free as a
    // base pointer while populating `INT_ARGS` and `F64_ARGS`!
    a.mov_rm(RAX, RSP, area_off);
    let kinds: Vec<Kind> = target.params.iter().map(|&p| target.kind(p)).collect();
    let places = args::places(&kinds);
    // The words in memory go through `rdi`, so they are written before it gets its own.
    let in_memory = |i: &usize| matches!(places[*i], Place::Memory(_));
    let (first, then): (Vec<usize>, Vec<usize>) = (0..kinds.len()).partition(in_memory);
    for p_idx in first.into_iter().chain(then) {
        let (base, slot_off) = if p_idx < declared {
            (RAX, (p_idx as u32 * VALUE_SIZE) as i32)
        } else if in_place {
            (STOP, ((p_idx - declared) as u32 * VALUE_SIZE) as i32)
        } else {
            (
                RSP,
                captures_off + ((p_idx - declared) as u32 * VALUE_SIZE) as i32,
            )
        };
        let owns = p_idx < declared || !in_place;
        let dst = match places[p_idx] {
            // `Unit` stays in its slot.
            Place::Nowhere => continue,
            Place::General(i) => INT_ARGS[i as usize],
            Place::Float(i) => {
                a.movsd_xm(F64_ARGS[i as usize], base, slot_off + PAYLOAD_OFF);
                if owns {
                    a.mov_mi(base, slot_off + TAG_OFF, 0);
                }
                continue;
            }
            Place::Memory(_) => RDI,
        };
        match kinds[p_idx] {
            Kind::Value => a.lea(dst, base, slot_off),
            Kind::Bool => a.movzx8_rm(dst, base, slot_off + BOOL_OFF),
            _ => a.mov_rm(dst, base, slot_off + PAYLOAD_OFF),
        }
        if let Place::Memory(k) = places[p_idx] {
            a.mov_mr(RSP, 8 * k as i32, dst);
        }
        // A number holds no pointer, so writing `Unit` gives it up.
        if kinds[p_idx] != Kind::Value && owns {
            a.mov_mi(base, slot_off + TAG_OFF, 0);
        }
    }
    if in_place {
        a.xor32_rr(STOP, STOP);
    }
    if target.ret == Kind::Value {
        a.mov_rm(RAX, RSP, out_off);
    } else {
        a.xor32_rr(RAX, RAX);
    }

    link.call_key(a, key);

    a.test_rr(STOP, STOP);
    a.jcc(Cond::Ne, stopped);

    // Box number/Bool result into `out_slot`.
    match target.ret {
        Kind::Unit | Kind::Value => {}
        Kind::Bool => {
            a.mov_rm(RCX, RSP, out_off);
            a.shl_imm(RAX, BOOL_SHIFT);
            a.or_rr(RAX, RAX); // no-op; add TAG_BOOL
            a.add_ri(RAX, layout::TAG_BOOL as i32);
            a.mov_mr(RCX, TAG_OFF, RAX);
        }
        Kind::Int(_) => {
            a.mov_rm(RCX, RSP, out_off);
            a.mov_mi(RCX, TAG_OFF, layout::TAG_INT as i32);
            a.mov_mr(RCX, PAYLOAD_OFF, RAX);
        }
        Kind::F64 => {
            a.mov_rm(RCX, RSP, out_off);
            a.mov_mi(RCX, TAG_OFF, layout::TAG_F64 as i32);
            a.movsd_mx(RCX, PAYLOAD_OFF, XMM0);
        }
    }
    let _ = saved_res_off;

    // Drop any borrowed arguments in `arg_area` and any borrowed captures in `rsp`.
    if !target.borrows.is_empty() && declared > 0 {
        a.mov_rr(RDI, CX);
        a.mov_rm(RSI, RSP, area_off);
        a.mov_imm(RDX, declared as u64);
        a.mov_imm(RAX, typed_rt::drop_slots_address());
        a.call_r(RAX);
    }
    if captures > 0 {
        a.mov_rr(RDI, CX);
        slots(a, RSI);
        a.mov_imm(RDX, captures as u64);
        a.mov_imm(RAX, typed_rt::drop_slots_address());
        a.call_r(RAX);
    }
    a.jmp(epilogue);

    a.bind(stopped);
    a.mov_imm(STOP, 1);
    if captures > 0 {
        a.mov_rr(RDI, CX);
        slots(a, RSI);
        a.mov_imm(RDX, captures as u64);
        a.mov_imm(RAX, typed_rt::drop_slots_address());
        a.call_r(RAX);
    }

    a.bind(epilogue);
    a.mov_rr(RSP, RBP);
    a.pop(RBP);
    a.ret();
}

// ============================================================================
// Batch generator
// ============================================================================

/// Whether `unit` has a `spawn`, so that its values can be shared by threads.
pub(super) fn spawns(unit: &Prepared) -> bool {
    unit.items.iter().any(|p| p.item.func.spawns())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn generate(
    batch: BatchId,
    units: &[Prepared],
    number_set: &HashSet<SymbolId>,
    outside: &HashMap<SymbolId, u64>,
    named: &[(SymbolId, &Func)],
    audit: bool,
    lends: bool,
    _threads: usize,
) -> Option<Generated> {
    let mut a = Asm::with_capacity(4096);
    emit_stub(&mut a);

    let mut labels: HashMap<Key, Label> = HashMap::new();
    let mut proved: HashMap<SymbolId, Label> = HashMap::new();
    for u in units {
        for p in &u.items {
            labels.insert(p.item.key, a.label());
            if p.item.kind == ItemKind::Function
                && matches!(
                    p.item.func.blocks.first().map(|b| &b.end),
                    Some(End::Entry { .. })
                )
            {
                proved.insert(p.item.key.0, a.label());
            }
        }
    }

    let mut link = Linker {
        labels,
        proved,
        lends,
        outside: outside.clone(),
        veneers: Vec::new(),
        far: Vec::new(),
    };
    let mut sites = Vec::new();
    let mut values = Vec::new();
    let mut positions = Vec::new();
    let mut unit_outs = Vec::with_capacity(units.len());
    let dump = dump_name();
    let mut dumped: Vec<(Box<str>, usize, usize)> = Vec::new();

    for u in units {
        let mut starts = HashMap::new();
        let mut entries = HashMap::new();
        let unit_start = a.position();

        for p in &u.items {
            let func = p.item.func;
            let has_entry = p.item.kind == ItemKind::Function
                && matches!(func.blocks.first().map(|b| &b.end), Some(End::Entry { .. }));

            // If this function has `End::Entry`, emit the 5-byte `jmp rel32 proved_lbl`
            // immediately before the normal entry point (`PROVED_ENTRY == 5`).
            let proved_lbl = if has_entry {
                let pl = link.proved[&p.item.key.0];
                let jmp_start = a.position();
                a.jmp(pl);
                debug_assert_eq!(a.position() - jmp_start, PROVED_ENTRY as usize);
                Some(pl)
            } else {
                None
            };

            let start_pos = a.position();
            starts.insert(p.item.key, start_pos);
            let lbl = link.labels[&p.item.key];
            a.bind(lbl);

            let mut fg = FnGen {
                a: &mut a,
                link: &mut link,
                batch,
                sites: &mut sites,
                values: &mut values,
                positions: &mut positions,
                func,
                frame: &p.frame,
                numbers: p.numbers,
                number_set,
                audit,
                block_labels: Vec::new(),
                epilogue: Label(0),
                stop_epilogue: Label(0),
                overflow: None,
                colds: Vec::new(),
                frames: Frames::of(p.item.func, 0),
                consts: Vec::new(),
                use_counts: Vec::new(),
                block_facts: Vec::new(),
                cur_facts: HashMap::new(),
                hot_loop: None,
                list_slow: HashMap::new(),
                at: (0, 0),
            };
            fg.emit(proved_lbl);
            let end_pos = a.position();
            if dump == Some(&*func.name) {
                let label = match p.item.key.1 {
                    Some(k) => format!("{}#{k}", func.name).into_boxed_str(),
                    None => func.name.clone(),
                };
                dumped.push((label, start_pos, end_pos));
            }

            if let Some(captures) = p.captures {
                let ve_start = a.position();
                entries.insert(p.item.key, ve_start);
                emit_value_entry(&mut a, func, &mut link, p.item.key, captures);
            }
        }

        let words = a.position() - unit_start;
        unit_outs.push(UnitWords {
            starts,
            entries,
            words,
        });
    }

    // Named function value entries.
    let mut named_out = Vec::with_capacity(named.len());
    for &(sym, func) in named {
        let start = a.position();
        emit_value_entry(&mut a, func, &mut link, (sym, None), 0);
        named_out.push((start, a.position() - start));
    }

    link.emit_veneers(&mut a);
    let words = a.finish()?;
    Some(Generated {
        words,
        far: link.far,
        sites,
        values,
        positions,
        parts: vec![TableStarts::default()],
        units: unit_outs,
        named: named_out,
        dumped,
    })
}

// ============================================================================
// Per-function code generator
// ============================================================================

enum Cold {
    Steps {
        label: Label,
        site: u64,
        resume: Label,
    },
    Stop {
        label: Label,
        site: u64,
    },
    Frame {
        label: Label,
        site: u64,
    },
}

struct FnGen<'a, 'f> {
    a: &'a mut Asm,
    link: &'a mut Linker,
    batch: BatchId,
    sites: &'a mut Vec<Site>,
    values: &'a mut Vec<Value>,
    positions: &'a mut Vec<Box<[u16]>>,
    func: &'f Func,
    frame: &'a Frame,
    numbers: bool,
    number_set: &'a HashSet<SymbolId>,
    audit: bool,
    block_labels: Vec<Label>,
    epilogue: Label,
    stop_epilogue: Label,
    overflow: Option<Label>,
    colds: Vec<Cold>,
    frames: Frames,
    consts: Vec<Option<Const>>,
    use_counts: Vec<u32>,
    block_facts: Vec<HashMap<SlotKey, SlotFact>>,
    cur_facts: HashMap<SlotKey, SlotFact>,
    hot_loop: Option<&'a ListLoop>,
    list_slow: HashMap<(usize, usize), Label>,
    at: (usize, usize),
}

/// A list checked on entry keeps its allocation on each inline path through the loop.
#[derive(Clone, Copy)]
struct LoopList {
    slot: i32,
    kind: u8,
    writes: bool,
    pushes: bool,
    base: Option<Reg>,
    len: Option<Reg>,
}

struct ListLoop {
    header: usize,
    last: usize,
    lists: Vec<LoopList>,
    accesses: HashMap<(usize, usize), (Val, usize)>,
}

/// The list operand and the storage kind required by its inline access.
fn list_access(f: &Func, inst: &Inst) -> Option<(Val, u8)> {
    let (list, value) = match inst.op {
        Op::ListGet { list, .. } => (list, inst.dst?),
        Op::ListSet { list, value, .. } | Op::ListPush { list, value } => (list, value),
        Op::ListTakeAt { list, .. }
        | Op::ListPutAt { list, .. }
        | Op::ElementUpdate { list, .. }
        | Op::Index { list, .. } => return Some((list, layout::KIND_VALUES)),
        Op::Borrow {
            holder,
            part: Part::Element(_),
        } => return Some((holder, layout::KIND_VALUES)),
        _ => return None,
    };
    Some((list, list_kind(f.kind(value))?))
}

fn list_kind(kind: Kind) -> Option<u8> {
    match kind {
        Kind::Int(_) => Some(layout::KIND_INTS),
        Kind::Bool => Some(layout::KIND_BOOLS),
        Kind::F64 => Some(layout::KIND_F64S),
        Kind::Value => Some(layout::KIND_VALUES),
        Kind::Unit => None,
    }
}

/// Follow one owned list from the guarded body entry. Each block must receive
/// the same value on all paths in the copy. An in-place write or a jump can
/// move the list to a new slot. A copy or any other use ends the proof.
fn loop_list(
    f: &Func,
    locs: &[ValLoc],
    header: usize,
    last: usize,
    entry: Val,
    kind: u8,
) -> Option<(LoopList, Vec<ListAccessSite>)> {
    let ValLoc::Owned(slot) = locs[entry.0 as usize] else {
        return None;
    };
    let mut list = LoopList {
        slot,
        kind,
        writes: false,
        pushes: false,
        base: None,
        len: None,
    };
    let mut sites = Vec::new();
    let mut incoming = vec![None; last - header + 1];
    incoming[1] = Some(entry);
    let mut pending = vec![header + 1];
    while let Some(bi) = pending.pop() {
        let block = &f.blocks[bi];
        let mut current = incoming[bi - header]?;
        for (ii, inst) in block.insts.iter().enumerate() {
            if inst.dst == Some(current) {
                return None;
            }
            let mut uses = 0;
            inst.op
                .each_operand(|v, _| uses += usize::from(v == current));
            if uses == 0 {
                continue;
            }
            if !matches!(inst.op, Op::ListLen { list } if list == current)
                && (uses != 1 || list_access(f, inst) != Some((current, kind)))
            {
                return None;
            }
            sites.push(((bi, ii), current));
            if in_place_container(&inst.op).is_some() {
                current = inst.dst?;
                list.writes = true;
            }
            list.writes |= matches!(inst.op, Op::ListTakeAt { .. });
            list.pushes |= matches!(inst.op, Op::ListPush { .. });
        }
        for t in block.end.each_target() {
            let to = t.block.0 as usize;
            if !(header..=last).contains(&to) {
                continue;
            }
            let mut passed = None;
            for (&src, &dst) in t.args.iter().zip(&f.blocks[to].params) {
                if src == current {
                    if passed.is_some() || !matches!(locs[dst.0 as usize], ValLoc::Owned(_)) {
                        return None;
                    }
                    passed = Some(dst);
                } else if dst == current {
                    return None;
                }
            }
            let value = passed.unwrap_or(current);
            let input = &mut incoming[to - header];
            if let Some(previous) = *input {
                if previous != value {
                    return None;
                }
            } else {
                *input = Some(value);
                pending.push(to);
            }
        }
    }
    Some((list, sites))
}

type ListAccessSite = ((usize, usize), Val);

/// Copy disjoint loop ranges, starting with inner loops. Only the checked body
/// entry can reach a copy. All other incoming edges use the original blocks.
fn list_loops(f: &Func, locs: &[ValLoc], live: &crate::tir::Liveness) -> Vec<ListLoop> {
    let mut lasts = vec![0; f.blocks.len()];
    for (i, block) in f.blocks.iter().enumerate() {
        for t in block.end.each_target() {
            let to = t.block.0 as usize;
            if to < i {
                lasts[to] = i;
            }
        }
    }
    let mut loops = Vec::new();
    let mut next = f.blocks.len();
    for (header, last) in lasts.into_iter().enumerate().rev() {
        let body = header + 1;
        if last < body || last >= next {
            continue;
        }
        let End::Branch { then, els, .. } = &f.blocks[header].end else {
            continue;
        };
        if !(then.block.0 as usize == body || els.block.0 as usize == body)
            || f.blocks[header..=last]
                .iter()
                .flat_map(|b| &b.insts)
                .any(|i| is_real_call(&i.op))
        {
            continue;
        }
        let mut lists = Vec::new();
        let mut accesses = HashMap::new();
        let mut seen = HashSet::new();
        for inst in &f.blocks[body].insts {
            if let Some((v, kind)) = list_access(f, inst)
                && seen.insert(v)
                && (live.live_in[body].contains(v) || f.blocks[body].params.contains(&v))
                && let Some((list, sites)) = loop_list(f, locs, header, last, v, kind)
            {
                for (at, value) in sites {
                    accesses.insert(at, (value, lists.len()));
                }
                lists.push(list);
            }
        }
        if !lists.is_empty() {
            loops.push(ListLoop {
                header,
                last,
                lists,
                accesses,
            });
            next = header;
        }
    }
    loops
}

/// Identifies a list or record storage location for per-slot invariant tracking (Plan 102).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SlotKey {
    Owned(i32),
    Borrowed(i32),
    BorrowedReg(Reg),
}

/// Sound invariants known for a `SlotKey` at a program point, valid after BOTH fast and slow paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SlotFact {
    /// For `SlotKey::Owned`: allocation reference count is unconditionally `1`.
    unique: bool,
    /// Integer `Val`s known to satisfy unsigned `index < list.len`.
    inside: Vec<Val>,
    /// Set by `ListTakeAt(list, idx)`: whenever `LIST_KIND == KIND_VALUES`, the list is
    /// unique (`rc == 1`), `idx < len`, and element `idx` holds `Unit`.
    taken_values: Option<Val>,
}

impl SlotFact {
    fn is_empty(&self) -> bool {
        !self.unique && self.inside.is_empty() && self.taken_values.is_none()
    }

    fn push_inside(&mut self, v: Val) {
        if !self.inside.contains(&v) {
            if self.inside.len() >= 4 {
                // Keep the `taken_values` index if present, drop the oldest other entry.
                if let Some(pos) = self
                    .inside
                    .iter()
                    .position(|&x| Some(x) != self.taken_values)
                {
                    self.inside.remove(pos);
                } else {
                    self.inside.remove(0);
                }
            }
            self.inside.push(v);
        }
    }

    fn kill_val(&mut self, v: Val) {
        self.inside.retain(|&x| x != v);
        if self.taken_values == Some(v) {
            self.taken_values = None;
        }
    }
}

fn slot_key(frame: &Frame, v: Val) -> Option<SlotKey> {
    match frame.loc(v) {
        ValLoc::Owned(off) => Some(SlotKey::Owned(off)),
        ValLoc::Borrowed(off) => Some(SlotKey::Borrowed(off)),
        ValLoc::BorrowedReg(r, _) => Some(SlotKey::BorrowedReg(r)),
        _ => None,
    }
}

fn step_slot_facts(
    facts: &mut HashMap<SlotKey, SlotFact>,
    frame: &Frame,
    dst: Option<Val>,
    op: &Op,
) {
    if let Some(d) = dst {
        for f in facts.values_mut() {
            f.kill_val(d);
        }
        if let ValLoc::Reg(r) = frame.loc(d) {
            facts.remove(&SlotKey::BorrowedReg(r));
        }
    }
    if is_real_call(op) {
        facts.retain(|k, _| !matches!(k, SlotKey::BorrowedReg(r) if *r != RBX));
    }
    match op {
        Op::Step
        | Op::Enter(_)
        | Op::Leave(_)
        | Op::Check { .. }
        | Op::IntArith { .. }
        | Op::IntBit { .. }
        | Op::DivideBy { .. }
        | Op::F64Arith { .. }
        | Op::F64Neg { .. }
        | Op::Compare { .. }
        | Op::Not { .. }
        | Op::Const(_)
        | Op::ListLen { .. }
        | Op::FieldNumber { .. }
        | Op::PayloadNumber { .. }
        | Op::TagIs { .. }
        | Op::BytesLen { .. }
        | Op::BytesGet { .. }
        | Op::BytesRead { .. } => {}
        Op::ListGet { list, index } => {
            if let Some(k) = slot_key(frame, *list) {
                facts.entry(k).or_default().push_inside(*index);
            }
        }
        Op::Index { list, index } => {
            if let Some(d) = dst
                && let Some(dk) = slot_key(frame, d)
            {
                facts.remove(&dk);
            }
            if let Some(k) = slot_key(frame, *list) {
                facts.entry(k).or_default().push_inside(*index);
            }
        }
        Op::Borrow { holder, part } => {
            if let Some(d) = dst
                && let Some(dk) = slot_key(frame, d)
            {
                facts.remove(&dk);
            }
            if let Part::Element(index) = *part
                && let Some(k) = slot_key(frame, *holder)
            {
                facts.entry(k).or_default().push_inside(index);
            }
        }
        Op::ListSet { list, index, value } => {
            if let Some(vk) = slot_key(frame, *value) {
                facts.remove(&vk);
            }
            let lk = slot_key(frame, *list);
            let dk = dst.and_then(|d| slot_key(frame, d));
            if lk == dk {
                if let Some(k) = dk {
                    let entry = facts.entry(k).or_default();
                    entry.unique = matches!(k, SlotKey::Owned(_));
                    entry.taken_values = None;
                    entry.push_inside(*index);
                }
            } else {
                if let Some(k) = lk {
                    facts.remove(&k);
                }
                if let Some(k) = dk {
                    let mut f = SlotFact {
                        unique: matches!(k, SlotKey::Owned(_)),
                        inside: Vec::new(),
                        taken_values: None,
                    };
                    f.push_inside(*index);
                    facts.insert(k, f);
                }
            }
        }
        Op::ListPush { list, value } => {
            if let Some(vk) = slot_key(frame, *value) {
                facts.remove(&vk);
            }
            if let Some(k) = slot_key(frame, *list) {
                facts.remove(&k);
            }
            if let Some(d) = dst
                && let Some(k) = slot_key(frame, d)
            {
                facts.insert(
                    k,
                    SlotFact {
                        unique: matches!(k, SlotKey::Owned(_)),
                        inside: Vec::new(),
                        taken_values: None,
                    },
                );
            }
        }
        Op::ListTakeAt { list, index } => {
            if let Some(d) = dst
                && let Some(dk) = slot_key(frame, d)
            {
                facts.remove(&dk);
            }
            if let Some(k) = slot_key(frame, *list) {
                let entry = facts.entry(k).or_default();
                entry.push_inside(*index);
                entry.taken_values = Some(*index);
            }
        }
        Op::ListPutAt { list, index, .. } | Op::ElementUpdate { list, index, .. } => {
            if let Op::ListPutAt { value, .. } = op
                && let Some(vk) = slot_key(frame, *value)
            {
                facts.remove(&vk);
            }
            let lk = slot_key(frame, *list);
            let dk = dst.and_then(|d| slot_key(frame, d));
            if lk == dk {
                if let Some(k) = dk {
                    let entry = facts.entry(k).or_default();
                    entry.unique = matches!(k, SlotKey::Owned(_));
                    entry.taken_values = None;
                    entry.push_inside(*index);
                }
            } else {
                if let Some(k) = lk {
                    facts.remove(&k);
                }
                if let Some(k) = dk {
                    let mut f = SlotFact {
                        unique: matches!(k, SlotKey::Owned(_)),
                        inside: Vec::new(),
                        taken_values: None,
                    };
                    f.push_inside(*index);
                    facts.insert(k, f);
                }
            }
        }
        Op::MakeList { items } => {
            for &v in items {
                if let Some(k) = slot_key(frame, v) {
                    facts.remove(&k);
                }
            }
            if let Some(d) = dst
                && let Some(k) = slot_key(frame, d)
            {
                if !items.is_empty() && matches!(k, SlotKey::Owned(_)) {
                    facts.insert(
                        k,
                        SlotFact {
                            unique: true,
                            inside: Vec::new(),
                            taken_values: None,
                        },
                    );
                } else {
                    facts.remove(&k);
                }
            }
        }
        Op::MakeRecord { fields } => {
            for &v in fields {
                if let Some(k) = slot_key(frame, v) {
                    facts.remove(&k);
                }
            }
            if let Some(d) = dst
                && let Some(k) = slot_key(frame, d)
                && matches!(k, SlotKey::Owned(_))
            {
                facts.insert(
                    k,
                    SlotFact {
                        unique: true,
                        inside: Vec::new(),
                        taken_values: None,
                    },
                );
            }
        }
        Op::TakeField { .. } => {
            if let Some(d) = dst
                && let Some(dk) = slot_key(frame, d)
            {
                facts.remove(&dk);
            }
        }
        Op::UpdateRecord { base, values, .. } => {
            for &v in values {
                if let Some(k) = slot_key(frame, v) {
                    facts.remove(&k);
                }
            }
            let bk = slot_key(frame, *base);
            let dk = dst.and_then(|d| slot_key(frame, d));
            if bk != dk
                && let Some(k) = bk
            {
                facts.remove(&k);
            }
            if let Some(k) = dk
                && matches!(k, SlotKey::Owned(_))
            {
                facts.insert(
                    k,
                    SlotFact {
                        unique: true,
                        inside: Vec::new(),
                        taken_values: None,
                    },
                );
            }
        }
        _ => {
            op.each_operand(|v, _| {
                if let Some(k) = slot_key(frame, v) {
                    facts.remove(&k);
                }
            });
            if let Some(d) = dst
                && let Some(dk) = slot_key(frame, d)
            {
                facts.remove(&dk);
            }
        }
    }
    facts.retain(|_, f| !f.is_empty());
}

fn apply_jump_facts(
    out: &HashMap<SlotKey, SlotFact>,
    func: &Func,
    frame: &Frame,
    t: &Target,
) -> HashMap<SlotKey, SlotFact> {
    let mut next = out.clone();
    let dst_params = &func.blocks[t.block.0 as usize].params;
    for (&src, &dst) in t.args.iter().zip(dst_params) {
        for f in next.values_mut() {
            f.kill_val(dst);
        }
        if frame.loc(src) != frame.loc(dst) {
            if let Some(sk) = slot_key(frame, src)
                && matches!(frame.loc(src), ValLoc::Owned(_))
            {
                next.remove(&sk);
            }
            if let Some(dk) = slot_key(frame, dst) {
                next.remove(&dk);
            }
            if let ValLoc::Reg(r) = frame.loc(dst) {
                next.remove(&SlotKey::BorrowedReg(r));
            }
        }
    }
    next.retain(|_, f| !f.is_empty());
    next
}

fn meet_facts(
    a: &HashMap<SlotKey, SlotFact>,
    b: &HashMap<SlotKey, SlotFact>,
) -> HashMap<SlotKey, SlotFact> {
    let mut out = HashMap::new();
    for (&k, fa) in a {
        if let Some(fb) = b.get(&k) {
            let unique = fa.unique && fb.unique;
            let inside: Vec<Val> = fa
                .inside
                .iter()
                .copied()
                .filter(|v| fb.inside.contains(v))
                .collect();
            let taken_values = if fa.taken_values == fb.taken_values {
                fa.taken_values
            } else {
                None
            };
            let f = SlotFact {
                unique,
                inside,
                taken_values,
            };
            if !f.is_empty() {
                out.insert(k, f);
            }
        }
    }
    out
}

fn compute_slot_facts(func: &Func, frame: &Frame) -> Vec<HashMap<SlotKey, SlotFact>> {
    let n = func.blocks.len();
    let mut in_facts: Vec<Option<HashMap<SlotKey, SlotFact>>> = vec![None; n];
    if n > 0 {
        in_facts[0] = Some(HashMap::new());
    }
    let mut changed = true;
    while changed {
        changed = false;
        for bi in 0..n {
            let Some(mut cur) = in_facts[bi].clone() else {
                continue;
            };
            let b = &func.blocks[bi];
            for inst in &b.insts {
                step_slot_facts(&mut cur, frame, inst.dst, &inst.op);
            }
            let mut push_edge = |t: &Target| {
                let edge = apply_jump_facts(&cur, func, frame, t);
                let ti = t.block.0 as usize;
                match &mut in_facts[ti] {
                    None => {
                        in_facts[ti] = Some(edge);
                        changed = true;
                    }
                    Some(existing) => {
                        let met = meet_facts(existing, &edge);
                        if met != *existing {
                            *existing = met;
                            changed = true;
                        }
                    }
                }
            };
            match &b.end {
                End::Entry { checked, proved } => {
                    push_edge(checked);
                    push_edge(proved);
                }
                End::Jump(t) => push_edge(t),
                End::Branch { then, els, .. } => {
                    push_edge(then);
                    push_edge(els);
                }
                End::Return(_) | End::Stop { .. } => {}
            }
        }
    }
    in_facts
        .into_iter()
        .map(|o| o.unwrap_or_default())
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScalarLoc {
    Reg(Reg),
    Xmm(Xmm),
    Word(i32),
}

/// The register that `place`, a place in a register, names.
fn register(place: Place) -> ScalarLoc {
    match place {
        Place::General(i) => ScalarLoc::Reg(INT_ARGS[i as usize]),
        Place::Float(i) => ScalarLoc::Xmm(F64_ARGS[i as usize]),
        place => unreachable!("{place:?} is not a register"),
    }
}

#[derive(Clone, Copy)]
enum FusedCond {
    Compare(Kind, Rel, Val, Val),
    Not(Val),
}

impl<'a, 'f> FnGen<'a, 'f> {
    fn site(&mut self, span: crate::span::Span, kind: SiteKind, flagged: u16) -> u64 {
        let idx = self.sites.len();
        self.sites.push(Site {
            func: self.frames.func,
            span,
            kind,
            around: self.frames.around.clone(),
            flagged: if self.audit { flagged } else { 0 },
        });
        table_index(self.batch, 0, idx)
    }

    fn const_value_index(&mut self, v: Value) -> u64 {
        let idx = self.values.len();
        self.values.push(v);
        table_index(self.batch, 0, idx)
    }

    fn positions_index(&mut self, pos: Box<[u16]>) -> u64 {
        let idx = self.positions.len();
        self.positions.push(pos);
        table_index(self.batch, 0, idx)
    }

    fn emit(&mut self, proved_lbl: Option<Label>) {
        self.epilogue = self.a.label();
        self.stop_epilogue = self.a.label();
        self.block_labels = (0..self.func.blocks.len())
            .map(|_| self.a.label())
            .collect();
        self.consts = vec![None; self.func.kinds.len()];
        self.use_counts = vec![0; self.func.kinds.len()];
        self.block_facts = compute_slot_facts(self.func, self.frame);
        for b in &self.func.blocks {
            for inst in &b.insts {
                if let Op::Const(c) = inst.op
                    && let Some(d) = inst.dst
                {
                    self.consts[d.0 as usize] = Some(c);
                }
                inst.op.each_operand(|v, _| {
                    self.use_counts[v.0 as usize] = self.use_counts[v.0 as usize].saturating_add(1);
                });
            }
            let count_target = |t: &Target, counts: &mut [u32]| {
                for &a in &t.args {
                    counts[a.0 as usize] = counts[a.0 as usize].saturating_add(1);
                }
            };
            match &b.end {
                End::Entry { checked, proved } => {
                    count_target(checked, &mut self.use_counts);
                    count_target(proved, &mut self.use_counts);
                }
                End::Jump(t) => count_target(t, &mut self.use_counts),
                End::Branch { cond, then, els } => {
                    self.use_counts[cond.0 as usize] =
                        self.use_counts[cond.0 as usize].saturating_add(1);
                    count_target(then, &mut self.use_counts);
                    count_target(els, &mut self.use_counts);
                }
                End::Return(v) => {
                    self.use_counts[v.0 as usize] = self.use_counts[v.0 as usize].saturating_add(1);
                }
                End::Stop { .. } => {}
            }
        }

        // Prologue for normal entry.
        self.emit_prologue();

        // If `End::Entry`, block 0's end routes to `checked` here; emit second prologue at `proved_lbl`
        // that jumps directly to `proved`!
        let entry_split = match &self.func.blocks[0].end {
            End::Entry { checked, proved } => Some((checked.clone(), proved.clone())),
            _ => None,
        };
        if let Some((checked, _)) = &entry_split {
            // Normal entry falls through to block 0 instructions (if any) and then jumps to `checked`.
            self.emit_block(0, Some(checked.clone()));
            if let Some(pl) = proved_lbl {
                let proved = entry_split.as_ref().unwrap().1.clone();
                self.a.bind(pl);
                self.emit_prologue();
                // Run block 0's instructions (if any — usually block 0 is empty for End::Entry)
                // and jump to `proved`.
                self.emit_block_body(0);
                self.emit_jump(&proved);
            }
        } else {
            self.emit_block(0, None);
        }

        let mut copies = Vec::new();
        for lp in &self.frame.list_loops {
            let labels: Vec<_> = (lp.header..=lp.last).map(|_| self.a.label()).collect();
            copies.push((lp, labels));
        }
        let mut entries = copies.iter().rev().peekable();
        for bi in 1..self.func.blocks.len() {
            self.a.bind(self.block_labels[bi]);
            if let Some((lp, labels)) = entries.next_if(|(lp, _)| lp.header + 1 == bi) {
                let fallback = self.a.label();
                for list in &lp.lists {
                    let base = list.base.unwrap_or(RDI);
                    self.a.mov_rm(base, RSP, list.slot + PAYLOAD_OFF);
                    self.a.movzx8_rm(RAX, base, LIST_KIND_OFF);
                    self.a.cmp_ri(RAX, list.kind as i32);
                    self.a.jcc(Cond::Ne, fallback);
                    if list.writes {
                        self.a.mov_rm(RAX, base, LIST_COUNT_OFF);
                        self.a.cmp_ri(RAX, 1);
                        self.a.jcc(Cond::Ne, fallback);
                    }
                    if let Some(len) = list.len {
                        self.a.mov_rm(len, base, LIST_LEN_OFF);
                    }
                }
                self.a.jmp(labels[1]);
                self.a.bind(fallback);
            }
            self.emit_block(bi, None);
        }
        for (lp, mut labels) in copies {
            let range = lp.header..=lp.last;
            self.block_labels[range.clone()].swap_with_slice(&mut labels);
            self.hot_loop = Some(lp);
            for bi in range.clone() {
                self.a.bind(self.block_labels[bi]);
                self.emit_block(bi, None);
            }
            self.block_labels[range].swap_with_slice(&mut labels);
        }
        self.hot_loop = None;

        // Emit cold blocks.
        let colds = std::mem::take(&mut self.colds);
        for cold in colds {
            match cold {
                Cold::Steps {
                    label,
                    site,
                    resume,
                } => {
                    self.a.bind(label);
                    self.emit_save_caller_regs();
                    self.a.mov_rr(RDI, CX);
                    self.a.mov_imm(RSI, site);
                    self.a.mov_imm(RAX, typed_rt::steps_address());
                    self.a.call_r(RAX);
                    self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
                    self.a.test_rr(RAX, RAX);
                    self.a.jcc(Cond::Ne, self.stop_epilogue);
                    self.emit_restore_caller_regs();
                    self.a.sub_ri(STEPS, 1);
                    self.a.jmp(resume);
                }
                Cold::Stop { label, site } => {
                    self.a.bind(label);
                    self.a.mov_rr(RDI, CX);
                    self.a.mov_imm(RSI, site);
                    self.a.mov_imm(RAX, typed_rt::stop_address());
                    self.a.call_r(RAX);
                    self.a.jmp(self.stop_epilogue);
                }
                Cold::Frame { label, site } => {
                    self.a.bind(label);
                    self.a.mov_rr(RDI, CX);
                    self.a.mov_imm(RSI, site);
                    self.a.mov_imm(RAX, typed_rt::frame_address());
                    self.a.call_r(RAX);
                    self.a.jmp(self.stop_epilogue);
                }
            }
        }

        if let Some(ov) = self.overflow {
            self.a.bind(ov);
            self.a.mov_imm(RAX, typed_rt::count_overflow_address());
            self.a.call_r(RAX);
            self.a.ud2();
        }

        // Stop epilogue: set stop flag, drop all owned slots, restore rsp/rbp, return.
        self.a.bind(self.stop_epilogue);
        self.a.mov_imm(STOP, 1);
        if self.frame.total_owned > 0 {
            self.a.mov_rr(RDI, CX);
            self.a.lea(RSI, RSP, self.frame.owned_base as i32);
            self.a.mov_imm(RDX, self.frame.total_owned as u64);
            self.a.mov_imm(RAX, typed_rt::drop_slots_address());
            self.a.call_r(RAX);
        }

        // Normal epilogue (stop epilogue also falls through here to restore callee-saved `rbx`).
        self.a.bind(self.epilogue);
        if let Some(off) = self.frame.rbx_save_off {
            self.a.mov_rm(RBX, RSP, off);
        }
        self.a.mov_rr(RSP, RBP);
        self.a.pop(RBP);
        self.a.ret();
    }

    fn load_int(&mut self, dst: Reg, v: Val) {
        match self.frame.loc(v) {
            ValLoc::Reg(r) => self.a.mov_rr(dst, r),
            ValLoc::Word(off) => self.a.mov_rm(dst, RSP, off),
            other => panic!("expected int/bool location for {v:?}, got {other:?}"),
        }
    }

    fn read_int(&mut self, v: Val, scratch: Reg) -> Reg {
        match self.frame.loc(v) {
            ValLoc::Reg(r) => r,
            ValLoc::Word(off) => {
                self.a.mov_rm(scratch, RSP, off);
                scratch
            }
            other => panic!("expected int/bool location for {v:?}, got {other:?}"),
        }
    }

    fn store_int(&mut self, v: Val, src: Reg) {
        match self.frame.loc(v) {
            ValLoc::Reg(r) => self.a.mov_rr(r, src),
            ValLoc::Word(off) => self.a.mov_mr(RSP, off, src),
            other => panic!("expected int/bool location for {v:?}, got {other:?}"),
        }
    }

    fn load_f64(&mut self, dst: Xmm, v: Val) {
        match self.frame.loc(v) {
            ValLoc::Xmm(x) => self.a.movsd_xx(dst, x),
            ValLoc::Word(off) => self.a.movsd_xm(dst, RSP, off),
            other => panic!("expected f64 location for {v:?}, got {other:?}"),
        }
    }

    fn read_f64(&mut self, v: Val, scratch: Xmm) -> Xmm {
        match self.frame.loc(v) {
            ValLoc::Xmm(x) => x,
            ValLoc::Word(off) => {
                self.a.movsd_xm(scratch, RSP, off);
                scratch
            }
            other => panic!("expected f64 location for {v:?}, got {other:?}"),
        }
    }

    fn store_f64(&mut self, v: Val, src: Xmm) {
        match self.frame.loc(v) {
            ValLoc::Xmm(x) => self.a.movsd_xx(x, src),
            ValLoc::Word(off) => self.a.movsd_mx(RSP, off, src),
            other => panic!("expected f64 location for {v:?}, got {other:?}"),
        }
    }

    fn load_word_bits(&mut self, dst: Reg, v: Val) {
        match self.frame.loc(v) {
            ValLoc::Reg(r) => self.a.mov_rr(dst, r),
            ValLoc::Xmm(x) => self.a.movq_rx(dst, x),
            ValLoc::Word(off) => self.a.mov_rm(dst, RSP, off),
            other => panic!("expected word location for {v:?}, got {other:?}"),
        }
    }

    fn store_word_bits(&mut self, v: Val, src: Reg) {
        match self.frame.loc(v) {
            ValLoc::Reg(r) => self.a.mov_rr(r, src),
            ValLoc::Xmm(x) => self.a.movq_xr(x, src),
            ValLoc::Word(off) => self.a.mov_mr(RSP, off, src),
            other => panic!("expected word location for {v:?}, got {other:?}"),
        }
    }

    fn const_int_i32(&self, v: Val, signed: bool) -> Option<i32> {
        let Some(Const::Int(c)) = self.consts.get(v.0 as usize).copied().flatten() else {
            return None;
        };
        if signed {
            i32::try_from(c).ok()
        } else if (0..=i32::MAX as i64).contains(&c) {
            Some(c as i32)
        } else {
            None
        }
    }

    fn load_payload_ptr(&mut self, scratch: Reg, v: Val) -> Reg {
        if let Some(base) = self.hot_list(v).and_then(|l| l.base) {
            return base;
        }
        match self.frame.loc(v) {
            ValLoc::BorrowedReg(r, _) => r,
            ValLoc::Owned(off) | ValLoc::Borrowed(off) => {
                self.a.mov_rm(scratch, RSP, off + PAYLOAD_OFF);
                scratch
            }
            other => panic!("expected owned/borrowed payload for {v:?}, got {other:?}"),
        }
    }

    fn load_payload_into(&mut self, dst: Reg, v: Val) {
        if let Some(base) = self.hot_list(v).and_then(|l| l.base) {
            self.a.mov_rr(dst, base);
            return;
        }
        match self.frame.loc(v) {
            ValLoc::BorrowedReg(r, _) => self.a.mov_rr(dst, r),
            ValLoc::Owned(off) | ValLoc::Borrowed(off) => {
                self.a.mov_rm(dst, RSP, off + PAYLOAD_OFF);
            }
            other => panic!("expected owned/borrowed payload for {v:?}, got {other:?}"),
        }
    }

    /// Returns a 16-byte stack slot offset holding `v` as a `Value::List`, materializing
    /// `(TAG_LIST, r)` into the backing borrowed slot when `v` lives in `ValLoc::BorrowedReg`.
    fn materialize_list_slot(&mut self, v: Val) -> i32 {
        match self.frame.loc(v) {
            ValLoc::Owned(off) | ValLoc::Borrowed(off) => off,
            ValLoc::BorrowedReg(r, off) => {
                self.a.mov_mi(RSP, off + TAG_OFF, layout::TAG_LIST as i32);
                self.a.mov_mr(RSP, off + PAYLOAD_OFF, r);
                off
            }
            other => panic!("expected list slot for {v:?}, got {other:?}"),
        }
    }

    fn emit_save_caller_regs(&mut self) {
        let mut off = self.frame.save_area_off;
        for &r in &self.frame.used_caller_gprs {
            self.a.mov_mr(RSP, off, r);
            off += 8;
        }
        for &x in &self.frame.used_caller_xmms {
            self.a.movsd_mx(RSP, off, x);
            off += 8;
        }
    }

    fn emit_restore_caller_regs(&mut self) {
        let mut off = self.frame.save_area_off;
        for &r in &self.frame.used_caller_gprs {
            self.a.mov_rm(r, RSP, off);
            off += 8;
        }
        for &x in &self.frame.used_caller_xmms {
            self.a.movsd_xm(x, RSP, off);
            off += 8;
        }
    }

    /// Debug-only register-preserving call to `rt_check_list`. Emits zero instructions in release.
    fn debug_check_list(
        &mut self,
        list: Val,
        access: typed_rt::ListAccess,
        kind: u8,
        index_in_rsi: bool,
    ) {
        if !cfg!(debug_assertions) {
            return;
        }
        let d = self.frame.debug_save_off;
        self.a.mov_mr(RSP, d, RAX);
        self.a.mov_mr(RSP, d + 8, RDX);
        self.a.mov_mr(RSP, d + 16, RSI);
        self.a.mov_mr(RSP, d + 24, RDI);
        self.emit_save_caller_regs();
        let slot_off = self.frame.any_slot_off(list);
        self.a.mov_rr(RDI, CX);
        self.a.lea(RSI, RSP, slot_off);
        self.a.mov_imm(RDX, access as u64);
        self.a.mov_imm(RCX, kind as u64);
        if index_in_rsi {
            self.a.mov_rm(R8, RSP, d + 16);
        } else {
            self.a.xor32_rr(R8, R8);
        }
        self.a.mov_imm(RAX, typed_rt::check_list_address());
        self.a.call_r(RAX);
        self.a.test_rr(RAX, RAX);
        self.a.jcc(Cond::Ne, self.stop_epilogue);
        self.emit_restore_caller_regs();
        self.a.mov_rm(RAX, RSP, d);
        self.a.mov_rm(RDX, RSP, d + 8);
        self.a.mov_rm(RSI, RSP, d + 16);
        self.a.mov_rm(RDI, RSP, d + 24);
    }

    /// Debug-only register-preserving call to `rt_check_part`. Emits zero instructions in release.
    fn debug_check_part(&mut self, slot: Val, access: typed_rt::PartAccess, index: u16, tag: u64) {
        if !cfg!(debug_assertions) {
            return;
        }
        let d = self.frame.debug_save_off;
        self.a.mov_mr(RSP, d, RAX);
        self.a.mov_mr(RSP, d + 8, RDX);
        self.a.mov_mr(RSP, d + 16, RSI);
        self.a.mov_mr(RSP, d + 24, RDI);
        self.emit_save_caller_regs();
        let slot_off = self.frame.any_slot_off(slot);
        self.a.mov_rr(RDI, CX);
        self.a.lea(RSI, RSP, slot_off);
        self.a.mov_imm(RDX, access as u64);
        self.a.mov_imm(RCX, index as u64);
        self.a.mov_imm(R8, tag);
        self.a.mov_imm(RAX, typed_rt::check_part_address());
        self.a.call_r(RAX);
        self.a.test_rr(RAX, RAX);
        self.a.jcc(Cond::Ne, self.stop_epilogue);
        self.emit_restore_caller_regs();
        self.a.mov_rm(RAX, RSP, d);
        self.a.mov_rm(RDX, RSP, d + 8);
        self.a.mov_rm(RSI, RSP, d + 16);
        self.a.mov_rm(RDI, RSP, d + 24);
    }

    /// Debug-only register-preserving call to `rt_check_entry`. Emits zero instructions in release.
    fn debug_check_entry(&mut self, map: Val, entry: Val, field: u64, kind: Kind) {
        if !cfg!(debug_assertions) {
            return;
        }
        let d = self.frame.debug_save_off;
        self.a.mov_mr(RSP, d, RAX);
        self.a.mov_mr(RSP, d + 8, RDX);
        self.a.mov_mr(RSP, d + 16, RSI);
        self.a.mov_mr(RSP, d + 24, RDI);
        self.emit_save_caller_regs();
        // The entry's address first: it may be in a register that an argument takes.
        self.load_int(RDX, entry);
        self.a.mov_rr(RDI, CX);
        self.a.lea(RSI, RSP, self.frame.any_slot_off(map));
        self.a.mov_imm(RCX, field);
        self.a.mov_imm(R8, typed_rt::number_tag(kind));
        self.a.mov_imm(RAX, typed_rt::check_entry_address());
        self.a.call_r(RAX);
        self.a.test_rr(RAX, RAX);
        self.a.jcc(Cond::Ne, self.stop_epilogue);
        self.emit_restore_caller_regs();
        self.a.mov_rm(RAX, RSP, d);
        self.a.mov_rm(RDX, RSP, d + 8);
        self.a.mov_rm(RSI, RSP, d + 16);
        self.a.mov_rm(RDI, RSP, d + 24);
    }

    /// Debug-only register-preserving call to `rt_check_count`. Emits zero instructions in release.
    fn debug_check_count(&mut self, slot_off: i32) {
        if !cfg!(debug_assertions) {
            return;
        }
        let d = self.frame.debug_save_off;
        self.a.mov_mr(RSP, d, RAX);
        self.a.mov_mr(RSP, d + 8, RDX);
        self.a.mov_mr(RSP, d + 16, RSI);
        self.a.mov_mr(RSP, d + 24, RDI);
        self.emit_save_caller_regs();
        self.a.mov_rr(RDI, CX);
        self.a.lea(RSI, RSP, slot_off);
        self.a.mov_imm(RAX, typed_rt::check_count_address());
        self.a.call_r(RAX);
        self.a.test_rr(RAX, RAX);
        self.a.jcc(Cond::Ne, self.stop_epilogue);
        self.emit_restore_caller_regs();
        self.a.mov_rm(RAX, RSP, d);
        self.a.mov_rm(RDX, RSP, d + 8);
        self.a.mov_rm(RSI, RSP, d + 16);
        self.a.mov_rm(RDI, RSP, d + 24);
    }

    /// Emits function prologue: saves `rbp`, allocates 16-byte aligned frame, saves `rbx`
    /// and owned result pointer, moves incoming parameters into their allocated registers
    /// or slots, and initializes every remaining owned slot to `Unit` (`0`).
    fn emit_prologue(&mut self) {
        self.a.push(RBP);
        self.a.mov_rr(RBP, RSP);
        if self.frame.size > 0 {
            self.a.sub_ri(RSP, self.frame.size as i32);
        }
        if let Some(off) = self.frame.rbx_save_off {
            self.a.mov_mr(RSP, off, RBX);
        }
        if let Some(off) = self.frame.result_ptr_off {
            self.a.mov_mr(RSP, off, RAX);
        }
        // Step 1: copy all `Kind::Value` params FIRST (reads `INT_ARGS`, clobbers only `RAX`).
        let mut written_owned = HashSet::new();
        let mut scalar_moves: Vec<(ScalarLoc, ScalarLoc)> = Vec::new();
        // The parameters passed in memory, each with its position and its word.
        let mut memory: Vec<(usize, Val, u32)> = Vec::new();
        let mut places = args::Places::default();
        for (i, &v) in self.func.params.iter().enumerate() {
            let k = self.func.kind(v);
            let place = match places.place(k) {
                Place::Nowhere => continue,
                Place::Memory(word) => {
                    memory.push((i, v, word));
                    continue;
                }
                place => register(place),
            };
            match k {
                Kind::Unit => {}
                Kind::Int(_) | Kind::Bool => {
                    let src = place;
                    let dst = match self.frame.loc(v) {
                        ValLoc::Reg(r) => ScalarLoc::Reg(r),
                        ValLoc::Word(off) => ScalarLoc::Word(off),
                        other => panic!("unexpected int param loc {other:?}"),
                    };
                    if src != dst {
                        scalar_moves.push((src, dst));
                    }
                }
                Kind::F64 => {
                    let src = place;
                    let dst = match self.frame.loc(v) {
                        ValLoc::Xmm(x) => ScalarLoc::Xmm(x),
                        ValLoc::Word(off) => ScalarLoc::Word(off),
                        other => panic!("unexpected f64 param loc {other:?}"),
                    };
                    if src != dst {
                        scalar_moves.push((src, dst));
                    }
                }
                Kind::Value => {
                    let ScalarLoc::Reg(ptr_reg) = place else {
                        unreachable!("the address of an owned value is in a general register")
                    };
                    match self.frame.loc(v) {
                        ValLoc::BorrowedReg(dst_reg, dst_off) => {
                            if cfg!(debug_assertions) {
                                self.copy_from(ptr_reg, dst_off);
                            }
                            // Dereference into `ptr_reg` itself (each `INT_ARGS[xi]` is used once),
                            // then let parallel GPR moves place it into `dst_reg` safely.
                            self.a.mov_rm(ptr_reg, ptr_reg, PAYLOAD_OFF);
                            if ptr_reg != dst_reg {
                                scalar_moves
                                    .push((ScalarLoc::Reg(ptr_reg), ScalarLoc::Reg(dst_reg)));
                            }
                        }
                        ValLoc::Owned(dst_off) | ValLoc::Borrowed(dst_off) => {
                            self.copy_from(ptr_reg, dst_off);
                            if !self.func.borrows.has(i) {
                                self.a.mov_mi(ptr_reg, TAG_OFF, 0);
                                written_owned.insert(dst_off);
                            }
                        }
                        other => panic!("unexpected value param loc {other:?}"),
                    }
                }
            }
        }
        // Step 2: parallel-move incoming `INT_ARGS` / `F64_ARGS` into param regs/slots.
        self.emit_parallel_scalar_moves(scalar_moves);
        // Then the parameters in memory, which may live in the argument registers read
        // above. `rdi` is one that no value lives in.
        for (i, v, word) in memory {
            let word = (args::INCOMING + 8 * word) as i32;
            match self.frame.loc(v) {
                ValLoc::Unit => unreachable!("a `Unit` is not passed"),
                ValLoc::Reg(r) => self.a.mov_rm(r, RBP, word),
                ValLoc::Xmm(x) => self.a.movsd_xm(x, RBP, word),
                ValLoc::Word(off) => {
                    self.a.mov_rm(RAX, RBP, word);
                    self.a.mov_mr(RSP, off, RAX);
                }
                // The word is the address of the caller's slot, as in a register.
                ValLoc::BorrowedReg(r, off) => {
                    self.a.mov_rm(RDI, RBP, word);
                    if cfg!(debug_assertions) {
                        self.copy_from(RDI, off);
                    }
                    self.a.mov_rm(r, RDI, PAYLOAD_OFF);
                }
                ValLoc::Owned(off) | ValLoc::Borrowed(off) => {
                    self.a.mov_rm(RDI, RBP, word);
                    self.copy_from(RDI, off);
                    if !self.func.borrows.has(i) {
                        self.a.mov_mi(RDI, TAG_OFF, 0);
                        written_owned.insert(off);
                    }
                }
            }
        }
        // Step 3: zero all remaining owned slots (uses only scratch `RDI`, `RCX`).
        if self.frame.total_owned <= 12 {
            for i in 0..self.frame.total_owned {
                let off = (self.frame.owned_base + i * VALUE_SIZE) as i32;
                if !written_owned.contains(&off) {
                    self.a.mov_mi(RSP, off + TAG_OFF, 0);
                }
            }
        } else {
            let mut first_unwritten = 0u32;
            for i in 0..self.frame.total_owned {
                let off = (self.frame.owned_base + i * VALUE_SIZE) as i32;
                if written_owned.contains(&off) {
                    first_unwritten = i + 1;
                }
            }
            for i in 0..first_unwritten {
                let off = (self.frame.owned_base + i * VALUE_SIZE) as i32;
                if !written_owned.contains(&off) {
                    self.a.mov_mi(RSP, off + TAG_OFF, 0);
                }
            }
            let rem = self.frame.total_owned - first_unwritten;
            if rem > 0 {
                let lp = self.a.label();
                self.a.lea(
                    RDI,
                    RSP,
                    (self.frame.owned_base + first_unwritten * VALUE_SIZE) as i32,
                );
                self.a.mov_imm(RCX, rem as u64);
                self.a.bind(lp);
                self.a.mov_mi(RDI, TAG_OFF, 0);
                self.a.add_ri(RDI, VALUE_SIZE as i32);
                self.a.sub_ri(RCX, 1);
                self.a.jcc(Cond::Ne, lp);
            }
        }
    }

    fn hot_list(&self, list: Val) -> Option<LoopList> {
        let lp = self.hot_loop?;
        let &(value, index) = lp.accesses.get(&self.at)?;
        (value == list).then(|| lp.lists[index])
    }

    /// A runtime write can move the allocation. Branch to the original slow
    /// path so the next body entry checks the allocation again.
    fn list_slow_label(&mut self) -> Label {
        if self.hot_loop.is_some() {
            self.list_slow[&self.at]
        } else {
            let slow = self.a.label();
            if !self.frame.list_loops.is_empty() {
                self.list_slow.insert(self.at, slow);
            }
            slow
        }
    }

    /// On inline success the hot copy falls through. If the operation has
    /// no inline case, it must enter the original slow path unconditionally.
    fn emit_list_slow_path(&mut self, slow: Label, done: Label, inline: bool) -> bool {
        if self.hot_loop.is_some() {
            if !inline {
                self.a.jmp(slow);
            }
            self.a.bind(done);
            false
        } else {
            if inline {
                self.a.jmp(done);
            }
            self.a.bind(slow);
            true
        }
    }

    /// Writes the number `v` to the field at `elem_off` of the record at `RDI`. Uses `RAX`.
    fn store_number(&mut self, v: Val, elem_off: i32) {
        match self.func.kind(v) {
            Kind::Unit => {
                self.a.mov_mi(RDI, elem_off + TAG_OFF, 0);
            }
            Kind::Bool => {
                self.load_int(RAX, v);
                self.a.shl_imm(RAX, BOOL_SHIFT);
                self.a.add_ri(RAX, layout::TAG_BOOL as i32);
                self.a.mov_mr(RDI, elem_off + TAG_OFF, RAX);
            }
            Kind::Int(_) => {
                self.a
                    .mov_mi(RDI, elem_off + TAG_OFF, layout::TAG_INT as i32);
                let rv = self.read_int(v, RAX);
                self.a.mov_mr(RDI, elem_off + PAYLOAD_OFF, rv);
            }
            Kind::F64 => {
                self.a
                    .mov_mi(RDI, elem_off + TAG_OFF, layout::TAG_F64 as i32);
                if let ValLoc::Xmm(xv) = self.frame.loc(v) {
                    self.a.movsd_mx(RDI, elem_off + PAYLOAD_OFF, xv);
                } else {
                    self.load_word_bits(RAX, v);
                    self.a.mov_mr(RDI, elem_off + PAYLOAD_OFF, RAX);
                }
            }
            Kind::Value => unreachable!("a number is written"),
        }
    }

    fn list_kind_check(&mut self, list: Val, base: Reg, kind: u8, slow: Label) {
        if let Some(known) = self.hot_list(list) {
            debug_assert_eq!(known.kind, kind);
        } else {
            self.a.movzx8_rm(RAX, base, LIST_KIND_OFF);
            self.a.cmp_ri(RAX, kind as i32);
            self.a.jcc(Cond::Ne, slow);
        }
    }

    fn list_length(&mut self, list: Val, dst: Reg, base: Reg) {
        if let Some(len) = self.hot_list(list).and_then(|l| l.len) {
            self.a.mov_rr(dst, len);
        } else {
            self.a.mov_rm(dst, base, LIST_LEN_OFF);
        }
    }

    fn fact_unique(&self, v: Val) -> bool {
        self.hot_list(v).is_some_and(|l| l.writes)
            || slot_key(self.frame, v)
                .and_then(|k| self.cur_facts.get(&k))
                .is_some_and(|f| f.unique)
    }

    fn fact_inside(&self, v: Val, idx: Val) -> bool {
        slot_key(self.frame, v)
            .and_then(|k| self.cur_facts.get(&k))
            .is_some_and(|f| f.inside.contains(&idx))
    }

    fn fact_taken_values(&self, v: Val) -> Option<Val> {
        slot_key(self.frame, v)
            .and_then(|k| self.cur_facts.get(&k))
            .and_then(|f| f.taken_values)
    }

    fn emit_block(&mut self, bi: usize, entry_override: Option<Target>) {
        self.cur_facts = self.block_facts[bi].clone();
        let b = &self.func.blocks[bi];
        // Check for compare/not + branch fusion when the condition is single-use and last.
        let fused = if entry_override.is_none()
            && let End::Branch { cond, .. } = &b.end
            && self.use_counts[cond.0 as usize] == 1
            && let Some(last) = b.insts.last()
            && last.dst == Some(*cond)
        {
            match &last.op {
                Op::Compare { kind, rel, a, b } => Some(FusedCond::Compare(*kind, *rel, *a, *b)),
                Op::Not { a } => Some(FusedCond::Not(*a)),
                _ => None,
            }
        } else {
            None
        };

        let body_len = if fused.is_some() {
            b.insts.len() - 1
        } else {
            b.insts.len()
        };
        self.frames = Frames::of(self.func, b.inlined);
        for (ii, inst) in b.insts[..body_len].iter().enumerate() {
            self.at = (bi, ii);
            self.emit_inst(inst.dst, &inst.op, inst.span);
            step_slot_facts(&mut self.cur_facts, self.frame, inst.dst, &inst.op);
        }
        if let Some(t) = entry_override {
            self.emit_jump(&t);
            return;
        }
        match &b.end {
            End::Entry { checked, .. } => self.emit_jump(checked),
            End::Jump(t) => self.emit_jump(t),
            End::Branch { cond, then, els } => {
                if !self.jump_needs_moves(els) {
                    let els_lbl = self.block_labels[els.block.0 as usize];
                    match fused {
                        Some(fc) => self.emit_fused_branch_if_false(fc, els_lbl),
                        None => {
                            let rc = self.read_int(*cond, RAX);
                            self.a.test_rr(rc, rc);
                            self.a.jcc(Cond::E, els_lbl);
                        }
                    }
                    self.emit_jump(then);
                } else {
                    let els_lbl = self.a.label();
                    match fused {
                        Some(fc) => self.emit_fused_branch_if_false(fc, els_lbl),
                        None => {
                            let rc = self.read_int(*cond, RAX);
                            self.a.test_rr(rc, rc);
                            self.a.jcc(Cond::E, els_lbl);
                        }
                    }
                    self.emit_jump(then);
                    self.a.bind(els_lbl);
                    self.emit_jump(els);
                }
            }
            End::Return(v) => {
                match self.func.ret {
                    Kind::Unit => {}
                    Kind::Int(_) | Kind::Bool => {
                        self.load_int(RAX, *v);
                    }
                    Kind::F64 => {
                        self.load_f64(XMM0, *v);
                    }
                    Kind::Value => {
                        let dst_ptr_off = self.frame.result_ptr_off.unwrap();
                        let src_off = self.frame.slot_off(*v);
                        self.a.mov_rm(RDI, RSP, dst_ptr_off);
                        self.a.mov_rm(RAX, RSP, src_off + TAG_OFF);
                        self.a.mov_mr(RDI, TAG_OFF, RAX);
                        self.a.mov_rm(RAX, RSP, src_off + PAYLOAD_OFF);
                        self.a.mov_mr(RDI, PAYLOAD_OFF, RAX);
                        if matches!(self.frame.loc(*v), ValLoc::Owned(_)) {
                            self.a.mov_mi(RSP, src_off + TAG_OFF, 0);
                        }
                    }
                }
                self.a.jmp(self.epilogue);
            }
            End::Stop { message, span } => {
                let site = self.site(*span, SiteKind::Stop(message.clone()), 0);
                let stop_lbl = self.a.label();
                self.colds.push(Cold::Stop {
                    label: stop_lbl,
                    site,
                });
                self.a.jmp(stop_lbl);
            }
        }
    }

    fn emit_fused_branch_if_false(&mut self, fc: FusedCond, target: Label) {
        match fc {
            FusedCond::Not(a) => {
                let ra = self.read_int(a, RAX);
                self.a.test_rr(ra, ra);
                self.a.jcc(Cond::Ne, target);
            }
            FusedCond::Compare(kind, rel, a, b) => match kind {
                Kind::Unit => {
                    if !matches!(rel, Rel::Eq) {
                        self.a.jmp(target);
                    }
                }
                Kind::Bool => {
                    let ra = self.read_int(a, RAX);
                    let rb = self.read_int(b, RDX);
                    self.a.cmp_rr(ra, rb);
                    let inv = match rel {
                        Rel::Eq => Cond::Ne,
                        Rel::Ne => Cond::E,
                        _ => unreachable!(),
                    };
                    self.a.jcc(inv, target);
                }
                Kind::Int(ik) => {
                    let ra = self.read_int(a, RAX);
                    if let Some(imm) = self.const_int_i32(b, ik.signed()) {
                        self.a.cmp_ri(ra, imm);
                    } else {
                        let rb = self.read_int(b, RDX);
                        self.a.cmp_rr(ra, rb);
                    }
                    let inv = if ik.signed() {
                        match rel {
                            Rel::Eq => Cond::Ne,
                            Rel::Ne => Cond::E,
                            Rel::Lt => Cond::Ge,
                            Rel::Le => Cond::G,
                            Rel::Gt => Cond::Le,
                            Rel::Ge => Cond::L,
                        }
                    } else {
                        match rel {
                            Rel::Eq => Cond::Ne,
                            Rel::Ne => Cond::E,
                            Rel::Lt => Cond::Ae,
                            Rel::Le => Cond::A,
                            Rel::Gt => Cond::Be,
                            Rel::Ge => Cond::B,
                        }
                    };
                    self.a.jcc(inv, target);
                }
                Kind::F64 => {
                    let xa = self.read_f64(a, XMM0);
                    let xb = self.read_f64(b, XMM1);
                    match rel {
                        Rel::Gt => {
                            self.a.ucomisd(xa, xb);
                            self.a.jcc(Cond::Be, target);
                        }
                        Rel::Ge => {
                            self.a.ucomisd(xa, xb);
                            self.a.jcc(Cond::B, target);
                        }
                        Rel::Lt => {
                            self.a.ucomisd(xb, xa);
                            self.a.jcc(Cond::Be, target);
                        }
                        Rel::Le => {
                            self.a.ucomisd(xb, xa);
                            self.a.jcc(Cond::B, target);
                        }
                        Rel::Eq => {
                            self.a.ucomisd(xa, xb);
                            self.a.jcc(Cond::P, target);
                            self.a.jcc(Cond::Ne, target);
                        }
                        Rel::Ne => {
                            let is_ne = self.a.label();
                            self.a.ucomisd(xa, xb);
                            self.a.jcc(Cond::P, is_ne);
                            self.a.jcc(Cond::E, target);
                            self.a.bind(is_ne);
                        }
                    }
                }
                Kind::Value => unreachable!("Compare on Value"),
            },
        }
    }

    fn jump_needs_moves(&self, t: &Target) -> bool {
        let dst_params = &self.func.blocks[t.block.0 as usize].params;
        for (&src, &dst) in t.args.iter().zip(dst_params) {
            if self.frame.loc(src) != self.frame.loc(dst) {
                return true;
            }
        }
        false
    }

    fn emit_block_body(&mut self, bi: usize) {
        self.cur_facts = self.block_facts[bi].clone();
        let b = &self.func.blocks[bi];
        self.frames = Frames::of(self.func, b.inlined);
        for inst in &b.insts {
            self.emit_inst(inst.dst, &inst.op, inst.span);
            step_slot_facts(&mut self.cur_facts, self.frame, inst.dst, &inst.op);
        }
    }

    /// Parallel move of `target.args` to `target.block`'s parameters, handling cycles safely.
    fn emit_jump(&mut self, t: &Target) {
        let dst_params = &self.func.blocks[t.block.0 as usize].params;
        let mut scalar_moves: Vec<(ScalarLoc, ScalarLoc)> = Vec::new();
        let mut owned_moves: Vec<(i32, i32)> = Vec::new();
        let mut borrow_moves: Vec<(i32, i32)> = Vec::new();
        for (&src, &dst) in t.args.iter().zip(dst_params) {
            match (self.frame.loc(src), self.frame.loc(dst)) {
                (ValLoc::Unit, ValLoc::Unit) => {}
                (ValLoc::Reg(s), ValLoc::Reg(d)) if s != d => {
                    scalar_moves.push((ScalarLoc::Reg(s), ScalarLoc::Reg(d)));
                }
                (ValLoc::Reg(s), ValLoc::Word(d)) => {
                    scalar_moves.push((ScalarLoc::Reg(s), ScalarLoc::Word(d)));
                }
                (ValLoc::Word(s), ValLoc::Reg(d)) => {
                    scalar_moves.push((ScalarLoc::Word(s), ScalarLoc::Reg(d)));
                }
                (ValLoc::Xmm(s), ValLoc::Xmm(d)) if s != d => {
                    scalar_moves.push((ScalarLoc::Xmm(s), ScalarLoc::Xmm(d)));
                }
                (ValLoc::Xmm(s), ValLoc::Word(d)) => {
                    scalar_moves.push((ScalarLoc::Xmm(s), ScalarLoc::Word(d)));
                }
                (ValLoc::Word(s), ValLoc::Xmm(d)) => {
                    scalar_moves.push((ScalarLoc::Word(s), ScalarLoc::Xmm(d)));
                }
                (ValLoc::Word(s), ValLoc::Word(d)) if s != d => {
                    scalar_moves.push((ScalarLoc::Word(s), ScalarLoc::Word(d)));
                }
                (ValLoc::Owned(s), ValLoc::Owned(d)) if s != d => {
                    owned_moves.push((s, d));
                }
                (ValLoc::Borrowed(s), ValLoc::Borrowed(d))
                | (ValLoc::Owned(s), ValLoc::Borrowed(d))
                    if s != d =>
                {
                    borrow_moves.push((s, d));
                }
                (ValLoc::BorrowedReg(s, s_off), ValLoc::BorrowedReg(d, d_off)) => {
                    if s != d {
                        scalar_moves.push((ScalarLoc::Reg(s), ScalarLoc::Reg(d)));
                    }
                    #[cfg(debug_assertions)]
                    if s_off != d_off {
                        borrow_moves.push((s_off, d_off));
                    }
                    let _ = (s_off, d_off);
                }
                (ValLoc::Borrowed(s), ValLoc::BorrowedReg(d, d_off))
                | (ValLoc::Owned(s), ValLoc::BorrowedReg(d, d_off)) => {
                    scalar_moves.push((ScalarLoc::Word(s + PAYLOAD_OFF), ScalarLoc::Reg(d)));
                    #[cfg(debug_assertions)]
                    if s != d_off {
                        borrow_moves.push((s, d_off));
                    }
                    let _ = d_off;
                }
                (a, b) if a == b => {}
                (a, b) => panic!("incompatible jump move {a:?} -> {b:?}"),
            }
        }
        self.emit_parallel_scalar_moves(scalar_moves);
        self.emit_parallel_slot_moves(owned_moves, true, self.frame.cycle_owned_off);
        self.emit_parallel_slot_moves(borrow_moves, false, self.frame.cycle_borrow_off);
        self.a.jmp(self.block_labels[t.block.0 as usize]);
    }

    fn emit_scalar_move(&mut self, src: ScalarLoc, dst: ScalarLoc) {
        match (src, dst) {
            (ScalarLoc::Reg(s), ScalarLoc::Reg(d)) => self.a.mov_rr(d, s),
            (ScalarLoc::Reg(s), ScalarLoc::Word(d)) => self.a.mov_mr(RSP, d, s),
            (ScalarLoc::Word(s), ScalarLoc::Reg(d)) => self.a.mov_rm(d, RSP, s),
            (ScalarLoc::Xmm(s), ScalarLoc::Xmm(d)) => self.a.movsd_xx(d, s),
            (ScalarLoc::Xmm(s), ScalarLoc::Word(d)) => self.a.movsd_mx(RSP, d, s),
            (ScalarLoc::Word(s), ScalarLoc::Xmm(d)) => self.a.movsd_xm(d, RSP, s),
            (ScalarLoc::Reg(s), ScalarLoc::Xmm(d)) => self.a.movq_xr(d, s),
            (ScalarLoc::Xmm(s), ScalarLoc::Reg(d)) => self.a.movq_rx(d, s),
            (ScalarLoc::Word(s), ScalarLoc::Word(d)) => {
                self.a.mov_rm(RAX, RSP, s);
                self.a.mov_mr(RSP, d, RAX);
            }
        }
    }

    // Integer and F64 values share spill slots. Order all scalar moves together.
    fn emit_parallel_scalar_moves(&mut self, mut moves: Vec<(ScalarLoc, ScalarLoc)>) {
        let scratch = ScalarLoc::Word(self.frame.cycle_word_off);
        while !moves.is_empty() {
            if let Some(pos) = moves
                .iter()
                .position(|&(_, d)| !moves.iter().any(|&(s, _)| s == d))
            {
                let (s, d) = moves.swap_remove(pos);
                self.emit_scalar_move(s, d);
            } else {
                let (_, d) = moves[0];
                self.emit_scalar_move(d, scratch);
                for m in &mut moves {
                    if m.0 == d {
                        m.0 = scratch;
                    }
                }
            }
        }
    }

    fn emit_parallel_slot_moves(
        &mut self,
        mut moves: Vec<(i32, i32)>,
        clear_src: bool,
        scratch: i32,
    ) {
        while !moves.is_empty() {
            if let Some(pos) = moves
                .iter()
                .position(|&(_, d)| !moves.iter().any(|&(s, _)| s == d))
            {
                let (s, d) = moves.swap_remove(pos);
                self.copy_slot(s, d, clear_src);
            } else {
                let (_, d) = moves[0];
                self.copy_slot(d, scratch, clear_src);
                for m in &mut moves {
                    if m.0 == d {
                        m.0 = scratch;
                    }
                }
            }
        }
    }

    /// Copies the 16 bytes at the address in `from` to the slot at `rsp + to`.
    fn copy_from(&mut self, from: Reg, to: i32) {
        self.a.mov_rm(RAX, from, TAG_OFF);
        self.a.mov_mr(RSP, to + TAG_OFF, RAX);
        self.a.mov_rm(RAX, from, PAYLOAD_OFF);
        self.a.mov_mr(RSP, to + PAYLOAD_OFF, RAX);
    }

    fn copy_slot(&mut self, src_off: i32, dst_off: i32, clear_src: bool) {
        if src_off == dst_off {
            return;
        }
        self.a.mov_rm(RAX, RSP, src_off + TAG_OFF);
        self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
        self.a.mov_rm(RAX, RSP, src_off + PAYLOAD_OFF);
        self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
        if clear_src {
            self.a.mov_mi(RSP, src_off + TAG_OFF, 0);
        }
    }

    /// Boxes `v` (any kind) into `[rsp + dst_off]`; if `v` is `Kind::Value`, moves it when
    /// `take_owned` is true or copies it (via inline/runtime dup) when `take_owned` is false.
    fn put_boxed(&mut self, v: Val, dst_off: i32, take_owned: bool) {
        match self.func.kinds[v.0 as usize] {
            Kind::Unit => {
                self.a.mov_mi(RSP, dst_off + TAG_OFF, 0);
            }
            Kind::Bool => {
                self.load_int(RAX, v);
                self.a.shl_imm(RAX, BOOL_SHIFT);
                self.a.add_ri(RAX, layout::TAG_BOOL as i32);
                self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
            }
            Kind::Int(_) => {
                self.a
                    .mov_mi(RSP, dst_off + TAG_OFF, layout::TAG_INT as i32);
                self.load_int(RAX, v);
                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
            }
            Kind::F64 => {
                self.a
                    .mov_mi(RSP, dst_off + TAG_OFF, layout::TAG_F64 as i32);
                self.load_word_bits(RAX, v);
                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
            }
            Kind::Value => {
                let src_off = self.frame.slot_off(v);
                if take_owned && matches!(self.frame.loc(v), ValLoc::Owned(_)) {
                    self.copy_slot(src_off, dst_off, true);
                } else {
                    self.emit_dup(src_off, dst_off);
                }
            }
        }
    }

    fn overflow_label(&mut self) -> Label {
        match self.overflow {
            Some(l) => l,
            None => {
                let l = self.a.label();
                self.overflow = Some(l);
                l
            }
        }
    }

    /// Branches to `slow` when the count in `RAX` says that some thread has a loan of the
    /// value (`crate::loan`): the runtime then changes this thread's loan and not the
    /// count, which other threads change too. Clobbers `RAX`.
    fn emit_lent(&mut self, slow: Label) {
        self.a.shr_imm(RAX, crate::loan::BATCH_SHIFT as u8);
        self.a.jcc(Cond::Ne, slow);
    }

    /// Inline atomic refcount increment for a `Value` whose tag word is in `RDX` and
    /// payload word is in `RSI`. Preserves `RDX` and `RSI`; clobbers `RAX` and `RCX`.
    /// Branches to `slow` untouched for `Map`, `Func`, `Handle`, and `Bytes`.
    fn emit_count_up(&mut self, slow: Label) {
        let done = self.a.label();
        let add = self.a.label();
        let check_list = self.a.label();
        self.a.movzx8_rr(RAX, RDX);
        self.a.cmp_ri(RAX, PLAIN_TAG as i32);
        self.a.jcc(Cond::Be, done);
        self.a.cmp_ri(RAX, layout::TAG_VARIANT as i32);
        self.a.jcc(Cond::B, add);
        self.a.jcc(Cond::A, check_list);
        // TAG_VARIANT: payload == 0 means no fields allocation.
        self.a.test_rr(RSI, RSI);
        self.a.jcc(Cond::E, done);
        self.a.jmp(add);

        self.a.bind(check_list);
        self.a.cmp_ri(RAX, layout::TAG_LIST as i32);
        self.a.jcc(Cond::Ne, slow);
        self.a.movzx8_rm(RAX, RSI, LIST_KIND_OFF);
        self.a.cmp_ri(RAX, layout::KIND_EMPTY as i32);
        self.a.jcc(Cond::E, done);

        self.a.bind(add);
        if self.link.lends {
            self.a.mov_rm(RAX, RSI, 0);
            self.emit_lent(slow);
        }
        self.a.mov_imm(RCX, 1);
        self.a.lock_xadd_mr(RSI, 0, RCX);
        self.a.test_rr(RCX, RCX);
        let ov = self.overflow_label();
        self.a.jcc(Cond::L, ov);
        self.a.bind(done);
    }

    /// Inline atomic refcount decrement for `[rsp + slot_off]`. On inline success writes
    /// `Unit` (`0`) to the slot. Branches to `slow` with the slot unchanged for count == 1,
    /// `Map`, `Func`, `Handle`, and `Bytes`. Clobbers `RAX`, `RCX`, `RDI`.
    fn emit_count_down(&mut self, slot_off: i32, slow: Label) {
        let unit = self.a.label();
        let sub = self.a.label();
        let check_list = self.a.label();
        let retry = self.a.label();
        self.a.movzx8_rm(RAX, RSP, slot_off + TAG_OFF);
        self.a.cmp_ri(RAX, PLAIN_TAG as i32);
        self.a.jcc(Cond::Be, unit);
        self.a.mov_rm(RDI, RSP, slot_off + PAYLOAD_OFF);
        self.a.cmp_ri(RAX, layout::TAG_VARIANT as i32);
        self.a.jcc(Cond::B, sub);
        self.a.jcc(Cond::A, check_list);
        // TAG_VARIANT: payload == 0 has no allocation.
        self.a.test_rr(RDI, RDI);
        self.a.jcc(Cond::E, unit);
        self.a.jmp(sub);

        self.a.bind(check_list);
        self.a.cmp_ri(RAX, layout::TAG_LIST as i32);
        self.a.jcc(Cond::Ne, slow);
        self.a.movzx8_rm(RAX, RDI, LIST_KIND_OFF);
        self.a.cmp_ri(RAX, layout::KIND_EMPTY as i32);
        self.a.jcc(Cond::E, unit);

        self.a.bind(sub);
        self.a.mov_rm(RAX, RDI, 0);
        self.a.bind(retry);
        self.a.cmp_ri(RAX, 1);
        self.a.jcc(Cond::E, slow);
        let lends = self.link.lends;
        if lends {
            self.a.mov_rr(RCX, RAX);
            self.emit_lent(slow);
            self.a.mov_rr(RAX, RCX);
        }
        self.a.lea(RCX, RAX, -1);
        self.a.lock_cmpxchg_mr(RDI, 0, RCX);
        self.a.jcc(Cond::Ne, if lends { slow } else { retry });

        self.a.bind(unit);
        self.a.mov_mi(RSP, slot_off + TAG_OFF, 0);
    }

    /// Duplicates `Value` from `[rsp + src_off]` into `[rsp + dst_off]` (inline atomic
    /// refcount for plain/text/record/variant/list, `rt_dup` for map/func/handle/bytes).
    fn emit_dup(&mut self, src_off: i32, dst_off: i32) {
        self.debug_check_count(src_off);
        let slow = self.a.label();
        let done = self.a.label();
        self.a.mov_rm(RDX, RSP, src_off + TAG_OFF);
        self.a.mov_rm(RSI, RSP, src_off + PAYLOAD_OFF);
        self.emit_count_up(slow);
        self.a.mov_mr(RSP, dst_off + TAG_OFF, RDX);
        self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RSI);
        self.a.jmp(done);

        self.a.bind(slow);
        self.emit_save_caller_regs();
        self.a.mov_rr(RDI, CX);
        self.a.lea(RSI, RSP, src_off);
        self.a.lea(RDX, RSP, dst_off);
        self.a.mov_imm(RAX, typed_rt::dup_address());
        self.a.call_r(RAX);
        self.a.test_rr(RAX, RAX);
        self.a.jcc(Cond::Ne, self.stop_epilogue);
        self.emit_restore_caller_regs();

        self.a.bind(done);
    }

    /// Drops `Value` at `[rsp + slot_off]` (inline atomic refcount while count > 1,
    /// `rt_drop` for last reference or map/func/handle/bytes).
    fn emit_drop(&mut self, slot_off: i32) {
        self.debug_check_count(slot_off);
        let slow = self.a.label();
        let done = self.a.label();
        self.emit_count_down(slot_off, slow);
        self.a.jmp(done);

        self.a.bind(slow);
        self.emit_save_caller_regs();
        self.a.mov_rr(RDI, CX);
        self.a.lea(RSI, RSP, slot_off);
        self.a.mov_imm(RAX, typed_rt::drop_address());
        self.a.call_r(RAX);
        self.a.test_rr(RAX, RAX);
        self.a.jcc(Cond::Ne, self.stop_epilogue);
        self.emit_restore_caller_regs();

        self.a.bind(done);
    }

    fn emit_stop_branch(
        &mut self,
        cond: Cond,
        span: crate::span::Span,
        kind: SiteKind,
        flagged: u16,
    ) {
        let site = self.site(span, kind, flagged);
        let lbl = self.a.label();
        self.colds.push(Cold::Stop { label: lbl, site });
        self.a.jcc(cond, lbl);
    }

    fn emit_inst(&mut self, dst: Option<Val>, op: &Op, span: crate::span::Span) {
        match op {
            Op::Const(c) => {
                let d = dst.unwrap();
                if self.use_counts[d.0 as usize] == 0 {
                    return;
                }
                match *c {
                    Const::Unit => {}
                    Const::Bool(b) => match self.frame.loc(d) {
                        ValLoc::Reg(r) => self.a.mov_imm(r, b as u64),
                        ValLoc::Word(off) => self.a.mov_mi(RSP, off, b as i32),
                        other => panic!("unexpected bool loc {other:?}"),
                    },
                    Const::Int(n) => match self.frame.loc(d) {
                        ValLoc::Reg(r) => self.a.mov_imm(r, n as u64),
                        ValLoc::Word(off) => {
                            if let Ok(imm) = i32::try_from(n) {
                                self.a.mov_mi(RSP, off, imm);
                            } else {
                                self.a.mov_imm(RAX, n as u64);
                                self.a.mov_mr(RSP, off, RAX);
                            }
                        }
                        other => panic!("unexpected int loc {other:?}"),
                    },
                    Const::F64(x) => {
                        self.a.mov_imm(RAX, x.to_bits());
                        self.store_word_bits(d, RAX);
                    }
                }
            }
            Op::IntArith {
                kind,
                op,
                a,
                b,
                proved,
            } => self.emit_int_arith(dst.unwrap(), *kind, *op, *a, *b, *proved, span),
            Op::IntBit {
                kind,
                op,
                a,
                b,
                proved,
            } => self.emit_int_bit(dst.unwrap(), *kind, *op, *a, *b, *proved, span),
            Op::IntNot { kind, a } => {
                let d = dst.unwrap();
                self.load_int(RAX, *a);
                self.a.not(RAX);
                self.mask_int(*kind, RAX);
                self.store_int(d, RAX);
            }
            Op::IntNeg { kind, a, proved } => {
                let d = dst.unwrap();
                let check = self.audit || !*proved;
                let flagged = stops::audit::flags(op);
                self.load_int(RAX, *a);
                if check {
                    self.a.mov_mr(CX, cx_off(OPERANDS), RAX);
                }
                match *kind {
                    IntKind::I64 => {
                        self.a.neg(RAX);
                        if check {
                            self.emit_stop_branch(Cond::O, span, SiteKind::Neg(*kind), flagged);
                        }
                    }
                    IntKind::I32 => {
                        self.a.neg(RAX);
                        if check {
                            // Overflow iff original was i32::MIN (negated is 0x8000_0000).
                            self.a.mov_rr(RDX, RAX);
                            self.a.movsxd(RDX, RDX);
                            self.a.cmp_rr(RAX, RDX);
                            self.emit_stop_branch(Cond::Ne, span, SiteKind::Neg(*kind), flagged);
                        } else {
                            self.a.movsxd(RAX, RAX);
                        }
                    }
                    _ => unreachable!("IntNeg on unsigned kind"),
                }
                self.store_int(d, RAX);
            }
            Op::F64Arith { op, a, b } => {
                let d = dst.unwrap();
                if *op == Arith::Rem {
                    self.load_f64(XMM0, *a);
                    self.load_f64(XMM1, *b);
                    self.a.mov_imm(RAX, typed_rt::f64_rem_address());
                    self.a.call_r(RAX);
                    self.store_f64(d, XMM0);
                } else {
                    let dst_xmm = match self.frame.loc(d) {
                        ValLoc::Xmm(xd) if self.frame.loc(*b) != ValLoc::Xmm(xd) => Some(xd),
                        _ => None,
                    };
                    let target = dst_xmm.unwrap_or(XMM0);
                    self.load_f64(target, *a);
                    let rb = self.read_f64(*b, XMM1);
                    match *op {
                        Arith::Add => self.a.addsd(target, rb),
                        Arith::Sub => self.a.subsd(target, rb),
                        Arith::Mul => self.a.mulsd(target, rb),
                        Arith::Div => self.a.divsd(target, rb),
                        Arith::Rem => unreachable!(),
                    }
                    if dst_xmm.is_none() {
                        self.store_f64(d, target);
                    }
                }
            }
            Op::F64Neg { a } => {
                let d = dst.unwrap();
                self.load_word_bits(RAX, *a);
                self.a.mov_imm(RDX, 0x8000_0000_0000_0000);
                self.a.xor_rr(RAX, RDX);
                self.store_word_bits(d, RAX);
            }
            Op::Compare { kind, rel, a, b } => {
                self.emit_compare(dst.unwrap(), *kind, *rel, *a, *b);
            }
            Op::Not { a } => {
                let d = dst.unwrap();
                self.load_int(RAX, *a);
                self.a.xor_ri(RAX, 1);
                self.store_int(d, RAX);
            }
            Op::Step => {
                let site = self.site(span, SiteKind::Steps, 0);
                let cold = self.a.label();
                let resume = self.a.label();
                self.colds.push(Cold::Steps {
                    label: cold,
                    site,
                    resume,
                });
                self.a.test_rr(STEPS, STEPS);
                self.a.jcc(Cond::E, cold);
                self.a.sub_ri(STEPS, 1);
                self.a.bind(resume);
            }
            Op::Check {
                cond,
                message,
                proved,
            } => {
                if !*proved || self.audit {
                    let flagged = stops::audit::flags(op);
                    let rc = self.read_int(*cond, RAX);
                    self.a.test_rr(rc, rc);
                    self.emit_stop_branch(Cond::E, span, SiteKind::Check(message.clone()), flagged);
                }
            }
            Op::Call {
                func,
                args,
                borrows,
                proved,
            } => {
                let count_entry = !self.numbers && self.number_set.contains(func);
                self.emit_direct_call(dst, args, *borrows, span, count_entry, |a, link| {
                    link.call(a, *func, *proved)
                });
            }
            Op::CallLambda {
                index,
                args,
                borrows,
            } => {
                let key = (self.func.symbol, Some(*index));
                self.emit_direct_call(dst, args, *borrows, span, false, |a, link| {
                    link.call_key(a, key)
                });
            }
            Op::Enter(body) => {
                self.a.test_rr(CALLS, CALLS);
                self.emit_stop_branch(Cond::E, span, SiteKind::Nesting, 0);
                self.a.sub_ri(CALLS, 1);
                self.frames = Frames::of(self.func, *body);
            }
            Op::Leave(_) => {
                self.a.add_ri(CALLS, 1);
                self.frames = Frames::of(self.func, self.func.context_after(0, op));
            }
            Op::CallBuiltin { builtin, args } => {
                self.emit_builtin(dst.unwrap(), *builtin, args, span);
            }
            Op::CallExtern {
                func,
                types,
                args,
                builtin,
                borrows,
            } => {
                self.emit_call_extern(dst, *func, types, args, *builtin, *borrows, span);
            }
            Op::ConstValue(i) => {
                let d = dst.unwrap();
                let v = self.func.values[*i as usize].clone();
                if let ValLoc::Borrowed(off) = self.frame.loc(d) {
                    // Read in place (`Func::constants_in_place`): the 16 bytes, with no
                    // reference added. The batch's table keeps the constant while the code
                    // is mapped.
                    let (tag, payload) = (v.constant_words())
                        .expect("a constant read in place is a text or a `Bytes`");
                    self.const_value_index(v);
                    self.a.mov_imm(RAX, tag);
                    self.a.mov_mr(RSP, off + layout::TAG as i32, RAX);
                    self.a.mov_imm(RAX, payload);
                    self.a.mov_mr(RSP, off + layout::PAYLOAD as i32, RAX);
                    return;
                }
                let idx = self.const_value_index(v);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, idx);
                self.a.lea(RDX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::const_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::Dup { a } => {
                let d = dst.unwrap();
                self.emit_dup(self.frame.slot_off(*a), self.frame.slot_off(d));
            }
            // A constant read in place, which has no reference of its own.
            Op::Drop { a } if matches!(self.frame.loc(*a), ValLoc::Borrowed(_)) => {}
            Op::Drop { a } => {
                self.emit_drop(self.frame.slot_off(*a));
            }
            Op::Box { a } => {
                let d = dst.unwrap();
                self.put_boxed(*a, self.frame.slot_off(d), true);
            }
            Op::Unbox { a, kind } => {
                let d = dst.unwrap();
                let src_off = self.frame.slot_off(*a);
                match *kind {
                    Kind::Unit => {}
                    Kind::Bool => {
                        self.a.movzx8_rm(RAX, RSP, src_off + BOOL_OFF);
                        self.store_int(d, RAX);
                    }
                    Kind::Int(_) | Kind::F64 => {
                        self.a.mov_rm(RAX, RSP, src_off + PAYLOAD_OFF);
                        self.store_word_bits(d, RAX);
                    }
                    Kind::Value => unreachable!("Unbox to Value"),
                }
                if matches!(self.frame.loc(*a), ValLoc::Owned(_)) {
                    self.a.mov_mi(RSP, src_off + TAG_OFF, 0);
                }
            }
            Op::MakeList { items } => {
                let d = dst.unwrap();
                for (i, &it) in items.iter().enumerate() {
                    self.put_boxed(it, self.frame.arg_off(i as u32), true);
                }
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.arg_off(0));
                self.a.mov_imm(RDX, items.len() as u64);
                self.a.lea(RCX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::make_list_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::Index { list, index } => {
                let d = dst.unwrap();
                let dst_off = self.frame.slot_off(d);
                let known_inside = self.fact_inside(*list, *index);
                let slow = self.list_slow_label();
                let done = self.a.label();
                // Fast path: `KIND_VALUES` list and unsigned `index < len`.
                self.load_payload_into(RDI, *list);
                self.list_kind_check(*list, RDI, layout::KIND_VALUES, slow);
                self.load_int(RSI, *index);
                if !known_inside {
                    self.list_length(*list, RDX, RDI);
                    self.a.cmp_rr(RSI, RDX);
                    self.a.jcc(Cond::Ae, slow);
                }
                self.debug_check_list(*list, typed_rt::ListAccess::Get, layout::KIND_VALUES, true);
                self.a.shl_imm(RSI, 4);
                self.a.add_rr(RDI, RSI);
                self.a.mov_rm(RDX, RDI, LIST_DATA_OFF + TAG_OFF);
                self.a.mov_rm(RSI, RDI, LIST_DATA_OFF + PAYLOAD_OFF);
                self.emit_count_up(slow);
                self.a.mov_mr(RSP, dst_off + TAG_OFF, RDX);
                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RSI);

                if !self.emit_list_slow_path(slow, done, true) {
                    return;
                }
                let site = self.site(span, SiteKind::Index, 0);
                self.emit_save_caller_regs();
                let list_off = self.materialize_list_slot(*list);
                self.load_int(RCX, *index);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, list_off);
                self.a.lea(R8, RSP, dst_off);
                self.a.mov_imm(RAX, typed_rt::index_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.emit_restore_caller_regs();
                self.a.bind(done);
            }
            Op::BytesGet { bytes, index } => {
                let d = dst.unwrap();
                let base = self.load_payload_ptr(RDI, *bytes); // Items header ptr
                self.a.mov_rm(RDX, base, LIST_LEN_OFF); // len
                self.load_int(RSI, *index); // index
                self.a.mov_mr(CX, cx_off(OPERANDS), RSI);
                self.a.mov_mr(CX, cx_off(OPERANDS + 1), RDX);
                self.a.cmp_rr(RSI, RDX);
                self.emit_stop_branch(Cond::Ae, span, SiteKind::BytesIndex, 0);
                self.a.movzx8_rm_sib(RAX, base, RSI, 0, LIST_DATA_OFF);
                self.store_int(d, RAX);
            }
            Op::BytesRead {
                bytes,
                at,
                width,
                big,
            } => {
                let d = dst.unwrap();
                let w = width.bytes() as i32;
                let base = self.load_payload_ptr(RDI, *bytes);
                self.a.mov_rm(RDX, base, LIST_LEN_OFF); // len
                self.load_int(RSI, *at); // at
                self.a.mov_mr(CX, cx_off(OPERANDS), RSI);
                self.a.mov_mr(CX, cx_off(OPERANDS + 1), RDX);
                let stop_lbl = self.a.label();
                let site = self.site(span, SiteKind::BytesRead(*width, *big), 0);
                self.colds.push(Cold::Stop {
                    label: stop_lbl,
                    site,
                });
                // Check `len >= w` and unsigned `at <= len - w`.
                self.a.sub_ri(RDX, w);
                self.a.jcc(Cond::B, stop_lbl);
                self.a.cmp_rr(RSI, RDX);
                self.a.jcc(Cond::A, stop_lbl);
                match width.bytes() {
                    2 => {
                        self.a.movzx16_rm_sib(RAX, base, RSI, 0, LIST_DATA_OFF);
                        if *big {
                            self.a.bswap16(RAX);
                        }
                    }
                    4 => {
                        self.a.mov32_rm_sib(RAX, base, RSI, 0, LIST_DATA_OFF);
                        if *big {
                            self.a.bswap32(RAX);
                        }
                    }
                    8 => {
                        self.a.mov_rm_sib(RAX, base, RSI, 0, LIST_DATA_OFF);
                        if *big {
                            self.a.bswap64(RAX);
                        }
                    }
                    _ => unreachable!(),
                }
                self.store_int(d, RAX);
            }
            Op::BytesPush { bytes, byte } => {
                let d = dst.unwrap();
                let site = self.site(span, SiteKind::Frame, 0);
                self.load_int(RCX, *byte);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(*bytes));
                self.a.lea(R8, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::bytes_push_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::ListLen { list } | Op::BytesLen { bytes: list } => {
                let d = dst.unwrap();
                self.debug_check_list(*list, typed_rt::ListAccess::Len, 0, false);
                let base = self.load_payload_ptr(RAX, *list);
                self.list_length(*list, RAX, base);
                self.store_int(d, RAX);
            }
            Op::ListGet { list, index } => {
                let d = dst.unwrap();
                let dk = self.func.kind(d);
                let known_inside = self.fact_inside(*list, *index);
                let slow = self.list_slow_label();
                let done = self.a.label();
                let flat_kind = list_kind(dk).filter(|&kind| kind != layout::KIND_VALUES);
                if let Some(kind_byte) = flat_kind {
                    let base = self.load_payload_ptr(RDI, *list);
                    self.list_kind_check(*list, base, kind_byte, slow);
                    self.load_int(RSI, *index);
                    if !known_inside {
                        self.list_length(*list, RDX, base);
                        self.a.cmp_rr(RSI, RDX);
                        self.a.jcc(Cond::Ae, slow);
                    }
                    self.debug_check_list(*list, typed_rt::ListAccess::Get, kind_byte, true);
                    if kind_byte == layout::KIND_BOOLS {
                        self.a.movzx8_rm_sib(RAX, base, RSI, 0, LIST_DATA_OFF);
                    } else {
                        self.a.mov_rm_sib(RAX, base, RSI, 3, LIST_DATA_OFF);
                    }
                    self.store_word_bits(d, RAX);
                }

                if !self.emit_list_slow_path(slow, done, flat_kind.is_some()) {
                    return;
                }
                let site = self.site(span, SiteKind::Index, 0);
                self.emit_save_caller_regs();
                let list_off = self.materialize_list_slot(*list);
                self.load_int(RCX, *index);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, list_off);
                self.a.mov_imm(RAX, typed_rt::list_get_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.emit_restore_caller_regs();
                // `Out { status: rax, value: rdx }`.
                self.store_word_bits(d, RDX);
                self.a.bind(done);
            }
            Op::ListSet { list, index, value } => {
                let d = dst.unwrap();
                let vk = self.func.kind(*value);
                let list_off = self.frame.slot_off(*list);
                let dst_off = self.frame.slot_off(d);
                let slow = self.list_slow_label();
                let done = self.a.label();
                let inline_kind = list_kind(vk).filter(|_| {
                    vk != Kind::Value || matches!(self.frame.loc(*value), ValLoc::Owned(_))
                });
                if let Some(kind_byte) = inline_kind {
                    let known_unique = self.fact_unique(*list);
                    let known_inside = self.fact_inside(*list, *index);
                    self.load_payload_into(RDI, *list);
                    self.list_kind_check(*list, RDI, kind_byte, slow);
                    if !known_unique {
                        self.a.mov_rm(RAX, RDI, LIST_COUNT_OFF);
                        self.a.cmp_ri(RAX, 1);
                        self.a.jcc(Cond::Ne, slow);
                    }
                    self.load_int(RSI, *index);
                    if !known_inside {
                        self.list_length(*list, RDX, RDI);
                        self.a.cmp_rr(RSI, RDX);
                        self.a.jcc(Cond::Ae, slow);
                    }
                    self.debug_check_list(*list, typed_rt::ListAccess::Set, kind_byte, true);
                    match kind_byte {
                        layout::KIND_INTS | layout::KIND_F64S => {
                            self.load_word_bits(RAX, *value);
                            self.a.mov_mr_sib(RDI, RSI, 3, LIST_DATA_OFF, RAX);
                            self.copy_slot(list_off, dst_off, true);
                        }
                        layout::KIND_BOOLS => {
                            self.load_int(RAX, *value);
                            self.a.mov8_mr_sib(RDI, RSI, 0, LIST_DATA_OFF, RAX);
                            self.copy_slot(list_off, dst_off, true);
                        }
                        layout::KIND_VALUES => {
                            let val_off = self.frame.slot_off(*value);
                            let tmp_off = self.frame.arg_off(0);
                            self.a.shl_imm(RSI, 4);
                            self.a.add_rr(RDI, RSI);
                            // Save old element into `arg_off(0)` for drop after write.
                            self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + TAG_OFF);
                            self.a.mov_mr(RSP, tmp_off + TAG_OFF, RAX);
                            self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + PAYLOAD_OFF);
                            self.a.mov_mr(RSP, tmp_off + PAYLOAD_OFF, RAX);
                            // Move new owned value into list element.
                            self.a.mov_rm(RAX, RSP, val_off + TAG_OFF);
                            self.a.mov_mr(RDI, LIST_DATA_OFF + TAG_OFF, RAX);
                            self.a.mov_rm(RAX, RSP, val_off + PAYLOAD_OFF);
                            self.a.mov_mr(RDI, LIST_DATA_OFF + PAYLOAD_OFF, RAX);
                            self.a.mov_mi(RSP, val_off + TAG_OFF, 0);
                            self.copy_slot(list_off, dst_off, true);
                            self.emit_drop(tmp_off);
                        }
                        _ => unreachable!(),
                    }
                }

                if !self.emit_list_slow_path(slow, done, inline_kind.is_some()) {
                    return;
                }
                let site = self.site(span, SiteKind::ListSet, 0);
                let item_off = if vk == Kind::Value {
                    self.frame.slot_off(*value)
                } else {
                    let off = self.frame.arg_off(0);
                    self.put_boxed(*value, off, true);
                    off
                };
                self.emit_save_caller_regs();
                self.load_int(RCX, *index);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, list_off);
                self.a.lea(R8, RSP, item_off);
                self.a.lea(R9, RSP, dst_off);
                self.a.mov_imm(RAX, typed_rt::list_set_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.emit_restore_caller_regs();
                self.a.bind(done);
            }
            Op::ListPush { list, value } => {
                let d = dst.unwrap();
                let vk = self.func.kind(*value);
                let list_off = self.frame.slot_off(*list);
                let dst_off = self.frame.slot_off(d);
                let slow = self.list_slow_label();
                let done = self.a.label();
                let inline_kind = list_kind(vk).filter(|_| {
                    vk != Kind::Value || matches!(self.frame.loc(*value), ValLoc::Owned(_))
                });
                if let Some(kind_byte) = inline_kind {
                    let known_unique = self.fact_unique(*list);
                    self.load_payload_into(RDI, *list);
                    self.list_kind_check(*list, RDI, kind_byte, slow);
                    if !known_unique {
                        self.a.mov_rm(RAX, RDI, LIST_COUNT_OFF);
                        self.a.cmp_ri(RAX, 1);
                        self.a.jcc(Cond::Ne, slow);
                    }
                    self.a.mov_rm(RSI, RDI, LIST_LEN_OFF);
                    self.a.mov_rm(RDX, RDI, LIST_CAP_OFF);
                    self.a.cmp_rr(RSI, RDX);
                    self.a.jcc(Cond::Ae, slow);
                    self.debug_check_list(*list, typed_rt::ListAccess::Push, kind_byte, false);
                    match kind_byte {
                        layout::KIND_INTS | layout::KIND_F64S => {
                            self.load_word_bits(RAX, *value);
                            self.a.mov_mr_sib(RDI, RSI, 3, LIST_DATA_OFF, RAX);
                        }
                        layout::KIND_BOOLS => {
                            self.load_int(RAX, *value);
                            self.a.mov8_mr_sib(RDI, RSI, 0, LIST_DATA_OFF, RAX);
                        }
                        layout::KIND_VALUES => {
                            let val_off = self.frame.slot_off(*value);
                            self.a.mov_rr(RCX, RSI);
                            self.a.shl_imm(RCX, 4);
                            self.a.add_rr(RCX, RDI);
                            self.a.mov_rm(RAX, RSP, val_off + TAG_OFF);
                            self.a.mov_mr(RCX, LIST_DATA_OFF + TAG_OFF, RAX);
                            self.a.mov_rm(RAX, RSP, val_off + PAYLOAD_OFF);
                            self.a.mov_mr(RCX, LIST_DATA_OFF + PAYLOAD_OFF, RAX);
                            self.a.mov_mi(RSP, val_off + TAG_OFF, 0);
                        }
                        _ => unreachable!(),
                    }
                    self.a.add_ri(RSI, 1);
                    self.a.mov_mr(RDI, LIST_LEN_OFF, RSI);
                    self.copy_slot(list_off, dst_off, true);
                }

                if !self.emit_list_slow_path(slow, done, inline_kind.is_some()) {
                    return;
                }
                let item_off = if vk == Kind::Value {
                    self.frame.slot_off(*value)
                } else {
                    let off = self.frame.arg_off(0);
                    self.put_boxed(*value, off, true);
                    off
                };
                self.emit_save_caller_regs();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, list_off);
                self.a.lea(RDX, RSP, item_off);
                self.a.lea(RCX, RSP, dst_off);
                self.a.mov_imm(RAX, typed_rt::list_push_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.emit_restore_caller_regs();
                self.a.bind(done);
            }
            Op::Concat { a, b } => {
                let d = dst.unwrap();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.slot_off(*a));
                self.a.lea(RDX, RSP, self.frame.slot_off(*b));
                self.a.lea(RCX, RSP, self.frame.slot_off(d));
                let (block, at) = self.at;
                // In a borrowed slot the text has another holder.
                let borrowed = matches!(self.frame.loc(*a), ValLoc::Borrowed(_));
                let appends = !borrowed && self.func.drops_next(block, at, *a);
                self.a.mov_imm(
                    RAX,
                    if appends {
                        typed_rt::append_address()
                    } else {
                        typed_rt::concat_address()
                    },
                );
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::CompareText { rel, a, b } => {
                let d = dst.unwrap();
                let rel_idx = typed_rt::RELS.iter().position(|r| r == rel).unwrap() as u64;
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, rel_idx);
                self.a.lea(RDX, RSP, self.frame.slot_off(*a));
                self.a.lea(RCX, RSP, self.frame.slot_off(*b));
                self.a.mov_imm(RAX, typed_rt::compare_text_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.store_int(d, RDX);
            }
            Op::CompareValue { rel, a, b } => {
                let d = dst.unwrap();
                let rel_idx = typed_rt::RELS.iter().position(|r| r == rel).unwrap() as u64;
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, rel_idx);
                self.a.lea(RDX, RSP, self.frame.slot_off(*a));
                self.a.lea(RCX, RSP, self.frame.slot_off(*b));
                self.a.mov_imm(RAX, typed_rt::compare_value_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.store_int(d, RDX);
            }
            Op::MakeRecord { fields } => {
                let d = dst.unwrap();
                for (i, &f) in fields.iter().enumerate() {
                    self.put_boxed(f, self.frame.arg_off(i as u32), true);
                }
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.arg_off(0));
                self.a.mov_imm(RDX, fields.len() as u64);
                self.a.lea(RCX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::make_record_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::Field { record, index } => {
                let d = dst.unwrap();
                let rec_off = self.frame.slot_off(*record);
                let dst_off = self.frame.slot_off(d);
                let elem_off = THIN_DATA_OFF + (*index as i32) * (VALUE_SIZE as i32);
                let slow = self.a.label();
                let done = self.a.label();
                self.a.mov_rm(RDI, RSP, rec_off + PAYLOAD_OFF);
                self.debug_check_part(
                    *record,
                    typed_rt::PartAccess::Field,
                    *index,
                    typed_rt::ANY_TAG,
                );
                self.a.mov_rm(RDX, RDI, elem_off + TAG_OFF);
                self.a.mov_rm(RSI, RDI, elem_off + PAYLOAD_OFF);
                self.emit_count_up(slow);
                self.a.mov_mr(RSP, dst_off + TAG_OFF, RDX);
                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RSI);
                self.a.jmp(done);

                self.a.bind(slow);
                self.emit_save_caller_regs();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, rec_off);
                self.a.mov_imm(RDX, *index as u64);
                self.a.lea(RCX, RSP, dst_off);
                self.a.mov_imm(RAX, typed_rt::field_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.emit_restore_caller_regs();
                self.a.bind(done);
            }
            Op::FieldNumber { record, index } => {
                let d = dst.unwrap();
                let dk = self.func.kinds[d.0 as usize];
                if dk != Kind::Unit {
                    let elem_off = THIN_DATA_OFF + (*index as i32) * (VALUE_SIZE as i32);
                    let expected_tag = match dk {
                        Kind::Bool => layout::TAG_BOOL as u64,
                        Kind::Int(_) => layout::TAG_INT as u64,
                        Kind::F64 => layout::TAG_F64 as u64,
                        _ => unreachable!(),
                    };
                    self.debug_check_part(
                        *record,
                        typed_rt::PartAccess::Field,
                        *index,
                        expected_tag,
                    );
                    let base = self.load_payload_ptr(RDI, *record);
                    match dk {
                        Kind::Bool => {
                            self.a.movzx8_rm(RAX, base, elem_off + BOOL_OFF);
                            self.store_int(d, RAX);
                        }
                        Kind::Int(_) => {
                            self.a.mov_rm(RAX, base, elem_off + PAYLOAD_OFF);
                            self.store_int(d, RAX);
                        }
                        Kind::F64 => {
                            if let ValLoc::Xmm(xd) = self.frame.loc(d) {
                                self.a.movsd_xm(xd, base, elem_off + PAYLOAD_OFF);
                            } else {
                                self.a.mov_rm(RAX, base, elem_off + PAYLOAD_OFF);
                                self.store_word_bits(d, RAX);
                            }
                        }
                        _ => unreachable!(),
                    }
                }
            }
            Op::TakeField { record, index } => {
                let d = dst.unwrap();
                let rec_off = self.frame.slot_off(*record);
                let dst_off = self.frame.slot_off(d);
                let elem_off = THIN_DATA_OFF + (*index as i32) * (VALUE_SIZE as i32);
                let known_unique = self.fact_unique(*record);
                let slow = self.a.label();
                let done = self.a.label();
                self.a.mov_rm(RDI, RSP, rec_off + PAYLOAD_OFF);
                if !known_unique {
                    self.a.mov_rm(RAX, RDI, THIN_COUNT_OFF);
                    self.a.cmp_ri(RAX, 1);
                    self.a.jcc(Cond::Ne, slow);
                }
                self.debug_check_part(
                    *record,
                    typed_rt::PartAccess::Write,
                    *index,
                    typed_rt::ANY_TAG,
                );
                self.a.mov_rm(RDX, RDI, elem_off + TAG_OFF);
                self.a.mov_rm(RSI, RDI, elem_off + PAYLOAD_OFF);
                self.a.mov_mr(RSP, dst_off + TAG_OFF, RDX);
                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RSI);
                self.a.mov_mi(RDI, elem_off + TAG_OFF, 0);
                if !known_unique {
                    self.a.jmp(done);

                    self.a.bind(slow);
                    self.emit_save_caller_regs();
                    self.a.mov_rr(RDI, CX);
                    self.a.lea(RSI, RSP, rec_off);
                    self.a.mov_imm(RDX, *index as u64);
                    self.a.lea(RCX, RSP, dst_off);
                    self.a.mov_imm(RAX, typed_rt::take_field_address());
                    self.a.call_r(RAX);
                    self.a.test_rr(RAX, RAX);
                    self.a.jcc(Cond::Ne, self.stop_epilogue);
                    self.emit_restore_caller_regs();
                    self.a.bind(done);
                }
            }
            Op::UpdateRecord {
                base,
                values,
                positions,
            } => {
                let d = dst.unwrap();
                let base_off = self.frame.slot_off(*base);
                let dst_off = self.frame.slot_off(d);
                let can_inline = values
                    .iter()
                    .all(|&v| !matches!(self.frame.loc(v), ValLoc::Borrowed(_)));
                let known_unique = can_inline && self.fact_unique(*base);
                let slow = self.a.label();
                let done = self.a.label();
                if can_inline {
                    self.a.mov_rm(RDI, RSP, base_off + PAYLOAD_OFF);
                    if !known_unique {
                        self.a.mov_rm(RAX, RDI, THIN_COUNT_OFF);
                        self.a.cmp_ri(RAX, 1);
                        self.a.jcc(Cond::Ne, slow);
                    }
                    if let Some(&pos0) = positions.first() {
                        self.debug_check_part(
                            *base,
                            typed_rt::PartAccess::Write,
                            pos0,
                            typed_rt::ANY_TAG,
                        );
                    }
                    let mut replaced = 0u32;
                    for (&pos, &v) in positions.iter().zip(values) {
                        let elem_off = THIN_DATA_OFF + (pos as i32) * (VALUE_SIZE as i32);
                        match self.func.kind(v) {
                            Kind::Value => {
                                let val_off = self.frame.slot_off(v);
                                let tmp_off = self.frame.arg_off(replaced);
                                // Save old field for drop after all fields are written.
                                self.a.mov_rm(RAX, RDI, elem_off + TAG_OFF);
                                self.a.mov_mr(RSP, tmp_off + TAG_OFF, RAX);
                                self.a.mov_rm(RAX, RDI, elem_off + PAYLOAD_OFF);
                                self.a.mov_mr(RSP, tmp_off + PAYLOAD_OFF, RAX);
                                // Move new owned value into field.
                                self.a.mov_rm(RAX, RSP, val_off + TAG_OFF);
                                self.a.mov_mr(RDI, elem_off + TAG_OFF, RAX);
                                self.a.mov_rm(RAX, RSP, val_off + PAYLOAD_OFF);
                                self.a.mov_mr(RDI, elem_off + PAYLOAD_OFF, RAX);
                                self.a.mov_mi(RSP, val_off + TAG_OFF, 0);
                                replaced += 1;
                            }
                            _ => self.store_number(v, elem_off),
                        }
                    }
                    self.copy_slot(base_off, dst_off, true);
                    for i in 0..replaced {
                        self.emit_drop(self.frame.arg_off(i));
                    }
                    if !known_unique {
                        self.a.jmp(done);
                    }
                }

                if !known_unique {
                    self.a.bind(slow);
                    for (i, &v) in values.iter().enumerate() {
                        self.put_boxed(v, self.frame.arg_off(i as u32), true);
                    }
                    let pos_idx = self.positions_index(positions.clone());
                    self.emit_save_caller_regs();
                    self.a.mov_rr(RDI, CX);
                    self.a.mov_imm(RSI, pos_idx);
                    self.a.lea(RDX, RSP, base_off);
                    self.a.lea(RCX, RSP, self.frame.arg_off(0));
                    self.a.mov_imm(R8, values.len() as u64);
                    self.a.lea(R9, RSP, dst_off);
                    self.a.mov_imm(RAX, typed_rt::update_record_address());
                    self.a.call_r(RAX);
                    self.a.test_rr(RAX, RAX);
                    self.a.jcc(Cond::Ne, self.stop_epilogue);
                    self.emit_restore_caller_regs();
                    self.a.bind(done);
                }
            }
            Op::MakeVariant { tag, values } => {
                let d = dst.unwrap();
                if values.is_empty() {
                    let dst_off = self.frame.slot_off(d);
                    let word = (layout::TAG_VARIANT as u64)
                        | ((*tag as u64) << (8 * (layout::VARIANT_TAG % 8)));
                    self.a.mov_imm(RAX, word);
                    self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
                    self.a.mov_mi(RSP, dst_off + PAYLOAD_OFF, 0);
                } else {
                    for (i, &v) in values.iter().enumerate() {
                        self.put_boxed(v, self.frame.arg_off(i as u32), true);
                    }
                    self.a.mov_rr(RDI, CX);
                    self.a.mov_imm(RSI, *tag as u64);
                    self.a.lea(RDX, RSP, self.frame.arg_off(0));
                    let address = if values.len() == 2 {
                        self.a.lea(RCX, RSP, self.frame.slot_off(d));
                        typed_rt::make_pair_address()
                    } else {
                        self.a.mov_imm(RCX, values.len() as u64);
                        self.a.lea(R8, RSP, self.frame.slot_off(d));
                        typed_rt::make_variant_address()
                    };
                    self.a.mov_imm(RAX, address);
                    self.a.call_r(RAX);
                    self.a.test_rr(RAX, RAX);
                    self.a.jcc(Cond::Ne, self.stop_epilogue);
                }
            }
            Op::TagIs { a, tag } => {
                let d = dst.unwrap();
                let off = self.frame.slot_off(*a);
                let not_var = self.a.label();
                let done = self.a.label();
                self.a.movzx8_rm(RAX, RSP, off + TAG_OFF);
                self.a.cmp_ri(RAX, layout::TAG_VARIANT as i32);
                self.a.jcc(Cond::Ne, not_var);
                self.a.movzx16_rm(RAX, RSP, off + VARIANT_TAG_OFF);
                self.a.cmp_ri(RAX, *tag as i32);
                self.a.setcc(Cond::E, RAX);
                self.a.jmp(done);
                self.a.bind(not_var);
                self.a.xor32_rr(RAX, RAX);
                self.a.bind(done);
                self.store_int(d, RAX);
            }
            Op::Payload { a, index } => {
                let d = dst.unwrap();
                let var_off = self.frame.slot_off(*a);
                let dst_off = self.frame.slot_off(d);
                let elem_off = THIN_DATA_OFF + (*index as i32) * (VALUE_SIZE as i32);
                let slow = self.a.label();
                let done = self.a.label();
                self.a.mov_rm(RDI, RSP, var_off + PAYLOAD_OFF);
                self.debug_check_part(*a, typed_rt::PartAccess::Payload, *index, typed_rt::ANY_TAG);
                self.a.mov_rm(RDX, RDI, elem_off + TAG_OFF);
                self.a.mov_rm(RSI, RDI, elem_off + PAYLOAD_OFF);
                self.emit_count_up(slow);
                self.a.mov_mr(RSP, dst_off + TAG_OFF, RDX);
                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RSI);
                self.a.jmp(done);

                self.a.bind(slow);
                self.emit_save_caller_regs();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, var_off);
                self.a.mov_imm(RDX, *index as u64);
                self.a.lea(RCX, RSP, dst_off);
                self.a.mov_imm(RAX, typed_rt::payload_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.emit_restore_caller_regs();
                self.a.bind(done);
            }
            Op::PayloadNumber { a, index } => {
                let d = dst.unwrap();
                let dk = self.func.kinds[d.0 as usize];
                if dk != Kind::Unit {
                    let elem_off = THIN_DATA_OFF + (*index as i32) * (VALUE_SIZE as i32);
                    let expected_tag = match dk {
                        Kind::Bool => layout::TAG_BOOL as u64,
                        Kind::Int(_) => layout::TAG_INT as u64,
                        Kind::F64 => layout::TAG_F64 as u64,
                        _ => unreachable!(),
                    };
                    self.debug_check_part(*a, typed_rt::PartAccess::Payload, *index, expected_tag);
                    let base = self.load_payload_ptr(RDI, *a);
                    match dk {
                        Kind::Bool => {
                            self.a.movzx8_rm(RAX, base, elem_off + BOOL_OFF);
                            self.store_int(d, RAX);
                        }
                        Kind::Int(_) => {
                            self.a.mov_rm(RAX, base, elem_off + PAYLOAD_OFF);
                            self.store_int(d, RAX);
                        }
                        Kind::F64 => {
                            if let ValLoc::Xmm(xd) = self.frame.loc(d) {
                                self.a.movsd_xm(xd, base, elem_off + PAYLOAD_OFF);
                            } else {
                                self.a.mov_rm(RAX, base, elem_off + PAYLOAD_OFF);
                                self.store_word_bits(d, RAX);
                            }
                        }
                        _ => unreachable!(),
                    }
                }
            }
            Op::DivideBy {
                a,
                inverse,
                shift,
                adds,
                remainder,
            } => {
                self.load_int(RCX, *a);
                self.load_int(RAX, *inverse);
                self.a.imul_r(RCX);
                if *adds {
                    self.a.add_rr(RDX, RCX);
                }
                if *shift > 0 {
                    self.a.sar_imm(RDX, *shift as u8);
                }
                // One more for a negative number: the shift rounds down.
                self.a.mov_rr(RAX, RCX);
                self.a.shr_imm(RAX, 63);
                self.a.add_rr(RAX, RDX);
                if let Some(d) = remainder {
                    self.load_int(RDX, *d);
                    self.a.imul_rr(RAX, RDX);
                    self.a.sub_rr(RCX, RAX);
                    self.a.mov_rr(RAX, RCX);
                }
                self.store_int(dst.unwrap(), RAX);
            }
            // As `FnGen::entry_at` in `typed.rs`.
            Op::EntryAt {
                first, index, size, ..
            } => {
                self.load_int(RSI, *index);
                self.load_int(RDX, *size);
                self.a.mov_mr(CX, cx_off(OPERANDS), RSI);
                self.a.mov_mr(CX, cx_off(OPERANDS + 1), RDX);
                self.a.cmp_rr(RSI, RDX);
                self.emit_stop_branch(Cond::Ae, span, SiteKind::BytesIndex, 0);
                const { assert!(crate::map::ENTRY_SIZE == 5 * 8) };
                self.a.mov_rr(RAX, RSI);
                self.a.shl_imm(RAX, 2);
                self.a.add_rr(RAX, RSI);
                self.a.shl_imm(RAX, 3);
                self.load_int(RSI, *first);
                self.a.add_rr(RAX, RSI);
                self.store_int(dst.unwrap(), RAX);
            }
            Op::EntryNumber { map, entry } => {
                let d = dst.unwrap();
                let kind = self.func.kind(d);
                self.debug_check_entry(*map, *entry, typed_rt::WHOLE_ENTRY, kind);
                self.load_int(RDI, *entry);
                match (kind, self.frame.loc(d)) {
                    (Kind::Bool, _) => {
                        self.a.movzx8_rm(RAX, RDI, BOOL_OFF);
                        self.store_int(d, RAX);
                    }
                    (Kind::F64, ValLoc::Xmm(xd)) => self.a.movsd_xm(xd, RDI, PAYLOAD_OFF),
                    (Kind::F64, _) => {
                        self.a.mov_rm(RAX, RDI, PAYLOAD_OFF);
                        self.store_word_bits(d, RAX);
                    }
                    _ => {
                        self.a.mov_rm(RAX, RDI, PAYLOAD_OFF);
                        self.store_int(d, RAX);
                    }
                }
            }
            // As `FnGen::entry_set` in `typed.rs`.
            Op::EntrySet {
                map,
                entry,
                values,
                record,
            } => {
                for (i, &v) in values.iter().enumerate() {
                    let field = if *record {
                        i as u64
                    } else {
                        typed_rt::WHOLE_ENTRY
                    };
                    self.debug_check_entry(*map, *entry, field, self.func.kind(v));
                }
                let (shared, done) = (self.a.label(), self.a.label());
                self.load_int(RDI, *entry);
                self.a.test_rr(RDI, RDI);
                self.a.jcc(Cond::E, shared);
                let map = self.frame.slot_off(*map);
                self.a.mov_rm(RAX, RSP, map + PAYLOAD_OFF);
                self.a.mov_rm(RAX, RAX, THIN_COUNT_OFF);
                self.a.cmp_ri(RAX, 1);
                self.a.jcc(Cond::Ne, shared);
                if *record {
                    self.a.mov_rm(RDI, RDI, PAYLOAD_OFF);
                    self.a.mov_rm(RAX, RDI, THIN_COUNT_OFF);
                    self.a.cmp_ri(RAX, 1);
                    self.a.jcc(Cond::Ne, shared);
                }
                for (i, &v) in values.iter().enumerate() {
                    let at = if *record {
                        THIN_DATA_OFF + i as i32 * VALUE_SIZE as i32
                    } else {
                        0
                    };
                    match (self.func.kind(v), self.frame.loc(v)) {
                        (Kind::Bool, _) => {
                            self.load_int(RAX, v);
                            self.a.shl_imm(RAX, BOOL_SHIFT);
                            self.a.add_ri(RAX, layout::TAG_BOOL as i32);
                            self.a.mov_mr(RDI, at + TAG_OFF, RAX);
                        }
                        (Kind::F64, ValLoc::Xmm(xv)) => {
                            self.a.movsd_mx(RDI, at + PAYLOAD_OFF, xv);
                        }
                        (Kind::F64, _) => {
                            self.load_word_bits(RAX, v);
                            self.a.mov_mr(RDI, at + PAYLOAD_OFF, RAX);
                        }
                        _ => {
                            let r = self.read_int(v, RAX);
                            self.a.mov_mr(RDI, at + PAYLOAD_OFF, r);
                        }
                    }
                }
                self.a.mov_imm(RAX, 1);
                self.a.jmp(done);
                self.a.bind(shared);
                self.a.xor32_rr(RAX, RAX);
                self.a.bind(done);
                self.store_int(dst.unwrap(), RAX);
            }
            Op::Borrow { holder, part } => {
                let d = dst.unwrap();
                let dst_loc = self.frame.loc(d);
                match *part {
                    Part::Field(idx) | Part::Payload(idx) => {
                        let access = if matches!(*part, Part::Field(_)) {
                            typed_rt::PartAccess::Field
                        } else {
                            typed_rt::PartAccess::Payload
                        };
                        self.debug_check_part(*holder, access, idx, typed_rt::ANY_TAG);
                        let elem_off = THIN_DATA_OFF + (idx as i32) * (VALUE_SIZE as i32);
                        let base = self.load_payload_ptr(RDI, *holder);
                        match dst_loc {
                            ValLoc::BorrowedReg(rd, dst_off) => {
                                #[cfg(debug_assertions)]
                                {
                                    self.a.mov_rm(RAX, base, elem_off + TAG_OFF);
                                    self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
                                    self.a.mov_rm(RAX, base, elem_off + PAYLOAD_OFF);
                                    self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
                                }
                                let _ = dst_off;
                                self.a.mov_rm(rd, base, elem_off + PAYLOAD_OFF);
                            }
                            ValLoc::Borrowed(dst_off) => {
                                self.a.mov_rm(RAX, base, elem_off + TAG_OFF);
                                self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
                                self.a.mov_rm(RAX, base, elem_off + PAYLOAD_OFF);
                                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
                            }
                            other => panic!("unexpected borrow dst loc {other:?}"),
                        }
                    }
                    Part::Entry(at) => {
                        self.load_int(RDI, at);
                        let (off, held) = match dst_loc {
                            ValLoc::BorrowedReg(rd, off) => (off, Some(rd)),
                            ValLoc::Borrowed(off) => (off, None),
                            other => panic!("unexpected borrow dst loc {other:?}"),
                        };
                        // The slot of a value held in a register is only for the checks.
                        if held.is_none() || cfg!(debug_assertions) {
                            for word in [TAG_OFF, PAYLOAD_OFF] {
                                self.a.mov_rm(RAX, RDI, word);
                                self.a.mov_mr(RSP, off + word, RAX);
                            }
                        }
                        if let Some(rd) = held {
                            self.a.mov_rm(rd, RDI, PAYLOAD_OFF);
                        }
                    }
                    Part::Element(index) => {
                        let known_inside = self.fact_inside(*holder, index);
                        let slow = self.list_slow_label();
                        let done = self.a.label();
                        let dst_off = match dst_loc {
                            ValLoc::Borrowed(off) | ValLoc::BorrowedReg(_, off) => off,
                            other => panic!("unexpected borrow dst loc {other:?}"),
                        };
                        // Fast path: `KIND_VALUES` list and unsigned `index < len`.
                        // Copies without touching refcount; `rt_borrow_index` handles
                        // flat lists and out-of-bounds indices.
                        self.load_payload_into(RDI, *holder);
                        self.list_kind_check(*holder, RDI, layout::KIND_VALUES, slow);
                        self.load_int(RSI, index);
                        if !known_inside {
                            self.list_length(*holder, RDX, RDI);
                            self.a.cmp_rr(RSI, RDX);
                            self.a.jcc(Cond::Ae, slow);
                        }
                        self.debug_check_list(
                            *holder,
                            typed_rt::ListAccess::Get,
                            layout::KIND_VALUES,
                            true,
                        );
                        self.a.shl_imm(RSI, 4);
                        self.a.add_rr(RDI, RSI);
                        match dst_loc {
                            ValLoc::BorrowedReg(rd, _) => {
                                #[cfg(debug_assertions)]
                                {
                                    self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + TAG_OFF);
                                    self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
                                    self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + PAYLOAD_OFF);
                                    self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
                                }
                                self.a.mov_rm(rd, RDI, LIST_DATA_OFF + PAYLOAD_OFF);
                            }
                            ValLoc::Borrowed(_) => {
                                self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + TAG_OFF);
                                self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
                                self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + PAYLOAD_OFF);
                                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
                            }
                            other => panic!("unexpected borrow dst loc {other:?}"),
                        }

                        if !self.emit_list_slow_path(slow, done, true) {
                            return;
                        }
                        let site = self.site(span, SiteKind::Index, 0);
                        self.emit_save_caller_regs();
                        let holder_off = self.materialize_list_slot(*holder);
                        self.load_int(RCX, index);
                        self.a.mov_rr(RDI, CX);
                        self.a.mov_imm(RSI, site);
                        self.a.lea(RDX, RSP, holder_off);
                        self.a.lea(R8, RSP, dst_off);
                        self.a.mov_imm(RAX, typed_rt::borrow_index_address());
                        self.a.call_r(RAX);
                        self.a.test_rr(RAX, RAX);
                        self.a.jcc(Cond::Ne, self.stop_epilogue);
                        self.emit_restore_caller_regs();
                        if let ValLoc::BorrowedReg(rd, _) = dst_loc {
                            self.a.mov_rm(rd, RSP, dst_off + PAYLOAD_OFF);
                        }
                        self.a.bind(done);
                    }
                }
            }
            Op::ErrMade { a } => {
                let site = self.site(span, SiteKind::ErrPath, 0);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(*a));
                self.a.mov_imm(RAX, typed_rt::err_made_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::ErrPassed { a } => {
                let site = self.site(span, SiteKind::ErrPath, 0);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(*a));
                self.a.mov_imm(RAX, typed_rt::err_passed_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::FuncRef(func) => {
                let d = dst.unwrap();
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, *func as u64);
                self.a.lea(RDX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::func_ref_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::MakeClosure { index, captures } => {
                let d = dst.unwrap();
                for (i, &c) in captures.iter().enumerate() {
                    self.put_boxed(c, self.frame.arg_off(i as u32), true);
                }
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, self.func.symbol as u64);
                self.a.mov_imm(RDX, *index as u64);
                self.a.lea(RCX, RSP, self.frame.arg_off(0));
                self.a.mov_imm(R8, captures.len() as u64);
                self.a.lea(R9, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::make_closure_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::CallValue { f, args, lent } => {
                let d = dst.unwrap();
                // Check nesting first.
                self.a.test_rr(CALLS, CALLS);
                self.emit_stop_branch(Cond::E, span, SiteKind::Nesting, 0);
                // Move arguments into `arg_area`.
                for (i, &a_val) in args.iter().enumerate() {
                    self.put_boxed(a_val, self.frame.arg_off(i as u32), true);
                }
                let f_off = self.frame.slot_off(*f);
                let out_off = self.frame.slot_off(d);
                // Ask runtime for target value entry.
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, f_off);
                self.a.mov_imm(RAX, typed_rt::value_target_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);

                let is_extern = self.a.label();
                let done = self.a.label();
                self.a.test_rr(RDX, RDX);
                self.a.jcc(Cond::E, is_extern);

                // Calls the value entry (`emit_value_entry`).
                self.a.sub_ri(CALLS, 1);
                self.a.lea(RDI, RSP, self.frame.arg_off(0));
                self.a.lea(RSI, RSP, f_off);
                self.a.mov_rr(RCX, RDX);
                self.a.mov_imm(RDX, *lent as u64);
                self.a.lea(RAX, RSP, out_off);
                self.a.call_r(RCX);
                self.a.add_ri(CALLS, 1);
                let frame_site = self.site(span, SiteKind::Frame, 0);
                let frame_lbl = self.a.label();
                self.colds.push(Cold::Frame {
                    label: frame_lbl,
                    site: frame_site,
                });
                self.a.test_rr(STOP, STOP);
                self.a.jcc(Cond::Ne, frame_lbl);
                self.a.jmp(done);

                // Prelude extern called as a function value.
                self.a.bind(is_extern);
                let ext_site = self.site(span, SiteKind::CallValue, 0);
                self.a.mov_mr(CX, cx_off(STEPS_LEFT), STEPS);
                self.a.mov_mr(CX, cx_off(CALLS_LEFT), CALLS);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, ext_site);
                self.a.lea(RDX, RSP, f_off);
                self.a.lea(RCX, RSP, self.frame.arg_off(0));
                self.a.mov_imm(R8, args.len() as u64);
                self.a.lea(R9, RSP, out_off);
                self.a.mov_imm(RAX, typed_rt::value_extern_address());
                self.a.call_r(RAX);
                self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);

                self.a.bind(done);
                // The function value stays in its slot while the target reads its
                // captures there. A value entry that took it left `Unit`.
                if !lent {
                    self.emit_drop(f_off);
                }
            }
            Op::Spawn { func, args, .. } => {
                let d = dst.unwrap();
                self.a.test_rr(CALLS, CALLS);
                self.emit_stop_branch(Cond::E, span, SiteKind::Nesting, 0);
                let kinds: Box<[Kind]> =
                    args.iter().map(|v| self.func.kinds[v.0 as usize]).collect();
                let mut places = args::Places::default();
                for (&v, &k) in args.iter().zip(kinds.iter()) {
                    // The words in memory go where a call passes them.
                    let (base, off) = match places.place(k) {
                        Place::Nowhere => continue,
                        Place::General(i) => (CX, cx_off(ARGS + i as u32)),
                        Place::Float(i) => (CX, cx_off(ARGS + 8 + i as u32)),
                        Place::Memory(i) => (RSP, 8 * i as i32),
                    };
                    match k {
                        Kind::Value => self.a.lea(RAX, RSP, self.frame.slot_off(v)),
                        Kind::F64 => self.load_word_bits(RAX, v),
                        _ => self.load_int(RAX, v),
                    }
                    self.a.mov_mr(base, off, RAX);
                }
                if places.memory > 0 {
                    self.a.mov_mr(CX, cx_off(MEMORY_ARGS), RSP);
                }
                let site = self.site(span, SiteKind::Spawn { func: *func, kinds }, 0);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(d));
                self.a.mov_rr(RCX, CALLS);
                self.a.mov_imm(RAX, typed_rt::spawn_job_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::Wait { task } => {
                let d = dst.unwrap();
                let dk = self.func.kinds[d.0 as usize];
                let out_off = if dk == Kind::Value {
                    self.frame.slot_off(d)
                } else {
                    self.frame.arg_off(0)
                };
                let site = self.site(span, SiteKind::Wait, 0);
                self.a.mov_mr(CX, cx_off(STEPS_LEFT), STEPS);
                self.a.mov_mr(CX, cx_off(CALLS_LEFT), CALLS);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(*task));
                self.a.lea(RCX, RSP, out_off);
                self.a.mov_imm(RAX, typed_rt::wait_address());
                self.a.call_r(RAX);
                self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                match dk {
                    Kind::Unit | Kind::Value => {}
                    Kind::Bool => {
                        self.a.movzx8_rm(RAX, RSP, out_off + BOOL_OFF);
                        self.store_int(d, RAX);
                        self.a.mov_mi(RSP, out_off + TAG_OFF, 0);
                    }
                    Kind::Int(_) | Kind::F64 => {
                        self.a.mov_rm(RAX, RSP, out_off + PAYLOAD_OFF);
                        self.store_word_bits(d, RAX);
                        self.a.mov_mi(RSP, out_off + TAG_OFF, 0);
                    }
                }
            }
            Op::MakeChannel { capacity } => {
                let d = dst.unwrap();
                let site = self.site(span, SiteKind::Channel, 0);
                self.load_int(RDX, *capacity);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RCX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::make_channel_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::Channel { op, chan, value } => {
                let site = self.site(span, SiteKind::Channel, 0);
                self.a.mov_mr(CX, cx_off(STEPS_LEFT), STEPS);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.mov_imm(RDX, *op as u64);
                self.a.lea(RCX, RSP, self.frame.slot_off(*chan));
                match value {
                    Some(v) => self.a.lea(R8, RSP, self.frame.slot_off(*v)),
                    None => self.a.xor32_rr(R8, R8),
                }
                match dst.filter(|d| self.func.kinds[d.0 as usize] == Kind::Value) {
                    Some(d) => self.a.lea(R9, RSP, self.frame.slot_off(d)),
                    None => self.a.xor32_rr(R9, R9),
                }
                self.a.mov_imm(RAX, typed_rt::channel_address());
                self.a.call_r(RAX);
                self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::Receive { chan } => {
                let d = dst.unwrap();
                let site = self.site(span, SiteKind::Channel, 0);
                self.a.mov_mr(CX, cx_off(STEPS_LEFT), STEPS);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.mov_imm(RDX, typed_rt::RECEIVE_VALUE);
                self.a.lea(RCX, RSP, self.frame.slot_off(*chan));
                self.a.xor32_rr(R8, R8);
                self.a.lea(R9, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::channel_address());
                self.a.call_r(RAX);
                self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::Received => {
                let d = dst.unwrap();
                self.a.mov_rm(RAX, CX, cx_off(typed_rt::RECEIVED));
                self.store_int(d, RAX);
            }
            Op::Select { arms, last, at } => {
                use crate::tir::{SelectArm, SelectLast};
                use typed_rt::{SelectAt, SelectEnd};
                let d = dst.unwrap();
                let slots: Box<[SelectAt]> = arms
                    .iter()
                    .map(|arm| match *arm {
                        SelectArm::Receive { chan } => SelectAt::Receive {
                            chan: self.frame.slot_off(chan) as u32,
                        },
                        SelectArm::Send { chan, value } => SelectAt::Send {
                            chan: self.frame.slot_off(chan) as u32,
                            value: self.frame.slot_off(value) as u32,
                        },
                        SelectArm::Wait { task } => SelectAt::Wait {
                            task: self.frame.slot_off(task) as u32,
                        },
                        SelectArm::NetAccept { sock } => SelectAt::NetAccept {
                            sock: self.frame.slot_off(sock) as u32,
                        },
                        SelectArm::NetRead { sock, max } => SelectAt::NetRead {
                            sock: self.frame.slot_off(sock) as u32,
                            max: self.frame.slot_off(max) as u32,
                        },
                        SelectArm::UdpRecv { sock, max } => SelectAt::UdpRecv {
                            sock: self.frame.slot_off(sock) as u32,
                            max: self.frame.slot_off(max) as u32,
                        },
                    })
                    .collect();
                let end = match last {
                    SelectLast::None => SelectEnd::None,
                    SelectLast::After(_) => SelectEnd::After,
                    SelectLast::Otherwise => SelectEnd::Otherwise,
                };
                let site = self.site(
                    span,
                    SiteKind::Select {
                        arms: slots,
                        last: end,
                        at: at.clone(),
                    },
                    0,
                );
                self.a.mov_mr(CX, cx_off(STEPS_LEFT), STEPS);
                match last {
                    SelectLast::After(ms) => {
                        self.load_int(RCX, *ms);
                    }
                    SelectLast::None | SelectLast::Otherwise => self.a.xor32_rr(RCX, RCX),
                }
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.mov_rr(RDX, RSP);
                self.a.lea(R8, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::select_address());
                self.a.call_r(RAX);
                self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::Selected => {
                let d = dst.unwrap();
                self.a.mov_rm(RAX, CX, cx_off(typed_rt::SELECTED));
                self.store_int(d, RAX);
            }
            Op::ListTakeAt { list, index } => {
                let d = dst.unwrap();
                let list_off = self.frame.slot_off(*list);
                let dst_off = self.frame.slot_off(d);
                let known_unique = self.fact_unique(*list);
                let known_inside = self.fact_inside(*list, *index);
                let slow = self.list_slow_label();
                let done = self.a.label();
                self.load_payload_into(RDI, *list);
                self.list_kind_check(*list, RDI, layout::KIND_VALUES, slow);
                if !known_unique {
                    self.a.mov_rm(RAX, RDI, LIST_COUNT_OFF);
                    self.a.cmp_ri(RAX, 1);
                    self.a.jcc(Cond::Ne, slow);
                }
                self.load_int(RSI, *index);
                if !known_inside {
                    self.list_length(*list, RDX, RDI);
                    self.a.cmp_rr(RSI, RDX);
                    self.a.jcc(Cond::Ae, slow);
                }
                self.debug_check_list(*list, typed_rt::ListAccess::Take, layout::KIND_VALUES, true);
                self.a.shl_imm(RSI, 4);
                self.a.add_rr(RDI, RSI);
                self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + TAG_OFF);
                self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
                self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + PAYLOAD_OFF);
                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
                self.a.mov_mi(RDI, LIST_DATA_OFF + TAG_OFF, 0);

                if !self.emit_list_slow_path(slow, done, true) {
                    return;
                }
                let site = self.site(span, SiteKind::ListTakeAt, 0);
                self.emit_save_caller_regs();
                self.load_int(RCX, *index);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, list_off);
                self.a.lea(R8, RSP, dst_off);
                self.a.mov_imm(RAX, typed_rt::list_take_at_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.emit_restore_caller_regs();
                self.a.bind(done);
            }
            Op::ElementUpdate {
                list,
                index,
                values,
                positions,
            } => {
                let list_off = self.frame.slot_off(*list);
                let dst_off = self.frame.slot_off(dst.unwrap());
                let slow = self.list_slow_label();
                let done = self.a.label();
                self.load_payload_into(RDI, *list);
                self.list_kind_check(*list, RDI, layout::KIND_VALUES, slow);
                if !self.fact_unique(*list) {
                    self.a.mov_rm(RAX, RDI, LIST_COUNT_OFF);
                    self.a.cmp_ri(RAX, 1);
                    self.a.jcc(Cond::Ne, slow);
                }
                self.load_int(RSI, *index);
                if !self.fact_inside(*list, *index) {
                    self.list_length(*list, RDX, RDI);
                    self.a.cmp_rr(RSI, RDX);
                    self.a.jcc(Cond::Ae, slow);
                }
                self.debug_check_list(*list, typed_rt::ListAccess::Set, layout::KIND_VALUES, true);
                self.a.shl_imm(RSI, 4);
                self.a.add_rr(RDI, RSI);
                self.a.mov_rm(RDI, RDI, LIST_DATA_OFF + PAYLOAD_OFF);
                self.a.mov_rm(RAX, RDI, THIN_COUNT_OFF);
                self.a.cmp_ri(RAX, 1);
                self.a.jcc(Cond::Ne, slow);
                for (&pos, &v) in positions.iter().zip(values) {
                    self.store_number(v, THIN_DATA_OFF + i32::from(pos) * VALUE_SIZE as i32);
                }
                self.copy_slot(list_off, dst_off, true);

                if !self.emit_list_slow_path(slow, done, true) {
                    return;
                }
                for (i, &v) in values.iter().enumerate() {
                    self.put_boxed(v, self.frame.arg_off(i as u32), true);
                }
                let update = self.positions_index(positions.clone());
                self.emit_save_caller_regs();
                self.load_int(RCX, *index);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, update);
                self.a.lea(RDX, RSP, list_off);
                self.a.lea(R8, RSP, self.frame.arg_off(0));
                self.a.lea(R9, RSP, dst_off);
                self.a.mov_imm(RAX, typed_rt::update_element_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.emit_restore_caller_regs();
                self.a.bind(done);
            }
            Op::ListPutAt { list, index, value } => {
                let d = dst.unwrap();
                let list_off = self.frame.slot_off(*list);
                let val_off = self.frame.slot_off(*value);
                let dst_off = self.frame.slot_off(d);
                let slow = self.list_slow_label();
                let done = self.a.label();
                let inline = matches!(self.frame.loc(*value), ValLoc::Owned(_));
                if inline {
                    let taken = self.fact_taken_values(*list);
                    let known_taken = taken == Some(*index);
                    let known_unique = self.fact_unique(*list) || taken.is_some();
                    let known_inside = self.fact_inside(*list, *index) || known_taken;
                    self.load_payload_into(RDI, *list);
                    self.list_kind_check(*list, RDI, layout::KIND_VALUES, slow);
                    if !known_unique {
                        self.a.mov_rm(RAX, RDI, LIST_COUNT_OFF);
                        self.a.cmp_ri(RAX, 1);
                        self.a.jcc(Cond::Ne, slow);
                    }
                    self.load_int(RSI, *index);
                    if !known_inside {
                        self.list_length(*list, RDX, RDI);
                        self.a.cmp_rr(RSI, RDX);
                        self.a.jcc(Cond::Ae, slow);
                    }
                    let access = if known_taken {
                        typed_rt::ListAccess::PutTaken
                    } else {
                        typed_rt::ListAccess::Put
                    };
                    self.debug_check_list(*list, access, layout::KIND_VALUES, true);
                    self.a.shl_imm(RSI, 4);
                    self.a.add_rr(RDI, RSI);
                    if !known_taken {
                        let tmp_off = self.frame.arg_off(0);
                        self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + TAG_OFF);
                        self.a.mov_mr(RSP, tmp_off + TAG_OFF, RAX);
                        self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + PAYLOAD_OFF);
                        self.a.mov_mr(RSP, tmp_off + PAYLOAD_OFF, RAX);
                    }
                    self.a.mov_rm(RAX, RSP, val_off + TAG_OFF);
                    self.a.mov_mr(RDI, LIST_DATA_OFF + TAG_OFF, RAX);
                    self.a.mov_rm(RAX, RSP, val_off + PAYLOAD_OFF);
                    self.a.mov_mr(RDI, LIST_DATA_OFF + PAYLOAD_OFF, RAX);
                    self.a.mov_mi(RSP, val_off + TAG_OFF, 0);
                    self.copy_slot(list_off, dst_off, true);
                    if !known_taken {
                        self.emit_drop(self.frame.arg_off(0));
                    }
                }

                if !self.emit_list_slow_path(slow, done, inline) {
                    return;
                }
                self.emit_save_caller_regs();
                self.load_int(RDX, *index);
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, list_off);
                self.a.lea(RCX, RSP, val_off);
                self.a.lea(R8, RSP, dst_off);
                self.a.mov_imm(RAX, typed_rt::list_put_at_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.emit_restore_caller_regs();
                self.a.bind(done);
            }
            Op::MapTakeAt { map, key, default } => {
                let d = dst.unwrap();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.slot_off(*map));
                self.a.lea(RDX, RSP, self.frame.slot_off(*key));
                self.a.lea(RCX, RSP, self.frame.slot_off(*default));
                self.a.lea(R8, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::map_take_at_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::MapPutAt { map, key, value } => {
                let d = dst.unwrap();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.slot_off(*map));
                self.a.lea(RDX, RSP, self.frame.slot_off(*key));
                self.a.lea(RCX, RSP, self.frame.slot_off(*value));
                self.a.lea(R8, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::map_put_at_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
        }
    }

    fn emit_direct_call(
        &mut self,
        dst: Option<Val>,
        args: &[Val],
        _borrows: Borrows,
        span: crate::span::Span,
        count_entry: bool,
        emit_call: impl FnOnce(&mut Asm, &mut Linker),
    ) {
        self.a.test_rr(CALLS, CALLS);
        self.emit_stop_branch(Cond::E, span, SiteKind::Nesting, 0);
        if count_entry {
            self.a.mov_rm(RAX, CX, cx_off(ENTRIES));
            self.a.add_ri(RAX, 1);
            self.a.mov_mr(CX, cx_off(ENTRIES), RAX);
        }
        let mut scalar_moves: Vec<(ScalarLoc, ScalarLoc)> = Vec::new();
        let mut value_leas: Vec<(ScalarLoc, i32)> = Vec::new();
        let mut places = args::Places::default();
        for &v in args {
            let k = self.func.kinds[v.0 as usize];
            let dst = match places.place(k) {
                Place::Nowhere => continue,
                Place::Memory(i) => ScalarLoc::Word(8 * i as i32),
                place => register(place),
            };
            match k {
                Kind::Unit => {}
                Kind::Int(_) | Kind::Bool => {
                    let src = match self.frame.loc(v) {
                        ValLoc::Reg(r) => ScalarLoc::Reg(r),
                        ValLoc::Word(off) => ScalarLoc::Word(off),
                        other => panic!("unexpected int arg loc {other:?}"),
                    };
                    if src != dst {
                        scalar_moves.push((src, dst));
                    }
                }
                Kind::F64 => {
                    let src = match self.frame.loc(v) {
                        ValLoc::Xmm(x) => ScalarLoc::Xmm(x),
                        ValLoc::Word(off) => ScalarLoc::Word(off),
                        other => panic!("unexpected f64 arg loc {other:?}"),
                    };
                    if src != dst {
                        scalar_moves.push((src, dst));
                    }
                }
                Kind::Value => {
                    value_leas.push((dst, self.frame.slot_off(v)));
                }
            }
        }
        self.emit_parallel_scalar_moves(scalar_moves);
        for (to, off) in value_leas {
            match to {
                ScalarLoc::Reg(r) => self.a.lea(r, RSP, off),
                to => {
                    self.a.lea(RAX, RSP, off);
                    self.emit_scalar_move(ScalarLoc::Reg(RAX), to);
                }
            }
        }
        if let Some(d) = dst
            && self.func.kinds[d.0 as usize] == Kind::Value
        {
            self.a.lea(RAX, RSP, self.frame.slot_off(d));
        }
        self.a.sub_ri(CALLS, 1);
        emit_call(self.a, self.link);
        self.a.add_ri(CALLS, 1);

        let frame_site = self.site(span, SiteKind::Frame, 0);
        let frame_lbl = self.a.label();
        self.colds.push(Cold::Frame {
            label: frame_lbl,
            site: frame_site,
        });
        self.a.test_rr(STOP, STOP);
        self.a.jcc(Cond::Ne, frame_lbl);

        if let Some(d) = dst {
            match self.func.kinds[d.0 as usize] {
                Kind::Unit | Kind::Value => {}
                Kind::Int(_) | Kind::Bool => {
                    self.store_int(d, RAX);
                }
                Kind::F64 => {
                    self.store_f64(d, XMM0);
                }
            }
        }
    }

    fn emit_builtin(&mut self, dst: Val, builtin: Builtin, args: &[Val], span: crate::span::Span) {
        match builtin {
            Builtin::F64Round => {
                self.load_f64(XMM0, args[0]);
                self.a.mov_imm(RAX, typed_rt::f64_round_address());
                self.a.call_r(RAX);
                self.store_f64(dst, XMM0);
            }
            Builtin::F64Floor => {
                self.load_f64(XMM0, args[0]);
                self.a.mov_imm(RAX, typed_rt::f64_floor_address());
                self.a.call_r(RAX);
                self.store_f64(dst, XMM0);
            }
            Builtin::F64Ceil => {
                self.load_f64(XMM0, args[0]);
                self.a.mov_imm(RAX, typed_rt::f64_ceil_address());
                self.a.call_r(RAX);
                self.store_f64(dst, XMM0);
            }
            Builtin::F64Abs => {
                self.load_word_bits(RAX, args[0]);
                self.a.mov_imm(RDX, 0x7FFF_FFFF_FFFF_FFFF);
                self.a.and_rr(RAX, RDX);
                self.store_word_bits(dst, RAX);
            }
            Builtin::F64Sqrt => {
                let target = match self.frame.loc(dst) {
                    ValLoc::Xmm(xd) => xd,
                    _ => XMM0,
                };
                let src = self.read_f64(args[0], XMM0);
                self.a.sqrtsd(target, src);
                if !matches!(self.frame.loc(dst), ValLoc::Xmm(_)) {
                    self.store_f64(dst, target);
                }
            }
            Builtin::F64OfInt => {
                let target = match self.frame.loc(dst) {
                    ValLoc::Xmm(xd) => xd,
                    _ => XMM0,
                };
                let src = self.read_int(args[0], RAX);
                self.a.cvtsi2sd(target, src);
                if !matches!(self.frame.loc(dst), ValLoc::Xmm(_)) {
                    self.store_f64(dst, target);
                }
            }
            Builtin::IntOfF64 => {
                let site = self.site(span, SiteKind::IntOfF64, 0);
                self.load_f64(XMM0, args[0]);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.mov_imm(RAX, typed_rt::int_of_f64_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.store_int(dst, RDX);
            }
            Builtin::Convert { to, .. } => {
                self.load_int(RAX, args[0]);
                self.mask_int(to, RAX);
                self.store_int(dst, RAX);
            }
            Builtin::Wrapping { kind, op } => {
                self.load_int(RAX, args[0]);
                let rb = self.read_int(args[1], RDX);
                match op {
                    Arith::Add => self.a.add_rr(RAX, rb),
                    Arith::Sub => self.a.sub_rr(RAX, rb),
                    Arith::Mul => self.a.imul_rr(RAX, rb),
                    _ => unreachable!(),
                }
                self.mask_int(kind, RAX);
                self.store_int(dst, RAX);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_call_extern(
        &mut self,
        dst: Option<Val>,
        func: SymbolId,
        types: &[crate::check::Ty],
        args: &[Val],
        builtin: Option<vm::Builtin>,
        borrows: Borrows,
        span: crate::span::Span,
    ) {
        if let Some(b) = builtin
            && let Some(entry) = typed_rt::entry(b)
        {
            let site = self.site(
                span,
                SiteKind::Extern {
                    func,
                    types: types.into(),
                },
                0,
            );
            if entry.charges_steps {
                self.a.mov_mr(CX, cx_off(STEPS_LEFT), STEPS);
            }
            // Populate System V C ABI arguments safely (parallel moves prevent reg clobbering):
            // int/ptr args: [0]=cx, [1]=site, then non-F64 params, then out SlotPtr if ret==Value.
            // Any int/ptr arg index >= 6 goes to `[rsp + (idx - 6) * 8]`.
            let mut scalar_moves: Vec<(ScalarLoc, ScalarLoc)> = Vec::new();
            let mut slot_leas: Vec<(usize, i32)> = Vec::new();
            let mut int_idx = 2usize;
            let mut f64_idx = 0usize;
            for (&arg, &param) in args.iter().zip(entry.params) {
                match param {
                    vm::Param::F64 => {
                        let src = match self.frame.loc(arg) {
                            ValLoc::Xmm(x) => ScalarLoc::Xmm(x),
                            ValLoc::Word(off) => ScalarLoc::Word(off),
                            other => panic!("unexpected extern f64 arg loc {other:?}"),
                        };
                        let dst = ScalarLoc::Xmm(F64_ARGS[f64_idx]);
                        f64_idx += 1;
                        if src != dst {
                            scalar_moves.push((src, dst));
                        }
                    }
                    vm::Param::I64 => {
                        let src = match self.frame.loc(arg) {
                            ValLoc::Reg(r) => ScalarLoc::Reg(r),
                            ValLoc::Word(off) => ScalarLoc::Word(off),
                            other => panic!("unexpected extern int arg loc {other:?}"),
                        };
                        let dst = if int_idx < 6 {
                            ScalarLoc::Reg(C_INT_ARGS[int_idx])
                        } else {
                            ScalarLoc::Word(((int_idx - 6) * 8) as i32)
                        };
                        int_idx += 1;
                        if src != dst {
                            scalar_moves.push((src, dst));
                        }
                    }
                    vm::Param::Read | vm::Param::Take => {
                        slot_leas.push((int_idx, self.frame.slot_off(arg)));
                        int_idx += 1;
                    }
                }
            }
            if entry.ret == Kind::Value {
                slot_leas.push((int_idx, self.frame.slot_off(dst.unwrap())));
            }
            self.emit_parallel_scalar_moves(scalar_moves);
            for (idx, off) in slot_leas {
                if idx < 6 {
                    self.a.lea(C_INT_ARGS[idx], RSP, off);
                } else {
                    self.a.lea(RAX, RSP, off);
                    self.a.mov_mr(RSP, ((idx - 6) * 8) as i32, RAX);
                }
            }
            self.a.mov_rr(RDI, CX);
            self.a.mov_imm(RSI, site);
            self.a.mov_imm(RAX, entry.address);
            self.a.call_r(RAX);
            if entry.charges_steps {
                self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
            }
            self.a.test_rr(RAX, RAX);
            self.a.jcc(Cond::Ne, self.stop_epilogue);
            if entry.ret != Kind::Value && entry.ret != Kind::Unit {
                // `Out { status: rax, value: rdx }`.
                self.store_word_bits(dst.unwrap(), RDX);
            }
            return;
        }

        // General `rt_extern(cx, site, args, count, out)` path (host effects & JSON).
        for (i, &arg) in args.iter().enumerate() {
            let take_owned = !borrows.has(i);
            self.put_boxed(arg, self.frame.arg_off(i as u32), take_owned);
        }
        let dk = dst.map_or(Kind::Unit, |d| self.func.kinds[d.0 as usize]);
        let out_off = if dk == Kind::Value {
            self.frame.slot_off(dst.unwrap())
        } else {
            self.frame.arg_off(0)
        };
        let site = self.site(
            span,
            SiteKind::Extern {
                func,
                types: types.into(),
            },
            0,
        );
        self.a.mov_mr(CX, cx_off(STEPS_LEFT), STEPS);
        self.a.mov_mr(CX, cx_off(CALLS_LEFT), CALLS);
        self.a.mov_rr(RDI, CX);
        self.a.mov_imm(RSI, site);
        self.a.lea(RDX, RSP, self.frame.arg_off(0));
        self.a.mov_imm(RCX, args.len() as u64);
        self.a.lea(R8, RSP, out_off);
        self.a.mov_imm(RAX, typed_rt::extern_address());
        self.a.call_r(RAX);
        self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
        self.a.test_rr(RAX, RAX);
        self.a.jcc(Cond::Ne, self.stop_epilogue);
        match dk {
            Kind::Unit => {}
            Kind::Value => {}
            Kind::Bool => {
                self.a.movzx8_rm(RAX, RSP, out_off + BOOL_OFF);
                self.store_int(dst.unwrap(), RAX);
                self.a.mov_mi(RSP, out_off + TAG_OFF, 0);
            }
            Kind::Int(_) | Kind::F64 => {
                self.a.mov_rm(RAX, RSP, out_off + PAYLOAD_OFF);
                self.store_word_bits(dst.unwrap(), RAX);
                self.a.mov_mi(RSP, out_off + TAG_OFF, 0);
            }
        }
    }

    fn mask_int(&mut self, kind: IntKind, r: Reg) {
        match kind {
            IntKind::I64 | IntKind::U64 => {}
            IntKind::I32 => self.a.movsxd(r, r),
            IntKind::U32 => self.a.mov32_rr(r, r),
            IntKind::U8 => self.a.movzx8_rr(r, r),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_int_arith(
        &mut self,
        dst: Val,
        kind: IntKind,
        op: Arith,
        a: Val,
        b: Val,
        proved: Proved,
        span: crate::span::Span,
    ) {
        let check_ov = self.audit || !proved.overflow;
        let check_zero = self.audit || !proved.zero;
        let flagged_ov = if proved.overflow {
            stops::audit::mask(stops::Kind::Overflow)
        } else {
            0
        };
        let flagged_zero = if proved.zero {
            stops::audit::mask(stops::Kind::ZeroDivision)
        } else {
            0
        };

        // Fast path: proved `Add`/`Sub`/`Mul` directly into destination register (zero spills!).
        if !check_ov
            && matches!(op, Arith::Add | Arith::Sub | Arith::Mul)
            && let ValLoc::Reg(rd) = self.frame.loc(dst)
        {
            if matches!(op, Arith::Add | Arith::Sub)
                && let Some(imm) = self.const_int_i32(b, kind.signed())
            {
                self.load_int(rd, a);
                match op {
                    Arith::Add => self.a.add_ri(rd, imm),
                    Arith::Sub => self.a.sub_ri(rd, imm),
                    _ => unreachable!(),
                }
                self.mask_int(kind, rd);
                return;
            }
            if self.frame.loc(b) != ValLoc::Reg(rd) {
                self.load_int(rd, a);
                let rb = self.read_int(b, RCX);
                match op {
                    Arith::Add => self.a.add_rr(rd, rb),
                    Arith::Sub => self.a.sub_rr(rd, rb),
                    Arith::Mul => self.a.imul_rr(rd, rb),
                    _ => unreachable!(),
                }
                self.mask_int(kind, rd);
                return;
            }
        }

        self.load_int(RAX, a);
        self.load_int(RCX, b);
        if check_ov || check_zero {
            self.a.mov_mr(CX, cx_off(OPERANDS), RAX);
            self.a.mov_mr(CX, cx_off(OPERANDS + 1), RCX);
        }

        match op {
            Arith::Add | Arith::Sub | Arith::Mul => match kind {
                IntKind::I64 => {
                    match op {
                        Arith::Add => self.a.add_rr(RAX, RCX),
                        Arith::Sub => self.a.sub_rr(RAX, RCX),
                        Arith::Mul => self.a.imul_rr(RAX, RCX),
                        _ => unreachable!(),
                    }
                    if check_ov {
                        self.emit_stop_branch(Cond::O, span, SiteKind::Arith(kind, op), flagged_ov);
                    }
                }
                IntKind::U64 => match op {
                    Arith::Add => {
                        self.a.add_rr(RAX, RCX);
                        if check_ov {
                            self.emit_stop_branch(
                                Cond::B,
                                span,
                                SiteKind::Arith(kind, op),
                                flagged_ov,
                            );
                        }
                    }
                    Arith::Sub => {
                        self.a.sub_rr(RAX, RCX);
                        if check_ov {
                            self.emit_stop_branch(
                                Cond::B,
                                span,
                                SiteKind::Arith(kind, op),
                                flagged_ov,
                            );
                        }
                    }
                    Arith::Mul => {
                        self.a.mul_r(RCX);
                        if check_ov {
                            self.emit_stop_branch(
                                Cond::O,
                                span,
                                SiteKind::Arith(kind, op),
                                flagged_ov,
                            );
                        }
                    }
                    _ => unreachable!(),
                },
                IntKind::I32 => {
                    // Operands are sign-extended in 64-bit registers; 64-bit add/sub/imul
                    // never overflows 64 bits for i32 inputs! Check fits in i32 via movsxd.
                    match op {
                        Arith::Add => self.a.add_rr(RAX, RCX),
                        Arith::Sub => self.a.sub_rr(RAX, RCX),
                        Arith::Mul => self.a.imul_rr(RAX, RCX),
                        _ => unreachable!(),
                    }
                    if check_ov {
                        self.a.movsxd(RDX, RAX);
                        self.a.cmp_rr(RAX, RDX);
                        self.emit_stop_branch(
                            Cond::Ne,
                            span,
                            SiteKind::Arith(kind, op),
                            flagged_ov,
                        );
                    } else {
                        self.mask_int(kind, RAX);
                    }
                }
                IntKind::U8 | IntKind::U32 => {
                    // Operands are zero-extended in 64-bit registers; 64-bit add/sub/imul
                    // never overflows 64 bits for u8/u32 inputs! Check `0 <= res <= MAX`.
                    match op {
                        Arith::Add => self.a.add_rr(RAX, RCX),
                        Arith::Sub => self.a.sub_rr(RAX, RCX),
                        Arith::Mul => self.a.imul_rr(RAX, RCX),
                        _ => unreachable!(),
                    }
                    if check_ov {
                        let max = if kind == IntKind::U8 {
                            u8::MAX as u64
                        } else {
                            u32::MAX as u64
                        };
                        self.a.mov_imm(RDX, max);
                        self.a.cmp_rr(RAX, RDX);
                        // Unsigned `>` catches both `> MAX` and negative underflow (huge u64)!
                        self.emit_stop_branch(Cond::A, span, SiteKind::Arith(kind, op), flagged_ov);
                    } else {
                        self.mask_int(kind, RAX);
                    }
                }
            },
            Arith::Div | Arith::Rem => {
                let done_div = self.a.label();
                if !self.audit && proved.bounded_remainder {
                    self.a.cmp_rr(RAX, RCX);
                    self.a.jcc(Cond::Ne, done_div);
                    self.a.xor32_rr(RAX, RAX);
                    self.a.bind(done_div);
                    self.store_int(dst, RAX);
                    return;
                }
                if check_zero {
                    self.a.test_rr(RCX, RCX);
                    self.emit_stop_branch(Cond::E, span, SiteKind::Arith(kind, op), flagged_zero);
                } else {
                    // Hardware `idiv`/`div` raises SIGFPE on zero even if a proof was forced wrong;
                    // match ARM64 and the typed interpreter (`0` for `/`, dividend for `%`).
                    let nonzero = self.a.label();
                    self.a.test_rr(RCX, RCX);
                    self.a.jcc(Cond::Ne, nonzero);
                    if op == Arith::Div {
                        self.a.xor32_rr(RAX, RAX);
                    }
                    self.a.jmp(done_div);
                    self.a.bind(nonzero);
                }
                if kind.signed() {
                    if check_ov {
                        let not_min = self.a.label();
                        let min_val = if kind == IntKind::I64 {
                            i64::MIN as u64
                        } else {
                            i32::MIN as i64 as u64
                        };
                        self.a.mov_imm(RDX, min_val);
                        self.a.cmp_rr(RAX, RDX);
                        self.a.jcc(Cond::Ne, not_min);
                        self.a.cmp_ri(RCX, -1);
                        self.emit_stop_branch(Cond::E, span, SiteKind::Arith(kind, op), flagged_ov);
                        self.a.bind(not_min);
                    } else if kind == IntKind::I64 {
                        // Hardware 64-bit `idiv` raises SIGFPE on `i64::MIN / -1`; match ARM64/TIR.
                        let do_idiv = self.a.label();
                        self.a.mov_imm(RDX, i64::MIN as u64);
                        self.a.cmp_rr(RAX, RDX);
                        self.a.jcc(Cond::Ne, do_idiv);
                        self.a.cmp_ri(RCX, -1);
                        self.a.jcc(Cond::Ne, do_idiv);
                        if op == Arith::Rem {
                            self.a.xor32_rr(RAX, RAX);
                        }
                        self.a.jmp(done_div);
                        self.a.bind(do_idiv);
                    }
                    self.a.cqo();
                    self.a.idiv_r(RCX);
                    if op == Arith::Rem {
                        self.a.mov_rr(RAX, RDX);
                    } else if !check_ov && kind == IntKind::I32 {
                        self.mask_int(IntKind::I32, RAX);
                    }
                } else {
                    self.a.xor32_rr(RDX, RDX);
                    self.a.div_r(RCX);
                    if op == Arith::Rem {
                        self.a.mov_rr(RAX, RDX);
                    }
                }
                self.a.bind(done_div);
            }
        }
        self.store_int(dst, RAX);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_int_bit(
        &mut self,
        dst: Val,
        kind: IntKind,
        op: BitOp,
        a: Val,
        b: Val,
        proved: bool,
        span: crate::span::Span,
    ) {
        self.load_int(RAX, a);
        match op {
            BitOp::And => {
                let rb = self.read_int(b, RCX);
                self.a.and_rr(RAX, rb);
            }
            BitOp::Or => {
                let rb = self.read_int(b, RCX);
                self.a.or_rr(RAX, rb);
            }
            BitOp::Xor => {
                let rb = self.read_int(b, RCX);
                self.a.xor_rr(RAX, rb);
            }
            BitOp::Shl | BitOp::Shr => {
                let check = self.audit || !proved;
                let width = kind.bits() as i32;
                if !check
                    && let Some(c) = self.const_int_i32(b, true)
                    && (0..width).contains(&c)
                {
                    let count = c as u8;
                    match op {
                        BitOp::Shl => {
                            self.a.shl_imm(RAX, count);
                            self.mask_int(kind, RAX);
                        }
                        BitOp::Shr => {
                            if kind.signed() {
                                self.a.sar_imm(RAX, count);
                            } else {
                                self.a.shr_imm(RAX, count);
                            }
                        }
                        _ => unreachable!(),
                    }
                    self.store_int(dst, RAX);
                    return;
                }
                self.load_int(RCX, b);
                let flagged = if proved {
                    stops::audit::mask(stops::Kind::Shift)
                } else {
                    0
                };
                if check {
                    self.a.mov_mr(CX, cx_off(OPERANDS), RAX);
                    self.a.mov_mr(CX, cx_off(OPERANDS + 1), RCX);
                    self.a.cmp_ri(RCX, width);
                    // Unsigned `>= width` catches negative counts and `>= width`.
                    self.emit_stop_branch(Cond::Ae, span, SiteKind::Bit(kind, op), flagged);
                }
                match op {
                    BitOp::Shl => {
                        if kind == IntKind::U32 {
                            self.a.shl32_cl(RAX);
                        } else {
                            self.a.shl_cl(RAX);
                            self.mask_int(kind, RAX);
                        }
                    }
                    BitOp::Shr => {
                        if kind.signed() {
                            self.a.sar_cl(RAX);
                        } else {
                            self.a.shr_cl(RAX);
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
        self.store_int(dst, RAX);
    }

    fn emit_compare(&mut self, dst: Val, kind: Kind, rel: Rel, a: Val, b: Val) {
        match kind {
            Kind::Unit => {
                let res = matches!(rel, Rel::Eq) as u64;
                self.a.mov_imm(RAX, res);
            }
            Kind::Bool => {
                let ra = self.read_int(a, RAX);
                let rb = self.read_int(b, RDX);
                self.a.cmp_rr(ra, rb);
                let cond = match rel {
                    Rel::Eq => Cond::E,
                    Rel::Ne => Cond::Ne,
                    _ => unreachable!(),
                };
                self.a.setcc(cond, RAX);
            }
            Kind::Int(ik) => {
                let ra = self.read_int(a, RAX);
                if let Some(imm) = self.const_int_i32(b, ik.signed()) {
                    self.a.cmp_ri(ra, imm);
                } else {
                    let rb = self.read_int(b, RDX);
                    self.a.cmp_rr(ra, rb);
                }
                let cond = if ik.signed() {
                    match rel {
                        Rel::Eq => Cond::E,
                        Rel::Ne => Cond::Ne,
                        Rel::Lt => Cond::L,
                        Rel::Le => Cond::Le,
                        Rel::Gt => Cond::G,
                        Rel::Ge => Cond::Ge,
                    }
                } else {
                    match rel {
                        Rel::Eq => Cond::E,
                        Rel::Ne => Cond::Ne,
                        Rel::Lt => Cond::B,
                        Rel::Le => Cond::Be,
                        Rel::Gt => Cond::A,
                        Rel::Ge => Cond::Ae,
                    }
                };
                self.a.setcc(cond, RAX);
            }
            Kind::F64 => {
                let xa = self.read_f64(a, XMM0);
                let xb = self.read_f64(b, XMM1);
                match rel {
                    Rel::Gt => {
                        self.a.ucomisd(xa, xb);
                        self.a.setcc(Cond::A, RAX);
                    }
                    Rel::Ge => {
                        self.a.ucomisd(xa, xb);
                        self.a.setcc(Cond::Ae, RAX);
                    }
                    Rel::Lt => {
                        self.a.ucomisd(xb, xa);
                        self.a.setcc(Cond::A, RAX);
                    }
                    Rel::Le => {
                        self.a.ucomisd(xb, xa);
                        self.a.setcc(Cond::Ae, RAX);
                    }
                    Rel::Eq => {
                        self.a.ucomisd(xa, xb);
                        self.a.setcc(Cond::E, RAX);
                        self.a.setcc(Cond::Np, RDX);
                        self.a.and_rr(RAX, RDX);
                    }
                    Rel::Ne => {
                        self.a.ucomisd(xa, xb);
                        self.a.setcc(Cond::Ne, RAX);
                        self.a.setcc(Cond::P, RDX);
                        self.a.or_rr(RAX, RDX);
                    }
                }
            }
            Kind::Value => unreachable!("Compare on Value"),
        }
        self.store_int(dst, RAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    #[test]
    fn sieve_hoists_the_kind_and_count_for_pushes_and_sets() {
        let source = include_str!("../../bench/lang/rift/sieve.rift");
        let (ws, _) = Workspace::build(vec![("sieve.rift".into(), source.into())], 1);
        let id = ws.lookup("sieve", "main").unwrap();
        let f = ws.typed(id).unwrap();
        let frame = Frame::build(f).unwrap();
        for push in [true, false] {
            assert!(frame.list_loops.iter().any(|lp| lp.accesses.iter().any(
                |(&(bi, ii), &(_, index))| {
                    let op = &f.blocks[bi].insts[ii].op;
                    let list = lp.lists[index];
                    list.kind == layout::KIND_BOOLS
                        && list.writes
                        && if push {
                            matches!(op, Op::ListPush { .. }) && list.len.is_none()
                        } else {
                            matches!(op, Op::ListSet { .. })
                        }
                }
            )));
        }
    }

    /// The `.rift` files of `dir`, and those of each directory in it, each program by its
    /// path from the root of the repository.
    fn programs(dir: &str) -> Vec<(String, Vec<(String, String)>)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let entries = |dir: &std::path::Path| {
            let mut all: Vec<_> = (std::fs::read_dir(dir).unwrap())
                .map(|e| e.unwrap().path())
                .collect();
            all.sort();
            all
        };
        let read = |path: &std::path::Path| {
            let name = path.strip_prefix(root).unwrap().to_string_lossy();
            (name.into_owned(), std::fs::read_to_string(path).unwrap())
        };
        let rift = |path: &std::path::PathBuf| path.extension().is_some_and(|e| e == "rift");
        (entries(&root.join(dir)).iter())
            .map(|path| {
                let files = match path.is_file() {
                    true => vec![path.clone()],
                    false => entries(path),
                };
                let files: Vec<_> = files.iter().filter(|p| rift(p)).map(|p| read(p)).collect();
                (path.to_string_lossy().into_owned(), files)
            })
            .filter(|(_, files)| !files.is_empty())
            .collect()
    }

    /// Prints the machine code of the graph of every function of the benchmarks, the
    /// examples, and the prelude, without the entry stub, and with each address of a
    /// runtime function as zeros. Two builds that print the same text make the same code:
    /// `cargo test --release --target x86_64-apple-darwin --lib every_typed_code -- --ignored
    /// --nocapture`. The arm64 backend has `every_typed_form_and_code_printed`.
    #[test]
    #[ignore]
    fn every_typed_code_printed() {
        // The addresses of the runtime functions are within 256 MB of one of them.
        let near = |v: u64| v.abs_diff(typed_rt::stop_address()) < 256 << 20;
        for (name, files) in (["bench/lang/rift", "examples"].iter()).flat_map(|d| programs(d)) {
            let (ws, _) = match <[_; 1]>::try_from(files) {
                Ok([(path, source)]) => Workspace::build_standalone(path, source, 1),
                Err(files) => Workspace::build(files, 1),
            };
            println!("== {}", &name[env!("CARGO_MANIFEST_DIR").len() + 1..]);
            for id in 0..ws.headers.len() as SymbolId {
                if ws.typed(id).is_err() || crate::tir::qualifies(&ws, id).is_err() {
                    continue;
                }
                let qualified = crate::tir::Qualified::new(&ws);
                let graph = qualified.graph(id);
                let names: Vec<SymbolId> = graph.iter().map(|f| f.symbol).collect();
                let items = graph.iter().flat_map(|f| function_items(f)).collect();
                let Some(unit) = prepare(items, &names) else {
                    println!("{}: no machine code", graph[0].name);
                    continue;
                };
                let named: Vec<(SymbolId, &Func)> = (unit.named().iter())
                    .map(|&s| (s, *graph.iter().find(|f| f.symbol == s).unwrap()))
                    .collect();
                let (numbers, units) = (number_graphs(&graph), std::slice::from_ref(&unit));
                let g =
                    generate(0, units, &numbers, &HashMap::new(), &named, false, false, 1).unwrap();
                let first = *g.units[0].starts.values().min().unwrap();
                let mut code = g.words[first..].to_vec();
                for at in 0..code.len().saturating_sub(7) {
                    if near(u64::from_le_bytes(code[at..at + 8].try_into().unwrap())) {
                        code[at..at + 8].fill(0);
                    }
                }
                println!(
                    "{}: deepest {}, {} bytes",
                    graph[0].name,
                    unit.deepest(),
                    code.len()
                );
                for line in code.chunks(32) {
                    println!(
                        "{}",
                        line.iter().map(|b| format!("{b:02x}")).collect::<String>()
                    );
                }
            }
        }
    }
}
