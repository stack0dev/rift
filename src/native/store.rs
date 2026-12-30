//! The machine code of a workspace (`CodeStore`): each function is compiled once per
//! state of the workspace, and every entry and every thread shares its code.
//!
//! Code is added in batches. A request names the units that are about to run; the batch
//! is every unit they can reach that has no code yet, generated into one mapping
//! (`Batch`). A call to a function of the same batch is a `bl` to its label; a call to a
//! function of an earlier batch goes to that function's address (`typed.rs`). A batch
//! keeps every batch its code calls into (`Batch::_calls_into`), so code never jumps into
//! a mapping that is gone, whatever the validity rule below decides.
//!
//! The validity rule. A unit's code is valid while the typed forms it was generated from
//! are unchanged and the code of each function it names (`Func::callees`: the functions
//! it calls, whose addresses its code holds, and those it names as values, whose frames
//! its stack size counts) is the code it was generated against. `CodeStore::forget`
//! keeps the rule: `Workspace::drop_code` calls it for every definition whose typed form
//! it drops, and it drops that definition's units and then every unit that names a
//! dropped function, until none is left (`State::callers`). A unit is only ever generated
//! against code that is in the store, so after `forget` no unit in the store holds the
//! address of dropped code. A typed form also follows which parameters its callees borrow
//! (`tir::Lending`, plan 068), which an edit of another definition can change: then
//! `Workspace::drop_code` drops each typed form that read such an answer and calls
//! `forget` for it, so no unit passes an argument other than as its callee takes it. Dropping needs `&mut Workspace`, so no run is in progress
//! then. Answers (`tir::Answers`) may be dropped more often than this rule drops code;
//! that only decides them again.
//!
//! The bound on mapped code. A batch is unmapped when no unit and no value entry of it is
//! left and no other batch or run holds it. Each `forget`, which every edit calls,
//! compares the bytes mapped with the bytes of the code still in the store (`live`, the
//! code of its units and value entries): when the mapped bytes are more than twice
//! `live`, and the difference is more than `SLACK`, every unit is dropped, to be
//! generated again on next use. So after each `forget` the bytes mapped are at most
//! `2 * live + SLACK`; the runs before the next edit add only the batches they need. The
//! difference is code of dropped units in batches still in use, and the rest of the
//! pages of small batches.
//!
//! What a run reads (`Tables`): the batches by id, for the sites, constants, and record
//! update positions that code names by batch and index (`table_index`), and the value
//! entries of the targets of function values. A run takes one `Arc<Tables>` when it
//! starts, under the store's lock, and reads it without a lock until it ends. A change
//! makes new `Tables` and never changes old ones, so another thread that adds a batch
//! while the run goes on moves and frees nothing the run reads.

mod private;
mod ranges;
mod remainders;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};

use super::mem::{CODE_UNIT_BYTES, ExecMem, TypedEnter};
use super::typed::{self, Item, Prepared};
use super::typed_rt::Site;
use crate::check::SymbolId;
use crate::par::par_map_slow;
use crate::store::Workspace;
use crate::tir::Func;
use crate::value::{Callee, Value};

/// The id of a batch: its place in `Tables::batches`. An id is used again only after the
/// batch is unmapped (`Batch::drop`), so no code that names it is left.
pub type BatchId = u32;

/// Dead mapped bytes the store tolerates before it drops all code (see the module).
pub const SLACK: usize = 1 << 20;

pub use crate::tir::Unit;

/// One mapping of machine code and the tables its code names by index.
pub struct Batch {
    id: BatchId,
    mem: ExecMem,
    pub(super) sites: Vec<Site>,
    pub(super) values: Vec<Value>,
    pub(super) positions: Vec<Box<[u16]>>,
    /// Where the entries of each part of the batch start in the three tables.
    parts: Vec<TableStarts>,
    /// The batches whose code this batch's code calls, kept mapped while it is.
    _calls_into: Vec<Arc<Batch>>,
    /// Where the id goes back when the batch is unmapped.
    ids: Arc<Mutex<Ids>>,
}

/// The ids of batches: each is held by one batch that is still mapped, or is in `free`
/// once, or is `next` or above.
#[derive(Default)]
struct Ids {
    free: Vec<BatchId>,
    next: BatchId,
}

impl Ids {
    fn take(&mut self) -> BatchId {
        self.free.pop().unwrap_or_else(|| {
            self.next += 1;
            self.next - 1
        })
    }
}

impl Batch {
    /// The entry stub, at word 0 of every batch.
    pub(super) fn enter(&self) -> TypedEnter {
        self.mem.typed_enter(0)
    }

    pub(super) fn address(&self, word: usize) -> u64 {
        self.mem.address(word) as u64
    }

    /// The bytes the batch maps.
    fn mapped(&self) -> usize {
        self.mem.len()
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        let mut ids = self.ids.lock().unwrap_or_else(PoisonError::into_inner);
        ids.free.push(self.id);
    }
}

/// What a run reads while it runs: every batch the store holds, by id, and the value
/// entries of the targets of function values. Never changed after it is made.
#[derive(Default)]
pub struct Tables {
    batches: Vec<Option<Arc<Batch>>>,
    pub(super) targets: Targets,
}

impl Tables {
    /// The batch, the part of it, and the index that code names as `at` (`table_index`).
    fn batch(&self, at: u64) -> (&Batch, usize, usize) {
        let id = (at >> 32) as usize;
        let part = (at as u32 >> INDEX_BITS) as usize;
        match self.batches.get(id) {
            Some(Some(b)) => (b, part, at as usize & (MOST_ENTRIES - 1)),
            _ => panic!("code names batch {id}, which is not in the run's tables"),
        }
    }

    /// The site that code names as `at` (`table_index`).
    pub(super) fn site(&self, at: u64) -> &Site {
        let (b, part, index) = self.batch(at);
        &b.sites[b.parts[part].sites + index]
    }

    /// The constant that code names as `at`.
    pub(super) fn value(&self, at: u64) -> &Value {
        let (b, part, index) = self.batch(at);
        &b.values[b.parts[part].values + index]
    }

    /// The field positions of the record update that code names as `at`.
    pub(super) fn positions(&self, at: u64) -> &[u16] {
        let (b, part, index) = self.batch(at);
        &b.positions[b.parts[part].positions + index]
    }
}

/// The bits of a name that hold the index in the part's own entries (`table_index`).
const INDEX_BITS: u32 = 24;
const MOST_ENTRIES: usize = 1 << INDEX_BITS;

/// The most parts a batch is generated in (`typed::generate`).
pub const MOST_PARTS: usize = 1 << (u32::BITS - INDEX_BITS);

/// How code names entry `index` of the entries that part `part` of batch `batch` has in a
/// table. A part does not know how many entries the parts before it have
/// (`TableStarts`), so the parts can be made at the same time.
pub fn table_index(batch: BatchId, part: usize, index: usize) -> u64 {
    assert!(part < MOST_PARTS && index < MOST_ENTRIES);
    (batch as u64) << 32 | (part as u64) << INDEX_BITS | index as u64
}

/// Where the entries of one part of a batch start in each table of the batch.
#[derive(Clone, Copy, Debug, Default)]
pub struct TableStarts {
    pub sites: usize,
    pub values: usize,
    pub positions: usize,
}

/// Where the value entry of each target of a function value starts: the code a call of
/// a function value runs, by `Callee`.
#[derive(Clone, Debug, Default)]
pub struct Targets {
    /// The address of the value entry of each named function that has one, by symbol,
    /// or 0.
    named: Vec<u64>,
    /// The value entries of the function values written in each definition, in the order
    /// of `Func::lambdas`, by symbol; 0 for one without a value entry.
    lambdas: Vec<Option<Arc<[u64]>>>,
    /// The value entries of the function values written in the lines of each
    /// definition's tests: the index of the first, and theirs in order.
    lines: Vec<Option<(u32, Arc<[u64]>)>>,
}

impl Targets {
    fn set_named(&mut self, symbol: SymbolId, address: u64) {
        let i = symbol as usize;
        if self.named.len() <= i {
            self.named.resize(i + 1, 0);
        }
        self.named[i] = address;
    }

    fn set_lambdas(&mut self, owner: SymbolId, addresses: Option<Arc<[u64]>>) {
        let i = owner as usize;
        if self.lambdas.len() <= i {
            self.lambdas.resize(i + 1, None);
        }
        self.lambdas[i] = addresses;
    }

    fn set_lines(&mut self, owner: SymbolId, lines: Option<(u32, Arc<[u64]>)>) {
        let i = owner as usize;
        if self.lines.len() <= i {
            self.lines.resize(i + 1, None);
        }
        self.lines[i] = lines;
    }

    /// The address of the value entry of `callee`, when it has one.
    pub(super) fn address(&self, callee: Callee) -> Option<u64> {
        let at = match callee {
            Callee::Named(func) => self.named.get(func as usize).copied(),
            Callee::Lambda { owner, index } => {
                let own = self.lambdas.get(owner as usize).and_then(Option::as_ref);
                match own.and_then(|own| own.get(index as usize)) {
                    Some(&a) => Some(a),
                    None => {
                        let lines = self.lines.get(owner as usize).and_then(Option::as_ref);
                        lines.and_then(|(first, l)| {
                            let k = index.checked_sub(*first)?;
                            l.get(k as usize).copied()
                        })
                    }
                }
            }
        };
        at.filter(|&a| a != 0)
    }
}

/// What a run of one entry needs: the tables, the entry's batch, the address of its
/// code, and the stack it needs.
#[derive(Clone)]
pub struct EntryCode {
    pub(super) tables: Arc<Tables>,
    pub(super) batch: Arc<Batch>,
    pub(super) address: u64,
    stack_size: usize,
}

impl EntryCode {
    /// The bytes of stack the code needs at most.
    pub fn stack_size(&self) -> usize {
        self.stack_size
    }
}

/// The code of one unit in the store.
struct UnitCode {
    batch: BatchId,
    /// For `Unit::Func`, the address of the function's normal code.
    address: u64,
    /// For `Unit::Tests`, the address of each line's code, in the order of
    /// `tir::Tests::parts`.
    lines: Box<[u64]>,
    /// For `Unit::Func`, the bytes of the frame of the function's normal code.
    frame: u32,
    /// The largest frame of the unit's code and of all code it can reach.
    closure: u32,
    /// For `Unit::Func`, whether the function's own graph holds only numbers, `Bool`,
    /// and `Unit`.
    numbers: bool,
    /// The bytes of the unit's code, for the bound.
    bytes: usize,
}

/// A unit in the store: its code, or `None` when it has no machine code (it or a
/// function it names does not fit). Either way it was decided from the functions in
/// `names`.
struct Entry {
    code: Option<UnitCode>,
    names: Box<[SymbolId]>,
}

/// The value entry of a named function, made in the batch of the first unit that named
/// it in a `FuncRef`.
struct Named {
    batch: BatchId,
    bytes: usize,
}

/// A batch the store holds, and how much of it is still in use.
struct Slot {
    batch: Arc<Batch>,
    /// The units and named value entries of the batch in the store.
    items: usize,
    bytes: usize,
}

#[derive(Default)]
struct State {
    units: HashMap<Unit, Entry>,
    /// For each function, the units that name it (`Entry::names`): `forget` drops them
    /// when it drops the function's code.
    callers: HashMap<SymbolId, HashSet<Unit>>,
    named: HashMap<SymbolId, Named>,
    slots: Vec<Option<Slot>>,
    /// Every batch made and maybe still mapped, for the bound.
    made: Vec<Weak<Batch>>,
    targets: Targets,
    /// Whether a batch had a `spawn`. The code of the batches from that one on tests for
    /// loans (`crate::loan`), which costs programs without tasks up to 1% of their
    /// instructions and which they do not need. A unit is not made again when this
    /// changes: code without the test is right, and slower where threads share a value.
    lends: bool,
    /// The tables runs read; `None` after a change, made again on next use.
    tables: Option<Arc<Tables>>,
}

/// The machine code of a workspace. See the module.
#[derive(Default)]
pub struct CodeStore {
    /// Whether units skip the passes that change only machine code (`CodeStore::plain`).
    plain: bool,
    state: RwLock<State>,
    ids: Arc<Mutex<Ids>>,
    functions_compiled: AtomicU64,
    code_batches: AtomicU64,
    code_drops: AtomicU64,
}

/// The forms of a unit, read from the workspace.
struct Forms<'w> {
    unit: Unit,
    items: Vec<Item<'w>>,
    names: Vec<SymbolId>,
    /// How many of `names` the unit's code calls or names (`Func::callees`); the rest
    /// is the definition of a unit of tests, whose function values count entries as it
    /// does.
    callees: usize,
    /// For `Unit::Tests`: the number of lines.
    lines: usize,
}

impl CodeStore {
    /// A store whose units are made from their typed forms as they are, without the passes
    /// of `private::optimized` and the copies of callbacks. Those take about as long as
    /// the rest of the work on a unit, which code that runs for a few milliseconds does
    /// not earn back. The code gives the same results in more instructions.
    pub fn plain() -> CodeStore {
        CodeStore {
            plain: true,
            ..CodeStore::default()
        }
    }

    /// How many times a function's normal code was generated.
    pub fn functions_compiled(&self) -> u64 {
        self.functions_compiled.load(Ordering::Relaxed)
    }

    /// How many batches were generated.
    pub fn code_batches(&self) -> u64 {
        self.code_batches.load(Ordering::Relaxed)
    }

    /// How many times the bound dropped all code.
    pub fn code_drops(&self) -> u64 {
        self.code_drops.load(Ordering::Relaxed)
    }

    /// The bytes of every mapping that is still mapped, and the bytes of the code of the
    /// units and value entries in the store.
    pub fn code_bytes(&self) -> (usize, usize) {
        let st = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let mapped = st
            .made
            .iter()
            .filter_map(Weak::upgrade)
            .map(|b| b.mapped())
            .sum();
        let live = st.slots.iter().flatten().map(|s| s.bytes).sum();
        (mapped, live)
    }

    /// The code of `unit`, which qualifies, for a run: for `Unit::Tests` the code of
    /// line `line`. Generates a batch first when the unit has no code yet. `None` when it
    /// has no machine code.
    pub fn entry(&self, ws: &Workspace, unit: Unit, line: Option<u32>) -> Option<EntryCode> {
        {
            let st = self.state.read().unwrap_or_else(PoisonError::into_inner);
            if let (Some(e), Some(tables)) = (st.units.get(&unit), &st.tables) {
                return entry_of(e.code.as_ref()?, tables, line);
            }
        }
        let mut st = self.state.write().unwrap_or_else(PoisonError::into_inner);
        if !st.units.contains_key(&unit) {
            self.add_batch(&mut st, ws, &[unit]);
        }
        let tables = publish(&mut st);
        entry_of(st.units[&unit].code.as_ref()?, &tables, line)
    }

    /// Generates, in one batch, the code of every unit of `units` and of everything they
    /// can reach that has no code yet. Each unit qualifies.
    pub fn prepare(&self, ws: &Workspace, units: &[Unit]) {
        let mut st = self.state.write().unwrap_or_else(PoisonError::into_inner);
        self.add_batch(&mut st, ws, units);
    }

    /// Drops the code of the units of `id` and of every unit that names a function whose
    /// code is dropped, then applies the bound. See the module.
    pub fn forget(&mut self, id: SymbolId) {
        let st = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        let mut todo = vec![Unit::Func(id), Unit::Tests(id)];
        let mut changed = false;
        while let Some(u) = todo.pop() {
            let Some(e) = st.units.remove(&u) else {
                continue;
            };
            changed = true;
            for n in e.names.iter() {
                if let Some(c) = st.callers.get_mut(n) {
                    c.remove(&u);
                    if c.is_empty() {
                        st.callers.remove(n);
                    }
                }
            }
            if let Some(code) = &e.code {
                release(&mut st.slots, code.batch, code.bytes);
            }
            match u {
                Unit::Func(s) => {
                    st.targets.set_lambdas(s, None);
                    if let Some(n) = st.named.remove(&s) {
                        st.targets.set_named(s, 0);
                        release(&mut st.slots, n.batch, n.bytes);
                    }
                    if let Some(users) = st.callers.remove(&s) {
                        todo.extend(users);
                    }
                }
                Unit::Tests(s) => st.targets.set_lines(s, None),
            }
        }
        if changed {
            st.tables = None;
        }
        // Batches added since the last edit can have raised the mapped bytes too: many
        // small batches each map whole pages.
        st.made.retain(|b| b.strong_count() > 0);
        let mapped: usize = st
            .made
            .iter()
            .filter_map(Weak::upgrade)
            .map(|b| b.mapped())
            .sum();
        let live: usize = st.slots.iter().flatten().map(|s| s.bytes).sum();
        let dead = mapped - live.min(mapped);
        if dead > mapped / 2 && dead > SLACK {
            // No run is in progress, so this unmaps every batch.
            *st = State::default();
            self.code_drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Generates the batch of `units` (see `prepare`) and adds it to `st`.
    fn add_batch(&self, st: &mut State, ws: &Workspace, units: &[Unit]) {
        // Every unit the request can reach that is not in the store.
        let mut forms: Vec<Forms> = Vec::new();
        let mut seen: HashSet<Unit> = HashSet::new();
        let mut todo: Vec<Unit> = units.to_vec();
        while let Some(u) = todo.pop() {
            if st.units.contains_key(&u) || !seen.insert(u) {
                continue;
            }
            let f = forms_of(ws, u);
            for &n in &f.names {
                todo.push(Unit::Func(n));
            }
            forms.push(f);
        }
        if forms.is_empty() {
            return;
        }
        let index: HashMap<Unit, usize> =
            forms.iter().enumerate().map(|(i, f)| (f.unit, i)).collect();
        let mut copies = private::Copies::default();
        if !self.plain {
            let optimized = par_map_slow(&forms, ws.threads, |_, f| private::optimized(ws, f.unit));
            for (f, body) in forms.iter().zip(optimized) {
                copies.add(ws, f.unit, body);
            }
            for f in &mut forms {
                copies.add_names(f);
            }
        }
        // Each unit's own checks, its registers, and its frames, on the workspace's
        // threads.
        let mut prepared: Vec<Option<Prepared>> = par_map_slow(&forms, ws.threads, |_, f| {
            copies
                .items(f.unit)
                .and_then(|items| typed::prepare(items, &f.names))
                .or_else(|| typed::prepare(f.items.clone(), &f.names))
        });
        // What each unit needs from the functions it names, in the batch or in the
        // store: repeat until nothing changes, as cycles of calls need.
        let n = forms.len();
        let mut ok: Vec<bool> = prepared.iter().map(Option::is_some).collect();
        let mut numbers: Vec<bool> = prepared
            .iter()
            .map(|p| p.as_ref().is_some_and(|p| p.holds_no_owned()))
            .collect();
        let mut closure: Vec<u32> = prepared
            .iter()
            .map(|p| p.as_ref().map_or(0, |p| p.deepest()))
            .collect();
        let frame_of = |s: SymbolId, prepared: &[Option<Prepared>]| -> u32 {
            match index.get(&Unit::Func(s)) {
                Some(&i) => prepared[i].as_ref().map_or(0, |p| p.frame()),
                None => st.units[&Unit::Func(s)]
                    .code
                    .as_ref()
                    .map_or(0, |c| c.frame),
            }
        };
        // A value entry of a named function runs below its target's frame.
        for i in 0..forms.len() {
            if let Some(p) = &prepared[i] {
                for &s in p.named() {
                    let deepest = frame_of(s, &prepared) + typed::value_entry_bytes(0);
                    closure[i] = closure[i].max(deepest);
                }
            }
        }
        let mut changed = true;
        while changed {
            changed = false;
            for i in 0..n {
                let callees = forms[i].callees;
                for (k, &s) in forms[i].names.iter().enumerate() {
                    let (c_ok, c_numbers, c_closure) = match index.get(&Unit::Func(s)) {
                        Some(&j) => (ok[j], numbers[j], closure[j]),
                        None => match &st.units[&Unit::Func(s)].code {
                            Some(c) => (true, c.numbers, c.closure),
                            None => (false, false, 0),
                        },
                    };
                    if ok[i] && !c_ok {
                        ok[i] = false;
                        changed = true;
                    }
                    // A unit's own graph is what its code calls.
                    if numbers[i] && !c_numbers && k < callees {
                        numbers[i] = false;
                        changed = true;
                    }
                    if closure[i] < c_closure {
                        closure[i] = c_closure;
                        changed = true;
                    }
                }
            }
        }
        for i in 0..n {
            if ok[i] && typed::stack_size(closure[i]).is_none() {
                ok[i] = false;
            }
        }
        // A function whose graph does not fit makes its callers not fit.
        let mut changed = true;
        while changed {
            changed = false;
            for i in 0..n {
                if ok[i]
                    && forms[i]
                        .names
                        .iter()
                        .any(|&s| match index.get(&Unit::Func(s)) {
                            Some(&j) => !ok[j],
                            None => st.units[&Unit::Func(s)].code.is_none(),
                        })
                {
                    ok[i] = false;
                    changed = true;
                }
            }
        }
        // Whether each function's own graph holds only numbers, for the entries a call
        // counts; and the outside functions the batch calls.
        let numbers_of = |s: SymbolId| -> bool {
            match index.get(&Unit::Func(s)) {
                Some(&j) => numbers[j],
                None => st.units[&Unit::Func(s)]
                    .code
                    .as_ref()
                    .is_some_and(|c| c.numbers),
            }
        };
        let mut good: Vec<Prepared> = Vec::new();
        let mut good_at: Vec<usize> = Vec::new();
        for i in 0..n {
            if !ok[i] {
                continue;
            }
            let mut p = prepared[i].take().expect("a unit that fits is prepared");
            // For tests, `numbers[i]` is of the lines' graph: the lines hold only
            // numbers, and so does every function they call.
            p.set_numbers(numbers[i], &|s| copies.owner(s).is_none() && numbers_of(s));
            good.push(p);
            good_at.push(i);
        }
        let mut outside: HashMap<SymbolId, u64> = HashMap::new();
        let mut number_set: HashSet<SymbolId> = HashSet::new();
        for &i in &good_at {
            for &s in &forms[i].names {
                if numbers_of(s) {
                    number_set.insert(s);
                }
                if !index.contains_key(&Unit::Func(s)) {
                    let c = st.units[&Unit::Func(s)].code.as_ref();
                    outside.insert(s, c.expect("a unit that fits names code").address);
                }
            }
            if let Unit::Func(s) = forms[i].unit
                && numbers[i]
            {
                number_set.insert(s);
            }
        }
        // The named functions whose value entry this batch makes.
        let mut named: Vec<SymbolId> = Vec::new();
        for p in &good {
            for &s in p.named() {
                if !st.named.contains_key(&s) && !named.contains(&s) {
                    named.push(s);
                }
            }
        }
        let named_funcs: Vec<(SymbolId, &Func)> =
            named.iter().map(|&s| (s, typed_form(ws, s))).collect();
        st.lends |= good.iter().any(typed::spawns);
        let id = self
            .ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let generated = (!good.is_empty())
            .then(|| {
                let audit = ws.audits_proofs();
                typed::generate(
                    id,
                    &good,
                    &number_set,
                    &outside,
                    &named_funcs,
                    audit,
                    st.lends,
                    ws.threads,
                )
            })
            .flatten();
        let mapped = generated.and_then(|g| Some((ExecMem::linked(&g.words, &g.far)?, g)));
        let Some((mem, mut g)) = mapped else {
            // No code for any of them: no executable memory, or a branch too far.
            let mut ids = self.ids.lock().unwrap_or_else(PoisonError::into_inner);
            ids.free.push(id);
            drop(ids);
            for f in forms {
                add_entry(st, f.unit, None, f.names);
            }
            return;
        };
        for site in &mut g.sites {
            let frames = site.around.iter_mut().map(|(func, _)| func);
            for func in std::iter::once(&mut site.func).chain(frames) {
                if let Some(original) = copies.owner(*func) {
                    *func = original;
                }
            }
        }
        if !g.dumped.is_empty() {
            typed::write_dump(&g, mem.address(0) as u64);
        }
        let calls_into: Vec<Arc<Batch>> = {
            let mut ids: Vec<BatchId> = Vec::new();
            for &i in &good_at {
                for &s in &forms[i].names {
                    if !index.contains_key(&Unit::Func(s)) {
                        let b = st.units[&Unit::Func(s)].code.as_ref().unwrap().batch;
                        if !ids.contains(&b) {
                            ids.push(b);
                        }
                    }
                }
            }
            ids.iter()
                .map(|&b| {
                    st.slots[b as usize]
                        .as_ref()
                        .expect("a unit's batch is held")
                        .batch
                        .clone()
                })
                .collect()
        };
        let batch = Arc::new(Batch {
            id,
            mem,
            sites: g.sites,
            values: g.values,
            positions: g.positions,
            parts: g.parts,
            _calls_into: calls_into,
            ids: self.ids.clone(),
        });
        self.code_batches.fetch_add(1, Ordering::Relaxed);
        let slot_at = id as usize;
        if st.slots.len() <= slot_at {
            st.slots.resize_with(slot_at + 1, || None);
        }
        st.slots[slot_at] = Some(Slot {
            batch: batch.clone(),
            items: 0,
            bytes: 0,
        });
        st.made.push(Arc::downgrade(&batch));
        let address = |w: usize| batch.address(w);
        // The value entries of named functions.
        for (&s, &(word, words)) in named.iter().zip(&g.named) {
            st.targets.set_named(s, address(word));
            st.named.insert(
                s,
                Named {
                    batch: id,
                    bytes: CODE_UNIT_BYTES * words,
                },
            );
            hold(&mut st.slots, id, CODE_UNIT_BYTES * words);
        }
        let mut good_index = 0;
        let mut fresh: Vec<(Unit, Option<UnitCode>, Vec<SymbolId>)> = Vec::new();
        for (i, f) in forms.into_iter().enumerate() {
            if !ok[i] {
                fresh.push((f.unit, None, f.names));
                continue;
            }
            let p = &good[good_index];
            let out = &g.units[good_index];
            good_index += 1;
            let code = match f.unit {
                Unit::Func(s) => {
                    self.functions_compiled.fetch_add(1, Ordering::Relaxed);
                    let lambdas: Arc<[u64]> = (0..p.lambdas())
                        .map(|k| out.entries.get(&(s, Some(k))).map_or(0, |&w| address(w)))
                        .collect();
                    st.targets
                        .set_lambdas(s, (!lambdas.is_empty()).then_some(lambdas));
                    UnitCode {
                        batch: id,
                        address: address(out.starts[&(s, None)]),
                        lines: Box::new([]),
                        frame: p.frame(),
                        closure: closure[i],
                        numbers: numbers[i],
                        bytes: CODE_UNIT_BYTES * out.words,
                    }
                }
                Unit::Tests(s) => {
                    let first = p.first_line_lambda();
                    let lambdas: Arc<[u64]> = (first..first + p.lambdas())
                        .map(|k| out.entries.get(&(s, Some(k))).map_or(0, |&w| address(w)))
                        .collect();
                    st.targets
                        .set_lines(s, (!lambdas.is_empty()).then_some((first, lambdas)));
                    let lines = (0..f.lines)
                        .map(|k| address(out.starts[&p.line_key(k)]))
                        .collect();
                    UnitCode {
                        batch: id,
                        address: 0,
                        lines,
                        frame: 0,
                        closure: closure[i],
                        numbers: numbers[i],
                        bytes: CODE_UNIT_BYTES * out.words,
                    }
                }
            };
            hold(&mut st.slots, id, code.bytes);
            fresh.push((f.unit, Some(code), f.names));
        }
        for (unit, code, names) in fresh {
            add_entry(st, unit, code, names);
        }
        st.tables = None;
    }
}

/// Adds the unit to the store, with what it was decided from.
fn add_entry(st: &mut State, unit: Unit, code: Option<UnitCode>, names: Vec<SymbolId>) {
    for &n in &names {
        st.callers.entry(n).or_default().insert(unit);
    }
    let names = names.into_boxed_slice();
    st.units.insert(unit, Entry { code, names });
}

/// Counts `bytes` more of batch `id` as in use.
fn hold(slots: &mut [Option<Slot>], id: BatchId, bytes: usize) {
    let s = slots[id as usize].as_mut().expect("the batch is held");
    s.items += 1;
    s.bytes += bytes;
}

/// Counts `bytes` of batch `id` as no longer in use, and lets the batch go when nothing
/// of it is left.
fn release(slots: &mut [Option<Slot>], id: BatchId, bytes: usize) {
    let slot = &mut slots[id as usize];
    let s = slot.as_mut().expect("the batch is held");
    s.items -= 1;
    s.bytes -= bytes;
    if s.items == 0 {
        *slot = None;
    }
}

/// The tables of the store's current state, made now after a change.
fn publish(st: &mut State) -> Arc<Tables> {
    if let Some(t) = &st.tables {
        return t.clone();
    }
    let tables = Arc::new(Tables {
        batches: st
            .slots
            .iter()
            .map(|s| s.as_ref().map(|s| s.batch.clone()))
            .collect(),
        targets: st.targets.clone(),
    });
    st.tables = Some(tables.clone());
    tables
}

fn entry_of(code: &UnitCode, tables: &Arc<Tables>, line: Option<u32>) -> Option<EntryCode> {
    let address = match line {
        None => code.address,
        Some(k) => code.lines[k as usize],
    };
    Some(EntryCode {
        tables: tables.clone(),
        batch: tables.batches[code.batch as usize]
            .clone()
            .expect("a unit's batch is held"),
        address,
        stack_size: typed::stack_size(code.closure).expect("a unit with code fits the stack"),
    })
}

/// The forms of `unit` and the functions it names.
fn forms_of(ws: &Workspace, unit: Unit) -> Forms<'_> {
    match unit {
        Unit::Func(s) => {
            let f = typed_form(ws, s);
            Forms {
                unit,
                items: typed::function_items(f),
                names: names(&f.callees),
                callees: names(&f.callees).len(),
                lines: 0,
            }
        }
        Unit::Tests(s) => {
            let t = match ws.tests(s) {
                Ok(t) => t,
                Err(reason) => panic!("symbol {s} has no typed forms of its tests: {reason}"),
            };
            let parts: Vec<&Func> = t.parts().collect();
            // The function values written in the lines count entries as the definition
            // does, so the lines' unit names it.
            let mut names = names(&t.callees);
            let callees = names.len();
            if !names.contains(&s) {
                names.push(s);
            }
            Forms {
                unit,
                items: typed::tests_items(&t.owner, t.first_line_lambda, &parts),
                names,
                callees,
                lines: parts.len(),
            }
        }
    }
}

fn typed_form(ws: &Workspace, id: SymbolId) -> &Func {
    match ws.typed(id) {
        Ok(f) => f,
        Err(reason) => panic!("symbol {id} has no typed form: {reason}"),
    }
}

/// The symbols of `callees`, each once.
fn names(callees: &[crate::tir::Callee]) -> Vec<SymbolId> {
    let mut out: Vec<SymbolId> = Vec::with_capacity(callees.len());
    for c in callees {
        if !out.contains(&c.symbol) {
            out.push(c.symbol);
        }
    }
    out
}

/// The code of one graph as a batch of its own, with its own tables (`TypedCode`): the
/// value entries of each function's function values and of the named functions, by word.
pub(super) fn single_batch(
    g: typed::Generated,
    lambdas: &[(SymbolId, Vec<Option<usize>>)],
    named: &[(SymbolId, usize)],
) -> Option<(Arc<Tables>, Arc<Batch>)> {
    let mem = ExecMem::linked(&g.words, &g.far)?;
    let ids = Arc::new(Mutex::new(Ids::default()));
    let id = ids.lock().unwrap_or_else(PoisonError::into_inner).take();
    let batch = Arc::new(Batch {
        id,
        mem,
        sites: g.sites,
        values: g.values,
        positions: g.positions,
        parts: g.parts,
        _calls_into: Vec::new(),
        ids,
    });
    let mut targets = Targets::default();
    for &(s, w) in named {
        targets.set_named(s, batch.address(w));
    }
    for (s, entries) in lambdas {
        let all: Arc<[u64]> = entries
            .iter()
            .map(|w| w.map_or(0, |w| batch.address(w)))
            .collect();
        targets.set_lambdas(*s, Some(all));
    }
    let tables = Arc::new(Tables {
        batches: vec![Some(batch.clone())],
        targets,
    });
    Some((tables, batch))
}

impl EntryCode {
    pub(super) fn new(
        tables: Arc<Tables>,
        batch: Arc<Batch>,
        address: u64,
        stack_size: usize,
    ) -> EntryCode {
        EntryCode {
            tables,
            batch,
            address,
            stack_size,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::host::LiveHost;
    use crate::native::mem::tests::keep_veneers;
    use crate::store::Workspace;
    use crate::value::Value;
    use crate::vm::{self, Limits, Native};

    /// `warm` makes the code of `make_adder`, `deep`, `spin`, and `inc`; `fresh`, in a
    /// later batch, calls them, calls a function value made by old code, names an old
    /// function as a value, and stops four calls deep in old code.
    const ACROSS: &str = "module t

function make_adder(k: I64) -> fn(I64) -> I64 {
  return fn(x: I64) -> I64 { return x + k }
}

function deep(n: I64) -> I64 {
  if n == 0 {
    return 10 / n
  }
  return deep(n - 1) + 1
}

function spin(n: I64) -> I64 {
  var s = 0
  var i = 0
  while i < n {
    s = s + i
    i = i + 1
  }
  return s
}

function inc(x: I64) -> I64 {
  return x + 1
}

function warm(n: I64) -> I64 {
  const f = make_adder(n)
  if n > 100 {
    return deep(n)
  }
  return f(spin(n)) + inc(n)
}

function fresh(n: I64) -> I64 {
  const add = make_adder(n)
  const g = inc
  const a = add(spin(n)) + g(n)
  if n > 2 {
    return a + deep(n)
  }
  return a
}
";

    fn run(ws: &Workspace, name: &str, n: i64, native: Native) -> String {
        let entry = ws.lookup("t", name).unwrap();
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: None,
            native,
            tasks: 1,
        };
        match vm::run(ws, entry, vec![Value::Int(n)], &mut host, limits) {
            Ok(v) => format!("{v:?}"),
            Err(trap) => format!("{} at {:?}", trap.message, trap.frames),
        }
    }

    #[test]
    fn a_call_between_batches_runs_the_same_through_its_veneer_and_as_a_direct_bl() {
        for veneers in [false, true] {
            let _keep = veneers.then(keep_veneers);
            let (ws, _) = Workspace::build(vec![("t.rift".into(), ACROSS.into())], 1);
            assert!(ws.errors().is_empty(), "{:?}", ws.errors());
            assert_eq!(run(&ws, "warm", 2, Native::Typed), "Int(6)");
            for n in [1, 2, 3, 4] {
                let want = run(&ws, "fresh", n, Native::Off);
                assert_eq!(run(&ws, "fresh", n, Native::Typed), want, "{n} {veneers}");
            }
            let stop = run(&ws, "fresh", 3, Native::Typed);
            assert!(stop.starts_with("division by zero"), "{stop}");
            assert_eq!((ws.functions_compiled(), ws.code_batches()), (6, 2));
        }
    }

    /// Every kind of thing that code of one part names in another, or in its own tables:
    /// calls both ways and in a cycle, a proved call, function values and named functions,
    /// constants, record updates, and sites of stops with frames in several functions.
    #[cfg(target_arch = "aarch64")]
    const PARTS: &str = "module t

type Pair = record { a: I64, b: Text, c: I64 }

function half(n: I64) -> I64
  requires n >= 0
{
  return n / 2
}

function even(n: I64) -> Bool {
  if n <= 0 {
    return n == 0
  }
  return odd(n - 1)
}

function odd(n: I64) -> Bool {
  if n <= 0 {
    return false
  }
  return even(n - 1)
}

function turned(p: Pair, n: I64) -> Pair {
  return Pair { ..p, a: p.c + n, c: p.a }
}

function named(p: Pair) -> Pair {
  return Pair { ..p, b: \"<\" + p.b + \">\" }
}

function deep(n: I64) -> I64 {
  if n <= 0 {
    return 10 / n
  }
  return deep(n - 1) + 1
}

function twice(f: fn(I64) -> I64, x: I64) -> I64 {
  return f(f(x))
}

function main(n: I64) -> Text {
  var p = Pair { a: 1, b: \"one\", c: 2 }
  var i = 0
  while i < 5 {
    p = named(turned(p, i))
    i = i + 1
  }
  if n > 3 {
    return text_of_int(deep(n))
  }
  const add = fn(x: I64) -> I64 { return x + n }
  const k = twice(add, 5) + twice(half, 20)
  return if even(k) { p.b + text_of_int(half(100)) } else { \"odd \" + text_of_int(p.a) }
}
";

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn a_batch_made_in_many_parts_runs_the_same_on_any_number_of_threads() {
        let _small = crate::native::typed::tests::small_parts();
        for threads in [1, 8] {
            let (ws, _) = Workspace::build(vec![("t.rift".into(), PARTS.into())], threads);
            assert!(ws.errors().is_empty(), "{:?}", ws.errors());
            for n in [0, 1, 2, 3, 4, 7] {
                let want = run(&ws, "main", n, Native::Off);
                assert_eq!(run(&ws, "main", n, Native::Typed), want, "{n} {threads}");
            }
            let stop = run(&ws, "main", 4, Native::Typed);
            assert!(stop.starts_with("division by zero"), "{stop}");
            let st = ws.code_store().state.read().unwrap();
            let batch = &st.slots[0].as_ref().unwrap().batch;
            assert!(batch.parts.len() > 6, "{} parts", batch.parts.len());
            assert!(batch.sites.len() > batch.parts.len());
        }
    }
}
