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
//!   - Up to 8 integer/`Bool`/owned-slot-pointer parameters in `rdi, rsi, rdx, rcx, r8, r9, r10, r11`
//!   - Up to 8 `F64` parameters in `xmm0..xmm7`
//!   - Owned result slot pointer in `rax`
//!   - Return value in `rax` (integer/`Bool`) or `xmm0` (`F64`), stop flag in `r15`
//! - Stack alignment: `rsp` is 16-byte aligned before every `call` instruction.
//!
//! No `unsafe` lives in this module.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::store::{Batch, BatchId, EntryCode, Tables, table_index};
use super::typed_rt::{
    self, ARGS, CALLS_LEFT, ENTRIES, OPERANDS, RESULT_ADDRESS, RESULT_D, RESULT_X, SAVED_SP,
    STACK_FLOOR, STEPS_LEFT, Site, SiteKind,
};
use super::x64::{
    Asm, Cond, Label, R8, R9, R10, R11, R12, R13, R14, R15, RAX, RBP, RBX, RCX, RDI, RDX, RSI, RSP,
    Reg, XMM0, XMM1, XMM2, XMM3, XMM4, XMM5, XMM6, XMM7, Xmm,
};
use crate::check::{IntKind, SymbolId};
use crate::compile::{Arith, BitOp, Rel};
use crate::stops;
use crate::tir::{Borrows, Builtin, Const, End, Func, Kind, Op, Part, Proved, Target, Val};
use crate::value::{Value, layout};
use crate::vm::{self, MAX_FRAMES};

const VALUE_SIZE: u32 = layout::SIZE as u32;
const TAG_OFF: i32 = layout::TAG as i32;
const PAYLOAD_OFF: i32 = layout::PAYLOAD as i32;
const BOOL_OFF: i32 = layout::BOOL as i32;
const BOOL_SHIFT: u8 = (8 * (layout::BOOL % 8)) as u8;
const VARIANT_TAG_OFF: i32 = layout::VARIANT_TAG as i32;
const PLAIN_TAG: u8 = layout::TAG_F64;

const LIST_LEN_OFF: i32 = layout::LIST_LEN as i32;
const LIST_DATA_OFF: i32 = layout::LIST_DATA as i32;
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
/// - `[rsp + owned_base .. owned_base + owned_count * 16)`: owned 16-byte `Value` slots
///   (including the scratch `arg_area` immediately after user owned slots so one
///   `rt_drop_slots` drops everything on stop/panic)
/// - `[rsp + borrowed_base .. borrowed_base + borrowed_count * 16)`: borrowed 16-byte `Value` slots
/// - `[rsp + word_base .. word_base + word_count * 8)`: 8-byte slots for numbers/`Bool`,
///   saved owned result pointer (when `ret == Kind::Value`), and jump-move scratch
struct Frame {
    /// Total bytes subtracted from `rsp` (`% 16 == 0`).
    size: u32,
    /// Offset of first owned 16-byte slot (also start of `rt_drop_slots` region).
    owned_base: u32,
    /// Number of owned slots (user owned slots + `arg_area_slots`).
    total_owned: u32,
    /// Offset of `arg_area` (contiguous scratch 16-byte slots inside `owned` region).
    arg_area_base: u32,
    /// Offset of saved owned result pointer (`rax` on entry) if `ret == Kind::Value`.
    result_ptr_off: Option<i32>,
    /// Offset of 8-byte scratch word used to break cycles in jump argument moves.
    cycle_word_off: i32,
    /// Offset of 16-byte scratch slot used to break cycles in borrowed jump moves.
    cycle_borrow_off: i32,
    /// Offset of 16-byte scratch slot used to break cycles in owned jump moves (inside owned region).
    cycle_owned_off: i32,
    /// Where each `Val` lives in this frame.
    locs: Vec<ValLoc>,
}

#[derive(Clone, Copy, Debug)]
enum ValLoc {
    Unit,
    Word(i32),
    Owned(i32),
    Borrowed(i32),
}

impl Frame {
    fn build(f: &Func) -> Option<Frame> {
        // Check parameter register limits (8 int/bool/owned, 8 F64), matching arm64 `fits`.
        let (mut ints, mut f64s) = (0usize, 0usize);
        for &p in &f.params {
            match f.kind(p) {
                Kind::Unit => {}
                Kind::F64 => f64s += 1,
                Kind::Int(_) | Kind::Bool | Kind::Value => ints += 1,
            }
        }
        if ints > 8 || f64s > 8 {
            return None;
        }
        // Check which Val ids are borrowed (Op::Borrow or borrowed parameters).
        let mut is_borrowed = vec![false; f.kinds.len()];
        for (i, &p) in f.params.iter().enumerate() {
            if f.kind(p) == Kind::Value && f.borrows.has(i) {
                is_borrowed[p.0 as usize] = true;
            }
        }
        // Compute max scratch arg_area slots needed and detect Op::Borrow outputs.
        let mut max_arg_area: u32 = 2; // at least 2 for Wait / ListSet / ListPush boxing
        let mut max_c_stack_args: u32 = 0;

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
                    Op::UpdateRecord { values, .. } => {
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
                                max_c_stack_args = max_c_stack_args.max((n_int - 6) as u32);
                            }
                        } else {
                            max_arg_area = max_arg_area.max(args.len() as u32);
                        }
                    }
                    Op::Call { args, .. } | Op::CallLambda { args, .. } => {
                        // A Call with owned args only passes pointers; if any arg is boxed? No.
                        let _ = args;
                    }
                    _ => {}
                }
            }
        }
        // Check if any block param is borrowed (propagated from Jump/Branch passing a borrowed Val).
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

        // Assign slot indices.
        let mut owned_idx = 0u32;
        let mut borrowed_idx = 0u32;
        let mut word_idx = 0u32;
        let mut raw_locs = Vec::with_capacity(f.kinds.len());
        for (i, &k) in f.kinds.iter().enumerate() {
            match k {
                Kind::Unit => raw_locs.push((0u8, 0u32)),
                Kind::Int(_) | Kind::Bool | Kind::F64 => {
                    raw_locs.push((1, word_idx));
                    word_idx += 1;
                }
                Kind::Value => {
                    if is_borrowed[i] {
                        raw_locs.push((3, borrowed_idx));
                        borrowed_idx += 1;
                    } else {
                        raw_locs.push((2, owned_idx));
                        owned_idx += 1;
                    }
                }
            }
        }

        let out_args_bytes = align16(max_c_stack_args * 8);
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
        let cycle_word_idx = word_idx;
        word_idx += 1;

        let total_bytes = align16(word_base + word_idx * 8);
        if total_bytes > MAX_FRAME_BYTES {
            return None;
        }

        let mut locs = Vec::with_capacity(raw_locs.len());
        for (tag, idx) in raw_locs {
            locs.push(match tag {
                0 => ValLoc::Unit,
                1 => ValLoc::Word((word_base + idx * 8) as i32),
                2 => ValLoc::Owned((owned_base + idx * VALUE_SIZE) as i32),
                _ => ValLoc::Borrowed((borrowed_base + idx * VALUE_SIZE) as i32),
            });
        }

        Some(Frame {
            size: total_bytes,
            owned_base,
            total_owned,
            arg_area_base,
            result_ptr_off: result_ptr_idx.map(|i| (word_base + i * 8) as i32),
            cycle_word_off: (word_base + cycle_word_idx * 8) as i32,
            cycle_borrow_off: (borrowed_base + cycle_borrow_idx * VALUE_SIZE) as i32,
            cycle_owned_off: (owned_base + cycle_owned_idx * VALUE_SIZE) as i32,
            locs,
        })
    }

    /// Bytes this function's frame uses on the stack (including saved `rbp` and return address).
    fn stack_bytes(&self) -> u32 {
        self.size + 16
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

    fn word_off(&self, v: Val) -> i32 {
        match self.loc(v) {
            ValLoc::Word(off) => off,
            other => panic!("expected word slot for {v:?}, got {other:?}"),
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
    let mut main_frame = 0u32;
    let mut line_keys = Vec::new();

    for item in items {
        let frame = Frame::build(item.func)?;
        let bytes = frame.stack_bytes();
        if item.kind == ItemKind::Function {
            main_frame = bytes;
        }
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
    pub units: Vec<UnitWords>,
    pub named: Vec<(usize, usize)>,
    pub dumped: Vec<()>,
}

pub(super) fn write_dump(_g: &Generated, _base: u64) {}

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
        let generated = generate(0, units, &numbers, &HashMap::new(), &named_funcs, false)?;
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
/// Inputs: `rdi = arg_area`, `rsi = f_slot`, `rax = out_slot`.
fn emit_value_entry(a: &mut Asm, target: &Func, link: &mut Linker, key: Key, captures: u32) {
    let declared = target.params.len() - captures as usize;
    let room = align16(captures * VALUE_SIZE + 32);
    let area_off = (captures * VALUE_SIZE) as i32;
    let out_off = area_off + 8;
    let saved_res_off = area_off + 16;

    let epilogue = a.label();
    let stopped = a.label();

    a.push(RBP);
    a.mov_rr(RBP, RSP);
    a.sub_ri(RSP, room as i32);
    a.mov_mr(RSP, area_off, RDI);
    a.mov_mr(RSP, out_off, RAX);

    // Zero capture slots to `Unit`.
    for i in 0..captures {
        a.mov_mi(RSP, (i * VALUE_SIZE) as i32 + TAG_OFF, 0);
    }

    // `rt_captures(cx, f_slot, rsp, captures) -> u64`
    if captures > 0 {
        // `rsi` still holds `f_slot`.
        a.mov_rr(RDI, CX);
        a.mov_rr(RDX, RSP);
        a.mov_imm(RCX, captures as u64);
        a.mov_imm(RAX, typed_rt::captures_address());
        a.call_r(RAX);
        a.test_rr(RAX, RAX);
        a.jcc(Cond::Ne, stopped);
    } else {
        // Still must drop/take the function value slot (`rt_captures(..., 0)` takes and drops it!).
        a.mov_rr(RDI, CX);
        a.mov_rr(RDX, RSP);
        a.xor32_rr(RCX, RCX);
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
    let mut xi = 0usize;
    let mut fi = 0usize;
    for (p_idx, &p) in target.params.iter().enumerate() {
        let k = target.kind(p);
        let (base, slot_off) = if p_idx < declared {
            (RAX, (p_idx as u32 * VALUE_SIZE) as i32)
        } else {
            (RSP, ((p_idx - declared) as u32 * VALUE_SIZE) as i32)
        };
        match k {
            Kind::Unit => {
                // Leave Unit in slot (already Unit).
            }
            Kind::Bool => {
                let dst = INT_ARGS[xi];
                xi += 1;
                a.movzx8_rm(dst, base, slot_off + BOOL_OFF);
                a.mov_mi(base, slot_off + TAG_OFF, 0);
            }
            Kind::Int(_) => {
                let dst = INT_ARGS[xi];
                xi += 1;
                a.mov_rm(dst, base, slot_off + PAYLOAD_OFF);
                a.mov_mi(base, slot_off + TAG_OFF, 0);
            }
            Kind::F64 => {
                let dst = F64_ARGS[fi];
                fi += 1;
                a.movsd_xm(dst, base, slot_off + PAYLOAD_OFF);
                a.mov_mi(base, slot_off + TAG_OFF, 0);
            }
            Kind::Value => {
                let dst = INT_ARGS[xi];
                xi += 1;
                a.lea(dst, base, slot_off);
            }
        }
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
        a.mov_rr(RSI, RSP);
        a.mov_imm(RDX, captures as u64);
        a.mov_imm(RAX, typed_rt::drop_slots_address());
        a.call_r(RAX);
    }
    a.jmp(epilogue);

    a.bind(stopped);
    a.mov_imm(STOP, 1);
    if captures > 0 {
        a.mov_rr(RDI, CX);
        a.mov_rr(RSI, RSP);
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

pub(super) fn generate(
    batch: BatchId,
    units: &[Prepared],
    number_set: &HashSet<SymbolId>,
    outside: &HashMap<SymbolId, u64>,
    named: &[(SymbolId, &Func)],
    audit: bool,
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
        outside: outside.clone(),
        veneers: Vec::new(),
        far: Vec::new(),
    };
    let mut sites = Vec::new();
    let mut values = Vec::new();
    let mut positions = Vec::new();
    let mut unit_outs = Vec::with_capacity(units.len());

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
                colds: Vec::new(),
                around: Vec::new(),
            };
            fg.emit(proved_lbl);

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
        units: unit_outs,
        named: named_out,
        dumped: Vec::new(),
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
    colds: Vec<Cold>,
    around: Vec<crate::span::Span>,
}

impl<'a, 'f> FnGen<'a, 'f> {
    fn site(&mut self, span: crate::span::Span, kind: SiteKind, flagged: u16) -> u64 {
        let idx = self.sites.len();
        self.sites.push(Site {
            func: self.func.symbol,
            span,
            kind,
            around: self.around.clone().into_boxed_slice(),
            flagged: if self.audit { flagged } else { 0 },
        });
        table_index(self.batch, idx)
    }

    fn const_value_index(&mut self, v: Value) -> u64 {
        let idx = self.values.len();
        self.values.push(v);
        table_index(self.batch, idx)
    }

    fn positions_index(&mut self, pos: Box<[u16]>) -> u64 {
        let idx = self.positions.len();
        self.positions.push(pos);
        table_index(self.batch, idx)
    }

    fn emit(&mut self, proved_lbl: Option<Label>) {
        self.epilogue = self.a.label();
        self.stop_epilogue = self.a.label();
        self.block_labels = (0..self.func.blocks.len())
            .map(|_| self.a.label())
            .collect();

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

        for bi in 1..self.func.blocks.len() {
            self.a.bind(self.block_labels[bi]);
            self.emit_block(bi, None);
        }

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
                    self.a.mov_rr(RDI, CX);
                    self.a.mov_imm(RSI, site);
                    self.a.mov_imm(RAX, typed_rt::steps_address());
                    self.a.call_r(RAX);
                    self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
                    self.a.test_rr(RAX, RAX);
                    self.a.jcc(Cond::Ne, self.stop_epilogue);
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

        // Normal epilogue.
        self.a.bind(self.epilogue);
        self.a.mov_rr(RSP, RBP);
        self.a.pop(RBP);
        self.a.ret();
    }

    /// Emits function prologue: saves `rbp`, allocates 16-byte aligned frame, saves owned
    /// result pointer, stores incoming parameters into frame slots, and initializes every
    /// remaining owned slot (and `arg_area`) to `Unit` (`0`).
    fn emit_prologue(&mut self) {
        self.a.push(RBP);
        self.a.mov_rr(RBP, RSP);
        if self.frame.size > 0 {
            self.a.sub_ri(RSP, self.frame.size as i32);
        }
        if let Some(off) = self.frame.result_ptr_off {
            self.a.mov_mr(RSP, off, RAX);
        }
        // Store incoming params into their frame slots FIRST while `INT_ARGS` & `F64_ARGS` are live.
        let mut written_owned = HashSet::new();
        let mut xi = 0usize;
        let mut fi = 0usize;
        for (i, &v) in self.func.params.iter().enumerate() {
            let k = self.func.kind(v);
            match k {
                Kind::Unit => {}
                Kind::Int(_) | Kind::Bool => {
                    let r = INT_ARGS[xi];
                    xi += 1;
                    self.a.mov_mr(RSP, self.frame.word_off(v), r);
                }
                Kind::F64 => {
                    let x = F64_ARGS[fi];
                    fi += 1;
                    self.a.movsd_mx(RSP, self.frame.word_off(v), x);
                }
                Kind::Value => {
                    let ptr_reg = INT_ARGS[xi];
                    xi += 1;
                    let dst_off = self.frame.slot_off(v);
                    // Copy 16 bytes from caller's slot (`ptr_reg`) to our slot (`[rsp + dst_off]`).
                    // `rax` is free (already saved `result_ptr_off`).
                    self.a.mov_rm(RAX, ptr_reg, TAG_OFF);
                    self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
                    self.a.mov_rm(RAX, ptr_reg, PAYLOAD_OFF);
                    self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
                    if !self.func.borrows.has(i) {
                        // Owned parameter: caller gave it up, leave `Unit` in caller's slot.
                        self.a.mov_mi(ptr_reg, TAG_OFF, 0);
                        written_owned.insert(dst_off);
                    }
                }
            }
        }
        // Now all caller-saved regs (`rax, rdi, rsi, rdx, rcx`) are completely free.
        // Zero all owned slots (and `arg_area`) that were not already populated by owned params.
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

    fn emit_block(&mut self, bi: usize, entry_override: Option<Target>) {
        self.emit_block_body(bi);
        if let Some(t) = entry_override {
            self.emit_jump(&t);
            return;
        }
        let b = &self.func.blocks[bi];
        self.around = self.func.calls_around(b.inlined);
        match &b.end {
            End::Entry { checked, .. } => self.emit_jump(checked),
            End::Jump(t) => self.emit_jump(t),
            End::Branch { cond, then, els } => {
                let els_lbl = self.a.label();
                self.a.mov_rm(RAX, RSP, self.frame.word_off(*cond));
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::E, els_lbl);
                self.emit_jump(then);
                self.a.bind(els_lbl);
                self.emit_jump(els);
            }
            End::Return(v) => {
                match self.func.ret {
                    Kind::Unit => {}
                    Kind::Int(_) | Kind::Bool => {
                        self.a.mov_rm(RAX, RSP, self.frame.word_off(*v));
                    }
                    Kind::F64 => {
                        self.a.movsd_xm(XMM0, RSP, self.frame.word_off(*v));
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

    fn emit_block_body(&mut self, bi: usize) {
        let b = &self.func.blocks[bi];
        self.around = self.func.calls_around(b.inlined);
        for inst in &b.insts {
            self.emit_inst(inst.dst, &inst.op, inst.span);
        }
    }

    /// Parallel move of `target.args` to `target.block`'s parameters, handling cycles safely.
    fn emit_jump(&mut self, t: &Target) {
        let dst_params = &self.func.blocks[t.block.0 as usize].params;
        // Partition moves by category (word, owned, borrowed); they live in disjoint frame regions.
        let mut word_moves: Vec<(i32, i32)> = Vec::new();
        let mut owned_moves: Vec<(i32, i32)> = Vec::new();
        let mut borrow_moves: Vec<(i32, i32)> = Vec::new();
        for (&src, &dst) in t.args.iter().zip(dst_params) {
            match (self.frame.loc(src), self.frame.loc(dst)) {
                (ValLoc::Unit, ValLoc::Unit) => {}
                (ValLoc::Word(s), ValLoc::Word(d)) => {
                    if s != d {
                        word_moves.push((s, d));
                    }
                }
                (ValLoc::Owned(s), ValLoc::Owned(d)) => {
                    if s != d {
                        owned_moves.push((s, d));
                    }
                }
                (ValLoc::Borrowed(s), ValLoc::Borrowed(d))
                | (ValLoc::Owned(s), ValLoc::Borrowed(d)) => {
                    if s != d {
                        borrow_moves.push((s, d));
                    }
                }
                (a, b) => panic!("incompatible jump move {a:?} -> {b:?}"),
            }
        }
        self.emit_parallel_word_moves(word_moves);
        self.emit_parallel_slot_moves(owned_moves, true, self.frame.cycle_owned_off);
        self.emit_parallel_slot_moves(borrow_moves, false, self.frame.cycle_borrow_off);
        self.a.jmp(self.block_labels[t.block.0 as usize]);
    }

    fn emit_parallel_word_moves(&mut self, mut moves: Vec<(i32, i32)>) {
        let scratch = self.frame.cycle_word_off;
        while !moves.is_empty() {
            if let Some(pos) = moves
                .iter()
                .position(|&(_, d)| !moves.iter().any(|&(s, _)| s == d))
            {
                let (s, d) = moves.swap_remove(pos);
                self.a.mov_rm(RAX, RSP, s);
                self.a.mov_mr(RSP, d, RAX);
            } else {
                // Break cycle using `scratch`.
                let (s, d) = moves[0];
                self.a.mov_rm(RAX, RSP, d);
                self.a.mov_mr(RSP, scratch, RAX);
                for m in &mut moves {
                    if m.0 == d {
                        m.0 = scratch;
                    }
                }
                let _ = s;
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

    fn copy_slot(&mut self, src_off: i32, dst_off: i32, clear_src: bool) {
        self.a.mov_rm(RAX, RSP, src_off + TAG_OFF);
        self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
        self.a.mov_rm(RAX, RSP, src_off + PAYLOAD_OFF);
        self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
        if clear_src {
            self.a.mov_mi(RSP, src_off + TAG_OFF, 0);
        }
    }

    /// Boxes `v` (any kind) into `[rsp + dst_off]`; if `v` is `Kind::Value`, moves it when
    /// `take_owned` is true or copies it (via `rt_dup`) when `take_owned` is false.
    fn put_boxed(&mut self, v: Val, dst_off: i32, take_owned: bool) {
        match self.func.kinds[v.0 as usize] {
            Kind::Unit => {
                self.a.mov_mi(RSP, dst_off + TAG_OFF, 0);
            }
            Kind::Bool => {
                self.a.mov_rm(RAX, RSP, self.frame.word_off(v));
                self.a.shl_imm(RAX, BOOL_SHIFT);
                self.a.add_ri(RAX, layout::TAG_BOOL as i32);
                self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
            }
            Kind::Int(_) => {
                self.a
                    .mov_mi(RSP, dst_off + TAG_OFF, layout::TAG_INT as i32);
                self.a.mov_rm(RAX, RSP, self.frame.word_off(v));
                self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
            }
            Kind::F64 => {
                self.a
                    .mov_mi(RSP, dst_off + TAG_OFF, layout::TAG_F64 as i32);
                self.a.mov_rm(RAX, RSP, self.frame.word_off(v));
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

    /// Duplicates `Value` from `[rsp + src_off]` into `[rsp + dst_off]` (inline for plain
    /// values, `rt_dup` for heap values).
    fn emit_dup(&mut self, src_off: i32, dst_off: i32) {
        let slow = self.a.label();
        let done = self.a.label();
        self.a.movzx8_rm(RAX, RSP, src_off + TAG_OFF);
        self.a.cmp_ri(RAX, PLAIN_TAG as i32);
        self.a.jcc(Cond::A, slow);
        self.copy_slot(src_off, dst_off, false);
        self.a.jmp(done);

        self.a.bind(slow);
        self.a.mov_rr(RDI, CX);
        self.a.lea(RSI, RSP, src_off);
        self.a.lea(RDX, RSP, dst_off);
        self.a.mov_imm(RAX, typed_rt::dup_address());
        self.a.call_r(RAX);
        self.a.test_rr(RAX, RAX);
        self.a.jcc(Cond::Ne, self.stop_epilogue);

        self.a.bind(done);
    }

    /// Drops `Value` at `[rsp + slot_off]` (inline for plain values, `rt_drop` for heap).
    fn emit_drop(&mut self, slot_off: i32) {
        let slow = self.a.label();
        let done = self.a.label();
        self.a.movzx8_rm(RAX, RSP, slot_off + TAG_OFF);
        self.a.cmp_ri(RAX, PLAIN_TAG as i32);
        self.a.jcc(Cond::A, slow);
        self.a.mov_mi(RSP, slot_off + TAG_OFF, 0);
        self.a.jmp(done);

        self.a.bind(slow);
        self.a.mov_rr(RDI, CX);
        self.a.lea(RSI, RSP, slot_off);
        self.a.mov_imm(RAX, typed_rt::drop_address());
        self.a.call_r(RAX);
        self.a.test_rr(RAX, RAX);
        self.a.jcc(Cond::Ne, self.stop_epilogue);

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
                match *c {
                    Const::Unit => {}
                    Const::Bool(b) => {
                        self.a.mov_imm(RAX, b as u64);
                        self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
                    }
                    Const::Int(n) => {
                        self.a.mov_imm(RAX, n as u64);
                        self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
                    }
                    Const::F64(x) => {
                        self.a.mov_imm(RAX, x.to_bits());
                        self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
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
                self.a.mov_rm(RAX, RSP, self.frame.word_off(*a));
                self.a.not(RAX);
                self.mask_int(*kind, RAX);
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
            }
            Op::IntNeg { kind, a, proved } => {
                let d = dst.unwrap();
                let check = self.audit || !*proved;
                let flagged = stops::audit::flags(op);
                self.a.mov_rm(RAX, RSP, self.frame.word_off(*a));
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
                        }
                    }
                    _ => unreachable!("IntNeg on unsigned kind"),
                }
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
            }
            Op::F64Arith { op, a, b } => {
                let d = dst.unwrap();
                self.a.movsd_xm(XMM0, RSP, self.frame.word_off(*a));
                self.a.movsd_xm(XMM1, RSP, self.frame.word_off(*b));
                match *op {
                    Arith::Add => self.a.addsd(XMM0, XMM1),
                    Arith::Sub => self.a.subsd(XMM0, XMM1),
                    Arith::Mul => self.a.mulsd(XMM0, XMM1),
                    Arith::Div => self.a.divsd(XMM0, XMM1),
                    Arith::Rem => {
                        self.a.mov_imm(RAX, typed_rt::f64_rem_address());
                        self.a.call_r(RAX);
                    }
                }
                self.a.movsd_mx(RSP, self.frame.word_off(d), XMM0);
            }
            Op::F64Neg { a } => {
                let d = dst.unwrap();
                self.a.mov_rm(RAX, RSP, self.frame.word_off(*a));
                self.a.mov_imm(RDX, 0x8000_0000_0000_0000);
                self.a.xor_rr(RAX, RDX);
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
            }
            Op::Compare { kind, rel, a, b } => {
                self.emit_compare(dst.unwrap(), *kind, *rel, *a, *b);
            }
            Op::Not { a } => {
                let d = dst.unwrap();
                self.a.mov_rm(RAX, RSP, self.frame.word_off(*a));
                self.a.xor_ri(RAX, 1);
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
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
                    self.a.mov_rm(RAX, RSP, self.frame.word_off(*cond));
                    self.a.test_rr(RAX, RAX);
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
            Op::Enter => {
                self.a.test_rr(CALLS, CALLS);
                self.emit_stop_branch(Cond::E, span, SiteKind::Nesting, 0);
                self.a.sub_ri(CALLS, 1);
            }
            Op::Leave => {
                self.a.add_ri(CALLS, 1);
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
                        self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
                    }
                    Kind::Int(_) | Kind::F64 => {
                        self.a.mov_rm(RAX, RSP, src_off + PAYLOAD_OFF);
                        self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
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
                let site = self.site(span, SiteKind::Index, 0);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(*list));
                self.a.mov_rm(RCX, RSP, self.frame.word_off(*index));
                self.a.lea(R8, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::index_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::BytesGet { bytes, index } => {
                let d = dst.unwrap();
                let bytes_off = self.frame.slot_off(*bytes);
                self.a.mov_rm(RDI, RSP, bytes_off + PAYLOAD_OFF); // Items header ptr
                self.a.mov_rm(RDX, RDI, LIST_LEN_OFF); // len
                self.a.mov_rm(RSI, RSP, self.frame.word_off(*index)); // index
                self.a.mov_mr(CX, cx_off(OPERANDS), RSI);
                self.a.mov_mr(CX, cx_off(OPERANDS + 1), RDX);
                self.a.cmp_rr(RSI, RDX);
                self.emit_stop_branch(Cond::Ae, span, SiteKind::BytesIndex, 0);
                self.a.movzx8_rm_sib(RAX, RDI, RSI, 0, LIST_DATA_OFF);
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
            }
            Op::BytesRead {
                bytes,
                at,
                width,
                big,
            } => {
                let d = dst.unwrap();
                let w = width.bytes() as i32;
                let bytes_off = self.frame.slot_off(*bytes);
                self.a.mov_rm(RDI, RSP, bytes_off + PAYLOAD_OFF);
                self.a.mov_rm(RDX, RDI, LIST_LEN_OFF); // len
                self.a.mov_rm(RSI, RSP, self.frame.word_off(*at)); // at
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
                        self.a.movzx16_rm_sib(RAX, RDI, RSI, 0, LIST_DATA_OFF);
                        if *big {
                            self.a.bswap16(RAX);
                        }
                    }
                    4 => {
                        self.a.mov32_rm_sib(RAX, RDI, RSI, 0, LIST_DATA_OFF);
                        if *big {
                            self.a.bswap32(RAX);
                        }
                    }
                    8 => {
                        self.a.mov_rm_sib(RAX, RDI, RSI, 0, LIST_DATA_OFF);
                        if *big {
                            self.a.bswap64(RAX);
                        }
                    }
                    _ => unreachable!(),
                }
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
            }
            Op::BytesPush { bytes, byte } => {
                let d = dst.unwrap();
                let site = self.site(span, SiteKind::Frame, 0);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(*bytes));
                self.a.mov_rm(RCX, RSP, self.frame.word_off(*byte));
                self.a.lea(R8, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::bytes_push_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::ListLen { list } => {
                let d = dst.unwrap();
                let off = self.frame.slot_off(*list);
                self.a.mov_rm(RAX, RSP, off + PAYLOAD_OFF);
                self.a.mov_rm(RAX, RAX, LIST_LEN_OFF);
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
            }
            Op::ListGet { list, index } => {
                let d = dst.unwrap();
                let site = self.site(span, SiteKind::Index, 0);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(*list));
                self.a.mov_rm(RCX, RSP, self.frame.word_off(*index));
                self.a.mov_imm(RAX, typed_rt::list_get_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                // `Out { status: rax, value: rdx }`.
                self.a.mov_mr(RSP, self.frame.word_off(d), RDX);
            }
            Op::ListSet { list, index, value } => {
                let d = dst.unwrap();
                let site = self.site(span, SiteKind::ListSet, 0);
                let item_off = if self.func.kinds[value.0 as usize] == Kind::Value {
                    self.frame.slot_off(*value)
                } else {
                    let off = self.frame.arg_off(0);
                    self.put_boxed(*value, off, true);
                    off
                };
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(*list));
                self.a.mov_rm(RCX, RSP, self.frame.word_off(*index));
                self.a.lea(R8, RSP, item_off);
                self.a.lea(R9, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::list_set_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::ListPush { list, value } => {
                let d = dst.unwrap();
                let item_off = if self.func.kinds[value.0 as usize] == Kind::Value {
                    self.frame.slot_off(*value)
                } else {
                    let off = self.frame.arg_off(0);
                    self.put_boxed(*value, off, true);
                    off
                };
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.slot_off(*list));
                self.a.lea(RDX, RSP, item_off);
                self.a.lea(RCX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::list_push_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::Concat { a, b } => {
                let d = dst.unwrap();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.slot_off(*a));
                self.a.lea(RDX, RSP, self.frame.slot_off(*b));
                self.a.lea(RCX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::concat_address());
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
                self.a.mov_mr(RSP, self.frame.word_off(d), RDX);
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
                self.a.mov_mr(RSP, self.frame.word_off(d), RDX);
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
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.slot_off(*record));
                self.a.mov_imm(RDX, *index as u64);
                self.a.lea(RCX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::field_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::FieldNumber { record, index } => {
                let d = dst.unwrap();
                let dk = self.func.kinds[d.0 as usize];
                if dk != Kind::Unit {
                    let rec_off = self.frame.slot_off(*record);
                    let elem_off = THIN_DATA_OFF + (*index as i32) * (VALUE_SIZE as i32);
                    self.a.mov_rm(RDI, RSP, rec_off + PAYLOAD_OFF);
                    match dk {
                        Kind::Bool => self.a.movzx8_rm(RAX, RDI, elem_off + BOOL_OFF),
                        Kind::Int(_) | Kind::F64 => self.a.mov_rm(RAX, RDI, elem_off + PAYLOAD_OFF),
                        _ => unreachable!(),
                    }
                    self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
                }
            }
            Op::TakeField { record, index } => {
                let d = dst.unwrap();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.slot_off(*record));
                self.a.mov_imm(RDX, *index as u64);
                self.a.lea(RCX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::take_field_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::UpdateRecord {
                base,
                values,
                positions,
            } => {
                let d = dst.unwrap();
                for (i, &v) in values.iter().enumerate() {
                    self.put_boxed(v, self.frame.arg_off(i as u32), true);
                }
                let pos_idx = self.positions_index(positions.clone());
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, pos_idx);
                self.a.lea(RDX, RSP, self.frame.slot_off(*base));
                self.a.lea(RCX, RSP, self.frame.arg_off(0));
                self.a.mov_imm(R8, values.len() as u64);
                self.a.lea(R9, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::update_record_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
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
                    self.a.mov_imm(RCX, values.len() as u64);
                    self.a.lea(R8, RSP, self.frame.slot_off(d));
                    self.a.mov_imm(RAX, typed_rt::make_variant_address());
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
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
            }
            Op::Payload { a, index } => {
                let d = dst.unwrap();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.slot_off(*a));
                self.a.mov_imm(RDX, *index as u64);
                self.a.lea(RCX, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::payload_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::PayloadNumber { a, index } => {
                let d = dst.unwrap();
                let dk = self.func.kinds[d.0 as usize];
                if dk != Kind::Unit {
                    let off = self.frame.slot_off(*a);
                    let elem_off = THIN_DATA_OFF + (*index as i32) * (VALUE_SIZE as i32);
                    self.a.mov_rm(RDI, RSP, off + PAYLOAD_OFF);
                    match dk {
                        Kind::Bool => self.a.movzx8_rm(RAX, RDI, elem_off + BOOL_OFF),
                        Kind::Int(_) | Kind::F64 => self.a.mov_rm(RAX, RDI, elem_off + PAYLOAD_OFF),
                        _ => unreachable!(),
                    }
                    self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
                }
            }
            Op::Borrow { holder, part } => {
                let d = dst.unwrap();
                let dst_off = self.frame.slot_off(d);
                let holder_off = self.frame.slot_off(*holder);
                match *part {
                    Part::Field(idx) | Part::Payload(idx) => {
                        let elem_off = THIN_DATA_OFF + (idx as i32) * (VALUE_SIZE as i32);
                        self.a.mov_rm(RDI, RSP, holder_off + PAYLOAD_OFF);
                        self.a.mov_rm(RAX, RDI, elem_off + TAG_OFF);
                        self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
                        self.a.mov_rm(RAX, RDI, elem_off + PAYLOAD_OFF);
                        self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
                    }
                    Part::Element(index) => {
                        let slow = self.a.label();
                        let done = self.a.label();
                        // Fast path: `KIND_VALUES` list and unsigned `index < len`.
                        // Copies the 16-byte `Value` without touching its refcount; `rt_borrow_index`
                        // asserts that borrowed elements with pointers never reach the runtime.
                        self.a.mov_rm(RDI, RSP, holder_off + PAYLOAD_OFF);
                        self.a.movzx8_rm(RAX, RDI, layout::LIST_KIND as i32);
                        self.a.cmp_ri(RAX, layout::KIND_VALUES as i32);
                        self.a.jcc(Cond::Ne, slow);
                        self.a.mov_rm(RSI, RSP, self.frame.word_off(index));
                        self.a.mov_rm(RDX, RDI, LIST_LEN_OFF);
                        self.a.cmp_rr(RSI, RDX);
                        self.a.jcc(Cond::Ae, slow);
                        self.a.shl_imm(RSI, 4);
                        self.a.add_rr(RDI, RSI);
                        self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + TAG_OFF);
                        self.a.mov_mr(RSP, dst_off + TAG_OFF, RAX);
                        self.a.mov_rm(RAX, RDI, LIST_DATA_OFF + PAYLOAD_OFF);
                        self.a.mov_mr(RSP, dst_off + PAYLOAD_OFF, RAX);
                        self.a.jmp(done);

                        self.a.bind(slow);
                        let site = self.site(span, SiteKind::Index, 0);
                        self.a.mov_rr(RDI, CX);
                        self.a.mov_imm(RSI, site);
                        self.a.lea(RDX, RSP, holder_off);
                        self.a.mov_rm(RCX, RSP, self.frame.word_off(index));
                        self.a.lea(R8, RSP, dst_off);
                        self.a.mov_imm(RAX, typed_rt::borrow_index_address());
                        self.a.call_r(RAX);
                        self.a.test_rr(RAX, RAX);
                        self.a.jcc(Cond::Ne, self.stop_epilogue);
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
            Op::CallValue { f, args } => {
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

                // Call value entry at `rdx` with `rdi = arg_area`, `rsi = f_slot`, `rax = out_slot`.
                self.a.sub_ri(CALLS, 1);
                self.a.lea(RDI, RSP, self.frame.arg_off(0));
                self.a.lea(RSI, RSP, f_off);
                self.a.lea(RAX, RSP, out_off);
                self.a.call_r(RDX);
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
            }
            Op::Spawn { func, args, .. } => {
                let d = dst.unwrap();
                self.a.test_rr(CALLS, CALLS);
                self.emit_stop_branch(Cond::E, span, SiteKind::Nesting, 0);
                let kinds: Box<[Kind]> =
                    args.iter().map(|v| self.func.kinds[v.0 as usize]).collect();
                let (mut xi, mut fi) = (0u32, 0u32);
                for (&v, &k) in args.iter().zip(kinds.iter()) {
                    match k {
                        Kind::Unit => {}
                        Kind::Int(_) | Kind::Bool => {
                            self.a.mov_rm(RAX, RSP, self.frame.word_off(v));
                            self.a.mov_mr(CX, cx_off(ARGS + xi), RAX);
                            xi += 1;
                        }
                        Kind::F64 => {
                            self.a.mov_rm(RAX, RSP, self.frame.word_off(v));
                            self.a.mov_mr(CX, cx_off(ARGS + 8 + fi), RAX);
                            fi += 1;
                        }
                        Kind::Value => {
                            self.a.lea(RAX, RSP, self.frame.slot_off(v));
                            self.a.mov_mr(CX, cx_off(ARGS + xi), RAX);
                            xi += 1;
                        }
                    }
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
                        self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
                        self.a.mov_mi(RSP, out_off + TAG_OFF, 0);
                    }
                    Kind::Int(_) | Kind::F64 => {
                        self.a.mov_rm(RAX, RSP, out_off + PAYLOAD_OFF);
                        self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
                        self.a.mov_mi(RSP, out_off + TAG_OFF, 0);
                    }
                }
            }
            Op::MakeChannel { capacity } => {
                let d = dst.unwrap();
                let site = self.site(span, SiteKind::Channel, 0);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.mov_rm(RDX, RSP, self.frame.word_off(*capacity));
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
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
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
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.mov_rr(RDX, RSP);
                match last {
                    SelectLast::After(ms) => {
                        self.a.mov_rm(RCX, RSP, self.frame.word_off(*ms));
                    }
                    SelectLast::None | SelectLast::Otherwise => self.a.xor32_rr(RCX, RCX),
                }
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
                self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
            }
            Op::ListTakeAt { list, index } => {
                let d = dst.unwrap();
                let site = self.site(span, SiteKind::ListTakeAt, 0);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.lea(RDX, RSP, self.frame.slot_off(*list));
                self.a.mov_rm(RCX, RSP, self.frame.word_off(*index));
                self.a.lea(R8, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::list_take_at_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
            }
            Op::ListPutAt { list, index, value } => {
                let d = dst.unwrap();
                self.a.mov_rr(RDI, CX);
                self.a.lea(RSI, RSP, self.frame.slot_off(*list));
                self.a.mov_rm(RDX, RSP, self.frame.word_off(*index));
                self.a.lea(RCX, RSP, self.frame.slot_off(*value));
                self.a.lea(R8, RSP, self.frame.slot_off(d));
                self.a.mov_imm(RAX, typed_rt::list_put_at_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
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
        let (mut xi, mut fi) = (0usize, 0usize);
        for &v in args {
            match self.func.kinds[v.0 as usize] {
                Kind::Unit => {}
                Kind::Int(_) | Kind::Bool => {
                    self.a.mov_rm(INT_ARGS[xi], RSP, self.frame.word_off(v));
                    xi += 1;
                }
                Kind::F64 => {
                    self.a.movsd_xm(F64_ARGS[fi], RSP, self.frame.word_off(v));
                    fi += 1;
                }
                Kind::Value => {
                    self.a.lea(INT_ARGS[xi], RSP, self.frame.slot_off(v));
                    xi += 1;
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
                    self.a.mov_mr(RSP, self.frame.word_off(d), RAX);
                }
                Kind::F64 => {
                    self.a.movsd_mx(RSP, self.frame.word_off(d), XMM0);
                }
            }
        }
    }

    fn emit_builtin(&mut self, dst: Val, builtin: Builtin, args: &[Val], span: crate::span::Span) {
        match builtin {
            Builtin::F64Round => {
                self.a.movsd_xm(XMM0, RSP, self.frame.word_off(args[0]));
                self.a.mov_imm(RAX, typed_rt::f64_round_address());
                self.a.call_r(RAX);
                self.a.movsd_mx(RSP, self.frame.word_off(dst), XMM0);
            }
            Builtin::F64Floor => {
                self.a.movsd_xm(XMM0, RSP, self.frame.word_off(args[0]));
                self.a.mov_imm(RAX, typed_rt::f64_floor_address());
                self.a.call_r(RAX);
                self.a.movsd_mx(RSP, self.frame.word_off(dst), XMM0);
            }
            Builtin::F64Ceil => {
                self.a.movsd_xm(XMM0, RSP, self.frame.word_off(args[0]));
                self.a.mov_imm(RAX, typed_rt::f64_ceil_address());
                self.a.call_r(RAX);
                self.a.movsd_mx(RSP, self.frame.word_off(dst), XMM0);
            }
            Builtin::F64Abs => {
                self.a.mov_rm(RAX, RSP, self.frame.word_off(args[0]));
                self.a.mov_imm(RDX, 0x7FFF_FFFF_FFFF_FFFF);
                self.a.and_rr(RAX, RDX);
                self.a.mov_mr(RSP, self.frame.word_off(dst), RAX);
            }
            Builtin::F64Sqrt => {
                self.a.movsd_xm(XMM0, RSP, self.frame.word_off(args[0]));
                self.a.sqrtsd(XMM0, XMM0);
                self.a.movsd_mx(RSP, self.frame.word_off(dst), XMM0);
            }
            Builtin::F64OfInt => {
                self.a.mov_rm(RAX, RSP, self.frame.word_off(args[0]));
                self.a.cvtsi2sd(XMM0, RAX);
                self.a.movsd_mx(RSP, self.frame.word_off(dst), XMM0);
            }
            Builtin::IntOfF64 => {
                let site = self.site(span, SiteKind::IntOfF64, 0);
                self.a.mov_rr(RDI, CX);
                self.a.mov_imm(RSI, site);
                self.a.movsd_xm(XMM0, RSP, self.frame.word_off(args[0]));
                self.a.mov_imm(RAX, typed_rt::int_of_f64_address());
                self.a.call_r(RAX);
                self.a.test_rr(RAX, RAX);
                self.a.jcc(Cond::Ne, self.stop_epilogue);
                self.a.mov_mr(RSP, self.frame.word_off(dst), RDX);
            }
            Builtin::Convert { to, .. } => {
                self.a.mov_rm(RAX, RSP, self.frame.word_off(args[0]));
                self.mask_int(to, RAX);
                self.a.mov_mr(RSP, self.frame.word_off(dst), RAX);
            }
            Builtin::Wrapping { kind, op } => {
                self.a.mov_rm(RAX, RSP, self.frame.word_off(args[0]));
                self.a.mov_rm(RDX, RSP, self.frame.word_off(args[1]));
                match op {
                    Arith::Add => self.a.add_rr(RAX, RDX),
                    Arith::Sub => self.a.sub_rr(RAX, RDX),
                    Arith::Mul => self.a.imul_rr(RAX, RDX),
                    _ => unreachable!(),
                }
                self.mask_int(kind, RAX);
                self.a.mov_mr(RSP, self.frame.word_off(dst), RAX);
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
            // Populate System V C ABI arguments:
            // int/ptr args: [0]=cx, [1]=site, then non-F64 params, then out SlotPtr if ret==Value.
            // Any int/ptr arg index >= 6 goes to `[rsp + (idx - 6) * 8]`.
            let mut int_idx = 2usize;
            let mut f64_idx = 0usize;
            self.a.mov_rr(RDI, CX);
            self.a.mov_imm(RSI, site);
            for (&arg, &param) in args.iter().zip(entry.params) {
                match param {
                    vm::Param::F64 => {
                        self.a
                            .movsd_xm(F64_ARGS[f64_idx], RSP, self.frame.word_off(arg));
                        f64_idx += 1;
                    }
                    vm::Param::I64 => {
                        let off = self.frame.word_off(arg);
                        if int_idx < 6 {
                            self.a.mov_rm(C_INT_ARGS[int_idx], RSP, off);
                        } else {
                            self.a.mov_rm(RAX, RSP, off);
                            self.a.mov_mr(RSP, ((int_idx - 6) * 8) as i32, RAX);
                        }
                        int_idx += 1;
                    }
                    vm::Param::Read | vm::Param::Take => {
                        let off = self.frame.slot_off(arg);
                        if int_idx < 6 {
                            self.a.lea(C_INT_ARGS[int_idx], RSP, off);
                        } else {
                            self.a.lea(RAX, RSP, off);
                            self.a.mov_mr(RSP, ((int_idx - 6) * 8) as i32, RAX);
                        }
                        int_idx += 1;
                    }
                }
            }
            if entry.ret == Kind::Value {
                let out_off = self.frame.slot_off(dst.unwrap());
                if int_idx < 6 {
                    self.a.lea(C_INT_ARGS[int_idx], RSP, out_off);
                } else {
                    self.a.lea(RAX, RSP, out_off);
                    self.a.mov_mr(RSP, ((int_idx - 6) * 8) as i32, RAX);
                }
            }
            self.a.mov_imm(RAX, entry.address);
            self.a.call_r(RAX);
            if entry.charges_steps {
                self.a.mov_rm(STEPS, CX, cx_off(STEPS_LEFT));
            }
            self.a.test_rr(RAX, RAX);
            self.a.jcc(Cond::Ne, self.stop_epilogue);
            if entry.ret != Kind::Value && entry.ret != Kind::Unit {
                // `Out { status: rax, value: rdx }`.
                self.a.mov_mr(RSP, self.frame.word_off(dst.unwrap()), RDX);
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
            Kind::Unit => {
                // `rt_extern` wrote `Unit` to `out_off` (no-op).
            }
            Kind::Value => {}
            Kind::Bool => {
                self.a.movzx8_rm(RAX, RSP, out_off + BOOL_OFF);
                self.a.mov_mr(RSP, self.frame.word_off(dst.unwrap()), RAX);
                self.a.mov_mi(RSP, out_off + TAG_OFF, 0);
            }
            Kind::Int(_) | Kind::F64 => {
                self.a.mov_rm(RAX, RSP, out_off + PAYLOAD_OFF);
                self.a.mov_mr(RSP, self.frame.word_off(dst.unwrap()), RAX);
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

        self.a.mov_rm(RAX, RSP, self.frame.word_off(a));
        self.a.mov_rm(RCX, RSP, self.frame.word_off(b));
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
                    }
                }
            },
            Arith::Div | Arith::Rem => {
                if check_zero {
                    self.a.test_rr(RCX, RCX);
                    self.emit_stop_branch(Cond::E, span, SiteKind::Arith(kind, op), flagged_zero);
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
                    }
                    self.a.cqo();
                    self.a.idiv_r(RCX);
                    if op == Arith::Rem {
                        self.a.mov_rr(RAX, RDX);
                    }
                } else {
                    self.a.xor32_rr(RDX, RDX);
                    self.a.div_r(RCX);
                    if op == Arith::Rem {
                        self.a.mov_rr(RAX, RDX);
                    }
                }
            }
        }
        self.a.mov_mr(RSP, self.frame.word_off(dst), RAX);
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
        self.a.mov_rm(RAX, RSP, self.frame.word_off(a));
        self.a.mov_rm(RCX, RSP, self.frame.word_off(b));
        match op {
            BitOp::And => self.a.and_rr(RAX, RCX),
            BitOp::Or => self.a.or_rr(RAX, RCX),
            BitOp::Xor => self.a.xor_rr(RAX, RCX),
            BitOp::Shl | BitOp::Shr => {
                let check = self.audit || !proved;
                let flagged = if proved {
                    stops::audit::mask(stops::Kind::Shift)
                } else {
                    0
                };
                let width = kind.bits() as i32;
                if check {
                    self.a.mov_mr(CX, cx_off(OPERANDS), RAX);
                    self.a.mov_mr(CX, cx_off(OPERANDS + 1), RCX);
                    self.a.cmp_ri(RCX, width);
                    // Unsigned `>= width` catches negative counts and `>= width`.
                    self.emit_stop_branch(Cond::Ae, span, SiteKind::Bit(kind, op), flagged);
                }
                match op {
                    BitOp::Shl => {
                        self.a.shl_cl(RAX);
                        self.mask_int(kind, RAX);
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
        self.a.mov_mr(RSP, self.frame.word_off(dst), RAX);
    }

    fn emit_compare(&mut self, dst: Val, kind: Kind, rel: Rel, a: Val, b: Val) {
        match kind {
            Kind::Unit => {
                let res = matches!(rel, Rel::Eq) as u64;
                self.a.mov_imm(RAX, res);
            }
            Kind::Bool => {
                self.a.mov_rm(RAX, RSP, self.frame.word_off(a));
                self.a.mov_rm(RDX, RSP, self.frame.word_off(b));
                self.a.cmp_rr(RAX, RDX);
                let cond = match rel {
                    Rel::Eq => Cond::E,
                    Rel::Ne => Cond::Ne,
                    _ => unreachable!(),
                };
                self.a.setcc(cond, RAX);
            }
            Kind::Int(ik) => {
                self.a.mov_rm(RAX, RSP, self.frame.word_off(a));
                self.a.mov_rm(RDX, RSP, self.frame.word_off(b));
                self.a.cmp_rr(RAX, RDX);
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
                // IEEE-754 comparisons with exact NaN handling:
                // `ucomisd` sets ZF=1, PF=1, CF=1 on NaN.
                // - `Gt` (a > b): `a` > `b` iff CF=0 && ZF=0 (`Cond::A`) -> false on NaN!
                // - `Ge` (a >= b): `a` >= `b` iff CF=0 (`Cond::Ae`) -> false on NaN!
                // - `Lt` (a < b): swap operands (`ucomisd b, a`) + `Cond::A` -> false on NaN!
                // - `Le` (a <= b): swap operands (`ucomisd b, a`) + `Cond::Ae` -> false on NaN!
                // - `Eq` (a == b): ZF=1 && PF=0 (`setnp` & `sete`) -> false on NaN!
                // - `Ne` (a != b): ZF=0 || PF=1 (`setp` | `setne`) -> true on NaN!
                self.a.movsd_xm(XMM0, RSP, self.frame.word_off(a));
                self.a.movsd_xm(XMM1, RSP, self.frame.word_off(b));
                match rel {
                    Rel::Gt => {
                        self.a.ucomisd(XMM0, XMM1);
                        self.a.setcc(Cond::A, RAX);
                    }
                    Rel::Ge => {
                        self.a.ucomisd(XMM0, XMM1);
                        self.a.setcc(Cond::Ae, RAX);
                    }
                    Rel::Lt => {
                        self.a.ucomisd(XMM1, XMM0);
                        self.a.setcc(Cond::A, RAX);
                    }
                    Rel::Le => {
                        self.a.ucomisd(XMM1, XMM0);
                        self.a.setcc(Cond::Ae, RAX);
                    }
                    Rel::Eq => {
                        self.a.ucomisd(XMM0, XMM1);
                        self.a.setcc(Cond::E, RAX);
                        self.a.setcc(Cond::Np, RDX);
                        self.a.and_rr(RAX, RDX);
                    }
                    Rel::Ne => {
                        self.a.ucomisd(XMM0, XMM1);
                        self.a.setcc(Cond::Ne, RAX);
                        self.a.setcc(Cond::P, RDX);
                        self.a.or_rr(RAX, RDX);
                    }
                }
            }
            Kind::Value => unreachable!("Compare on Value"),
        }
        self.a.mov_mr(RSP, self.frame.word_off(dst), RAX);
    }
}
