//! The context of a call into machine code built from the typed form (`typed.rs`), the
//! runtime functions that code calls, and the one call of its entry stub.
//!
//! The code reads and writes the leading words of the `Context` directly, at the
//! offsets below. The runtime functions turn the context pointer back into a reference
//! to record an error and its call stack. No Rust code reads the machine stack, and no
//! panic unwinds through machine code: each runtime function catches it, and `run`
//! raises it again after the code has returned.
//!
//! Built-ins, constants, lists (except the inline paths of `ListLen`, `ListGet`,
//! `ListSet`, `ListPush`, `Index`, `ListTakeAt`, and `ListPutAt`), text, records, cases,
//! the `Err` path, function values, and the take and put instructions of `map_update`
//! run through
//! runtime functions that call the same functions the typed interpreter calls
//! (`vm::call_extern`, `vm::list_item`, `vm::list_set`, `vm::list_push`, `vm::concat`,
//! `vm::compare_text`, `tir::run::make_list`, `vm::make_record`, `vm::take_field`,
//! `vm::err_made`, `vm::value_target`, `vm::list_take_at`, and the rest), with the run's
//! workspace, host, and `Err` path, which the context holds for the length of the call.
//! Owned values pass to them as the addresses of their slots (`SlotPtr`).
//!
//! A call of a function value goes through two of them: `rt_value_target` finds the
//! value entry of the value's target in `Targets` (or answers zero for a prelude
//! function the runtime implements, which `rt_value_extern` runs), and the value entry
//! calls `rt_captures` to take the value and copy its captures into its own frame.
//!
//! A stop: the code calls `rt_stop`, which records the error and the innermost frame;
//! the code then sets the stop flag and returns. After every call, a caller that sees
//! the flag calls `rt_frame`, which adds its own frame, and returns too. So the frames
//! arrive innermost first, one per return. `Stopped` keeps the ones that
//! `vm::shortened_trap` reports, and counts the rest.

mod pairs;

use std::any::Any;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use super::args::{Place, Places};
use super::mem::{Stack, TypedEnter};
use super::store::{EntryCode, Tables};
use crate::check::{IntKind, SymbolId, Ty};
use crate::compile::{Arith, BitOp, Num, Rel};
use crate::observe::Seen;
use crate::span::Span;
use crate::store::Workspace;
use crate::tasks::{Effects, Tried};
use crate::tir::run::{Counters, make_list, no_typed_target, value, word};
use crate::tir::{Builtin, Func, Kind};
use crate::value::{Callee, Fields, Func as FuncValue, Key, Outcome, Task, Value, layout};
use crate::vm::{
    self, ErrorPath, Extern, MAX_FRAMES, Param, TRAP_INNER_FRAMES, TRAP_OUTER_FRAMES, ValueTarget,
};

/// A `Context` as machine code holds it: an opaque pointer.
///
/// The invariant that makes turning it back into `&mut Context` sound: the code runs
/// only inside `call`, whose caller holds `&mut Context` for the whole call and does not
/// use it until the call returns. The pointer is made from that reference. While the
/// code runs, only the code and the runtime functions in this file use the pointer, one
/// at a time on one thread: the code reads and writes the words before `Context::rust`
/// between runtime calls, when no reference to the context is live, and each runtime
/// function makes a reference that ends when it returns. The context holds no reference
/// to the `Machine`; it holds the run's workspace and host, borrowed for the call.
///
/// What the code and the runtime functions read beyond the context lives as long as the
/// call, and no other thread changes it: `run` holds the `EntryCode`, whose `Tables`
/// hold every batch of the store when the run started (`store.rs`). Tables never change
/// after they are made; a thread that adds a batch makes new ones. The entry's batch
/// holds the mapping of the stub and the entry, and every batch its code calls into, at
/// any depth (`Batch::_calls_into`); every value entry in the tables' targets is in one of
/// the tables' batches. So every instruction the code runs and every site, constant, and
/// update it names (`batch << 32 | index`, read through `Tables`, which checks the index)
/// stays mapped and in place until `run` returns.
pub enum RawContext {}

/// What the code and the runtime functions share during one call.
#[repr(C)]
pub struct Context<'c> {
    /// The arguments: the integers, `Bool`s, and addresses of owned values for `x0` to
    /// `x7`, then the `F64`s for `d0` to `d7`, each in order. The arguments beyond them
    /// are at `memory_args`.
    pub args: [u64; 16],
    /// The address for `x8`: where an owned result goes.
    pub result_address: u64,
    /// The steps the task may still count before it takes more from the run's budget.
    /// The code keeps it in `x20`.
    pub steps_left: u64,
    /// The calls that may still start. The code keeps it in `x21`.
    pub calls_left: u64,
    /// `x0` and `d0` when the function returned.
    pub result_x: u64,
    pub result_d: u64,
    /// The thread's `sp` while the code runs on its own stack.
    pub saved_sp: u64,
    /// For a run on the stack the stub was entered on: the lowest `sp` at which the code
    /// fits, the stack's lowest usable byte plus `EntryCode::stack_size`.
    pub stack_floor: u64,
    /// The operands of the integer instruction that stopped the program.
    pub operands: [u64; 2],
    /// How many calls entered a graph of number functions from a function whose graph
    /// holds owned values, as `Stats::typed_entries` counts them.
    pub entries: u64,
    /// Whether the last `receive` without an `Option` (`Op::Receive`, `RECEIVE_VALUE`)
    /// received a value: 1 or 0, for the `Op::Received` after it.
    pub received: u64,
    /// The number of the arm the last `Op::Select` took, for the `Op::Selected` after it.
    pub selected: u64,
    /// The address of the first word that a call passes in memory (`args.rs`): in the
    /// context of a run, of the arguments the stub copies to the stack, or 0 when there
    /// are none; at a `spawn` that has some, of those the code wrote at its `sp`.
    pub memory_args: u64,
    /// The address after the last word the stub copies, an even number of words from
    /// `memory_args`, or 0.
    pub memory_end: u64,
    /// The address of the first capture of the function value whose target
    /// `rt_value_target` found last. A value entry reads it as it starts. The caller of
    /// the entry holds the function value, and so its captures, until the call returns.
    pub captures: *const Value,
    /// The rest is read and written only by Rust code.
    pub rust: Rust<'c>,
}

/// Ephemeral hot-loop scratch/spare caches used while a task is actively running in
/// machine code. Kept out of line (`Option<Box<Scratch>>`) and returned to a small
/// thread-local pool before a task suspends so thousands of idle waiting tasks retain
/// neither the ~650 B inline stack frame nor cached text/record heap buffers.
#[derive(Default)]
struct Scratch {
    search: crate::search::repeated::Repeated,
    positions: crate::text::positions::Positions,
    texts: crate::value::spares::TextBuffers,
    pairs: pairs::Pairs,
    records: crate::value::spares::Records,
    documents: crate::json_value::Documents,
}

thread_local! {
    static SCRATCH_POOL: std::cell::RefCell<[Option<Box<Scratch>>; 2]> =
        const { std::cell::RefCell::new([None, None]) };
}

#[cold]
#[inline(never)]
fn alloc_scratch() -> Box<Scratch> {
    SCRATCH_POOL
        .try_with(|pool| {
            let mut slots = pool.borrow_mut();
            slots[0].take().or_else(|| slots[1].take())
        })
        .ok()
        .flatten()
        .unwrap_or_else(|| Box::new(Scratch::default()))
}

#[inline(never)]
fn recycle_scratch(mut scratch: Box<Scratch>) {
    // Release any cached text/record/search buffers so parked tasks or completed runs
    // never retain stale values across tasks or runs, while keeping the Box allocation.
    *scratch = Scratch::default();
    let _ = SCRATCH_POOL.try_with(|pool| {
        let mut slots = pool.borrow_mut();
        if slots[0].is_none() {
            slots[0] = Some(scratch);
        } else if slots[1].is_none() {
            slots[1] = Some(scratch);
        }
    });
}

/// Owned slot for a task's ephemeral `Box<Scratch>`. Implementing `Drop` here rather than
/// on `Rust<'c>` keeps Rust's drop-checker from extending `&'c mut` borrows in `Rust<'c>`.
#[derive(Default)]
struct ScratchSlot(Option<Box<Scratch>>);

impl Drop for ScratchSlot {
    fn drop(&mut self) {
        if let Some(scratch) = self.0.take() {
            recycle_scratch(scratch);
        }
    }
}

/// The part of a `Context` that only the runtime functions and `run` use.
pub struct Rust<'c> {
    /// The sites, constants, and record update positions of every batch, and the value
    /// entry of each target of a function value (see `RawContext`).
    tables: &'c Tables,
    /// The run's workspace and the effects of the task that runs, for built-in calls.
    ws: &'c Workspace,
    host: &'c mut dyn Effects,
    /// The run's last `Err` path, which `ErrMade` and `ErrPassed` change.
    error_path: &'c mut Option<ErrorPath>,
    /// Lazily acquired hot-loop scratch caches, released back to `SCRATCH_POOL` before
    /// any suspending call (`net_*`, `wait`, `receive`, `send`, `select`).
    scratch: ScratchSlot,
    /// The arguments of a built-in call, reused so a call does not allocate.
    args: Vec<Value>,
    /// The steps the task took from the run's budget (`Counters::limit`), which grows
    /// with each chunk `rt_steps` takes.
    limit: u64,
    /// The error that stopped the program, and its frames so far.
    stop: Option<Stopped>,
    /// In code that audits proofs: `stop` is a failed `requires` on the side of proved
    /// calls, at this place with these flags (`Site::flagged`). The report names the
    /// call, so it is made when the caller adds its frame (`rt_frame`).
    proved_requires: Option<(SymbolId, Span, u16)>,
    /// A runtime function caught this panic.
    panic: Option<Box<dyn Any + Send>>,
    /// The lowest usable byte of the stack the code runs on.
    stack_low: usize,
    /// The code of the function of the last job a `wait` ran here, kept for the next.
    job_code: Option<(SymbolId, crate::tir::Start<'c>, EntryCode)>,
    /// The host observes what each task does (`Effects::observes`, `rift trace`): an
    /// effect, a channel operation, and a `wait` tell it their site.
    observes: bool,
}

/// The offset of a word of `Context`, in the 8-byte units of the load and store forms.
const fn word_of(offset: usize) -> u32 {
    assert!(offset.is_multiple_of(8) && offset / 8 < 4096);
    (offset / 8) as u32
}

pub const ARGS: u32 = word_of(std::mem::offset_of!(Context, args));
pub const RESULT_ADDRESS: u32 = word_of(std::mem::offset_of!(Context, result_address));
pub const STEPS_LEFT: u32 = word_of(std::mem::offset_of!(Context, steps_left));
pub const CALLS_LEFT: u32 = word_of(std::mem::offset_of!(Context, calls_left));
pub const RESULT_X: u32 = word_of(std::mem::offset_of!(Context, result_x));
pub const RESULT_D: u32 = word_of(std::mem::offset_of!(Context, result_d));
pub const SAVED_SP: u32 = word_of(std::mem::offset_of!(Context, saved_sp));
pub const STACK_FLOOR: u32 = word_of(std::mem::offset_of!(Context, stack_floor));

/// What the entry stub returns, in place of the stop flag, when the stack it was entered
/// on has no room for the code (see `typed::stub`). The code did not run.
pub const NO_ROOM: u64 = 2;
pub const OPERANDS: u32 = word_of(std::mem::offset_of!(Context, operands));
pub const ENTRIES: u32 = word_of(std::mem::offset_of!(Context, entries));
pub const RECEIVED: u32 = word_of(std::mem::offset_of!(Context, received));
pub const SELECTED: u32 = word_of(std::mem::offset_of!(Context, selected));
pub const MEMORY_ARGS: u32 = word_of(std::mem::offset_of!(Context, memory_args));
pub const CAPTURES: u32 = word_of(std::mem::offset_of!(Context, captures));
pub const MEMORY_END: u32 = word_of(std::mem::offset_of!(Context, memory_end));

/// The `op` of `rt_channel` for `Op::Receive`: a `receive` that writes the value
/// received, or `Unit`, and sets `Context::received`.
pub const RECEIVE_VALUE: u64 = 1 << 8;

impl Rust<'_> {
    #[inline(always)]
    fn scratch(&mut self) -> &mut Scratch {
        self.scratch.0.get_or_insert_with(alloc_scratch)
    }

    #[inline(always)]
    fn release_scratch(&mut self) {
        if let Some(scratch) = self.scratch.0.take() {
            recycle_scratch(scratch);
        }
    }
}

/// What a call into machine code uses from outside it: the run's workspace and host,
/// which built-in calls use, and the run's last `Err` path (`Machine::error_path`).
pub struct Outside<'c> {
    pub ws: &'c Workspace,
    pub host: &'c mut dyn Effects,
    pub error_path: &'c mut Option<ErrorPath>,
}

impl<'c> Context<'c> {
    pub fn new(
        args: [u64; 16],
        steps_left: u64,
        calls_left: u64,
        tables: &'c Tables,
        limit: u64,
        outside: Outside<'c>,
    ) -> Context<'c> {
        let observes = outside.host.observes();
        Context {
            args,
            result_address: 0,
            steps_left,
            calls_left,
            result_x: 0,
            result_d: 0,
            saved_sp: 0,
            stack_floor: 0,
            operands: [0; 2],
            entries: 0,
            received: 0,
            selected: 0,
            memory_args: 0,
            memory_end: 0,
            captures: std::ptr::null(),
            rust: Rust {
                tables,
                ws: outside.ws,
                host: outside.host,
                error_path: outside.error_path,
                scratch: ScratchSlot::default(),
                args: Vec::new(),
                limit,
                stop: None,
                proved_requires: None,
                panic: None,
                stack_low: 0,
                job_code: None,
                observes,
            },
        }
    }

    /// Tells the host that observes where the task is: the function and span of `site`.
    #[cold]
    #[inline(never)]
    fn observe_at(&mut self, site: u64) {
        let s = self.rust.tables.site(site);
        self.rust.host.observe(Seen::At(s.func, s.span));
    }

    /// Charges `extra` additional steps (beyond the 1 base step of a call) before a bulk
    /// kernel runs, refilling from the host as needed.
    fn charge_extra_steps(&mut self, extra: u64) -> Result<(), String> {
        charge_steps_cx(
            &mut self.steps_left,
            &mut self.rust.limit,
            &mut *self.rust.host,
            extra,
        )
    }
}

fn charge_steps_cx(
    steps_left: &mut u64,
    limit: &mut u64,
    host: &mut dyn Effects,
    extra: u64,
) -> Result<(), String> {
    if extra == 0 {
        return Ok(());
    }
    while *steps_left < extra {
        let got = host.take_steps()?;
        *steps_left += got;
        *limit += got;
    }
    *steps_left -= extra;
    Ok(())
}

/// A place in the code where the program can stop, or where a caller adds its frame
/// to the call stack of a stop: the function, the span of its instruction, and what
/// happens there.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    pub func: SymbolId,
    pub span: Span,
    pub kind: SiteKind,
    /// The calls whose bodies the site's code is in place of, each with the definition
    /// it is written in, innermost first (`tir::Func::calls_around`): a stop there
    /// reports a frame at each, below the site's own.
    pub around: Box<[(SymbolId, Span)]>,
    /// In code that audits proofs (plan 097): the kinds of proved site the instruction
    /// is flagged for (`stops::audit::mask`), whose checks the code keeps. A stop here
    /// of one of those kinds is a defect of Rift. 0 in every other site.
    pub flagged: u16,
}

/// The frames that a stop in the code of one block reports: the definition the block is
/// written in, and the calls it stands in (`Site::func`, `Site::around`).
#[derive(Clone)]
pub struct Frames {
    pub func: SymbolId,
    pub around: Box<[(SymbolId, Span)]>,
}

impl Frames {
    /// The frames of the blocks of `f` with `Block::inlined` `at`.
    pub fn of(f: &crate::tir::Func, at: u32) -> Frames {
        Frames {
            func: f.definition_at(at),
            around: f.calls_around(at).into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SiteKind {
    /// A call: a callee stopped, and this is the caller's frame.
    Frame,
    /// A `Step` when no steps are left.
    Steps,
    /// A call when no more calls may start.
    Nesting,
    /// Integer arithmetic of a kind that fails on its operands in `Context::operands`.
    Arith(IntKind, Arith),
    /// Integer negation of a signed kind that fails on its operand in
    /// `Context::operands`.
    Neg(IntKind),
    /// A shift of a kind whose count in `Context::operands` is outside the kind's width.
    Bit(IntKind, BitOp),
    /// `BytesGet`, whose index and the length of the bytes are in `Context::operands`.
    BytesIndex,
    /// `BytesRead`, whose index and the length of the bytes are in `Context::operands`.
    BytesRead(vm::Width, bool),
    /// A `requires` or `ensures` check with this message.
    Check(Box<str>),
    /// `int_of_f64`, which stops when its runtime function fails.
    IntOfF64,
    /// A call of a prelude function through `vm::call_extern`, with the call's type
    /// arguments. Its runtime function records the stop.
    Extern { func: SymbolId, types: Box<[Ty]> },
    /// `Index` or `ListGet`, which stop when the index is outside the list.
    Index,
    /// `ListSet`, which stops when the index is outside the list.
    ListSet,
    /// `End::Stop`, which stops the program with this message: no arm of a `match`
    /// matched.
    Stop(Box<str>),
    /// `ErrMade` or `ErrPassed`, whose position is the site's function and span.
    ErrPath,
    /// A call of a function value whose target is a prelude function the runtime
    /// implements, which stops when that function fails. Its runtime function records
    /// the stop.
    CallValue,
    /// `ListTakeAt`, which stops when the index is outside the list.
    ListTakeAt,
    /// `Wait`, which stops when the task's call stopped. Its runtime function records the
    /// stop.
    Wait,
    /// `MakeChannel` or `Channel`, which stop with the run-time error of the operation.
    /// Their runtime functions record the stop.
    Channel,
    /// A `spawn` of `func`, whose arguments have `kinds`: its runtime function makes the
    /// job.
    Spawn { func: SymbolId, kinds: Box<[Kind]> },
    /// `Select`: where each arm's operands are in the frame, the last arm, and the span of
    /// each arm (`tir::Op::Select::at`). Its runtime function, `rt_select`, records the
    /// stop of a run that stopped while the task waited.
    Select {
        arms: Box<[SelectAt]>,
        last: SelectEnd,
        at: Box<[Span]>,
    },
}

/// An arm of a `Select`, as `rt_select` finds its operands: the offset from the frame's
/// `sp` of the slot of the channel or the task, which the code keeps, and of the value of
/// a `send`, which the instruction takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectAt {
    Receive { chan: u32 },
    Send { chan: u32, value: u32 },
    Wait { task: u32 },
    NetAccept { sock: u32 },
    NetRead { sock: u32, max: u32 },
    UdpRecv { sock: u32, max: u32 },
}

/// The arm of a `Select` that is no operation. The milliseconds of `After` come in a
/// register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectEnd {
    None,
    After,
    Otherwise,
}

/// The error that stopped the program in machine code, and its frames, innermost first.
#[derive(Debug)]
pub struct Stopped {
    pub message: String,
    /// The innermost `TRAP_INNER_FRAMES` frames.
    first: Vec<(SymbolId, Span)>,
    /// The outermost `TRAP_OUTER_FRAMES` frames after those.
    last: VecDeque<(SymbolId, Span)>,
    /// Every frame, kept or not.
    pub count: usize,
    /// The positions among every frame of the lines of a spawn, in order.
    pub spawns: Vec<usize>,
    /// The step limit stopped the program, which counts one step past the limit.
    past_limit: bool,
}

impl Stopped {
    fn new(message: String, past_limit: bool) -> Stopped {
        Stopped {
            message,
            first: Vec::with_capacity(TRAP_INNER_FRAMES),
            last: VecDeque::with_capacity(TRAP_OUTER_FRAMES + 1),
            count: 0,
            spawns: Vec::new(),
            past_limit,
        }
    }

    /// Adds the frames of `site` outside the ones so far: its own, then one at each
    /// call it is lowered in place of.
    fn push_site(&mut self, site: &Site) {
        self.push((site.func, site.span));
        for &call in site.around.iter() {
            self.push(call);
        }
    }

    /// Adds the frame outside the ones so far.
    fn push(&mut self, frame: (SymbolId, Span)) {
        self.count += 1;
        if self.first.len() < TRAP_INNER_FRAMES {
            self.first.push(frame);
            return;
        }
        if self.last.len() == TRAP_OUTER_FRAMES {
            self.last.pop_front();
        }
        self.last.push_back(frame);
    }

    /// Frame `i`, counting from the innermost. Only the innermost `TRAP_INNER_FRAMES`
    /// and the outermost `TRAP_OUTER_FRAMES` are kept; `vm::shortened_trap` asks for no
    /// others.
    pub fn frame(&self, i: usize) -> (SymbolId, Span) {
        if i < self.first.len() {
            return self.first[i];
        }
        let dropped = self.count - self.first.len() - self.last.len();
        self.last[i - self.first.len() - dropped]
    }

    /// The stop of a `wait` for the task that failed with `trap`: the task's frames and
    /// the line of its spawn first, to which the frames of the waiting function are added.
    fn of_trap(trap: &vm::Trap) -> Stopped {
        let mut stop = Stopped::new(trap.message.clone(), false);
        for (k, &frame) in trap.frames.iter().enumerate() {
            // The frames the trap left out come between its innermost and outermost.
            if k == TRAP_INNER_FRAMES {
                stop.count += trap.omitted;
            }
            stop.push(frame);
        }
        stop.spawns = trap.spawn_lines().collect();
        stop
    }
}

/// Runs `f` on the context behind `raw`, and stores a panic in it.
///
/// # Safety
///
/// `raw` is the pointer `call` passed to the code, and the code is still running; see
/// `RawContext`.
unsafe fn with_context<R>(raw: *mut RawContext, f: impl FnOnce(&mut Context) -> R) -> Option<R> {
    // SAFETY: by the invariant on `RawContext`, `raw` comes from the `&mut Context` that
    // `call`'s caller holds and does not use while the code runs, and no other
    // reference to the context is live. The reference ends when this function returns.
    let cx = unsafe { &mut *(raw as *mut Context) };
    match catch_unwind(AssertUnwindSafe(|| f(cx))) {
        Ok(r) => Some(r),
        Err(payload) => {
            // SAFETY: as above; the reference made inside the closure ended with the
            // panic.
            let cx = unsafe { &mut *(raw as *mut Context) };
            cx.rust.panic.get_or_insert(payload);
            None
        }
    }
}

impl Context<'_> {
    /// Records `message` as the error of the instruction at `site`, with its frame.
    fn stop_at(&mut self, site: u64, message: String) {
        let s = self.rust.tables.site(site);
        let mut stop = Stopped::new(message, false);
        stop.push_site(s);
        self.rust.stop = Some(stop);
    }
}

/// Records the error of the instruction at `site` and its frame. The code then sets the
/// stop flag and returns.
unsafe extern "C" fn rt_stop(raw: *mut RawContext, site: u64) {
    // SAFETY: the code passes the pointer it was entered with (see `RawContext`).
    unsafe {
        with_context(raw, |cx| {
            let s = cx.rust.tables.site(site);
            let [a, b] = cx.operands.map(|w| w as i64);
            let (message, past_limit) = match &s.kind {
                SiteKind::Nesting => {
                    let m = vm::check_nesting(MAX_FRAMES);
                    (m.expect_err("no more calls may start"), false)
                }
                // The functions and the dispatch of the typed interpreter, so the
                // messages are its own.
                SiteKind::Arith(IntKind::I64, op) => {
                    let m = vm::i64_arith(*op, a, b);
                    (m.expect_err("the arithmetic fails").to_string(), false)
                }
                SiteKind::Arith(kind, op) => {
                    let m = vm::int_arith(*op, num(*kind), a, b);
                    (m.expect_err("the arithmetic fails"), false)
                }
                SiteKind::Neg(IntKind::I64) => {
                    let m = vm::i64_neg(a);
                    (m.expect_err("the negation fails").to_string(), false)
                }
                SiteKind::Neg(kind) => {
                    let m = vm::int_neg(num(*kind), a);
                    (m.expect_err("the negation fails"), false)
                }
                SiteKind::Bit(kind, op) => {
                    let m = vm::int_bit(*op, *kind, a, b);
                    (m.expect_err("the shift fails"), false)
                }
                SiteKind::BytesIndex => (vm::bytes_index_error(a, b), false),
                SiteKind::BytesRead(width, big) => {
                    (vm::bytes_read_error(a, b, *width, *big), false)
                }
                SiteKind::Check(message) | SiteKind::Stop(message) => (message.to_string(), false),
                SiteKind::Frame
                | SiteKind::Steps
                | SiteKind::IntOfF64
                | SiteKind::Extern { .. }
                | SiteKind::Index
                | SiteKind::ListSet
                | SiteKind::ErrPath
                | SiteKind::CallValue
                | SiteKind::ListTakeAt
                | SiteKind::Wait
                | SiteKind::Channel
                | SiteKind::Spawn { .. }
                | SiteKind::Select { .. } => {
                    unreachable!("{:?} has its own runtime function", s.kind)
                }
            };
            let waits = crate::stops::audit::waits_for_the_call(s.flagged, &message);
            if s.flagged != 0 && !waits {
                // Panics for a stop the engine proved cannot happen; `with_context`
                // keeps the panic and the run raises it again.
                let here = (s.func, s.span);
                crate::stops::audit::flagged_stop(cx.rust.ws, here, None, s.flagged, &message);
            }
            let mut stop = Stopped::new(message, past_limit);
            cx.rust.proved_requires = waits.then_some((s.func, s.span, s.flagged));
            stop.push_site(s);
            cx.rust.stop = Some(stop);
        });
    }
}

/// A `Step` at `site` found no steps left in `x20`: takes the next chunk of the run's
/// budget into `Context::steps_left`, which the code loads into `x20`, and returns 0; or
/// records the step limit error, as the step past the limit, and returns 1, as after a
/// panic. The code keeps every register around the call.
unsafe extern "C" fn rt_steps(raw: *mut RawContext, site: u64) -> u64 {
    // SAFETY: as in `rt_stop`.
    let r = unsafe {
        with_context(raw, |cx| match cx.rust.host.take_steps() {
            Ok(n) => {
                cx.steps_left = n;
                cx.rust.limit += n;
                0
            }
            Err(message) => {
                // The code loads `x20` from here also when it stops.
                cx.steps_left = 0;
                let mut stop = Stopped::new(message, true);
                stop.push_site(cx.rust.tables.site(site));
                cx.rust.stop = Some(stop);
                1
            }
        })
    };
    r.unwrap_or(1)
}

/// The `Num` of integer kind `k`, as the typed interpreter maps it.
fn num(k: IntKind) -> Num {
    match k {
        IntKind::I32 => Num::I32,
        IntKind::I64 => Num::I64,
        IntKind::U8 => Num::U8,
        IntKind::U32 => Num::U32,
        IntKind::U64 => Num::U64,
    }
}

/// Adds the frame of the caller at `site` to the stop's call stack. The code then
/// returns.
unsafe extern "C" fn rt_frame(raw: *mut RawContext, site: u64) {
    // SAFETY: as in `rt_stop`.
    unsafe {
        with_context(raw, |cx| {
            let s = cx.rust.tables.site(site);
            // After a panic there is no stop; the code returns all the same.
            if let Some(stop) = &mut cx.rust.stop {
                // A proved call whose `requires` failed: the report, with the call.
                if let Some((func, span, flagged)) = cx.rust.proved_requires.take() {
                    let (here, call) = ((func, span), Some((s.func, s.span)));
                    crate::stops::audit::flagged_stop(
                        cx.rust.ws,
                        here,
                        call,
                        flagged,
                        &stop.message,
                    );
                }
                stop.push_site(s);
            }
        });
    }
}

/// What a runtime function returns in `x0` and `x1`: a status, and a value.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Out {
    status: u64,
    value: u64,
}

/// `int_of_f64` at `site`. Returns status 0 and the integer, or status 1 when the
/// program stops, after recording the error as `rt_stop` does.
unsafe extern "C" fn rt_int_of_f64(raw: *mut RawContext, site: u64, x: f64) -> Out {
    // SAFETY: as in `rt_stop`.
    let out = unsafe {
        with_context(raw, |cx| {
            match vm::number_builtin(Builtin::IntOfF64, &[&Value::F64(x)]) {
                Ok(v) => Out {
                    status: 0,
                    value: word(&v),
                },
                Err(message) => {
                    cx.stop_at(site, message);
                    Out {
                        status: 1,
                        value: 0,
                    }
                }
            }
        })
    };
    out.unwrap_or(Out {
        status: 1,
        value: 0,
    })
}

/// `F64` remainder, which has no instruction.
extern "C" fn rt_f64_rem(a: f64, b: f64) -> f64 {
    vm::f64_arith(Arith::Rem, a, b)
}

#[cfg(target_arch = "x86_64")]
extern "C" fn rt_f64_round(a: f64) -> f64 {
    a.round()
}

#[cfg(target_arch = "x86_64")]
extern "C" fn rt_f64_floor(a: f64) -> f64 {
    a.floor()
}

#[cfg(target_arch = "x86_64")]
extern "C" fn rt_f64_ceil(a: f64) -> f64 {
    a.ceil()
}

/// The address of a 16-byte slot that holds a `Value`, as machine code passes it to a
/// runtime function.
///
/// The invariant that makes reading and writing through it sound: machine code passes
/// only addresses of slots in its own frames on the run's stack, or of the `Value`s that
/// `run` passes in and takes out. Each holds an initialized `Value`, because the
/// prologue writes `Unit` to every slot of its frame and `run`'s values are `Value`s. The
/// ownership rule that `tir::verify` checks means that a slot a runtime function takes
/// from is owned by that frame, and is not read again as a value until it is written; a
/// slot a runtime function writes to holds `Unit`, so nothing is lost. The frames
/// outlive the runtime call, because the function returns to them.
///
/// Two addresses of one call name the same slot in two cases only. Two operands that
/// borrow may be one slot: both are read and neither is written. And the operand that an
/// instruction changes in place and its result may be one slot (plan 101,
/// `regs::in_place` and `regs::owned_slots`): `list` and `out` of `rt_list_set`,
/// `rt_list_push`, and `rt_list_put_at`, `base` and `out` of `rt_update_record`, and `map`
/// and `out` of `rt_map_put_at`. Each of those functions takes the operand out of its
/// slot, which leaves `Unit` there, before it writes the result, so the write finds
/// `Unit` as `put` requires, and no reference to the slot is held between the two. When
/// such a function stops the program or panics, it has taken the operand and written no
/// result: the slot holds `Unit`, the operand is dropped once, by the function that took
/// it, and the frame's stop drops a `Unit` there. Every other pair of addresses of one
/// call names two slots: an operand and a result otherwise never share a slot
/// (`regs::apart`, rule 3), and two operands that are both live never do.
///
/// A borrowed slot (`typed::Frame`) holds the 16 bytes of a value that its holder keeps
/// alive, with no reference of its own, or, for a parameter the function borrows, that
/// its caller keeps (plan 068). The code passes one only to an operand that borrows,
/// after the `Borrow` or the prologue that wrote it, and the borrow rule that
/// `tir::verify` checks keeps the holder or the caller holding the value until then: so
/// `borrow` reads a valid `Value` there, and no runtime function takes from it, drops it,
/// or keeps a reference it did not add. `rt_borrow_index` writes one, after the code
/// writes `Unit` there.
#[repr(transparent)]
#[derive(Clone, Copy, Debug)]
pub struct SlotPtr(*mut Value);

impl SlotPtr {
    /// The tag byte of the value in the slot.
    ///
    /// # Safety
    ///
    /// As for `SlotPtr`.
    unsafe fn tag(self) -> u8 {
        // SAFETY: by the invariant on `SlotPtr`, the slot holds an initialized `Value`,
        // whose byte at `layout::TAG` is its tag.
        unsafe { *(self.0 as *const u8).add(layout::TAG) }
    }

    /// Checks, in a debug build, that the slot holds a value with a valid tag, so a
    /// stale address fails in tests instead of corrupting memory.
    ///
    /// # Safety
    ///
    /// As for `SlotPtr`.
    unsafe fn check(self) {
        if cfg!(debug_assertions) {
            // SAFETY: as for `SlotPtr`.
            let tag = unsafe { self.tag() };
            assert!(tag <= layout::TAG_LAST, "slot {:?} holds tag {tag}", self.0);
        }
    }

    /// The value in the slot, which still owns it.
    ///
    /// # Safety
    ///
    /// As for `SlotPtr`; the reference ends before the slot is written.
    unsafe fn borrow<'a>(self) -> &'a Value {
        // SAFETY: as for `SlotPtr`.
        unsafe {
            self.check();
            &*self.0
        }
    }

    /// The value in the slot, which still owns it, to change in place.
    ///
    /// # Safety
    ///
    /// As for `SlotPtr`; no other address of the same call names this slot, and the
    /// reference ends before the runtime function returns.
    unsafe fn borrow_mut<'a>(self) -> &'a mut Value {
        // SAFETY: as for `SlotPtr`: the slot holds an initialized `Value` that its frame
        // owns. The code passes no other address of this slot to the call, and no Rust
        // code holds a reference into the machine stack, so this reference is the only
        // one to the slot while it lives.
        unsafe {
            self.check();
            &mut *self.0
        }
    }

    /// Takes the value out of the slot and leaves `Unit` there.
    ///
    /// # Safety
    ///
    /// As for `SlotPtr`.
    unsafe fn take(self) -> Value {
        // SAFETY: as for `SlotPtr`: the slot holds a `Value` that its frame owns, and
        // `replace` leaves an initialized `Unit` in its place.
        unsafe {
            self.check();
            std::ptr::replace(self.0, Value::Unit)
        }
    }

    /// Move a record or case payload out of contiguous slots. For a small
    /// payload the allocation takes the whole array in one write.
    ///
    /// # Safety
    ///
    /// Each of the next `count` slots must meet the requirements of `take`.
    #[inline]
    unsafe fn take_fields(self, count: usize) -> Fields {
        // SAFETY: Each arm takes each slot in 0..count exactly once.
        unsafe {
            match count {
                1 => Fields::from(self.take_array::<1>()),
                2 => Fields::from(self.take_array::<2>()),
                3 => Fields::from(self.take_array::<3>()),
                4 => Fields::from(self.take_array::<4>()),
                _ => Fields::from_exact((0..count).map(|i| self.at(i).take())),
            }
        }
    }

    /// Takes the values of `N` contiguous slots at once: one at a time, the compiler
    /// moves the parts of each value on their own.
    ///
    /// # Safety
    ///
    /// Each of the next `N` slots must meet the requirements of `take`.
    #[inline(always)]
    unsafe fn take_array<const N: usize>(self) -> [Value; N] {
        // SAFETY: the slots are contiguous, and each is read once and then holds `Unit`.
        unsafe {
            for i in 0..N {
                self.at(i).check();
            }
            let values = self.0.cast::<[Value; N]>().read();
            for i in 0..N {
                self.at(i).0.write(Value::Unit);
            }
            values
        }
    }

    /// Puts `v` in the slot, which holds `Unit`.
    ///
    /// # Safety
    ///
    /// As for `SlotPtr`.
    unsafe fn put(self, v: Value) {
        // SAFETY: as for `SlotPtr`: the slot holds `Unit`, which owns nothing, so writing
        // over it without a drop loses nothing.
        unsafe {
            if cfg!(debug_assertions) {
                let tag = self.tag();
                assert_eq!(
                    tag,
                    layout::TAG_UNIT,
                    "slot {:?} is written while full",
                    self.0
                );
            }
            std::ptr::write(self.0, v);
        }
    }

    /// The word at `layout::PAYLOAD` of the value in the slot, which machine code loads
    /// as the pointer of a value that has one.
    ///
    /// # Safety
    ///
    /// As for `SlotPtr`, and the value is a `Text`, `Record`, `Variant`, `List`, `Map`, or
    /// `Func`, each of which sets that word (`layout`).
    unsafe fn payload_word(self) -> u64 {
        // SAFETY: by the invariant on `SlotPtr` the slot holds an initialized `Value`, 16
        // bytes aligned to 8, and the caller passes one whose word at `PAYLOAD` is set.
        unsafe {
            (self.0 as *const u8)
                .add(layout::PAYLOAD)
                .cast::<u64>()
                .read()
        }
    }

    /// The slot `n` slots after this one.
    fn at(self, n: usize) -> SlotPtr {
        SlotPtr(self.0.wrapping_add(n))
    }
}

/// Writes a second reference to the value at `from` to `to`. Returns 0, or 1 after a
/// panic.
unsafe extern "C" fn rt_dup(raw: *mut RawContext, from: SlotPtr, to: SlotPtr) -> u64 {
    // SAFETY: the code passes the pointer it was entered with (see `RawContext`) and two
    // slots of its frame (see `SlotPtr`).
    let done = unsafe { with_context(raw, |_| to.put(from.borrow().clone())) };
    done.is_none() as u64
}

/// Drops the value at `at` and leaves `Unit` there. Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_drop(raw: *mut RawContext, at: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe {
        with_context(raw, |cx| match at.take() {
            Value::Variant(_, Some(fields)) if fields.len() == 1 => {
                cx.rust.scratch().records.save_fields(fields)
            }
            other @ Value::Text(_) => cx.rust.scratch().texts.release(other),
            other @ Value::List(_) => {
                if let Some(s) = cx.rust.scratch.0.as_deref_mut() {
                    s.texts.release(other);
                }
            }
            other @ Value::Record(_) => {
                if let Some(s) = cx.rust.scratch.0.as_deref_mut() {
                    s.records.save(other);
                }
            }
            _ => {}
        })
    };
    done.is_none() as u64
}

/// `wait` at `site` for the task in `task`, which the code keeps: writes a copy of its
/// result to `out` and returns 0. For a task whose call stopped with a run-time error,
/// records that error, with the task's frames and the line of its spawn before the frame
/// of `site`, and returns 1, as after a panic.
///
/// A task that has not finished is waited for first: the code stored `x20` in
/// `Context::steps_left` before the call and loads it after, and this task takes those
/// steps for a job it runs, or gives them back while it waits. A task whose
/// job has not started runs here, nested (`nested_run`, else `vm::run_job`); one whose
/// job runs on another thread is waited for (`Effects::wait_running`): a task on a stack
/// run of its own (`tasks::StackRun`) is suspended there, with this frame and every frame
/// below it, and resumed on any thread of the run when the task finishes; this call then
/// returns on that thread. The frames hold nothing tied to a thread across the switch
/// (`tasks::Leave::suspend`). The rule of `RawContext` holds: while the stack run is
/// suspended, no code runs on its stacks, so no one uses the context.
///
/// The nested run and the rule of `RawContext`: while it runs, two contexts are live on
/// this thread, this call's (`cx`, from the pointer the outer code passed) and the one
/// `run_on` makes for the job's code. Each is used only by its own code and the runtime
/// functions it calls. The outer code is stopped inside this call, at a `bl`; its frames
/// are above this function's frame on its stack. The job's code runs below this frame on
/// the same stack, when the bytes down to the stack's lowest usable byte are enough, or
/// on a stack mapped for it, with the address of its own context in `x19`, and never
/// reads or writes the outer context or the outer frames. The only part
/// of `cx` the nested run uses is the effects of the task (`Rust::host`), reborrowed
/// from `cx` for the nested run and given back when it returns, so no two references to
/// the effects are used at once. The outer `&mut Context` stays live, unused, until the
/// nested run returns, and ends when this function returns, as the rule asks. A panic in
/// the nested run unwinds to `with_context` here and is kept for the outer run.
unsafe extern "C" fn rt_wait(raw: *mut RawContext, site: u64, task: SlotPtr, out: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`; `task` is an owned or a borrowed slot of the frame that
    // holds the task, and `out` another slot of the frame, which holds `Unit`.
    let r = unsafe {
        with_context(raw, |cx| {
            let Some(t) = task.borrow().opaque::<Task>() else {
                panic!("waited for a value that is not a task; the checker should prevent this");
            };
            match t.outcome() {
                Some(outcome) => outcome_to(cx, site, &t, &outcome, out),
                None => wait_then_outcome(cx, site, &t, out),
            }
        })
    };
    r.unwrap_or(1)
}

/// What `rt_wait` returns for the task `t`, which finished with `outcome`: writes a copy
/// of the result to `out` and returns 0, or records the error and returns 1.
#[inline(always)]
fn outcome_to(cx: &mut Context, site: u64, t: &Task, outcome: &Outcome, out: SlotPtr) -> u64 {
    match outcome {
        Outcome::Done(v) => {
            if cx.rust.observes {
                observe_wait(cx, site, t);
            }
            // SAFETY: as in `rt_wait`.
            unsafe { out.put(v.clone()) };
            0
        }
        Outcome::Failed(trap) => {
            let mut stop = Stopped::of_trap(trap);
            stop.push_site(cx.rust.tables.site(site));
            cx.rust.stop = Some(stop);
            1
        }
        Outcome::Cancelled => {
            let mut unused = || unused_steps(&mut cx.steps_left, &mut cx.rust.limit);
            let msg = if cx.rust.host.is_cancelled_at(&mut unused) {
                crate::tasks::TASK_CANCELLED.into()
            } else {
                crate::tasks::WAITED_CANCELLED.into()
            };
            cx.stop_at(site, msg);
            1
        }
    }
}

/// Tells the host that observes that the `wait` at `site` got the result of `t`.
#[cold]
#[inline(never)]
fn observe_wait(cx: &mut Context, site: u64, t: &Task) {
    let s = cx.rust.tables.site(site);
    let at = (s.func, s.span);
    cx.rust.host.observe(Seen::Waited { task: t, at });
}

/// `rt_wait` for `t`, which has not finished, out of the path of a `wait` for a task that
/// finished. `t` is in a slot of the frame that waits, which nothing writes until this
/// returns: the job a `wait` runs here has frames of its own.
#[inline(never)]
fn wait_then_outcome(cx: &mut Context, site: u64, t: &Task, out: SlotPtr) -> u64 {
    if let Err(mut stop) = wait_pending(cx, t) {
        stop.push_site(cx.rust.tables.site(site));
        cx.rust.stop = Some(stop);
        return 1;
    }
    let outcome = t
        .outcome()
        .expect("`wait_pending` waited until the task finished");
    outcome_to(cx, site, t, &outcome, out)
}

/// `rt_wait` for `t`, which has not finished (see `rt_wait`). `Err` with the stop of the
/// run when the job stopped it or the run stopped first.
fn wait_pending(cx: &mut Context, t: &Task) -> Result<(), Stopped> {
    match cx.rust.host.take_job(t) {
        Some(job) => {
            let ran = match nested_run::<false>(cx, job) {
                Ok(ran) => ran,
                Err(job) => {
                    give_back_steps(cx);
                    vm::run_job(cx.rust.ws, vm::Native::Typed, &mut *cx.rust.host, job)
                }
            };
            match ran {
                vm::Ran::Done(v) => cx.rust.host.finished(t, Outcome::Done(v)),
                vm::Ran::Failed(trap) => cx.rust.host.finished(t, Outcome::Failed(trap)),
                vm::Ran::Cancelled => cx.rust.host.finished(t, Outcome::Cancelled),
                vm::Ran::Stopped(trap) => return Err(Stopped::of_trap(&trap)),
            }
        }
        None => {
            cx.rust.release_scratch();
            give_back_steps(cx);
            if let Err(message) = cx.rust.host.wait_running(t) {
                return run_counted(cx, t, message);
            }
        }
    }
    Ok(())
}

/// `wait_pending` after `Effects::wait_running` gave `Err(message)` for `t`: in a run
/// that counts each task's own steps (`tasks::Counted`) the effects then give the job of
/// the task (`Effects::nested_job`), and it runs here as `wait_pending` runs a job, but
/// with none of this code's steps, which the code gave back, and it gives back its own
/// before it leaves. `Err` with the stop of the run.
#[cold]
#[inline(never)]
fn run_counted(cx: &mut Context, t: &Task, message: String) -> Result<(), Stopped> {
    let Some(job) = cx.rust.host.nested_job() else {
        return Err(Stopped::new(message, false));
    };
    let ran = match nested_run::<true>(cx, job) {
        Ok(ran) => ran,
        Err(job) => vm::run_job(cx.rust.ws, vm::Native::Typed, &mut *cx.rust.host, job),
    };
    match ran {
        vm::Ran::Done(v) => cx.rust.host.finished(t, Outcome::Done(v)),
        vm::Ran::Failed(trap) => cx.rust.host.finished(t, Outcome::Failed(trap)),
        vm::Ran::Cancelled => cx.rust.host.finished(t, Outcome::Cancelled),
        vm::Ran::Stopped(trap) => return Err(Stopped::of_trap(&trap)),
    }
    Ok(())
}

/// Gives back the steps the code took and did not count: it waits, or a run of its own
/// takes steps for itself. The code loads `x20` from `Context::steps_left` after the call.
fn give_back_steps(cx: &mut Context) {
    let unused = unused_steps(&mut cx.steps_left, &mut cx.rust.limit);
    cx.rust.host.give_back(unused);
}

/// The steps the code took and did not count, `left`, which it keeps no more: the code
/// stored `x20` in `Context::steps_left` before the call and loads it after.
fn unused_steps(left: &mut u64, limit: &mut u64) -> u64 {
    let unused = std::mem::take(left);
    *limit -= unused;
    unused
}

/// Room a stack mapped for a job that a `wait` runs keeps, beyond the code's stack size,
/// for the jobs nested in it, each of which runs below the frame of its `wait`: about
/// 3 KB a job in a release build for the frames in between, and as many jobs as can
/// nest (`MAX_FRAMES`). Only the pages a run touches cost memory. When the room runs
/// out, the stub finds no room and the next nested job maps another stack.
const NESTED_STACKS: usize = 384 << 20;

/// Runs `job` on this thread from `rt_wait`, as machine code with a context of its own:
/// the job's function from its entry, on this thread's stack below the entry stub's frame
/// when the stub finds room there (`typed::stub`), else on a stack mapped with room for
/// more jobs nested in it; with the steps the code took and did not count, which come
/// back after;
/// with a last `Err` of its own and its depth from the job's. `Err(job)` when the
/// function has no machine code; the caller runs it another way. With `COUNTED` (a
/// run that counts each task's own steps, `run_counted`) the job gives back the steps
/// it did not count before it leaves, and none come back to the code.
///
/// The code that called `rt_wait` waits at its call, so the bytes below this frame are
/// free until the nested run returns: see `rt_wait` for why the rule of `RawContext`
/// holds.
fn nested_run<const COUNTED: bool>(
    cx: &mut Context,
    job: crate::tasks::Job,
) -> Result<vm::Ran, crate::tasks::Job> {
    let ws = cx.rust.ws;
    if !matches!(&cx.rust.job_code, Some((func, ..)) if *func == job.func) {
        let Some(start) = crate::tir::Qualified::new(ws).entry(job.func) else {
            return Err(job);
        };
        let Some(code) = ws.machine_code(&start) else {
            return Err(job);
        };
        cx.rust.job_code = Some((job.func, start, code));
    }
    // The code is read where the context keeps it: the nested run has a context of its
    // own, and nothing changes this one's until the run returns.
    let Some((_, start, code)) = &cx.rust.job_code else {
        unreachable!("the job's code was found above")
    };
    let start = *start;
    let crate::tasks::Job {
        mut args,
        id,
        depth,
        spawn,
        ..
    } = job;
    // The nested run counts the steps the code took and did not count.
    let mut counters = Counters {
        steps: 0,
        limit: cx.steps_left,
        depth,
    };
    cx.rust.limit -= cx.steps_left;
    cx.steps_left = 0;
    let low = cx.rust.stack_low;
    let kept = id.clone();
    let host = &mut *cx.rust.host;
    host.enter_job(id);
    if host.before_start_cancelled() {
        drop(args);
        host.leave_job();
        if counters.limit > counters.steps {
            cx.steps_left = counters.limit - counters.steps;
            cx.rust.limit += cx.steps_left;
        }
        return Ok(vm::Ran::Cancelled);
    }
    let mut error_path = None;
    let mut run = |on: RunOn<'_>, args: &mut [Value], counters: &mut Counters| {
        let outside = Outside {
            ws,
            host: &mut *host,
            error_path: &mut error_path,
        };
        run_on(code, start.func, args, on, counters, &mut 0, outside)
    };
    let mut own = None;
    let r = match run(RunOn::Below(low), &mut args, &mut counters) {
        Some(r) => r,
        None => {
            match (own.insert(super::RunStack::default())).get(code.stack_size() + NESTED_STACKS) {
                Some(stack) => run(RunOn::Stack(stack), &mut args, &mut counters)
                    .expect("a stack of its own has room"),
                None => {
                    // No stack: the job runs in the typed interpreter.
                    host.leave_job();
                    cx.steps_left = counters.limit;
                    cx.rust.limit += counters.limit;
                    let job = crate::tasks::Job {
                        func: start.func.symbol,
                        args,
                        id: kept,
                        depth,
                        spawn,
                        code: None,
                    };
                    return Err(job);
                }
            }
        }
    };
    drop(args);
    // Whether the run is over matters, and costs a lock, only when the job failed.
    let ended = r.is_err() && host.ended();
    let cancelled = r.as_ref().is_err_and(|s| {
        !ended && s.message == crate::tasks::TASK_CANCELLED && host.task_cancelled()
    });
    if COUNTED && counters.limit > counters.steps {
        host.give_back(counters.limit - counters.steps);
        counters.limit = counters.steps;
    }
    host.leave_job();
    // What the nested run did not count comes back to the code.
    if counters.limit > counters.steps {
        cx.steps_left = counters.limit - counters.steps;
        cx.rust.limit += cx.steps_left;
    }
    Ok(match r {
        Ok(v) => vm::Ran::Done(v),
        Err(stop) => {
            if cancelled {
                vm::Ran::Cancelled
            } else {
                let trap = vm::trap_of_machine(stop);
                let trap = vm::with_spawn_line(trap, spawn);
                match ended {
                    true => vm::Ran::Stopped(Box::new(trap)),
                    false => vm::Ran::Failed(Box::new(trap)),
                }
            }
        }
    })
}

/// A `spawn` at `site`: takes the arguments, which the code stored in `Context::args` and
/// at `Context::memory_args` as it passes them to a call, makes the job, its depth from
/// `calls`, the calls left at the `spawn`, and writes its task, which is on the run's
/// queue, to `to`. Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_spawn_job(raw: *mut RawContext, site: u64, to: SlotPtr, calls: u64) -> u64 {
    // SAFETY: as in `rt_dup`; `to` is a slot of the frame that holds `Unit`, and each
    // argument word of an owned value is the address of a slot of the frame that holds it
    // (`SlotPtr`), which the job takes. The code gives each argument the place that
    // `Places` gives it, so when one is in memory, the code wrote every such word at its
    // `sp` and that address to `memory_args`, just before this call.
    let done = unsafe {
        with_context(raw, |cx| {
            let s = cx.rust.tables.site(site);
            let SiteKind::Spawn { func, kinds } = &s.kind else {
                unreachable!("site {site} is a spawn");
            };
            let mut places = Places::default();
            let mut args = Vec::with_capacity(kinds.len());
            for &k in kinds.iter() {
                let word = match places.place(k) {
                    Place::Nowhere => 0,
                    Place::General(i) => cx.args[i as usize],
                    Place::Float(i) => cx.args[8 + i as usize],
                    Place::Memory(i) => (cx.memory_args as *const u64).add(i as usize).read(),
                };
                args.push(match k {
                    Kind::Value => SlotPtr(word as *mut Value).take(),
                    _ => value(k, word),
                });
            }
            let depth = MAX_FRAMES - calls as usize + 1;
            let spawn = (s.func, s.span);
            let task = cx.rust.host.spawn_job(*func, args, depth, spawn, None);
            to.put(Value::handle(task));
        })
    };
    done.is_none() as u64
}

pub fn spawn_job_address() -> u64 {
    rt_spawn_job as *const () as u64
}

/// `channel<T>(capacity)` at `site`: writes the new channel to `out` and returns 0, or
/// records the error of a capacity below 1 and returns 1, as after a panic.
unsafe extern "C" fn rt_make_channel(
    raw: *mut RawContext,
    site: u64,
    capacity: i64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_dup`; `out` is a slot of the frame that holds `Unit`.
    let r = unsafe {
        with_context(raw, |cx| match cx.rust.host.make_channel(capacity) {
            Ok(c) => {
                out.put(Value::handle(c));
                0
            }
            Err(message) => {
                cx.stop_at(site, message);
                1
            }
        })
    };
    r.unwrap_or(1)
}

pub fn make_channel_address() -> u64 {
    rt_make_channel as *const () as u64
}

/// `send`, `receive`, or `close` (`op`, a `ChannelOp` as a number, or `RECEIVE_VALUE`)
/// at `site` on the channel in `chan`, which the code keeps; a `send` takes the value in
/// `value`; a `receive` writes its `Option` to `out`, and one with `RECEIVE_VALUE` the
/// value received, or `Unit`, with whether it got one in `Context::received`. Returns 0,
/// or records the operation's error and returns 1, as after a panic.
///
/// An operation that cannot go on waits, as `rt_wait` does for a task that runs: the code
/// stored `x20` in `Context::steps_left` before the call and loads it after, this task
/// gives those steps back, and its stack run is suspended with this frame and every frame
/// below it (`Effects::channel_wait`), and resumed on any thread of the run. The frames
/// hold nothing tied to a thread across the switch (`tasks::Leave::suspend`), and while
/// the stack run is suspended no code runs on its stacks, so no one uses the context.
unsafe extern "C" fn rt_channel(
    raw: *mut RawContext,
    site: u64,
    op: u64,
    chan: SlotPtr,
    value: SlotPtr,
    out: SlotPtr,
) -> u64 {
    use crate::compile::ChannelOp;
    // SAFETY: as in `rt_dup`; `chan` is an owned or a borrowed slot of the frame that
    // holds the channel, `value` an owned slot the send takes, and `out` a slot of the
    // frame that holds `Unit`; the code passes a null `value` or `out` where the
    // operation has none.
    let r = unsafe {
        with_context(raw, |cx| {
            let c = &*vm::as_channel(chan.borrow());
            let split = op == RECEIVE_VALUE;
            let op = match op {
                x if x == ChannelOp::Send as u64 => crate::channel::Op::Send(value.take()),
                x if x == ChannelOp::Receive as u64 || split => crate::channel::Op::Receive,
                x if x == ChannelOp::Close as u64 => crate::channel::Op::Close,
                _ => unreachable!("the code passes a channel operation, not {op}"),
            };
            let receives = matches!(op, crate::channel::Op::Receive);
            if cx.rust.observes {
                cx.observe_at(site);
            }
            let r = match cx.rust.host.channel(c, op) {
                Tried::Done(v) => Ok(v),
                Tried::Failed(message) => Err(message),
                Tried::Waits(pending) => {
                    cx.rust.release_scratch();
                    give_back_steps(cx);
                    cx.rust.host.channel_wait(c, pending)
                }
            };
            match r {
                Ok(got) => {
                    if split {
                        cx.received = got.is_some() as u64;
                        out.put(got.unwrap_or(Value::Unit));
                    } else if receives {
                        out.put(vm::option_of(got));
                    }
                    0
                }
                Err(message) => {
                    cx.stop_at(site, message);
                    1
                }
            }
        })
    };
    r.unwrap_or(1)
}

pub fn channel_address() -> u64 {
    rt_channel as *const () as u64
}

/// `select` at `site` (plan 095), whose arms' operands are in the frame at `frame`, the
/// `sp` of the code, at the offsets of the site (`SiteKind::Select`): the channels and
/// tasks stay in their slots, owned or borrowed, and the value of each `send` is taken.
/// `ms` is the time of `after`. Writes what a `receive` arm got, or `Unit`, to `out`,
/// and the number of the arm taken to `Context::selected`, and returns 0; or records the
/// error of a run that stopped while the task waited and returns 1, as after a panic.
///
/// The task may wait, as in `rt_channel`: the code stored `x20` in `Context::steps_left`
/// before the call and loads it after, and the stack run is suspended with this frame and
/// every frame below it (`tasks::Here::select`). The arms this function builds point into
/// the frame of the code, which nothing changes while the stack run is suspended, and the
/// thread that parks the stack run reads them there (`tasks::Run::park`).
unsafe extern "C" fn rt_select(
    raw: *mut RawContext,
    site: u64,
    frame: *mut u8,
    ms: i64,
    out: SlotPtr,
) -> u64 {
    use crate::tasks::{Last, SelectArm};
    // SAFETY: as in `rt_dup`; `frame` is the `sp` of the code that calls, each offset of
    // the site is the offset of a slot of that frame that holds the arm's channel, task,
    // or value (`FnGen::select`), and `out` is a slot of the frame that holds `Unit`.
    // `out` is none of the arms' slots: each is an operand of the `Select` and `out` the
    // slot of its result, which rule 3 of `regs::apart` keeps apart, since `Select` is
    // not an instruction of `regs::in_place`. The value of a `send` arm, which is taken,
    // is in a slot no other arm names: the operands of one instruction are live there
    // together, rule 1 of `regs::apart` keeps two such values apart, and `tir::verify`
    // lets an instruction take a value once. Two arms may name one channel or task; both
    // only read it.
    let r = unsafe {
        with_context(raw, |cx| {
            let tables = cx.rust.tables;
            let s = tables.site(site);
            let SiteKind::Select { arms, last, at } = &s.kind else {
                unreachable!("site {site} is a select");
            };
            let slot = |offset: u32| SlotPtr(frame.wrapping_add(offset as usize).cast());
            let mut held: Vec<SelectArm<'_>> = (arms.iter())
                .map(|arm| match *arm {
                    SelectAt::Receive { chan } => {
                        SelectArm::Receive(vm::as_channel(slot(chan).borrow()))
                    }
                    SelectAt::Send { chan, value } => SelectArm::Send(
                        vm::as_channel(slot(chan).borrow()),
                        Some(slot(value).take()),
                    ),
                    SelectAt::Wait { task } => SelectArm::Wait(vm::as_task(slot(task).borrow())),
                    SelectAt::NetAccept { sock } => SelectArm::NetAccept {
                        sock: vm::as_socket(slot(sock).borrow()),
                        waited: None,
                    },
                    SelectAt::NetRead { sock, max } => SelectArm::NetRead {
                        sock: vm::as_socket(slot(sock).borrow()),
                        max: slot(max).borrow().as_int(),
                        waited: None,
                    },
                    SelectAt::UdpRecv { sock, max } => SelectArm::UdpRecv {
                        sock: vm::as_socket(slot(sock).borrow()),
                        max: slot(max).borrow().as_int(),
                        waited: None,
                    },
                })
                .collect();
            let last = match last {
                SelectEnd::None => Last::None,
                SelectEnd::After => Last::After(ms),
                SelectEnd::Otherwise => Last::Otherwise,
            };
            cx.rust.release_scratch();
            let (left, limit) = (&mut cx.steps_left, &mut cx.rust.limit);
            let unused = &mut || unused_steps(left, limit);
            let place = (s.func, &**at);
            match vm::select(&mut *cx.rust.host, &mut held, last, place, unused) {
                Ok((got, number)) => {
                    drop(held);
                    cx.selected = number as u64;
                    out.put(got);
                    0
                }
                Err(message) => {
                    drop(held);
                    cx.stop_at(site, message);
                    1
                }
            }
        })
    };
    r.unwrap_or(1)
}

pub fn select_address() -> u64 {
    rt_select as *const () as u64
}

/// Writes a copy of constant `index` (`Tables::value`) to `out`. Returns 0, or 1
/// after a panic.
unsafe extern "C" fn rt_const(raw: *mut RawContext, index: u64, out: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe { with_context(raw, |cx| out.put(cx.rust.tables.value(index).clone())) };
    done.is_none() as u64
}

/// The built-in call at `site`: takes its `count` arguments out of the slots from `args`,
/// runs `vm::call_extern` with the run's workspace and host, and writes the result to
/// `out`. Returns 0, or 1 when the program stops, after recording the error, or after a
/// panic.
///
/// A slow effect may wait (plan 085), as `rt_wait` does: for a call of a function with
/// effects the code stores `x20` in `Context::steps_left` before the call and loads it
/// after, this task gives those steps back, and its stack run is suspended with this
/// frame and every frame below it until the effect ended (`tasks::Flight`), and resumed
/// on any thread of the run. The frames hold nothing tied to a thread across the switch
/// (`tasks::Leave::suspend`), and while the stack run is suspended no code runs on its
/// stacks, so no one uses the context.
unsafe extern "C" fn rt_extern(
    raw: *mut RawContext,
    site: u64,
    args: SlotPtr,
    count: u64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_dup`; the code passes `count` consecutive slots of its frame, and
    // a slot apart from them or the first of them, which is `Unit` once they are taken.
    let r = unsafe {
        with_context(raw, |cx| {
            let tables = cx.rust.tables;
            let SiteKind::Extern { func, types } = &tables.site(site).kind else {
                unreachable!("site {site} is a built-in call");
            };
            let ws = cx.rust.ws;
            let kind = ws.extern_kind(*func);
            if matches!(kind, Extern::Effect) && cx.rust.observes {
                cx.observe_at(site);
            }
            if matches!(kind, Extern::Effect | Extern::Cancel) {
                cx.rust.release_scratch();
            }
            let values = &mut cx.rust.args;
            values.extend((0..count as usize).map(|i| args.at(i).take()));
            let (left, limit) = (&mut cx.steps_left, &mut cx.rust.limit);
            let r = if let Extern::Builtin(b) = kind {
                vm::run_builtin_steps(ws, b, values.as_mut_slice(), types, &mut |extra| {
                    charge_steps_cx(left, limit, &mut *cx.rust.host, extra)
                })
                .map_err(vm::CallErr::Message)
            } else {
                let unused = &mut || unused_steps(left, limit);
                vm::call_extern(
                    ws,
                    *func,
                    kind,
                    values,
                    types,
                    &mut *cx.rust.host,
                    unused,
                    &mut |_, _| Ok(()),
                )
            };
            values.clear();
            match r {
                Ok(v) => {
                    out.put(v);
                    0
                }
                Err(vm::CallErr::Message(message)) => {
                    cx.stop_at(site, message);
                    1
                }
                Err(vm::CallErr::Trap(trap)) => {
                    let mut stop = Stopped::of_trap(&trap);
                    stop.push_site(cx.rust.tables.site(site));
                    cx.rust.stop = Some(stop);
                    1
                }
            }
        })
    };
    r.unwrap_or(1)
}

// The entries of built-ins (plan 073). Machine code calls each built-in that the
// benchmarks or the examples call in a loop, and the rest of the text, list, map, and
// integer built-ins, through an entry of its own instead of `rt_extern`: `x0` the context,
// `x1` the site, then the arguments as `vm::BUILTINS` gives the parameters (an `I64` in
// the next `x` register, an `F64` in the next `d` register, an owned value as the address
// of its slot in the next `x` register), and for an owned result the address of its slot
// in the next `x` register after them. An entry reads an argument the built-in only reads
// (`Param::Read`) in its slot, which keeps it, and takes one the built-in takes
// (`Param::Take`), which leaves `Unit` there. It calls the function of `vm` that
// `vm::run_builtin` calls for the built-in, so the results and messages are the same in
// every mode. It returns 0, or 1 when the program stops, after recording the error at the
// site, or after a panic; a number or `Bool` result comes back in `x1` (`Out`).

/// What a built-in's entry takes and gives, as the entry declares it, and its address.
/// A test checks each against the built-in's row of `vm::BUILTINS`.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub address: u64,
    pub params: &'static [Param],
    pub ret: Kind,
    /// Whether the entry charges extra steps from `Context::steps_left` (so machine code
    /// saves and reloads `x20` around the call).
    pub charges_steps: bool,
    /// Read only by the test that checks it against the table.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fails: bool,
}

/// The Rust type an entry takes for a parameter of each kind.
macro_rules! entry_type {
    (int) => {
        i64
    };
    (f64) => {
        f64
    };
    (read) => {
        SlotPtr
    };
    (take) => {
        SlotPtr
    };
}

/// What an entry passes the built-in's function for an argument of each kind. Only
/// inside the `unsafe` block of an entry.
macro_rules! entry_arg {
    (int, $a:ident) => {
        $a
    };
    (f64, $a:ident) => {
        $a
    };
    (read, $a:ident) => {
        $a.borrow()
    };
    (take, $a:ident) => {
        $a.take()
    };
}

macro_rules! entry_param {
    (int) => {
        Param::I64
    };
    (f64) => {
        Param::F64
    };
    (read) => {
        Param::Read
    };
    (take) => {
        Param::Take
    };
}

/// The result of a built-in's function as `Result`: `ok` for one that cannot fail, whose
/// function returns the result itself, and `fails` for one whose function returns a
/// `Result`.
macro_rules! entry_result {
    (ok, $e:expr) => {
        Ok::<_, String>($e)
    };
    (fails, $e:expr) => {
        $e
    };
}

macro_rules! entry_fails {
    (ok) => {
        false
    };
    (fails) => {
        true
    };
}

/// Defines each entry: `Builtin => name(|context, site| arguments) -> result fails = the
/// call of the built-in's function`, where the result is `value`, `int`, or `bool`, and
/// `fails` is `ok` or `fails`. Also defines `entry`, which finds the entry of a built-in.
macro_rules! entries {
    ($(
        $b:ident => $name:ident(|$cx:pat_param, $site:pat_param| $($arg:ident: $kind:ident),*)
            -> $ret:ident $fails:ident $([$steps:ident])? = $body:expr;
    )*) => {
        $(entries!(@one $name(|$cx, $site| $($arg: $kind),*) -> $ret $fails = $body);)*

        /// The entry of built-in `b`, or `None` for one that machine code calls through
        /// `rt_extern` or runs inline.
        pub fn entry(b: vm::Builtin) -> Option<Entry> {
            Some(match b {
                $(vm::Builtin::$b => Entry {
                    address: $name as *const () as u64,
                    params: &[$(entry_param!($kind)),*],
                    ret: entries!(@kind $ret),
                    charges_steps: entries!(@steps $($steps)?),
                    fails: entry_fails!($fails),
                },)*
                _ => return None,
            })
        }
    };
    (@kind value) => { Kind::Value };
    (@kind int) => { Kind::Int(IntKind::I64) };
    (@kind u32) => { Kind::Int(IntKind::U32) };
    (@kind u64) => { Kind::Int(IntKind::U64) };
    (@kind f64) => { Kind::F64 };
    (@kind bool) => { Kind::Bool };
    (@steps) => { false };
    (@steps steps) => { true };
    (@out f64, $v:expr) => { ($v as f64).to_bits() };
    (@out $other:ident, $v:expr) => { $v as u64 };
    (@one $name:ident(|$cx:pat_param, $site:pat_param| $($arg:ident: $kind:ident),*)
        -> value $fails:ident = $body:expr) => {
        unsafe extern "C" fn $name(
            raw: *mut RawContext,
            site: u64,
            $($arg: entry_type!($kind),)*
            out: SlotPtr,
        ) -> u64 {
            // SAFETY: the code passes the pointer it was entered with (see `RawContext`)
            // and the slots of its frame that hold the arguments and the result, each a
            // different slot but for two arguments that the built-in only reads (see
            // `SlotPtr`): `tir::verify` checks that no argument the call takes is, or holds,
            // one it passes borrowed, and each owned value has a slot of its own.
            let r = unsafe {
                with_context(raw, |cx| {
                    $(let $arg = entry_arg!($kind, $arg);)*
                    let $cx = &mut *cx;
                    let $site = site;
                    match entry_result!($fails, $body) {
                        Ok(v) => {
                            out.put(v);
                            0
                        }
                        Err(message) => {
                            cx.stop_at(site, message);
                            1
                        }
                    }
                })
            };
            r.unwrap_or(1)
        }
    };
    (@one $name:ident(|$cx:pat_param, $site:pat_param| $($arg:ident: $kind:ident),*)
        -> $ret:ident $fails:ident = $body:expr) => {
        unsafe extern "C" fn $name(
            raw: *mut RawContext,
            site: u64,
            $($arg: entry_type!($kind),)*
        ) -> Out {
            // SAFETY: as for an entry with an owned result, without the result's slot.
            let r = unsafe {
                with_context(raw, |cx| {
                    $(let $arg = entry_arg!($kind, $arg);)*
                    let $cx = &mut *cx;
                    let $site = site;
                    match entry_result!($fails, $body) {
                        Ok(v) => Out {
                            status: 0,
                            value: entries!(@out $ret, v),
                        },
                        Err(message) => {
                            cx.stop_at(site, message);
                            Out {
                                status: 1,
                                value: 0,
                            }
                        }
                    }
                })
            };
            r.unwrap_or(Out {
                status: 1,
                value: 0,
            })
        }
    };
}

/// The type arguments of the built-in call at `site`.
fn call_types<'a>(cx: &Context<'a>, site: u64) -> &'a [Ty] {
    match &cx.rust.tables.site(site).kind {
        SiteKind::Extern { types, .. } => types,
        other => unreachable!("site {site} is {other:?}, not a built-in call"),
    }
}

entries! {
    JoinPush => rt_join_push(|_, _| buf: take, sep: read, item: take) -> value ok =
        vm::stream::append(buf, sep, [item.as_text()]);
    JoinThree => rt_join_three(|_, _| buf: take, sep: read, a: read, b: read, c: read) -> value ok =
        vm::stream::append(buf, sep, [a.as_text(), b.as_text(), c.as_text()]);
    JoinDecimal => rt_join_decimal(|_, _| buf: take, sep: read, a: read, n: int, c: read) -> value ok =
        vm::stream::decimal(buf, sep, a, n, c);
    JoinFinish => rt_join_finish(|_, _| buf: read, sep: read) -> value ok = vm::stream::finish(buf, sep);
    JoinRepeat => rt_join_repeat(|_, _| count: int, sep: read, item: take) -> value ok =
        vm::stream::repeat(count, sep, item);
    JsonParse => rt_json_parse(|cx, _| s: read) -> value ok = cx.rust.scratch().documents.parse(s.as_text());
    JsonText => rt_json_text(|_, _| v: read) -> value ok = vm::json_text(v);
    JsonPush => rt_json_push(|_, _| buf: take, item: take) -> value ok = vm::stream::json_push(buf, item);
    JsonFinish => rt_json_finish(|_, _| buf: read) -> value ok = vm::stream::json_finish(buf);
    IntRemoving => rt_int_removing(|cx, _| s: read, skip: read) -> value ok =
        cx.rust.scratch().records.integer(crate::text::int_removing(s, skip));
    SplitSource => rt_split_source(|_, _| s: read) -> value ok = s.clone();
    SplitBound => rt_split_bound(|_, _| s: read, start: int, limit: int, sep: int) -> int ok =
        vm::stream::split_bound(s, start, limit, sep);
    SplitNumber => rt_split_number(|cx, _| s: read, end: int, limit: int, sep: int, skip: int) -> value fails =
        vm::stream::split_number(s, end, limit, sep, skip).map(|n| cx.rust.scratch().records.integer(n));
    SplitSecondBound => rt_split_second_bound(|cx, _| s: read, end: int, limit: int, sep: int) -> value fails =
        vm::stream::split_second_bound(s, end, limit, sep).map(|(field, ascii)| cx.rust.scratch().texts.part(field, ascii));
    SplitEnd => rt_split_end(|_, _| s: read, start: int, sep: int) -> int ok =
        vm::stream::split_end(s, start, sep);
    SplitGetOr => rt_split_get_or(|cx, _| map: read, s: read, start: int, end: int, default: take) -> value ok =
        vm::stream::get_or(map, s, start, end, default, |v| cx.rust.scratch().records.save(v));
    SplitSet => rt_split_set(|cx, _| map: take, s: read, start: int, end: int, v: take) -> value ok =
        vm::stream::set(map, s, start, end, v, |v| cx.rust.scratch().records.save(v));
    SplitFind => rt_split_find(|_, _| map: read, s: read, start: int, end: int) -> int ok =
        vm::stream::find(map, s, start, end);
    SplitSecond => rt_split_second(|cx, _| s: read, end: int, sep: int) -> value fails =
        vm::stream::split_second(s, end, sep).map(|(field, ascii)| cx.rust.scratch().texts.part(field, ascii));
    SplitField => rt_split_field(|cx, _| s: read, start: int, end: int) -> value ok = {
        let (field, ascii) = vm::stream::split_field(s, start, end);
        cx.rust.scratch().texts.part(field, ascii)
    };
    TextOfInt => rt_text_of_int(|cx, _| n: int) -> value ok = cx.rust.scratch().texts.decimal(n);
    TextLength => rt_text_length(|cx, _| s: read) -> int ok = cx.rust.scratch().positions.length(s);
    TextSlice => rt_text_slice(|cx, _| s: read, start: int, end: int) -> value fails = {
        let (text, ascii) = s.as_text_ascii();
        let sc = cx.rust.scratch();
        crate::text::slice_with(text, ascii, start, end, |n| sc.positions.byte_of(s, n))
            .map(|p| sc.texts.part(p, ascii))
    };
    TextFind => rt_text_find(|cx, _| s: read, part: read) -> value ok = {
        let (text, ascii) = s.as_text_ascii();
        crate::text::found(text, ascii, cx.rust.scratch().search.find(s, part.as_text(), 0))
    };
    TextFindLast => rt_text_find_last(|_, _| s: read, part: read) -> value ok =
        vm::text_find_last(s, part);
    TextFindFrom => rt_text_find_from(|cx, _| s: read, part: read, from: int) -> value fails = {
        let (text, ascii) = s.as_text_ascii();
        let sc = cx.rust.scratch();
        crate::text::find_from_with(text, ascii, from, |n| sc.positions.byte_of(s, n), |start| sc.search.find(s, part.as_text(), start))
    };
    TextContains => rt_text_contains(|cx, _| s: read, part: read) -> bool ok =
        cx.rust.scratch().search.contains(s, part.as_text());
    TextStartsWith => rt_text_starts_with(|_, _| s: read, prefix: read) -> bool ok =
        vm::text_starts_with(s, prefix);
    TextEndsWith => rt_text_ends_with(|_, _| s: read, suffix: read) -> bool ok =
        vm::text_ends_with(s, suffix);
    TextSplit => rt_text_split(|cx, _| s: read, separator: read) -> value fails =
        cx.rust.scratch().texts.split(s, separator);
    TextJoin => rt_text_join(|_, _| parts: read, separator: read) -> value ok =
        vm::text_join(parts, separator);
    TextTrim => rt_text_trim(|cx, _| s: read) -> value ok = {
        let (s, ascii) = s.as_text_ascii();
        cx.rust.scratch().texts.part(s.trim(), ascii)
    };
    TextTrimSet => rt_text_trim_set(|cx, _| s: read, set: read) -> value ok = {
        let (s, ascii) = s.as_text_ascii();
        cx.rust.scratch().texts.part(crate::text::trim_set_str(s, ascii, set.as_text()), ascii)
    };
    TextReplace => rt_text_replace(|cx, _| s: read, from: read, to: read) -> value fails =
        cx.rust.scratch().texts.replace(s, from, to);
    TextUpper => rt_text_upper(|_, _| s: read) -> value ok = vm::text_upper(s);
    TextLower => rt_text_lower(|_, _| s: read) -> value ok = vm::text_lower(s);
    TextChars => rt_text_chars(|_, _| s: read) -> value ok = vm::text_chars(s);
    TextCodes => rt_text_codes(|_, _| s: read) -> value ok = vm::text_codes(s);
    TextOfCodes => rt_text_of_codes(|_, _| codes: read) -> value fails = vm::text_of_codes(codes);
    IntOfText => rt_int_of_text(|cx, _| s: read) -> value ok =
        cx.rust.scratch().records.integer(s.as_text().parse().ok());
    F64OfText => rt_f64_of_text(|_, _| s: read) -> value ok = vm::f64_of_text(s);
    TextOfF64 => rt_text_of_f64(|_, _| x: f64) -> value ok = vm::text_of_f64(x);
    TextOfF64Fixed => rt_text_of_f64_fixed(|_, _| x: f64, decimals: int) -> value fails =
        vm::text_of_f64_fixed(x, decimals);
    IntAddChecked => rt_int_add_checked(|_, _| a: int, b: int) -> value ok =
        vm::int_add_checked(a, b);
    IntSubChecked => rt_int_sub_checked(|_, _| a: int, b: int) -> value ok =
        vm::int_sub_checked(a, b);
    IntMulChecked => rt_int_mul_checked(|_, _| a: int, b: int) -> value ok =
        vm::int_mul_checked(a, b);
    IntDivChecked => rt_int_div_checked(|_, _| a: int, b: int) -> value ok =
        vm::int_div_checked(a, b);
    IntRemChecked => rt_int_rem_checked(|_, _| a: int, b: int) -> value ok =
        vm::int_rem_checked(a, b);
    ListSlice => rt_list_slice(|_, _| items: take, start: int, end: int) -> value fails =
        vm::list_slice(items, start, end);
    ListSort => rt_list_sort(|cx, site| items: take) -> value ok = {
        let elem = call_types(cx, site)
            .first()
            .expect("the checker records list_sort's type");
        vm::list_sort(cx.rust.ws, elem, items)
    };
    ListSortByKeys => rt_list_sort_by_keys(|cx, site| items: read, keys: read) -> value fails = {
        let key = call_types(cx, site)
            .get(1)
            .expect("the checker records list_sort_by_keys's types");
        vm::list_sort_by_keys(cx.rust.ws, key, items, keys)
    };
    ListContains => rt_list_contains(|_, _| items: read, item: read) -> bool ok =
        vm::list_contains(items, item);
    ListIndexOf => rt_list_index_of(|_, _| items: read, item: read) -> value ok =
        vm::list_index_of(items, item);
    ListReverse => rt_list_reverse(|_, _| items: take) -> value ok = vm::list_reverse(items);
    ListInsert => rt_list_insert(|_, _| items: take, index: int, item: take) -> value fails =
        vm::list_insert(items, index, item);
    ListRemove => rt_list_remove(|_, _| items: take, index: int) -> value fails =
        vm::list_remove(items, index);
    ListPart => rt_list_part(|_, _| items: read, start: int, end: int) -> value fails =
        vm::list_part(items, start, end);
    Leave => rt_leave(|_, _| value: take) -> int ok = vm::leave(value);
    ListEmptied => rt_list_emptied(|_, _| items: take) -> value ok = vm::list_emptied(items);
    ListFill => rt_list_fill(|_, _| value: take, n: int) -> value ok =
        vm::list_fill(value, n);
    RangeLength => rt_range_length(|_, _| start: int, end: int) -> int fails =
        vm::range_length(start, end);
    ListRange => rt_list_range(|_, _| start: int, end: int) -> value fails =
        vm::list_range(start, end);
    ListConcat => rt_list_concat(|_, _| first: take, second: read) -> value ok =
        vm::list_concat(first, second);
    MapEmpty => rt_map_empty(|_, _|) -> value ok = vm::map_empty();
    MapSize => rt_map_size(|_, _| map: read) -> int ok = vm::map_size(map);
    MapListed => rt_map_listed(|_, _| map: read, what: int) -> value ok =
        vm::map_listed(map, what);
    MapFirst => rt_map_first(|_, _| map: read, what: int) -> int ok = vm::map_first(map, what);
    MapFindNear => rt_map_find_near(|_, _| map: read, key: read, near: int) -> int ok =
        vm::map_find_near(map, key, near);
    MapGetOrNear => rt_map_get_or_near(|_, _| map: read, key: read, default: take, near: int) -> value ok =
        vm::map_get_or_near(map, key, default, near);
    MapFind => rt_map_find(|_, _| map: read, key: read) -> int ok = vm::map_find(map, key);
    MapGet => rt_map_get(|_, _| map: read, key: read) -> value ok = vm::map_get(map, key);
    MapHas => rt_map_has(|_, _| map: read, key: read) -> bool ok = vm::map_has(map, key);
    MapSet => rt_map_set(|_, _| map: take, key: take, value: take) -> value ok =
        vm::map_set(map, key, value);
    MapRemove => rt_map_remove(|_, _| map: take, key: read) -> value ok =
        vm::map_remove(map, key);
    MapGetOr => rt_map_get_or(|_, _| map: read, key: read, default: take) -> value ok =
        vm::map_get_or(map, key, default);
    MapKeys => rt_map_keys(|_, _| map: read) -> value ok = vm::map_keys(map);
    MapValues => rt_map_values(|_, _| map: read) -> value ok = vm::map_values(map);
    IntOfU64 => rt_int_of_u64(|_, _| bits: int) -> value ok = vm::int_of_u64(bits);
    U8OfInt => rt_u8_of_int(|_, _| n: int) -> value ok = vm::int_in_range(n, IntKind::U8);
    I32OfInt => rt_i32_of_int(|_, _| n: int) -> value ok = vm::int_in_range(n, IntKind::I32);
    U32OfInt => rt_u32_of_int(|_, _| n: int) -> value ok = vm::int_in_range(n, IntKind::U32);
    U64OfInt => rt_u64_of_int(|_, _| n: int) -> value ok = vm::int_in_range(n, IntKind::U64);
    BytesEmpty => rt_bytes_empty(|_, _|) -> value ok = vm::bytes_empty();
    BytesLength => rt_bytes_length(|_, _| b: read) -> int ok = vm::bytes_length(b);
    BytesPush => rt_bytes_push(|_, _| b: take, byte: int) -> value ok = vm::bytes_push(b, byte);
    BytesConcat => rt_bytes_concat(|_, _| first: take, second: read) -> value ok =
        vm::bytes_concat(first, second);
    BytesSlice => rt_bytes_slice(|_, _| b: read, start: int, end: int) -> value fails =
        vm::bytes_slice(b, start, end);
    BytesSet => rt_bytes_set(|_, _| b: take, index: int, byte: int) -> value fails =
        vm::bytes_set(b, index, byte);
    BytesFind => rt_bytes_find(|_, _| b: read, part: read, from: int) -> value fails =
        vm::bytes_find(b, part, from);
    BytesFindByte => rt_bytes_find_byte(|_, _| b: read, byte: int, from: int) -> value fails =
        vm::bytes_find_byte(b, byte, from);
    BytesStartsWith => rt_bytes_starts_with(|_, _| b: read, prefix: read) -> bool ok =
        vm::bytes_starts_with(b, prefix);
    BytesEndsWith => rt_bytes_ends_with(|_, _| b: read, suffix: read) -> bool ok =
        vm::bytes_ends_with(b, suffix);
    BytesSplit => rt_bytes_split(|_, _| b: read, separator: read) -> value ok =
        vm::bytes_split(b, separator);
    BytesTrim => rt_bytes_trim(|_, _| b: read) -> value ok = vm::bytes_trim_set(b, vm::BLANKS);
    BytesTrimSet => rt_bytes_trim_set(|_, _| b: read, set: read) -> value ok =
        vm::bytes_trim_set(b, set.as_bytes().as_slice());
    BytesLowerAscii => rt_bytes_lower_ascii(|_, _| b: take) -> value ok =
        vm::bytes_case_ascii(b, false);
    BytesUpperAscii => rt_bytes_upper_ascii(|_, _| b: take) -> value ok =
        vm::bytes_case_ascii(b, true);
    BytesEqualIgnoreAsciiCase => rt_bytes_equal_ignore_ascii_case(|_, _| a: read, b: read) -> bool ok =
        vm::bytes_equal_ignore_ascii_case(a, b);
    IntOfBytes => rt_int_of_bytes(|_, _| b: read) -> value ok = vm::int_of_bytes(b);
    PercentDecode => rt_percent_decode(|_, _| b: read) -> value ok = vm::percent_decode(b);
    PercentEncode => rt_percent_encode(|_, _| b: read) -> value ok = vm::percent_encode(b);
    TextLowerAscii => rt_text_lower_ascii(|_, _| s: read) -> value ok =
        vm::text_case_ascii(s, false);
    TextUpperAscii => rt_text_upper_ascii(|_, _| s: read) -> value ok =
        vm::text_case_ascii(s, true);
    TextEqualIgnoreAsciiCase => rt_text_equal_ignore_ascii_case(|_, _| a: read, b: read) -> bool ok =
        vm::text_equal_ignore_ascii_case(a, b);
    BytesOfText => rt_bytes_of_text(|_, _| t: read) -> value ok = vm::bytes_of_text(t);
    TextOfBytes => rt_text_of_bytes(|_, _| b: read) -> value ok = vm::text_of_bytes(b);
    TextOfBytesLossy => rt_text_of_bytes_lossy(|_, _| b: read) -> value ok =
        vm::text_of_bytes_lossy(b);
    BytesOfList => rt_bytes_of_list(|_, _| items: read) -> value ok = vm::bytes_of_list(items);
    ListOfBytes => rt_list_of_bytes(|_, _| b: read) -> value ok = vm::list_of_bytes(b);
    BytesPackF32Le => rt_bytes_pack_f32_le(|_, _| items: read) -> value ok = vm::bytes_pack_f32_le(items);
    BytesUnpackF32Le => rt_bytes_unpack_f32_le(|_, _| b: read) -> value ok = vm::bytes_unpack_f32_le(b);
    BytesOfHex => rt_bytes_of_hex(|_, _| t: read) -> value ok = vm::bytes_of_hex(t);
    HexOfBytes => rt_hex_of_bytes(|_, _| b: read) -> value ok = vm::hex_of_bytes(b);
    Base64Encode => rt_base64_encode(|_, _| b: read) -> value ok = vm::base64_encode(b);
    Base64Decode => rt_base64_decode(|_, _| t: read) -> value ok = vm::base64_decode(t);
    Base64UrlEncode => rt_base64url_encode(|_, _| b: read) -> value ok = vm::base64url_encode(b);
    Base64UrlDecode => rt_base64url_decode(|_, _| t: read) -> value ok = vm::base64url_decode(t);
    Sha256 => rt_sha256(|_, _| b: read) -> value ok = vm::sha256(b);
    HmacSha256 => rt_hmac_sha256(|_, _| key: read, data: read) -> value ok =
        vm::hmac_sha256(key, data);
    BytesEqConst => rt_bytes_eq_const(|_, _| a: read, b: read) -> bool ok =
        vm::bytes_eq_const(a, b);
    BytesU16Le => rt_bytes_u16_le(|_, _| b: read, at: int) -> int fails =
        vm::bytes_read(b, at, vm::Width::U16, false);
    BytesU16Be => rt_bytes_u16_be(|_, _| b: read, at: int) -> int fails =
        vm::bytes_read(b, at, vm::Width::U16, true);
    BytesU32Le => rt_bytes_u32_le(|_, _| b: read, at: int) -> u32 fails =
        vm::bytes_read(b, at, vm::Width::U32, false);
    BytesU32Be => rt_bytes_u32_be(|_, _| b: read, at: int) -> u32 fails =
        vm::bytes_read(b, at, vm::Width::U32, true);
    BytesU64Le => rt_bytes_u64_le(|_, _| b: read, at: int) -> u64 fails =
        vm::bytes_read(b, at, vm::Width::U64, false);
    BytesU64Be => rt_bytes_u64_be(|_, _| b: read, at: int) -> u64 fails =
        vm::bytes_read(b, at, vm::Width::U64, true);
    BytesPushU16Le => rt_bytes_push_u16_le(|_, _| b: take, x: int) -> value fails =
        vm::bytes_push_u16(b, x, false);
    BytesPushU16Be => rt_bytes_push_u16_be(|_, _| b: take, x: int) -> value fails =
        vm::bytes_push_u16(b, x, true);
    BytesPushU32Le => rt_bytes_push_u32_le(|_, _| b: take, x: int) -> value ok =
        vm::bytes_push_word(b, x, vm::Width::U32, false);
    BytesPushU32Be => rt_bytes_push_u32_be(|_, _| b: take, x: int) -> value ok =
        vm::bytes_push_word(b, x, vm::Width::U32, true);
    BytesPushU64Le => rt_bytes_push_u64_le(|_, _| b: take, x: int) -> value ok =
        vm::bytes_push_word(b, x, vm::Width::U64, false);
    BytesPushU64Be => rt_bytes_push_u64_be(|_, _| b: take, x: int) -> value ok =
        vm::bytes_push_word(b, x, vm::Width::U64, true);
    F64Exp => rt_f64_exp(|_, _| x: f64) -> f64 ok = x.exp();
    F64Log => rt_f64_log(|_, _| x: f64) -> f64 ok = x.ln();
    F64Sin => rt_f64_sin(|_, _| x: f64) -> f64 ok = x.sin();
    F64Cos => rt_f64_cos(|_, _| x: f64) -> f64 ok = x.cos();
    F64Tanh => rt_f64_tanh(|_, _| x: f64) -> f64 ok = x.tanh();
    F64Pow => rt_f64_pow(|_, _| base: f64, exp: f64) -> f64 ok = base.powf(exp);
    F64IsNan => rt_f64_is_nan(|_, _| x: f64) -> bool ok = x.is_nan();
    F64IsFinite => rt_f64_is_finite(|_, _| x: f64) -> bool ok = x.is_finite();
    F64Min => rt_f64_min(|_, _| a: f64, b: f64) -> f64 ok = crate::array::min_f64(a, b);
    F64Max => rt_f64_max(|_, _| a: f64, b: f64) -> f64 ok = crate::array::max_f64(a, b);
    F64Atan2 => rt_f64_atan2(|_, _| y: f64, x: f64) -> f64 ok = y.atan2(x);
    ArrayZeros => rt_array_zeros(|cx, _| shape: read) -> value fails [steps] =
        crate::array::array_zeros(shape, &mut |n| cx.charge_extra_steps(n));
    ArrayFull => rt_array_full(|cx, _| shape: read, value: f64) -> value fails [steps] =
        crate::array::array_full(shape, value, &mut |n| cx.charge_extra_steps(n));
    ArrayOfList => rt_array_of_list(|_, _| items: take) -> value fails =
        crate::array::array_of_list(items);
    ArrayOfRows => rt_array_of_rows(|cx, _| rows: read) -> value fails [steps] =
        crate::array::array_of_rows(rows, &mut |n| cx.charge_extra_steps(n));
    ArrayRange => rt_array_range(|cx, _| start: f64, end: f64, step: f64) -> value fails [steps] =
        crate::array::array_range(start, end, step, &mut |n| cx.charge_extra_steps(n));
    ArrayLinspace => rt_array_linspace(|cx, _| start: f64, end: f64, count: int) -> value fails [steps] =
        crate::array::array_linspace(start, end, count, &mut |n| cx.charge_extra_steps(n));
    ArrayIdentity => rt_array_identity(|cx, _| n: int) -> value fails [steps] =
        crate::array::array_identity(n, &mut |k| cx.charge_extra_steps(k));
    ArrayReshape => rt_array_reshape(|_, _| a: take, shape: read) -> value fails =
        crate::array::array_reshape(a, shape);
    ArrayTranspose => rt_array_transpose(|cx, _| a: read) -> value fails [steps] =
        crate::array::array_transpose(a, &mut |n| cx.charge_extra_steps(n));
    ArrayRows => rt_array_rows(|cx, _| a: read) -> value fails [steps] =
        crate::array::array_rows(a, &mut |n| cx.charge_extra_steps(n));
    ArrayAt1 => rt_array_at1(|_, _| a: read, i: int) -> f64 fails =
        crate::array::array_at1(a, i);
    ArrayAt2 => rt_array_at2(|_, _| a: read, i: int, j: int) -> f64 fails =
        crate::array::array_at2(a, i, j);
    ArrayGet => rt_array_get(|_, _| a: read, index: read) -> f64 fails =
        crate::array::array_get(a, index);
    ArrayPut1 => rt_array_put1(|_, _| a: take, i: int, value: f64) -> value fails =
        crate::array::array_put1(a, i, value);
    ArrayPut2 => rt_array_put2(|_, _| a: take, i: int, j: int, value: f64) -> value fails =
        crate::array::array_put2(a, i, j, value);
    ArrayPut => rt_array_put(|_, _| a: take, index: read, value: f64) -> value fails =
        crate::array::array_put(a, index, value);
    ArrayRow => rt_array_row(|cx, _| a: read, i: int) -> value fails [steps] =
        crate::array::array_row(a, i, &mut |n| cx.charge_extra_steps(n));
    ArrayColumn => rt_array_column(|cx, _| a: read, j: int) -> value fails [steps] =
        crate::array::array_column(a, j, &mut |n| cx.charge_extra_steps(n));
    ArraySlice => rt_array_slice(|cx, _| a: read, axis: int, start: int, end: int) -> value fails [steps] =
        crate::array::array_slice(a, axis, start, end, &mut |n| cx.charge_extra_steps(n));
    ArrayAdd => rt_array_add(|cx, _| a: take, b: read) -> value fails [steps] =
        crate::array::array_add(a, b, &mut |n| cx.charge_extra_steps(n));
    ArraySub => rt_array_sub(|cx, _| a: take, b: read) -> value fails [steps] =
        crate::array::array_sub(a, b, &mut |n| cx.charge_extra_steps(n));
    ArrayMul => rt_array_mul(|cx, _| a: take, b: read) -> value fails [steps] =
        crate::array::array_mul(a, b, &mut |n| cx.charge_extra_steps(n));
    ArrayDiv => rt_array_div(|cx, _| a: take, b: read) -> value fails [steps] =
        crate::array::array_div(a, b, &mut |n| cx.charge_extra_steps(n));
    ArrayMinOf => rt_array_min_of(|cx, _| a: take, b: read) -> value fails [steps] =
        crate::array::array_min_of(a, b, &mut |n| cx.charge_extra_steps(n));
    ArrayMaxOf => rt_array_max_of(|cx, _| a: take, b: read) -> value fails [steps] =
        crate::array::array_max_of(a, b, &mut |n| cx.charge_extra_steps(n));
    ArrayAddNumber => rt_array_add_number(|cx, _| a: take, value: f64) -> value fails [steps] =
        crate::array::array_add_number(a, value, &mut |n| cx.charge_extra_steps(n));
    ArrayScale => rt_array_scale(|cx, _| a: take, factor: f64) -> value fails [steps] =
        crate::array::array_scale(a, factor, &mut |n| cx.charge_extra_steps(n));
    ArrayDivNumber => rt_array_div_number(|cx, _| a: take, divisor: f64) -> value fails [steps] =
        crate::array::array_div_number(a, divisor, &mut |n| cx.charge_extra_steps(n));
    ArrayPower => rt_array_power(|cx, _| a: take, exponent: f64) -> value fails [steps] =
        crate::array::array_power(a, exponent, &mut |n| cx.charge_extra_steps(n));
    ArrayNeg => rt_array_neg(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_neg(a, &mut |n| cx.charge_extra_steps(n));
    ArrayAbs => rt_array_abs(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_abs(a, &mut |n| cx.charge_extra_steps(n));
    ArraySqrt => rt_array_sqrt(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_sqrt(a, &mut |n| cx.charge_extra_steps(n));
    ArrayExp => rt_array_exp(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_exp(a, &mut |n| cx.charge_extra_steps(n));
    ArrayLog => rt_array_log(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_log(a, &mut |n| cx.charge_extra_steps(n));
    ArraySin => rt_array_sin(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_sin(a, &mut |n| cx.charge_extra_steps(n));
    ArrayCos => rt_array_cos(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_cos(a, &mut |n| cx.charge_extra_steps(n));
    ArrayTanh => rt_array_tanh(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_tanh(a, &mut |n| cx.charge_extra_steps(n));
    ArrayFloor => rt_array_floor(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_floor(a, &mut |n| cx.charge_extra_steps(n));
    ArrayCeil => rt_array_ceil(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_ceil(a, &mut |n| cx.charge_extra_steps(n));
    ArrayRound => rt_array_round(|cx, _| a: take) -> value fails [steps] =
        crate::array::array_round(a, &mut |n| cx.charge_extra_steps(n));
    ArraySum => rt_array_sum(|cx, _| a: read) -> f64 fails [steps] =
        crate::array::array_sum(a, &mut |n| cx.charge_extra_steps(n));
    ArrayProduct => rt_array_product(|cx, _| a: read) -> f64 fails [steps] =
        crate::array::array_product(a, &mut |n| cx.charge_extra_steps(n));
    ArrayMin => rt_array_min(|cx, _| a: read) -> value fails [steps] =
        crate::array::array_min(a, &mut |n| cx.charge_extra_steps(n));
    ArrayMax => rt_array_max(|cx, _| a: read) -> value fails [steps] =
        crate::array::array_max(a, &mut |n| cx.charge_extra_steps(n));
    ArrayArgmin => rt_array_argmin(|cx, _| a: read) -> value fails [steps] =
        crate::array::array_argmin(a, &mut |n| cx.charge_extra_steps(n));
    ArrayArgmax => rt_array_argmax(|cx, _| a: read) -> value fails [steps] =
        crate::array::array_argmax(a, &mut |n| cx.charge_extra_steps(n));
    ArrayDot => rt_array_dot(|cx, _| a: read, b: read) -> f64 fails [steps] =
        crate::array::array_dot(a, b, &mut |n| cx.charge_extra_steps(n));
    ArrayNorm => rt_array_norm(|cx, _| a: read) -> f64 fails [steps] =
        crate::array::array_norm(a, &mut |n| cx.charge_extra_steps(n));
    ArraySumAxis => rt_array_sum_axis(|cx, _| a: read, axis: int) -> value fails [steps] =
        crate::array::array_sum_axis(a, axis, &mut |n| cx.charge_extra_steps(n));
    ArrayMeanAxis => rt_array_mean_axis(|cx, _| a: read, axis: int) -> value fails [steps] =
        crate::array::array_mean_axis(a, axis, &mut |n| cx.charge_extra_steps(n));
    ArrayMatmul => rt_array_matmul(|cx, _| a: read, b: read) -> value fails [steps] =
        crate::array::array_matmul(a, b, &mut |n| cx.charge_extra_steps(n));
    ArrayEqual => rt_array_equal(|cx, _| a: read, b: read) -> bool fails [steps] =
        crate::array::array_equal(a, b, &mut |n| cx.charge_extra_steps(n));
    ArrayClose => rt_array_close(|cx, _| a: read, b: read, tolerance: f64) -> bool fails [steps] =
        crate::array::array_close(a, b, tolerance, &mut |n| cx.charge_extra_steps(n));
    TextOfArray => rt_text_of_array(|cx, _| a: read) -> value fails [steps] =
        crate::array::text_of_array(a, &mut |n| cx.charge_extra_steps(n));
}

/// Takes the `count` values out of the slots from `items` and writes the list of them to
/// `out`. Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_make_list(
    raw: *mut RawContext,
    items: SlotPtr,
    count: u64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_extern`.
    let done = unsafe {
        with_context(raw, |_| {
            let items = (0..count as usize).map(|i| items.at(i).take());
            out.put(make_list(items));
        })
    };
    done.is_none() as u64
}

/// `Index` at `site`: writes the element at `index` of the list at `list` to `out`.
/// Returns 0, or 1 when the program stops, after recording the error, or after a panic.
unsafe extern "C" fn rt_index(
    raw: *mut RawContext,
    site: u64,
    list: SlotPtr,
    index: i64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_dup`.
    let r = unsafe {
        with_context(raw, |cx| match vm::list_item(list.borrow(), index) {
            Ok(item) => {
                out.put(item);
                0
            }
            Err(message) => {
                cx.stop_at(site, message);
                1
            }
        })
    };
    r.unwrap_or(1)
}

/// `Borrow` of an element at `site` when the inline read does not apply (`typed.rs`): the
/// list at `list` is not a list of values, or `index` is outside it. Writes the element
/// of a list of numbers to the borrowed slot at `out`, which holds `Unit`: a value
/// without a pointer, which needs no drop. Else the program stops with the error of
/// `vm::list_item`. Returns 0, or 1 when the program stops, after recording the error,
/// or after a panic.
unsafe extern "C" fn rt_borrow_index(
    raw: *mut RawContext,
    site: u64,
    list: SlotPtr,
    index: i64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_dup`; `out` is a borrowed slot (see `SlotPtr`).
    let r = unsafe {
        with_context(raw, |cx| match vm::list_item(list.borrow(), index) {
            Ok(item) => {
                // The inline read takes every element of a list of values.
                assert!(
                    allocation(&item).is_none(),
                    "a borrowed element with a pointer went to the runtime"
                );
                out.put(item);
                0
            }
            Err(message) => {
                cx.stop_at(site, message);
                1
            }
        })
    };
    r.unwrap_or(1)
}

/// `ListGet` at `site` when the inline read does not apply (`typed.rs`): the number or
/// `Bool` at `index` of the list at `list` as its word, with status 0, or status 1 when
/// the program stops, after recording the error, or after a panic.
unsafe extern "C" fn rt_list_get(
    raw: *mut RawContext,
    site: u64,
    list: SlotPtr,
    index: i64,
) -> Out {
    // SAFETY: as in `rt_dup`.
    let r = unsafe {
        with_context(raw, |cx| match vm::list_item(list.borrow(), index) {
            Ok(item) => Out {
                status: 0,
                value: word(&item),
            },
            Err(message) => {
                cx.stop_at(site, message);
                Out {
                    status: 1,
                    value: 0,
                }
            }
        })
    };
    r.unwrap_or(Out {
        status: 1,
        value: 0,
    })
}

/// `ListSet` at `site` when the inline write does not apply: takes the list at `list` and
/// the element at `item`, boxed when it is a number, and writes the list with the
/// element at `index` to `out`. Returns 0, or 1 when the program stops, after recording
/// the error, or after a panic.
///
/// `list` and `out` may be one slot (see `SlotPtr`). Both operands are taken before
/// anything else runs, so the slot holds `Unit` from then on. `vm::list_set` owns the
/// list and the element: it returns the list, which is written to `out`, a slot that
/// holds `Unit` either way, or it returns an error and has dropped both, and then, as
/// after a panic, which drops them as it unwinds, the slot keeps its `Unit` and the
/// frame's stop drops nothing there.
unsafe extern "C" fn rt_list_set(
    raw: *mut RawContext,
    site: u64,
    list: SlotPtr,
    index: i64,
    item: SlotPtr,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_dup`. `item` is a slot apart from `list` and from `out`: the
    // element's own slot, or the first slot of the argument area. `list` and `out` are
    // two slots or one, and each is used once, `list` by `take` and then `out` by `put`,
    // with no reference to either kept (the comment above).
    let r = unsafe {
        with_context(raw, |cx| {
            let (l, v) = (list.take(), item.take());
            match vm::list_set(l, index, v) {
                Ok(l) => {
                    out.put(l);
                    0
                }
                Err(message) => {
                    cx.stop_at(site, message);
                    1
                }
            }
        })
    };
    r.unwrap_or(1)
}

/// `ListPush` when the inline push does not apply: takes the list at `list` and the
/// element at `item`, boxed when it is a number, and writes the list with the element
/// at the end to `out`. Returns 0, or 1 after a panic.
///
/// `list` and `out` may be one slot (see `SlotPtr`). The two `take`s are arguments of
/// `vm::list_push`, whose result is the argument of `put`, so both run before the write
/// and the slot holds `Unit` when `put` writes the list there. `vm::list_push` returns
/// no error; a panic in it drops the list and the element as it unwinds, and the slot
/// keeps its `Unit`.
unsafe extern "C" fn rt_list_push(
    raw: *mut RawContext,
    list: SlotPtr,
    item: SlotPtr,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_list_set`: `item` is apart from the other two, and `list` and
    // `out`, two slots or one, are used one after the other.
    let done = unsafe { with_context(raw, |_| out.put(vm::list_push(list.take(), item.take()))) };
    done.is_none() as u64
}

/// Before the first pass of a loop (plan 103, `facts.rs`): makes the list at `list` one
/// that the loop's inline code can use for every pass, when it can: a list of kind
/// `kind` (`layout::KIND_*`, the low byte of `kind_and_extra`) that the slot holds the
/// only handle of, with room for `extra` more elements (the bits above the low byte: 1
/// before a `ListPush`, 0 before any other instruction). A shared list of that kind is
/// copied, and the empty list without an allocation gets one of a flat kind
/// (`Items::ready`). A list of another kind, and the empty list where the kind is
/// `KIND_VALUES`, are left as they are; the code tests what it relies on after this
/// call, and runs the pass through the runtime calls when a test fails. Returns 0, or 1
/// after a panic.
///
/// The code calls this only when the instruction it stands in for is sure to run and to
/// copy or allocate the same itself (`typed::Cold::Ready`, `facts::Make`): the body
/// has at least as many steps left as it counts before that instruction, so no `Step`
/// ends the run or gives way to another task first; every other instruction before it
/// goes on (`facts::goes_on`); and the instruction is a push, which copies a shared
/// list and allocates for the empty one whatever it pushes, or its index is inside the
/// list, so it does not stop before it copies (`vm::list_set` and `vm::list_take_at`
/// test the index first). So every allocation made here is one that the instruction
/// would have made a few instructions later, of the same size, and an allocation that
/// fails ends the process in a run in which it would have failed there.
///
/// Why a program cannot see that the list was made ready here and not by that
/// instruction (`vm::list_set`, `vm::list_push`, which call `Items::set` and
/// `Items::push`):
///
/// - Output and results. The slot holds a list with the same elements in the same
///   order, before and after. A copy is equal to the list it was copied from (`==`
///   compares elements, `value::equal`), the other holders keep the old allocation
///   unchanged, and no instruction of the form reads the address of an allocation, its
///   count, or its capacity. An empty list with an allocation of a flat kind is what
///   the first `push` of a number or `Bool` makes of the empty list, and it is equal to
///   the empty list.
/// - Errors. This function stops no program: it has no index and returns no error. An
///   instruction that stops for an index outside the list still stops, at its own
///   site, with the same message, and nothing was copied for it.
/// - Step counts. This function counts no step and reads none, and the code calls it
///   with every register kept, `x20` too.
/// - Traces. A trace holds effects, channel operations, spawns, and waits. This
///   function does none of them, and it runs between the test at the top of the loop
///   and the first instruction of the body, where the form has no instruction.
/// - Other tasks. A task that holds another handle of the list sees the count go down
///   by one earlier than it would have. It reads the count only to decide whether to
///   copy before its own write (`Items::is_unique`), and a copy or no copy gives it the
///   same elements.
///
/// What does differ is when the copy is made: a few instructions earlier, none of which
/// reads the list or its count.
#[cfg(target_arch = "aarch64")]
unsafe extern "C" fn rt_list_ready(
    raw: *mut RawContext,
    list: SlotPtr,
    kind_and_extra: u64,
) -> u64 {
    // SAFETY: as in `rt_dup`. `list` is the only address of the call, and the reference
    // ends when the closure returns.
    let done = unsafe {
        with_context(raw, |_| {
            let extra = (kind_and_extra >> 8) as usize;
            match list.borrow_mut() {
                Value::List(items) => {
                    let kind = crate::items::Kind::of_byte(kind_and_extra as u8)
                        .expect("the kind of a list that an inline instruction reads");
                    items.ready(kind, extra);
                }
                // What `Bytes::push` does before it writes.
                Value::Bytes(bytes) => bytes.reserve(extra),
                other => panic!("a loop made ready {other:?}"),
            }
        })
    };
    done.is_none() as u64
}

/// What the inline code of a list instruction (`typed.rs` / `typed_x64.rs`) tested before
/// it read or wrote the list, which `rt_check_list` tests again in a debug build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum ListAccess {
    /// `ListLen` and `BytesLen`: the slot holds a list or a `Bytes`.
    Len = 0,
    /// `ListGet`: the list has the kind, and the index is below the length.
    Get = 1,
    /// `ListSet`: as `Get`, and the handle is the only one.
    Set = 2,
    /// `ListPush`: the list has the kind, the handle is the only one, and the length is
    /// below the capacity.
    Push = 3,
    /// `ListTakeAt`: as `Set`.
    Take = 4,
    /// `ListPutAt`: as `Set`.
    Put = 5,
    /// `ListPutAt` after a `ListTakeAt` at the same index: as `Set`, and the element at
    /// the index is `Unit`.
    PutTaken = 6,
}

/// Checks, in a debug build, through `Items`' own interface, what the inline code of a
/// list instruction found in the list at `list`: `access` with element kind `kind`
/// (`layout::KIND_*`) at `index`. Returns 0, or 1 after a panic, which a failed check is.
unsafe extern "C" fn rt_check_list(
    raw: *mut RawContext,
    list: SlotPtr,
    access: u64,
    kind: u64,
    index: i64,
) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe {
        with_context(raw, |_| {
            let items = match list.borrow() {
                Value::List(items) => items,
                Value::Bytes(bytes) => bytes.items(),
                other => panic!("an inline list instruction read {other:?}"),
            };
            if access == ListAccess::Len as u64 {
                return;
            }
            // The inline code made each test here or left it out for a fact that an
            // earlier instruction made (`native::facts`); a failure names the access and
            // the fact.
            assert_eq!(
                items.kind() as u64,
                kind,
                "access {access}: the inline code read the kind, or kept the fact `kind`"
            );
            if access != ListAccess::Push as u64 {
                assert!(
                    usize::try_from(index).is_ok_and(|i| i < items.len()),
                    "access {access}: the inline code read index {index} as inside a list of \
                     length {}, or kept the fact `inside`",
                    items.len()
                );
            }
            if access != ListAccess::Get as u64 {
                assert!(
                    items.is_unique(),
                    "access {access}: the inline code writes a shared list, or kept the fact \
                     `unique`"
                );
            }
            if access == ListAccess::PutTaken as u64 {
                assert!(
                    matches!(items.get(index as usize), Some(Value::Unit)),
                    "access {access}: the inline code kept the fact `taken` of index {index}"
                );
            }
            if access == ListAccess::Push as u64 {
                assert!(
                    items.len() < items.cap(),
                    "the inline code pushes to a full list"
                );
            }
        })
    };
    done.is_none() as u64
}

/// What the inline code of a record or case instruction (`typed.rs` / `typed_x64.rs`) relies
/// on before it reads or writes the fields at the slot, which `rt_check_part` tests in a
/// debug build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum PartAccess {
    /// `FieldNumber` and `Field`: the slot holds a record with the field.
    Field = 0,
    /// `PayloadNumber` and `Payload`: the slot holds a case with the value.
    Payload = 1,
    /// `TakeField` and `UpdateRecord`: as `Field`, and the record has one reference.
    Write = 2,
}

/// The tag `rt_check_part` takes for a field or value of any tag.
pub const ANY_TAG: u64 = u64::MAX;

/// The tag byte of `v` (`layout::TAG_*`).
fn tag_byte(v: &Value) -> u8 {
    match v {
        Value::Unit => layout::TAG_UNIT,
        Value::Bool(_) => layout::TAG_BOOL,
        Value::Int(_) => layout::TAG_INT,
        Value::F64(_) => layout::TAG_F64,
        Value::Text(_) => layout::TAG_TEXT,
        Value::Record(_) => layout::TAG_RECORD,
        Value::Variant(..) => layout::TAG_VARIANT,
        Value::List(_) => layout::TAG_LIST,
        Value::Map(_) => layout::TAG_MAP,
        Value::Func(_) => layout::TAG_FUNC,
        Value::Handle(_) => layout::TAG_HANDLE,
        Value::Bytes(_) => layout::TAG_BYTES,
    }
}

/// Checks, in a debug build, through `Value` and `Fields`, what the inline code of a
/// record or case instruction found at `slot`: `access` (`PartAccess`) of field or value
/// `index`, which has tag byte `tag` unless `tag` is `ANY_TAG`; and that the slot's
/// payload word, which the code loads, is the address of the fields. Returns 0, or 1
/// after a panic, which a failed check is.
unsafe extern "C" fn rt_check_part(
    raw: *mut RawContext,
    slot: SlotPtr,
    access: u64,
    index: u64,
    tag: u64,
) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe {
        with_context(raw, |_| {
            let v = slot.borrow();
            let fields = match (v, access) {
                (Value::Variant(_, Some(f)), 1) => f,
                (Value::Record(f), 0 | 2) => f,
                (other, _) => panic!("an inline instruction of access {access} read {other:?}"),
            };
            assert_eq!(
                slot.payload_word(),
                fields.as_ptr() as u64,
                "the payload word is the address of the fields"
            );
            let Some(item) = fields.get(index as usize) else {
                panic!("the inline code reads value {index} of {}", fields.len());
            };
            if tag != ANY_TAG {
                assert_eq!(
                    u64::from(tag_byte(item)),
                    tag,
                    "the inline code read {item:?}"
                );
            }
            if access == PartAccess::Write as u64 {
                assert_eq!(fields.count(), 1, "the inline code writes shared fields");
            }
        })
    };
    done.is_none() as u64
}

/// The tag byte of a number, a `Bool`, or `Unit` of `kind`.
pub fn number_tag(kind: Kind) -> u64 {
    u64::from(match kind {
        Kind::Int(_) => layout::TAG_INT,
        Kind::F64 => layout::TAG_F64,
        Kind::Bool => layout::TAG_BOOL,
        Kind::Unit => layout::TAG_UNIT,
        Kind::Value => unreachable!("an owned value is not a number"),
    })
}

/// The field that `rt_check_entry` checks when the value of the entry is the number.
pub const WHOLE_ENTRY: u64 = u64::MAX;

/// Checks, in a debug build, through `MapData`'s interface, what `EntryNumber` and
/// `EntrySet` rely on: the address `entry`, unless it is 0, is that of a key or a value of
/// the map at `map`, and that value, or field `field` of it unless that is `WHOLE_ENTRY`,
/// has the tag byte `tag`. Returns 0, or 1 after a panic, which a failed check is.
unsafe extern "C" fn rt_check_entry(
    raw: *mut RawContext,
    map: SlotPtr,
    entry: u64,
    field: u64,
    tag: u64,
) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe {
        with_context(raw, |_| {
            if entry == 0 {
                return;
            }
            let held = (map.borrow().as_map().iter())
                .flat_map(|(k, v)| [k, v])
                .find(|v| std::ptr::from_ref(*v) as u64 == entry)
                .expect("the address is that of an entry of the map");
            let number = match held {
                Value::Record(fields) if field != WHOLE_ENTRY => &fields[field as usize],
                held => {
                    assert_eq!(field, WHOLE_ENTRY, "the entry holds {held:?}");
                    held
                }
            };
            assert_eq!(
                u64::from(tag_byte(number)),
                tag,
                "the entry holds {number:?}"
            );
        })
    };
    done.is_none() as u64
}

/// Checks, in a debug build, through `Value`'s own interface, what the inline code that
/// adds or drops a reference (`count_up`, `count_down` in `typed.rs` / `typed_x64.rs`)
/// relies on for the value at `slot`: that its payload word is the address of its counted
/// allocation, and for a list, that the kind byte there is the list's kind. Another thread
/// can change a shared count at any time, so the count itself is not compared. Returns 0,
/// or 1 after a panic, which a failed check is.
unsafe extern "C" fn rt_check_count(raw: *mut RawContext, slot: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe {
        with_context(raw, |_| {
            let address = match slot.borrow() {
                Value::Text(t) => t.as_ptr(),
                Value::Record(f) | Value::Variant(_, Some(f)) => f.as_ptr(),
                Value::List(items) => items.as_ptr(),
                _ => return,
            };
            assert_eq!(
                slot.payload_word(),
                address as u64,
                "the payload word is the address of the allocation"
            );
            if let Value::List(items) = slot.borrow() {
                // SAFETY: a list's allocation, or the static empty list, is readable for
                // its header, whose kind byte is at `LIST_KIND`.
                let kind = address.add(layout::LIST_KIND).read();
                assert_eq!(kind, items.kind() as u8, "the kind byte is the list's kind");
            }
        })
    };
    done.is_none() as u64
}

/// What `rt_check_borrow` checks that a holder holds: an element of a list, field `index`
/// of a record, or value `index` of a case.
#[cfg(target_arch = "aarch64")]
pub const BORROW_ELEMENT: u64 = 0;
#[cfg(target_arch = "aarch64")]
pub const BORROW_FIELD: u64 = 1;
#[cfg(target_arch = "aarch64")]
pub const BORROW_PAYLOAD: u64 = 2;
#[cfg(target_arch = "aarch64")]
pub const BORROW_ENTRY: u64 = 3;

/// The address of the allocation `v` holds, or `None` for a value without a pointer.
fn allocation(v: &Value) -> Option<*const u8> {
    match v {
        Value::Text(t) => Some(t.as_ptr()),
        Value::Record(f) | Value::Variant(_, Some(f)) => Some(f.as_ptr()),
        Value::List(items) => Some(items.as_ptr()),
        Value::Bytes(b) => Some(b.as_ptr()),
        Value::Map(m) => Some(std::ptr::from_ref(&**m).cast()),
        Value::Func(f) => Some(f.as_ptr()),
        Value::Handle(h) => Some(h.as_ptr()),
        Value::Unit | Value::Bool(_) | Value::Int(_) | Value::F64(_) | Value::Variant(_, None) => {
            None
        }
    }
}

/// Whether `a` and `b` are the same value: the same allocation, or equal values without a
/// pointer. The pointers are compared, not read. An `F64` is compared by its bits, since
/// a NaN is not equal to itself.
#[cfg(target_arch = "aarch64")]
fn same_value(a: &Value, b: &Value) -> bool {
    match (allocation(a), allocation(b)) {
        (Some(x), Some(y)) => x == y && tag_byte(a) == tag_byte(b),
        (None, None) => match (a, b) {
            (Value::F64(x), Value::F64(y)) => x.to_bits() == y.to_bits(),
            _ => a == b,
        },
        _ => false,
    }
}

/// Whether `v` is one of `values`, the elements of a list. The code does not keep the index
/// of a borrowed element, so this searches; it looks first where the last search of the
/// same list ended and one place after, or a loop over a list would take time in the
/// square of its length. The place is only where to look first: a wrong one costs a search.
#[cfg(target_arch = "aarch64")]
fn holds_element(values: &[Value], v: &Value) -> bool {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static LAST: [AtomicUsize; 64] = [const { AtomicUsize::new(0) }; 64];
    let last = &LAST[(values.as_ptr() as usize >> 4) % LAST.len()];
    let near = last.load(Relaxed);
    let is_at = |i: usize| values.get(i).is_some_and(|e| same_value(e, v));
    let found = [near, near.wrapping_add(1)]
        .into_iter()
        .find(|&i| is_at(i))
        .or_else(|| (0..values.len()).find(|&i| is_at(i)));
    if let Some(i) = found {
        last.store(i, Relaxed);
    }
    found.is_some()
}

/// In a debug build, checks the borrowed value at `value` where an instruction reads it,
/// through `Value`'s and `Items`' interfaces: the holder at `holder` still holds it, as
/// an element of its list (`BORROW_ELEMENT`), as field `index` (`BORROW_FIELD`), as value
/// `index` of its case (`BORROW_PAYLOAD`), or as a value of its map (`BORROW_ENTRY`), at
/// the same allocation; and its count is at least 1. The holder is checked first, so the
/// value is read only while its holder keeps it. Returns 0, or 1 after a panic, which a
/// failed check is.
#[cfg(target_arch = "aarch64")]
unsafe extern "C" fn rt_check_borrow(
    raw: *mut RawContext,
    value: SlotPtr,
    holder: SlotPtr,
    part: u64,
    index: u64,
) -> u64 {
    // SAFETY: as in `rt_dup`; `value` is a borrowed slot (see `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            let (v, h) = (value.borrow(), holder.borrow());
            let i = index as usize;
            let held = match (part, h) {
                (BORROW_ELEMENT, Value::List(items)) => match items.as_values() {
                    Some(values) => holds_element(values, v),
                    None => items.iter().any(|e| same_value(&e, v)),
                },
                (BORROW_FIELD, Value::Record(fields)) => same_value(&fields[i], v),
                (BORROW_PAYLOAD, Value::Variant(_, Some(values))) => same_value(&values[i], v),
                (BORROW_ENTRY, Value::Map(map)) => map
                    .iter()
                    .any(|(k, e)| same_value(k, v) || same_value(e, v)),
                (part, h) => panic!("part {part} of {h:?} is not a borrowed value's holder"),
            };
            assert!(held, "a borrowed value is read after its holder gave it up");
            if let Some(count) = v.count() {
                assert!(count >= 1, "a borrowed value is read after it was freed");
            }
        })
    };
    done.is_none() as u64
}

/// Checks, in a debug build, a parameter that the function borrows (plan 068), at `value`,
/// which holds the 16 bytes of its caller's value with no reference of its own: that the
/// caller's value is still alive, its count at least 1. Returns 0, or 1 after a panic,
/// which a failed check is.
#[cfg(target_arch = "aarch64")]
unsafe extern "C" fn rt_check_lent(raw: *mut RawContext, value: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`; `value` is a borrowed slot (see `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            if let Some(count) = value.borrow().count() {
                assert!(
                    count >= 1,
                    "a borrowed parameter is read after it was freed"
                );
            }
        })
    };
    done.is_none() as u64
}

/// Checks, in a debug build, that the slot at `value` holds a case before inline code reads
/// its case tag and not its tag byte. Returns 0, or 1 after a panic, which a failed check
/// is.
#[cfg(target_arch = "aarch64")]
unsafe extern "C" fn rt_check_case(raw: *mut RawContext, value: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`; `value` is an owned or a borrowed slot (see `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            let v = value.borrow();
            assert!(
                matches!(v, Value::Variant(..)),
                "{v:?} is tested for its case"
            );
        })
    };
    done.is_none() as u64
}

/// Checks, in a debug build, that the owned slot at `slot` holds `Unit` before inline code
/// writes a value there, as `SlotPtr::put` checks before a runtime function writes one
/// (plan 102). Owned values share slots (`regs::owned_slots`), and a slot is free for the
/// next value of its group only because the one before was given up, which leaves `Unit`:
/// a value there would be lost without a drop. Returns 0, or 1 after a panic, which a
/// failed check is.
#[cfg(target_arch = "aarch64")]
unsafe extern "C" fn rt_check_empty(raw: *mut RawContext, slot: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`; `slot` is an owned slot of the frame of the code that
    // calls, which holds an initialized `Value` (see `SlotPtr`), and only its tag byte is
    // read.
    let done = unsafe {
        with_context(raw, |_| {
            let tag = slot.tag();
            assert_eq!(
                tag,
                layout::TAG_UNIT,
                "slot {:?} is written inline while it holds a value",
                slot.0
            );
        })
    };
    done.is_none() as u64
}

/// Checks, in a debug build, the registers that a loop keeps for the list at `list`
/// (plan 103, `regs::KeptList`): `base`, the address of its first element, unless it is
/// 0, and `len`, its length, unless it is `u64::MAX`, through `Items`' own interface.
/// Returns 0, or 1 after a panic, which a failed check is.
#[cfg(target_arch = "aarch64")]
unsafe extern "C" fn rt_check_kept(
    raw: *mut RawContext,
    list: SlotPtr,
    base: u64,
    len: u64,
) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe {
        with_context(raw, |_| {
            let items = match list.borrow() {
                Value::List(items) => items,
                Value::Bytes(bytes) => bytes.items(),
                other => panic!("a loop keeps {other:?} in registers"),
            };
            if base != 0 {
                assert_eq!(
                    base,
                    items.as_ptr() as u64 + layout::LIST_DATA as u64,
                    "a loop's register for the elements of a list is out of date"
                );
            }
            if len != u64::MAX {
                assert_eq!(
                    len,
                    items.len() as u64,
                    "a loop's register for the length of a list is out of date"
                );
            }
        })
    };
    done.is_none() as u64
}

/// Stops the process: inline code added a reference to a count above `isize::MAX`, which
/// `Thin::clone` and `Items::clone` stop the process for too.
extern "C" fn rt_count_overflow() -> ! {
    std::process::abort()
}

/// Writes the text at `a` followed by the text at `b` to `out`. Returns 0, or 1 after a
/// panic.
unsafe extern "C" fn rt_concat(raw: *mut RawContext, a: SlotPtr, b: SlotPtr, out: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`; `a` and `b` may be the same slot, which both borrow.
    let done = unsafe {
        with_context(raw, |cx| {
            out.put(cx.rust.scratch().texts.concat(a.borrow(), b.borrow()))
        })
    };
    done.is_none() as u64
}

/// The shortest text that `rt_append` adds to. A shorter one is copied, as cheaply, into a
/// buffer that a text gave back (`spares`).
const APPENDS: usize = crate::pool::LARGEST;

/// `rt_concat` for an `a` that is dropped next and read by nothing before. It may take the
/// text, which leaves `Unit` for that drop, and write `b` after it in its own allocation.
/// `a` and `b` are two slots.
unsafe extern "C" fn rt_append(raw: *mut RawContext, a: SlotPtr, b: SlotPtr, out: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`. `a` is an owned slot and `b` another, owned or borrowed, and
    // `out` is apart from both (rule 3 of `regs::apart`), so nothing else has a reference
    // to the slot that `append` empties.
    let done = unsafe {
        with_context(raw, |cx| {
            if a.borrow().as_text().len() < APPENDS {
                out.put(cx.rust.scratch().texts.concat(a.borrow(), b.borrow()));
            } else {
                append(a, b, out);
            }
        })
    };
    done.is_none() as u64
}

/// The part of `rt_append` for a long text, apart so that the short ones pay nothing for it.
///
/// # Safety
///
/// As for `rt_append`: nothing else has a reference to the slot `a`, which holds a text.
#[inline(never)]
unsafe fn append(a: SlotPtr, b: SlotPtr, out: SlotPtr) {
    // SAFETY: the caller keeps the rule above, and `b` and `out` are apart from `a`.
    unsafe {
        let Value::Text(text) = a.take() else {
            unreachable!("`as_text` read it");
        };
        let Value::Text(more) = b.borrow() else {
            panic!("an append of a value that is not a text; the checker should prevent this");
        };
        out.put(Value::Text(text.append(more)));
    }
}

/// Whether `a rel b` holds on the texts at `a` and `b`, with `rel` by its index in
/// `RELS`: 1 or 0 with status 0, or status 1 after a panic.
unsafe extern "C" fn rt_compare_text(
    raw: *mut RawContext,
    rel: u64,
    a: SlotPtr,
    b: SlotPtr,
) -> Out {
    // SAFETY: as in `rt_concat`.
    let yes = unsafe {
        with_context(raw, |_| {
            vm::compare_text(RELS[rel as usize], a.borrow(), b.borrow())
        })
    };
    match yes {
        Some(yes) => Out {
            status: 0,
            value: yes as u64,
        },
        None => Out {
            status: 1,
            value: 0,
        },
    }
}

/// Whether the bytes of two texts of one length differ, by the addresses `a` and `b` of
/// their allocations: 1 or 0 as the value, with status 0. Machine code calls it for long
/// texts (`texts_differ` in `typed.rs`).
#[cfg(target_arch = "aarch64")]
unsafe extern "C" fn rt_texts_differ(_: *mut RawContext, a: *const u8, b: *const u8) -> Out {
    // SAFETY: each address is the payload word of a `Value::Text` that the caller's frame
    // holds or borrows, so its allocation lives and nothing writes it for the length of
    // this call. It has the length at `THIN_LEN`, below the flag, and that many bytes from
    // `THIN_DATA`. The code found the two lengths equal.
    let differ = unsafe {
        let len = a.add(layout::THIN_LEN).cast::<u64>().read() & !layout::THIN_FLAG;
        let bytes =
            |p: *const u8| std::slice::from_raw_parts(p.add(layout::THIN_DATA), len as usize);
        bytes(a) != bytes(b)
    };
    Out {
        status: 0,
        value: differ as u64,
    }
}

/// Checks, in a debug build, that the slots at `a` and `b` hold texts before inline code
/// compares them. Returns 0, or 1 after a panic, which a failed check is.
#[cfg(target_arch = "aarch64")]
unsafe extern "C" fn rt_check_texts(raw: *mut RawContext, a: SlotPtr, b: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`; `a` and `b` are owned or borrowed slots (see `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            for v in [a.borrow(), b.borrow()] {
                assert!(matches!(v, Value::Text(_)), "a text comparison reads {v:?}");
            }
        })
    };
    done.is_none() as u64
}

/// Whether `a rel b` holds on the owned values at `a` and `b` by `Value`'s `==`, with
/// `rel` by its index in `RELS`: 1 or 0 with status 0, or status 1 after a panic.
unsafe extern "C" fn rt_compare_value(
    raw: *mut RawContext,
    rel: u64,
    a: SlotPtr,
    b: SlotPtr,
) -> Out {
    // SAFETY: as in `rt_concat`.
    let yes = unsafe {
        with_context(raw, |_| {
            vm::values_hold(RELS[rel as usize], a.borrow(), b.borrow())
        })
    };
    match yes {
        Some(yes) => Out {
            status: 0,
            value: yes as u64,
        },
        None => Out {
            status: 1,
            value: 0,
        },
    }
}

/// Takes the `count` values out of the slots from `fields` and writes the record of them
/// to `out`. Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_make_record(
    raw: *mut RawContext,
    fields: SlotPtr,
    count: u64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_extern`. The caller supplies count initialized
    // field slots and an empty output slot. A spare has exactly count
    // fields, so both paths take each input slot once.
    let done = unsafe {
        with_context(raw, |cx| {
            let record = if let Some(mut spare) = cx.rust.scratch().records.take(count as usize) {
                let slots = spare.get_mut().expect("a spare has just one owner");
                for (i, slot) in slots.iter_mut().enumerate() {
                    *slot = fields.at(i).take();
                }
                spare
            } else {
                fields.take_fields(count as usize)
            };
            out.put(Value::Record(record));
        })
    };
    done.is_none() as u64
}

/// Writes a copy of field `index` of the record at `record` to `out`. Returns 0, or 1
/// after a panic.
unsafe extern "C" fn rt_field(
    raw: *mut RawContext,
    record: SlotPtr,
    index: u64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe { with_context(raw, |_| out.put(vm::field(record.borrow(), index as u16))) };
    done.is_none() as u64
}

/// Writes field `index` of the record at `record` to `out`: moved out of the record,
/// which changes in its slot, when the record has one reference, else a copy
/// (`vm::take_field`). Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_take_field(
    raw: *mut RawContext,
    record: SlotPtr,
    index: u64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_dup`. `record` and `out` are different slots: `record` is an
    // operand of the instruction and `out` the slot of its result, which rule 3 of
    // `regs::apart` keeps apart, since `TakeField` is not an instruction of
    // `regs::in_place`. So the reference `borrow_mut` makes is the only one to the
    // record's slot.
    let done = unsafe {
        with_context(raw, |_| {
            let v = vm::take_field(record.borrow_mut(), index as u16);
            out.put(v);
        })
    };
    done.is_none() as u64
}

/// Takes the record at `base` and the `count` values from `values`, writes each value at
/// its field in update `update`'s positions (`Tables::positions`), and writes the
/// record to `out` (`vm::update_record`). Returns 0, or 1 after a panic.
///
/// `base` and `out` may be one slot (see `SlotPtr`). The record is taken first, so the
/// slot holds `Unit` while `vm::update_record` runs and when `put` writes the record
/// there. The values are taken one by one as `vm::update_record` asks for them, from the
/// argument area, which is neither slot. `vm::update_record` returns no error; a panic in
/// it drops the record and the values it took as it unwinds, the slot keeps its `Unit`,
/// and the frame's stop drops the values still in the area.
unsafe extern "C" fn rt_update_record(
    raw: *mut RawContext,
    update: u64,
    base: SlotPtr,
    values: SlotPtr,
    count: u64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_extern`; the `count` consecutive slots from `values` are the
    // argument area, apart from `base` and from `out`, which are owned slots. `base` and
    // `out` are two slots or one, and each is used once, `base` by `take` and then `out`
    // by `put`, with no reference to either kept (the comment above).
    let done = unsafe {
        with_context(raw, |cx| {
            let positions = cx.rust.tables.positions(update);
            let base = base.take();
            let values = (0..count as usize).map(|i| values.at(i).take());
            out.put(vm::update_record(base, values, positions));
        })
    };
    done.is_none() as u64
}

/// Takes the `count` values out of the slots from `values`, one or more, and writes the
/// case `tag` with them to `out`. Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_make_variant(
    raw: *mut RawContext,
    tag: u64,
    values: SlotPtr,
    count: u64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_extern`.
    let done = unsafe {
        with_context(raw, |cx| {
            let fields = match count {
                0 => None,
                1 => {
                    let spare = (cx.rust.scratch.0.as_deref_mut()).and_then(|s| s.records.take(1));
                    Some(if let Some(mut fields) = spare {
                        fields.get_mut().expect("a spare has one owner")[0] = values.take();
                        fields
                    } else {
                        values.take_fields(1)
                    })
                }
                _ => Some(values.take_fields(count as usize)),
            };
            out.put(Value::Variant(tag as u16, fields));
        })
    };
    done.is_none() as u64
}

/// Drops the value in `slot` and leaves `Unit`, with the drop of a case inline, for a
/// caller that gives up a case something else still holds.
#[inline(always)]
fn clear(slot: &mut Value) {
    let fields = match slot {
        Value::Variant(_, fields) => fields.take(),
        Value::Unit | Value::Int(_) | Value::Bool(_) => None,
        _ => return *slot = Value::Unit,
    };
    // What is left holds nothing, so its drop, a call, is left out.
    std::mem::forget(std::mem::replace(slot, Value::Unit));
    drop(fields);
}

/// `MakeVariant` of two values: as `rt_make_variant`, with the fields of a pair that the
/// run made before when its table has one (`Pairs`). The table is searched with the values
/// in their slots. What it finds holds what they refer to, so giving them up frees nothing.
unsafe extern "C" fn rt_make_pair(
    raw: *mut RawContext,
    tag: u64,
    values: SlotPtr,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_extern`; the references to the slots end before they are written.
    let done = unsafe {
        with_context(raw, |cx| {
            let second = values.at(1);
            let pairs = &mut cx.rust.scratch().pairs;
            if pairs.is_full() {
                out.put(Value::Variant(tag as u16, Some(values.take_fields(2))));
                return;
            }
            let fields = match pairs.find(values.borrow(), second.borrow()) {
                Some(fields) => {
                    clear(values.borrow_mut());
                    clear(second.borrow_mut());
                    fields
                }
                None => pairs.add(values.take(), second.take()),
            };
            out.put(Value::Variant(tag as u16, Some(fields)));
        })
    };
    done.is_none() as u64
}

/// Writes a copy of value `index` of the case at `a` to `out`. Returns 0, or 1 after a
/// panic.
unsafe extern "C" fn rt_payload(raw: *mut RawContext, a: SlotPtr, index: u64, out: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe { with_context(raw, |_| out.put(vm::payload(a.borrow(), index as u16))) };
    done.is_none() as u64
}

/// `ErrMade` at `site`: the `Err` at `err` was made at the site's function and span, so
/// the run's last `Err` path starts again there. Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_err_made(raw: *mut RawContext, site: u64, err: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe {
        with_context(raw, |cx| {
            let s = cx.rust.tables.site(site);
            vm::err_made(cx.rust.error_path, err.borrow(), (s.func, s.span));
        })
    };
    done.is_none() as u64
}

/// `ErrPassed` at `site`: a `?` at the site's function and span returns the `Err` at
/// `err`. Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_err_passed(raw: *mut RawContext, site: u64, err: SlotPtr) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe {
        with_context(raw, |cx| {
            let s = cx.rust.tables.site(site);
            vm::err_passed(cx.rust.error_path, err.borrow(), (s.func, s.span));
        })
    };
    done.is_none() as u64
}

/// The function value in `v`, which the checker makes sure of.
fn func_value(v: &Value) -> &FuncValue {
    match v {
        Value::Func(f) => f,
        other => {
            panic!("called {other:?}, which is not a function; the checker should prevent this")
        }
    }
}

/// `FuncRef`: writes the named function `func` as a function value to `out`. Returns 0,
/// or 1 after a panic.
unsafe extern "C" fn rt_func_ref(raw: *mut RawContext, func: u64, out: SlotPtr) -> u64 {
    // SAFETY: the code passes the pointer it was entered with (see `RawContext`) and a
    // slot of its frame (see `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            let f = FuncValue::new(Callee::Named(func as SymbolId), Vec::new());
            out.put(Value::Func(f));
        })
    };
    done.is_none() as u64
}

/// `MakeClosure`: takes the `count` values out of the slots from `captures` and writes
/// function value `index` of definition `owner`, holding them, to `out`. Returns 0, or 1
/// after a panic.
unsafe extern "C" fn rt_make_closure(
    raw: *mut RawContext,
    owner: u64,
    index: u64,
    captures: SlotPtr,
    count: u64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_extern`: the pointer the code was entered with (see `RawContext`),
    // `count` consecutive slots of the code's frame, and a slot apart from them (see
    // `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            let held = (0..count as usize).map(|i| captures.at(i).take()).collect();
            let callee = Callee::Lambda {
                owner: owner as SymbolId,
                index: index as u32,
            };
            out.put(Value::Func(FuncValue::new(callee, held)));
        })
    };
    done.is_none() as u64
}

/// The first half of `CallValue`: the address of the value entry of the target of the
/// function value at `f`, which stays in its slot, with status 0. Leaves the address of
/// its captures in `Context::captures` for the entry. The address of the entry is 0 when
/// the target is a prelude function the runtime implements, which `rt_value_extern`
/// calls. Status 1 after a panic, which a target without machine code is: a bug in the
/// rules of `qualify`, with the typed interpreter's message.
unsafe extern "C" fn rt_value_target(raw: *mut RawContext, f: SlotPtr) -> Out {
    // SAFETY: as in `rt_func_ref`.
    let address = unsafe {
        with_context(raw, |cx| {
            let f = func_value(f.borrow());
            cx.captures = f.0.captures.as_ptr();
            match vm::value_target(cx.rust.ws, f) {
                ValueTarget::Extern(_) => 0,
                ValueTarget::Body(callee) => (cx.rust.tables.targets)
                    .address(callee)
                    .unwrap_or_else(|| no_typed_target(cx.rust.ws, callee)),
            }
        })
    };
    match address {
        Some(value) => Out { status: 0, value },
        None => Out {
            status: 1,
            value: 0,
        },
    }
}

/// The first step of the value entry of a target that takes a capture: writes a copy of
/// each of the `count` captures of the function value in the caller's slot at `f` to the
/// slots from `out`. Unless the call only borrows the function value (`lent` is 1), it is
/// taken out of its slot and dropped, as the typed interpreter does. When that was the
/// last reference, each capture then has one reference, so the body can change it in
/// place. Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_captures(
    raw: *mut RawContext,
    f: SlotPtr,
    out: SlotPtr,
    count: u64,
    lent: u64,
) -> u64 {
    // SAFETY: the pointer the code was entered with (see `RawContext`). `f` is a slot of
    // the caller's frame, and the `count` consecutive slots from `out` are the value
    // entry's own, below it on the stack, so no two of them are the same slot (see
    // `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            let copy = |func: &FuncValue| {
                let captures = &func.0.captures;
                assert_eq!(
                    captures.len(),
                    count as usize,
                    "a function value holds as many captures as its target has"
                );
                for (i, c) in captures.iter().enumerate() {
                    out.at(i).put(c.clone());
                }
            };
            if lent != 0 {
                copy(func_value(f.borrow()));
                return;
            }
            // Dropped as a `FuncValue`, which skips the tag tests of the drop of a `Value`
            // (plan 089).
            match f.take() {
                Value::Func(func) => copy(&func),
                other => panic!(
                    "called {other:?}, which is not a function; the checker should prevent this"
                ),
            }
        })
    };
    done.is_none() as u64
}

/// The second half of `CallValue` at `site` when the target is a prelude function the
/// runtime implements: takes the `count` arguments from `args`, reads the function value
/// at `f`, which stays in its slot, runs `vm::call_extern` with no type arguments, and
/// writes the result to `out`. Returns 0, or 1 when the program stops, after recording
/// the error, or after a panic. A slow effect may wait, as in `rt_extern`: the code stores
/// `x20` around every call.
unsafe extern "C" fn rt_value_extern(
    raw: *mut RawContext,
    site: u64,
    f: SlotPtr,
    args: SlotPtr,
    count: u64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_extern`; `f` is a slot of the code's frame apart from the `count`
    // consecutive slots from `args`, and `out` is apart from both (see `SlotPtr`).
    let r = unsafe {
        with_context(raw, |cx| {
            let ws = cx.rust.ws;
            let ValueTarget::Extern(func) = vm::value_target(ws, func_value(f.borrow())) else {
                unreachable!("`rt_value_target` found no value entry for a body");
            };
            let kind = ws.extern_kind(func);
            if matches!(kind, Extern::Effect) && cx.rust.observes {
                cx.observe_at(site);
            }
            if matches!(kind, Extern::Effect | Extern::Cancel) {
                cx.rust.release_scratch();
            }
            let values = &mut cx.rust.args;
            values.extend((0..count as usize).map(|i| args.at(i).take()));
            let (left, limit) = (&mut cx.steps_left, &mut cx.rust.limit);
            let r = if let Extern::Builtin(b) = kind {
                vm::run_builtin_steps(ws, b, values.as_mut_slice(), &[], &mut |extra| {
                    charge_steps_cx(left, limit, &mut *cx.rust.host, extra)
                })
                .map_err(vm::CallErr::Message)
            } else {
                let unused = &mut || unused_steps(left, limit);
                vm::call_extern(
                    ws,
                    func,
                    kind,
                    values,
                    &[],
                    &mut *cx.rust.host,
                    unused,
                    &mut |_, _| Ok(()),
                )
            };
            values.clear();
            match r {
                Ok(v) => {
                    out.put(v);
                    0
                }
                Err(vm::CallErr::Message(message)) => {
                    cx.stop_at(site, message);
                    1
                }
                Err(vm::CallErr::Trap(trap)) => {
                    let mut stop = Stopped::of_trap(&trap);
                    stop.push_site(cx.rust.tables.site(site));
                    cx.rust.stop = Some(stop);
                    1
                }
            }
        })
    };
    r.unwrap_or(1)
}

/// `ListTakeAt` at `site`: moves the element at `index` of the list at `list` out to
/// `out`, which leaves `Unit` in its place (`vm::list_take_at`). The list changes in its
/// slot, copied first when something else refers to it. Returns 0, or 1 when the
/// program stops, after recording the error, or after a panic.
unsafe extern "C" fn rt_list_take_at(
    raw: *mut RawContext,
    site: u64,
    list: SlotPtr,
    index: i64,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_take_field`: the pointer the code was entered with (see
    // `RawContext`), and two different slots of its frame: `list` is an operand of the
    // instruction and `out` the slot of its result, which rule 3 of `regs::apart` keeps
    // apart, since `ListTakeAt` is not an instruction of `regs::in_place` (the list stays
    // in its slot and the result is the element). So the reference `borrow_mut` makes is
    // the only one to the list's slot (see `SlotPtr`).
    let r = unsafe {
        with_context(raw, |cx| match vm::list_take_at(list.borrow_mut(), index) {
            Ok(element) => {
                out.put(element);
                0
            }
            Err(message) => {
                cx.stop_at(site, message);
                1
            }
        })
    };
    r.unwrap_or(1)
}

/// `ListPutAt`: takes the list at `list` and the value at `value`, writes the value at
/// `index`, which `rt_list_take_at` checked, and writes the list to `out`
/// (`vm::list_put_at`). Returns 0, or 1 after a panic.
///
/// `list` and `out` may be one slot (see `SlotPtr`). The value and the list are taken
/// into locals first, so the slot holds `Unit` while `vm::list_put_at` changes the local
/// list and when `put` writes it there. `vm::list_put_at` returns no error; a panic in it
/// drops the two locals as it unwinds, and the slot keeps its `Unit`.
unsafe extern "C" fn rt_list_put_at(
    raw: *mut RawContext,
    list: SlotPtr,
    index: i64,
    value: SlotPtr,
    out: SlotPtr,
) -> u64 {
    // SAFETY: the pointer the code was entered with (see `RawContext`), and slots of its
    // frame: `value` is the slot of an operand the instruction takes, apart from `list`
    // and from `out`; `list` and `out`, the list the instruction takes and the value it
    // defines, are two slots or one, and each is used once, `list` by `take` and then
    // `out` by `put`, with no reference to either kept (see `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            let value = value.take();
            let mut list = list.take();
            vm::list_put_at(&mut list, index, value);
            out.put(list);
        })
    };
    done.is_none() as u64
}

/// `ElementUpdate`: takes the list at `list`, writes the values from `values`, which are
/// numbers, at the fields that update `update` names of the record at `index`, and writes
/// the list to `out`. The list and the record are copied first when something else refers
/// to them (`vm::list_take_at`, `vm::update_record`). Returns 0, or 1 after a panic.
///
/// `list` and `out` may be one slot (see `SlotPtr`). The list is taken into a local first,
/// so the slot holds `Unit` until `put` writes the result there.
unsafe extern "C" fn rt_update_element(
    raw: *mut RawContext,
    update: u64,
    list: SlotPtr,
    index: i64,
    values: SlotPtr,
    out: SlotPtr,
) -> u64 {
    // SAFETY: as in `rt_update_record`: the slots from `values`, one for each position of
    // the update, are the argument area, apart from `list` and `out`, which are owned
    // slots, two or one, and each is used once, `list` by `take` and then `out` by `put`.
    let done = unsafe {
        with_context(raw, |cx| {
            let positions = cx.rust.tables.positions(update);
            let mut list = list.take();
            let record = vm::list_take_at(&mut list, index)
                .expect("the element was read at this index of the list");
            let values = (0..positions.len()).map(|i| values.at(i).take());
            let record = vm::update_record(record, values, positions);
            vm::list_put_at(&mut list, index, record);
            out.put(list);
        })
    };
    done.is_none() as u64
}

/// Checks, in a debug build, through the interfaces of `Items` and `Value`, what the
/// inline code of `ElementUpdate` relies on: element `index` of the list at `list` is a
/// record with one reference whose field `field` has tag `tag`, or any when it is
/// `ANY_TAG`. Returns 0, or 1 after a panic, which a failed check is.
#[cfg(target_arch = "aarch64")]
unsafe extern "C" fn rt_check_element(
    raw: *mut RawContext,
    list: SlotPtr,
    index: i64,
    field: u64,
    tag: u64,
) -> u64 {
    // SAFETY: as in `rt_dup`.
    let done = unsafe {
        with_context(raw, |_| {
            let Value::List(items) = list.borrow() else {
                panic!("an element update of a value that is not a list");
            };
            // Not `get`, whose copy would be a second reference.
            let elements = items.as_values().expect("a list of kind `KIND_VALUES`");
            let Some(Value::Record(fields)) = elements.get(index as usize) else {
                panic!("an element update at {index}, which is no record");
            };
            assert_eq!(fields.count(), 1, "the inline code writes a shared record");
            let found = u64::from(tag_byte(&fields[field as usize]));
            assert!(
                tag == ANY_TAG || found == tag,
                "field {field} has tag {found}"
            );
        })
    };
    done.is_none() as u64
}

/// `MapTakeAt`: moves the value of the map at `map` for the key at `key` out to `out`,
/// which leaves `Unit` in its place, or takes the value at `default` there when the key
/// is new (`vm::map_take_at`). The map changes in its slot, copied first when something
/// else refers to it, and the key stays in its slot. Returns 0, or 1 after a panic.
unsafe extern "C" fn rt_map_take_at(
    raw: *mut RawContext,
    map: SlotPtr,
    key: SlotPtr,
    default: SlotPtr,
    out: SlotPtr,
) -> u64 {
    // SAFETY: the pointer the code was entered with (see `RawContext`), and four
    // different slots of its frame. The map, the key, and the default are three values
    // the instruction reads, so all three are live there, and rule 1 of `regs::apart`
    // keeps values that are live at one position apart. `out` is the slot of the result,
    // which rule 3 keeps apart from each operand, since `MapTakeAt` is not an instruction
    // of `regs::in_place`. So the reference `borrow_mut` makes is the only one to the
    // map's slot, and the key's slot, which this function empties, is written again
    // before it returns (see `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            let default = default.take();
            let k = Key(key.take());
            let v = vm::map_take_at(map.borrow_mut(), &k, default);
            key.put(k.0);
            out.put(v);
        })
    };
    done.is_none() as u64
}

/// `MapPutAt`: takes the map at `map`, the key at `key`, and the value at `value`,
/// writes the value for the key, and writes the map to `out` (`vm::map_put_at`).
/// Returns 0, or 1 after a panic.
///
/// `map` and `out` may be one slot (see `SlotPtr`). The value, the key, and the map are
/// taken into locals first, so the slot holds `Unit` while `vm::map_put_at` changes the
/// local map and when `put` writes it there. `vm::map_put_at` returns no error; a panic
/// in it drops the locals as it unwinds, and the slot keeps its `Unit`.
unsafe extern "C" fn rt_map_put_at(
    raw: *mut RawContext,
    map: SlotPtr,
    key: SlotPtr,
    value: SlotPtr,
    out: SlotPtr,
) -> u64 {
    // SAFETY: the pointer the code was entered with (see `RawContext`), and slots of its
    // frame: `key` and `value` are the slots of two operands the instruction takes, apart
    // from each other, from `map`, and from `out`; `map` and `out`, the map the
    // instruction takes and the value it defines, are two slots or one, and each is used
    // once, `map` by `take` and then `out` by `put`, with no reference to either kept
    // (see `SlotPtr`).
    let done = unsafe {
        with_context(raw, |_| {
            let value = value.take();
            let key = Key(key.take());
            let mut map = map.take();
            vm::map_put_at(&mut map, key, value);
            out.put(map);
        })
    };
    done.is_none() as u64
}

/// Drops the values of the `count` slots from `first` and leaves `Unit` in each: what a
/// frame still owns when the program stops.
unsafe extern "C" fn rt_drop_slots(raw: *mut RawContext, first: SlotPtr, count: u64) {
    // SAFETY: as in `rt_dup`; the code passes its frame's consecutive owned slots.
    unsafe {
        with_context(raw, |_| {
            for i in 0..count as usize {
                drop(first.at(i).take());
            }
        });
    }
}

/// The addresses of the runtime functions, for the code to call.
pub fn stop_address() -> u64 {
    rt_stop as *const () as u64
}

pub fn steps_address() -> u64 {
    rt_steps as *const () as u64
}

pub fn frame_address() -> u64 {
    rt_frame as *const () as u64
}

pub fn int_of_f64_address() -> u64 {
    rt_int_of_f64 as *const () as u64
}

pub fn f64_rem_address() -> u64 {
    rt_f64_rem as *const () as u64
}

#[cfg(target_arch = "x86_64")]
pub fn f64_round_address() -> u64 {
    rt_f64_round as *const () as u64
}

#[cfg(target_arch = "x86_64")]
pub fn f64_floor_address() -> u64 {
    rt_f64_floor as *const () as u64
}

#[cfg(target_arch = "x86_64")]
pub fn f64_ceil_address() -> u64 {
    rt_f64_ceil as *const () as u64
}

pub fn const_address() -> u64 {
    rt_const as *const () as u64
}

pub fn extern_address() -> u64 {
    rt_extern as *const () as u64
}

pub fn make_list_address() -> u64 {
    rt_make_list as *const () as u64
}

pub fn index_address() -> u64 {
    rt_index as *const () as u64
}

pub fn list_get_address() -> u64 {
    rt_list_get as *const () as u64
}

pub fn list_set_address() -> u64 {
    rt_list_set as *const () as u64
}

pub fn list_push_address() -> u64 {
    rt_list_push as *const () as u64
}

pub fn bytes_push_address() -> u64 {
    rt_bytes_push as *const () as u64
}

#[cfg(target_arch = "aarch64")]
pub fn list_ready_address() -> u64 {
    rt_list_ready as *const () as u64
}

#[cfg(target_arch = "aarch64")]
pub fn texts_differ_address() -> u64 {
    rt_texts_differ as *const () as u64
}

#[cfg(target_arch = "aarch64")]
pub fn check_texts_address() -> u64 {
    rt_check_texts as *const () as u64
}

#[cfg(target_arch = "aarch64")]
pub fn check_kept_address() -> u64 {
    rt_check_kept as *const () as u64
}

pub fn check_list_address() -> u64 {
    rt_check_list as *const () as u64
}

pub fn check_part_address() -> u64 {
    rt_check_part as *const () as u64
}

pub fn check_entry_address() -> u64 {
    rt_check_entry as *const () as u64
}

pub fn check_count_address() -> u64 {
    rt_check_count as *const () as u64
}

#[cfg(target_arch = "aarch64")]
pub fn check_borrow_address() -> u64 {
    rt_check_borrow as *const () as u64
}

#[cfg(target_arch = "aarch64")]
pub fn check_lent_address() -> u64 {
    rt_check_lent as *const () as u64
}

#[cfg(target_arch = "aarch64")]
pub fn check_case_address() -> u64 {
    rt_check_case as *const () as u64
}

#[cfg(target_arch = "aarch64")]
pub fn check_empty_address() -> u64 {
    rt_check_empty as *const () as u64
}

pub fn borrow_index_address() -> u64 {
    rt_borrow_index as *const () as u64
}

pub fn count_overflow_address() -> u64 {
    rt_count_overflow as *const () as u64
}

pub fn append_address() -> u64 {
    rt_append as *const () as u64
}

pub fn concat_address() -> u64 {
    rt_concat as *const () as u64
}

pub fn compare_text_address() -> u64 {
    rt_compare_text as *const () as u64
}

/// The code of each `Rel` for `rt_compare_text`: its index here.
pub const RELS: [Rel; 6] = [Rel::Lt, Rel::Le, Rel::Gt, Rel::Ge, Rel::Eq, Rel::Ne];

pub fn dup_address() -> u64 {
    rt_dup as *const () as u64
}

pub fn drop_address() -> u64 {
    rt_drop as *const () as u64
}

pub fn wait_address() -> u64 {
    rt_wait as *const () as u64
}

pub fn drop_slots_address() -> u64 {
    rt_drop_slots as *const () as u64
}

pub fn compare_value_address() -> u64 {
    rt_compare_value as *const () as u64
}

pub fn make_record_address() -> u64 {
    rt_make_record as *const () as u64
}

pub fn field_address() -> u64 {
    rt_field as *const () as u64
}

pub fn take_field_address() -> u64 {
    rt_take_field as *const () as u64
}

pub fn update_element_address() -> u64 {
    rt_update_element as *const () as u64
}

#[cfg(target_arch = "aarch64")]
pub fn check_element_address() -> u64 {
    rt_check_element as *const () as u64
}

pub fn update_record_address() -> u64 {
    rt_update_record as *const () as u64
}

pub fn make_pair_address() -> u64 {
    rt_make_pair as *const () as u64
}

pub fn make_variant_address() -> u64 {
    rt_make_variant as *const () as u64
}

pub fn payload_address() -> u64 {
    rt_payload as *const () as u64
}

pub fn err_made_address() -> u64 {
    rt_err_made as *const () as u64
}

pub fn err_passed_address() -> u64 {
    rt_err_passed as *const () as u64
}

pub fn func_ref_address() -> u64 {
    rt_func_ref as *const () as u64
}

pub fn make_closure_address() -> u64 {
    rt_make_closure as *const () as u64
}

pub fn value_target_address() -> u64 {
    rt_value_target as *const () as u64
}

pub fn captures_address() -> u64 {
    rt_captures as *const () as u64
}

pub fn value_extern_address() -> u64 {
    rt_value_extern as *const () as u64
}

pub fn list_take_at_address() -> u64 {
    rt_list_take_at as *const () as u64
}

pub fn list_put_at_address() -> u64 {
    rt_list_put_at as *const () as u64
}

pub fn map_take_at_address() -> u64 {
    rt_map_take_at as *const () as u64
}

pub fn map_put_at_address() -> u64 {
    rt_map_put_at as *const () as u64
}

/// Calls the function at `at` through the entry stub `enter`, with the arguments and
/// counters in `cx`: on the stack that ends at `top`, or, with `top` null, on this
/// thread's stack below the stub's frame when the stub's `sp` there is at least
/// `cx.stack_floor`. Returns the stop flag, 0 when the function returned and 1 when it
/// stopped, or `NO_ROOM`, when the code did not run.
///
/// # Safety
///
/// `enter` and `at` are code that `typed.rs` generated, from a mapping that stays alive
/// for the call. With `top` not null, the bytes below `top` are a stack at least as large
/// as that code needs, which nothing else uses during the call. With `top` null, every
/// byte of this thread's stack from `cx.stack_floor` less the code's stack size up to
/// the stub's frame is usable and unused.
unsafe fn call(enter: TypedEnter, at: *const u8, cx: &mut Context, top: *mut u8) -> u64 {
    let raw = cx as *mut Context as *mut RawContext;
    // SAFETY: `raw` comes from `cx`, which this function holds and does not use until
    // the code returns, as `RawContext` requires. The caller guarantees the rest: the
    // stub saves and restores every callee-saved register it changes, switches `sp` to
    // `top` and back or stays on this stack, and returns the stop flag; the functions it
    // calls keep the arm64 calling convention, keep `sp` 16-byte aligned, call only each
    // other and the runtime functions in this file, and fit in the code's stack size.
    unsafe { enter(raw, at, top) }
}

/// Where a call of machine code runs: on a stack of its own, or on this thread's stack
/// below the entry stub's frame, on the stack whose lowest usable byte is at `low` (a job
/// a `wait` runs, `nested_run`).
pub enum RunOn<'s> {
    Stack(&'s mut Stack),
    Below(usize),
}

/// Calls the code of `code`, whose form is `f`, with `args`, one value per parameter, on
/// `stack`, and returns the result. The function takes each owned argument and leaves
/// `Unit` in its place, but for those of the parameters it borrows (`Func::borrows`),
/// which stay in `args` for the caller to drop. The caller has counted the step of this call and checked its
/// nesting, as for the typed interpreter (`tir::run::Interpreter::call`); the counters
/// carry in and back out the same way. `entries` grows by the calls that entered a graph
/// of number functions from a function whose graph holds owned values.
pub fn run<'c>(
    code: &'c EntryCode,
    f: &Func,
    args: &mut [Value],
    stack: &mut Stack,
    counters: &mut Counters,
    entries: &mut u64,
    outside: Outside<'c>,
) -> Result<Value, Stopped> {
    let on = RunOn::Stack(stack);
    run_on(code, f, args, on, counters, entries, outside).expect("a stack of its own has room")
}

/// Like `run`, but runs directly below the current stack frame on a stack whose lowest
/// usable byte (above its guard page) is `low` (`Plan 090 Step 2`). Returns `None` with
/// nothing run when the stack has less than `code.stack_size()` bytes remaining below the
/// entry stub's frame.
pub fn run_below<'c>(
    code: &'c EntryCode,
    f: &Func,
    args: &mut [Value],
    low: usize,
    counters: &mut Counters,
    entries: &mut u64,
    outside: Outside<'c>,
) -> Option<Result<Value, Stopped>> {
    run_on(code, f, args, RunOn::Below(low), counters, entries, outside)
}

/// `run` on `on`. `None`, with nothing run and `args` and `counters` as they were, when
/// `on` is `Below` and the stack has no room for the code below the stub's frame.
fn run_on<'c>(
    code: &'c EntryCode,
    f: &Func,
    args: &mut [Value],
    on: RunOn<'_>,
    counters: &mut Counters,
    entries: &mut u64,
    outside: Outside<'c>,
) -> Option<Result<Value, Stopped>> {
    // The stack ends at `top`, or below the stub's frame when `top` is null, and its
    // lowest usable byte is at `low`.
    let (top, low) = match on {
        RunOn::Stack(stack) => {
            assert!(
                stack.size() >= code.stack_size(),
                "the stack is smaller than the code needs"
            );
            (stack.top(), stack.top() as usize - stack.size())
        }
        RunOn::Below(low) => (std::ptr::null_mut(), low),
    };
    assert_eq!(f.params.len(), args.len(), "one argument per parameter");
    let mut regs = [0u64; 16];
    let mut memory: Vec<u64> = Vec::new();
    let mut places = Places::default();
    // The code takes an owned argument through its address (see `SlotPtr`).
    let first = args.as_mut_ptr();
    for (i, (&p, v)) in f.params.iter().zip(args.iter()).enumerate() {
        let kind = f.kind(p);
        let word = || match kind {
            Kind::Value => first.wrapping_add(i) as u64,
            _ => word(v),
        };
        match places.place(kind) {
            Place::Nowhere => {}
            Place::General(r) => regs[r as usize] = word(),
            Place::Float(r) => regs[8 + r as usize] = word(),
            Place::Memory(_) => memory.push(word()),
        }
    }
    // The stub copies pairs of words.
    if !memory.len().is_multiple_of(2) {
        memory.push(0);
    }
    let mut result = Value::Unit;
    let mut cx = Context::new(
        regs,
        counters.limit - counters.steps,
        MAX_FRAMES.saturating_sub(counters.depth) as u64,
        &code.tables,
        counters.limit,
        outside,
    );
    cx.result_address = &mut result as *mut Value as u64;
    if !memory.is_empty() {
        let words = memory.as_ptr_range();
        (cx.memory_args, cx.memory_end) = (words.start as u64, words.end as u64);
    }
    cx.rust.stack_low = low;
    cx.stack_floor = low.saturating_add(code.stack_size()) as u64;
    // SAFETY: `typed.rs` generated the stub and the function, `code` keeps their mapping
    // and every mapping the code can reach alive for the call (see `RawContext`). The
    // code writes only below the `sp` it is entered with, and at most
    // `code.stack_size()` bytes below it, the runtime functions it calls included. On a
    // stack of its own that `sp` is `top`, and the stack holds that many bytes, checked
    // above. Below, it is the stub's own `sp` after it saved its registers: every live
    // byte of this thread (this frame, `call`'s, the stub's saves, and the frames of the
    // waiting code and of the runtime functions between) is above it, and the stub runs
    // the code only when that `sp` less `code.stack_size()` is at or above `low`, the
    // stack's lowest usable byte, above its guard page (`stack_floor`). The addresses
    // of owned arguments and of the result are of `Value`s this function holds and does
    // not use until the call returns, as `SlotPtr` requires: `result` is `Unit`, and each
    // argument is the caller's. The stub reads the words from `memory_args` to
    // `memory_end`, which `memory` holds until the call returns.
    let at = code.address as *const u8;
    // When switching to a separate `RunStack` while executing on a `StackRun`'s shared
    // slot, record a conservative low address below this frame and the entry stub's save
    // area so slot eviction saves all live Rust frames on the slot while `RunStack` runs.
    let prev_foreign_sp = if !top.is_null() {
        cx.rust.host.stack_low().and_then(|slot_low| {
            let approx = (&cx as *const Context as usize)
                .saturating_sub(4096)
                .max(slot_low);
            let aligned = (approx & !15) as u64;
            let prev = cx.rust.host.swap_foreign_sp(aligned);
            if prev != 0 {
                // Already on a foreign `RunStack` from an outer frame: keep the outer
                // slot address untouched.
                cx.rust.host.swap_foreign_sp(prev);
                None
            } else {
                Some(prev)
            }
        })
    } else {
        None
    };
    let stopped = unsafe { call(code.batch.enter(), at, &mut cx, top) };
    if let Some(prev) = prev_foreign_sp {
        cx.rust.host.swap_foreign_sp(prev);
    }
    if stopped == NO_ROOM {
        return None;
    }
    *entries += cx.entries;
    if let Some(payload) = cx.rust.panic.take() {
        resume_unwind(payload);
    }
    counters.limit = cx.rust.limit;
    counters.steps = counters.limit - cx.steps_left;
    if stopped != 0 {
        let stop = cx
            .rust
            .stop
            .take()
            .expect("the code stops only after recording the error");
        counters.steps += stop.past_limit as u64;
        return Some(Err(stop));
    }
    Some(Ok(match f.ret {
        Kind::Value => result,
        Kind::F64 => value(Kind::F64, cx.result_d),
        kind => value(kind, cx.result_x),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_arch = "aarch64")]
    use crate::native::arm64::{Asm, Cond, D, SP, X, XZR};
    #[cfg(target_arch = "aarch64")]
    use crate::native::mem::ExecMem;
    #[cfg(target_arch = "aarch64")]
    use crate::native::typed::stub;
    #[cfg(target_arch = "aarch64")]
    use crate::store::Workspace;

    #[test]
    fn taking_fields_moves_only_the_requested_slots() {
        for count in 0..=6 {
            let mut slots: Vec<_> = (0..=count)
                .map(|i| Value::text(&format!("field {i}")))
                .collect();
            let expected = slots.clone();
            let first = SlotPtr(slots.as_mut_ptr());
            // SAFETY: The vector owns count + 1 initialized slots. No
            // references to its elements are live during the call.
            let fields = unsafe { first.take_fields(count) };
            assert_eq!(&*fields, &expected[..count]);
            assert!(slots[..count].iter().all(|v| matches!(v, Value::Unit)));
            assert_eq!(slots[count], expected[count]);
            drop(fields);
            for field in &expected[..count] {
                assert_eq!(field.count(), Some(1));
            }
        }
    }

    /// Each entry takes and gives what the built-in's row of `vm::BUILTINS` says, and
    /// fails only where the row says it can. The built-ins without one are those machine
    /// code runs as instructions (`ListLen`, `ListSet`, `ListPush`, `CallBuiltin`: the
    /// integer conversions and wrapping functions, which `tests/bit_operations.rs` runs
    /// at the edges of each type's range in every mode), and the
    /// two JSON built-ins, which the benchmarks and examples call once per run.
    #[test]
    fn each_entry_takes_and_gives_what_its_row_of_the_table_says() {
        let mut without = Vec::new();
        for row in vm::BUILTINS.iter().chain(vm::INTRINSICS) {
            let vm::Runs::Rust(b) = row.runs else {
                continue;
            };
            let Some(e) = entry(b) else {
                without.push(row.name);
                continue;
            };
            assert_eq!(e.params, row.params, "{}", row.name);
            assert_eq!(e.ret, row.ret, "{}", row.name);
            assert_eq!(e.charges_steps, b.charges_steps(), "{}", row.name);
            assert_eq!(e.fails, row.fails, "{}", row.name);
        }
        assert_eq!(
            without,
            [
                "int_of_u8",
                "int_of_i32",
                "int_of_u32",
                "u8_wrap",
                "i32_wrap",
                "u32_wrap",
                "u64_bits",
                "int_bits",
                "int_add_wrapping",
                "int_sub_wrapping",
                "int_mul_wrapping",
                "u64_add_wrapping",
                "u64_sub_wrapping",
                "u64_mul_wrapping",
                "u32_add_wrapping",
                "u32_sub_wrapping",
                "u32_mul_wrapping",
                "f64_round",
                "f64_floor",
                "f64_ceil",
                "f64_abs",
                "f64_sqrt",
                "f64_of_int",
                "int_of_f64",
                "list_length",
                "list_push",
                "list_set",
            ]
        );
    }

    #[cfg(target_arch = "aarch64")]
    mod aarch64_tests {
        use super::*;

        /// Effects that the code of a test never asks for.
        struct Quiet;

        impl Effects for Quiet {
            fn effect(
                &mut self,
                name: &str,
                _: &[Value],
                _: &mut dyn FnMut() -> u64,
            ) -> Result<Value, String> {
                Err(format!(
                    "this test performs no effect, but `{name}` was called"
                ))
            }

            fn ended(&self) -> bool {
                false
            }

            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }

            fn take_steps(&mut self) -> Result<u64, String> {
                Err("the program ran more than 0 steps".into())
            }

            fn give_back(&mut self, _: u64) {}

            fn spawn_job(
                &mut self,
                _: SymbolId,
                _: Vec<Value>,
                _: usize,
                _: (SymbolId, Span),
                _: Option<crate::tasks::JobCode>,
            ) -> Task {
                unreachable!("this test spawns nothing")
            }

            fn enter_job(&mut self, _: crate::tasks::JobId) {
                unreachable!("this test runs no job")
            }

            fn leave_job(&mut self) {
                unreachable!("this test runs no job")
            }

            fn take_job(&mut self, _: &Task) -> Option<crate::tasks::Job> {
                unreachable!("this test waits for no task")
            }

            fn wait_running(&mut self, _: &Task) -> Result<(), String> {
                unreachable!("this test waits for no task")
            }

            fn finished(&mut self, _: &Task, _: Outcome) {
                unreachable!("this test runs no job")
            }

            fn make_channel(&mut self, _: i64) -> Result<crate::channel::Channel, String> {
                unreachable!("this test makes no channel")
            }

            fn channel(&mut self, _: &crate::channel::Channel, _: crate::channel::Op) -> Tried {
                unreachable!("this test makes no channel")
            }

            fn channel_wait(
                &mut self,
                _: &crate::channel::Channel,
                _: crate::tasks::Pending,
            ) -> Result<Option<Value>, String> {
                unreachable!("this test makes no channel")
            }

            fn select(
                &mut self,
                _: &mut [crate::tasks::SelectArm<'_>],
                _: crate::tasks::Last,
                _: (SymbolId, &[Span]),
                _: &mut dyn FnMut() -> u64,
            ) -> Result<crate::tasks::Chosen, String> {
                unreachable!("this test makes no channel")
            }
        }

        /// An empty workspace and effects that are never asked for, for code that calls no
        /// built-in.
        fn nowhere() -> (Workspace, Quiet, Option<ErrorPath>) {
            let (ws, _) = Workspace::build(Vec::new(), 1);
            (ws, Quiet, None)
        }

        /// A context with no sites, no constants, no record updates, and no value entries.
        fn context<'c>(
            args: [u64; 16],
            steps_left: u64,
            calls_left: u64,
            ws: &'c Workspace,
            host: &'c mut dyn Effects,
            error_path: &'c mut Option<ErrorPath>,
        ) -> Context<'c> {
            static NO_TABLES: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
            Context::new(
                args,
                steps_left,
                calls_left,
                NO_TABLES.get_or_init(Tables::default),
                0,
                Outside {
                    ws,
                    host,
                    error_path,
                },
            )
        }

        /// The stub at word 0, then the code `f` writes, which starts at the returned word.
        fn with_stub(f: impl FnOnce(&mut Asm)) -> (ExecMem, usize) {
            let mut a = Asm::new();
            stub(&mut a);
            let start = a.position();
            f(&mut a);
            let mem = ExecMem::new(&a.finish().unwrap()).unwrap();
            (mem, start)
        }

        fn run(mem: &ExecMem, start: usize, cx: &mut Context, stack: &mut Stack) -> u64 {
            // SAFETY: each test function follows the calling convention, uses less than the
            // stack it gets, and returns.
            unsafe { call(mem.typed_enter(0), mem.address(start), cx, stack.top()) }
        }

        #[test]
        fn the_stub_passes_eight_integers_and_eight_floats_and_gets_both_results_back() {
            let args: [u64; 16] = std::array::from_fn(|i| {
                if i < 8 {
                    100 + i as u64
                } else {
                    (0.5 + i as f64).to_bits()
                }
            });
            let mut stack = Stack::new(1 << 16).unwrap();
            for k in 0..8u8 {
                // Returns argument `k` of each kind.
                let (mem, start) = with_stub(|a| {
                    a.mov(X(0), X(k));
                    a.fmov(D(0), D(k));
                    a.ret();
                });
                let (ws, mut host, mut path) = nowhere();
                let mut cx = context(args, 7, 9, &ws, &mut host, &mut path);
                assert_eq!(run(&mem, start, &mut cx, &mut stack), 0);
                assert_eq!(cx.result_x, 100 + k as u64, "{k}");
                assert_eq!(f64::from_bits(cx.result_d), 8.5 + k as f64, "{k}");
                assert_eq!((cx.steps_left, cx.calls_left), (7, 9));
            }
        }

        #[test]
        fn the_stub_keeps_the_counters_in_their_registers_and_returns_the_stop_flag() {
            // steps_left -= 3, calls_left += 1, result = the context pointer, stop flag 1.
            let (mem, start) = with_stub(|a| {
                a.sub_imm(X(20), X(20), 3);
                a.add_imm(X(21), X(21), 1);
                a.mov(X(0), X(19));
                a.movz(X(22), 1, 0);
                a.ret();
            });
            let mut stack = Stack::new(1 << 16).unwrap();
            let (ws, mut host, mut path) = nowhere();
            let mut cx = context([0; 16], 10, 20, &ws, &mut host, &mut path);
            let address = &cx as *const Context as u64;
            assert_eq!(run(&mem, start, &mut cx, &mut stack), 1);
            assert_eq!((cx.steps_left, cx.calls_left), (7, 21));
            assert_eq!(cx.result_x, address);
        }

        #[test]
        fn code_runs_on_the_stack_it_is_given_and_returns_after_using_1_mb_of_it() {
            let mut stack = Stack::new(2 << 20).unwrap();
            assert!(stack.size() >= 2 << 20);
            let (low, high) = (stack.top() as u64 - stack.size() as u64, stack.top() as u64);
            // Returns `sp` at its start, then writes a word in each of 256 pages below it,
            // and puts `sp` back.
            let (mem, start) = with_stub(|a| {
                let top = a.label();
                a.add_imm(X(0), SP, 0);
                a.movz(X(9), 256, 0);
                a.bind(top);
                a.sub_imm_lsl12(SP, SP, 1);
                a.str_x(XZR, SP, 0);
                a.subs_imm(X(9), X(9), 1);
                a.b_cond(Cond::Ne, top);
                a.add_imm_lsl12(SP, SP, 256);
                a.ret();
            });
            let (ws, mut host, mut path) = nowhere();
            let mut cx = context([0; 16], 0, 0, &ws, &mut host, &mut path);
            assert_eq!(run(&mem, start, &mut cx, &mut stack), 0);
            let sp = cx.result_x;
            assert!(
                sp > low + (1 << 20) && sp <= high,
                "{sp:x} in {low:x}..{high:x}"
            );
            // The thread's own stack is far from the mapping.
            let here = &stack as *const Stack as u64;
            assert!(!(low..high).contains(&here));
        }

        /// `f(n, s)`: boxes `n`, copies it and the text `s`, and holds four owned values over
        /// a `Step`, then returns `n`.
        fn holds_four_over_a_step() -> crate::tir::Func {
            use crate::check::IntKind;
            use crate::native::typed::tests::{block, hand, inst};
            use crate::tir::{End, Op, Val};
            let i = Kind::Int(IntKind::I64);
            let v = Kind::Value;
            // v0 n, v1 s, v2 box n, v3 its copy, v4 the copy of s, v5 the result.
            hand(
                &[i, v, v, v, v, i],
                2,
                i,
                vec![block(
                    &[],
                    vec![
                        inst(Some(2), Op::Box { a: Val(0) }),
                        inst(Some(3), Op::Dup { a: Val(2) }),
                        inst(Some(4), Op::Dup { a: Val(1) }),
                        inst(None, Op::Step),
                        inst(None, Op::Drop { a: Val(2) }),
                        inst(None, Op::Drop { a: Val(4) }),
                        inst(None, Op::Drop { a: Val(1) }),
                        inst(Some(5), Op::Unbox { a: Val(3), kind: i }),
                    ],
                    End::Return(Val(5)),
                )],
            )
        }

        #[test]
        fn a_stop_drops_the_owned_slots_of_a_frame_on_a_stack_full_of_old_bytes() {
            let f = holds_four_over_a_step();
            let code = crate::native::TypedCode::build(&[&f], &[], false).unwrap();
            let entry = code.entry(0, None);
            let mut stack = Stack::new(code.stack_size()).unwrap();
            // Writes all ones over the 64 KB below `sp`, as old frames leave bytes behind.
            let (mem, start) = with_stub(|a| {
                let top = a.label();
                a.mov_imm(X(9), u64::MAX);
                a.add_imm(X(10), SP, 0);
                a.movz(X(11), 8192, 0);
                a.bind(top);
                a.sub_imm(X(10), X(10), 8);
                a.str_x(X(9), X(10), 0);
                a.subs_imm(X(11), X(11), 1);
                a.b_cond(Cond::Ne, top);
                a.ret();
            });
            let (ws, mut host, mut path) = nowhere();
            let mut counters = Counters {
                steps: 0,
                limit: 0,
                depth: 1,
            };
            let text = Value::text("held");
            for _ in 0..3 {
                let mut cx = context([0; 16], 0, 0, &ws, &mut host, &mut path);
                assert_eq!(run(&mem, start, &mut cx, &mut stack), 0);
                counters.steps = 0;
                let mut args = [Value::Int(7), text.clone()];
                let outside = Outside {
                    ws: &ws,
                    host: &mut host,
                    error_path: &mut path,
                };
                let r = super::run(
                    &entry,
                    &f,
                    &mut args,
                    &mut stack,
                    &mut counters,
                    &mut 0,
                    outside,
                );
                let stop = r.unwrap_err();
                assert!(
                    stop.message.starts_with("the program ran more than"),
                    "{}",
                    stop.message
                );
                assert_eq!(counters.steps, 1);
                assert!(matches!(args[1], Value::Unit), "the code took the text");
            }
            counters.limit = 1;
            counters.steps = 0;
            let mut args = [Value::Int(7), text.clone()];
            let outside = Outside {
                ws: &ws,
                host: &mut host,
                error_path: &mut path,
            };
            let r = super::run(
                &entry,
                &f,
                &mut args,
                &mut stack,
                &mut counters,
                &mut 0,
                outside,
            );
            assert_eq!(r.unwrap(), Value::Int(7));
            assert_eq!(text, Value::text("held"));
        }
    }

    #[test]
    fn the_stack_has_a_guard_page_below_its_usable_bytes() {
        // `new` fails unless the system made the mapping and the guard page; the guard
        // is the page below the usable bytes, and nothing touches it.
        let stack = Stack::new(1).unwrap();
        assert!(stack.size() >= 1 && stack.size().is_multiple_of(4096));
        assert_eq!(stack.top() as usize % 16, 0);
    }
}
