//! The workspace holds every definition, its check results, and a reverse dependency
//! index. A body edit re-checks one body. A signature edit re-checks the bodies that
//! use the signature, and only if the resolved signature actually changed.
//!
//! Definitions are identified by a stable `SymbolId`. Renaming a definition keeps its id.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::ast::{BinOp, Def, DefKind, ExprId, ExprKind, FnDef, Ident, Shape, UnOp};
use crate::check::{
    self, Annotations, BodyOut, Deps, Env, Header, Iface, IfaceOut, IntKind, ModuleId, Modules,
    Refs, Scope, SymbolId, Ty,
};
use crate::compile::{CallKind, ChannelOp, Chunk, Options, compile, compile_law};
use crate::diag::{Diag, Edit, Repair, is_error, is_lint};
use crate::exhaust::DefBudget;
use crate::r#gen::{Generator, int_bounds, int_in_range};
use crate::host::Host;
use crate::lexer::Fnv;
use crate::native;
use crate::par::{
    self, par_chunks_mut, par_map, par_map_chunks, par_map_slow, par_zip2_mut, threads_for_source,
};
use crate::parser::{
    ParsedDef, ParserScratch, Preamble, parse_def, parse_def_with, parse_preamble,
    parse_preamble_with, split_file,
};
use crate::span::{Span, count_newlines, line_col};
use crate::synth::Rng;
use crate::tasks::TaskId;
use crate::tir;
use crate::value::Value;
use crate::vm::{self, Limits};

pub type FileId = u32;

pub const PRELUDE_PATH: &str = "<prelude>";
pub const STD_PATH_PREFIX: &str = "<std>/";

/// Origin of a file in a `Workspace`.
/// Compiler ownership is tracked explicitly here rather than inferred from path spelling,
/// so a disk or package file whose relative path happens to begin with `<std>/` is never
/// misclassified as compiler-owned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    User,
    Prelude,
    Std,
}

/// Virtual path of an embedded built-in standard library module in a `Workspace`.
pub fn std_module_path(name: &str) -> String {
    format!("{STD_PATH_PREFIX}{name}.rift")
}

/// The hash of a program: each file's path relative to the project root and its
/// text, in path order. It does not depend on where the project is on disk, how
/// the command line spelled its path, or the order the files were read in.
///
/// Callers pass the project's files only. The built-in prelude is not part of the
/// hash: a change to the compiler must not make a project's recorded traces stale.
/// The trace header records the compiler version separately.
pub fn hash_program<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    use std::hash::Hasher;
    let mut files: Vec<(&str, &str)> = files.into_iter().collect();
    files.sort_by_key(|&(path, _)| path);
    let mut h = Fnv::new();
    for (path, text) in files {
        h.write(path.as_bytes());
        h.write(&[0]);
        h.write(text.as_bytes());
        h.write(&[0]);
    }
    format!("{:016x}", h.finish())
}

pub struct FileEntry {
    pub path: String,
    pub kind: FileKind,
    pub preamble_text: String,
    pub preamble: Preamble,
    pub preamble_diags: Vec<Diag>,
    pub module: Option<ModuleId>,
    pub imports: Vec<Box<str>>,
    /// Definitions in file order.
    pub chunks: Vec<SymbolId>,
    /// Cached `LNT005` unused-import lints, cleared whenever any definition in this file changes.
    pub(crate) import_lints: OnceLock<Vec<Diag>>,
}

#[derive(Default)]
pub struct DefEntry {
    pub file: FileId,
    pub text: String,
    pub parsed: Option<Def>,
    pub parse_diags: Vec<Diag>,
    /// Where the definition's name is, for duplicate-name errors.
    pub name_span: Span,
    /// Duplicate-name errors from registration.
    pub reg_diags: Vec<Diag>,
    pub iface_diags: Vec<Diag>,
    pub body_diags: Vec<Diag>,
    pub iface_deps: Deps,
    pub body_deps: Deps,
    /// What the body check resolved, for the bytecode compiler.
    pub ann: Option<Arc<Annotations>>,
    /// Where the signature and the body name other definitions.
    pub iface_refs: Refs,
    pub body_refs: Refs,
    /// Modules the signature and the body name as qualifiers.
    pub iface_modules: Vec<Box<str>>,
    pub body_modules: Vec<Box<str>>,
    /// What the definition's examples, or the law, found the last time they ran.
    pub results: Option<TestResults>,
    /// The results before those, so that undoing a change does not run the examples or
    /// the law again.
    results_before: Option<TestResults>,
    /// The sites of the body (`crate::stops`), as of the last `prove_stops`.
    pub stops: Option<StopResults>,
    /// The sites before those, so that undoing a change decides nothing again.
    stops_before: Option<StopResults>,
    /// The exhaustiveness work the last check of the body did; see `Workspace::match_work`.
    match_work: DefBudget,
}

/// Entry ids from this one up run a part of an example, or a `requires` line of a law,
/// during `run_examples`; see `Workspace::example_entries`. Definition ids stay below it.
const EXAMPLE_IDS: SymbolId = 1 << 31;

/// The part of an entry in `Workspace::example_entries` that runs a law's body.
const LAW_BODY: u8 = 3;

/// How many steps one example may take.
pub const EXAMPLE_STEPS: u64 = 1_000_000;

/// How many call frames the diagnostic of a stopped example or law lists.
const EXAMPLE_FRAMES: usize = 8;

/// How many characters of each value a failed example or law reports.
const EXAMPLE_VALUE_CHARS: usize = 200;

/// How many cases a law with parameters runs. Case `i` has inputs of size `i / 10`.
pub const LAW_CASES: usize = 200;

/// How many steps each `requires` line and the body may take in one case of a law.
pub const LAW_CASE_STEPS: u64 = 100_000;

/// How many steps all the cases of one law may take together. A law that reaches this
/// ends with the cases run so far.
pub const LAW_STEPS: u64 = 4_000_000;

/// The steps that the examples of one function, or the cases of one law, may take as
/// bytecode before machine code runs them (`Workspace::run_quickly`).
const QUICK_STEPS: u64 = 10_000;

/// A law whose `requires` lets fewer cases than this through gets LAW006.
const LAW_MIN_CASES: usize = 20;

/// What `Workspace::stops_key` keeps while it makes the keys of one `prove_stops`: the
/// hash of each definition's text, and per definition that hash with the sum of the
/// hashes of what it names, or `None` while it or one of those has an error.
#[derive(Default)]
struct StopParts {
    texts: HashMap<SymbolId, u64>,
    named: HashMap<SymbolId, Option<(u64, u64)>>,
}

/// The sites of a function's or a law's body, each with its verdict.
#[derive(Clone, Debug, PartialEq)]
pub struct StopResults {
    /// The hash of the texts the sites were decided from; see `Workspace::stops_key`.
    key: u64,
    pub sites: Vec<crate::stops::Site>,
    /// Whether the engine reached its bound on work in the definition.
    pub gave_up: bool,
}

/// What the typed form of a definition reads of its sites (plan 097): the proved sites
/// its flags come from, and, in a workspace that audits proofs, every site, for the
/// report of a stop at a proved one (`crate::stops::audit`).
#[derive(Debug, Default)]
pub struct Analysed {
    pub proofs: tir::Proofs,
    pub sites: Vec<crate::stops::Site>,
}

/// What running a function's examples, or a law, found.
#[derive(Clone, Debug, PartialEq)]
pub struct TestResults {
    /// The hash of the definitions the run could reach; see `Workspace::example_key`.
    key: u64,
    pub found: Found,
}

/// The tests of one definition that a check runs: the `n` examples of a function, or a
/// law with `n` `requires` lines.
#[derive(Clone, Copy)]
struct TestRun {
    id: SymbolId,
    /// What the results are kept under (`TestResults::key`).
    key: u64,
    /// The entry ids of the parts start at `EXAMPLE_IDS + first`.
    first: usize,
    n: usize,
    law: bool,
}

/// What `Workspace::run_examples` has to do: the tests to run, and the definitions whose
/// results changed without a run.
struct TestsToRun {
    runs: Vec<TestRun>,
    changed: Vec<SymbolId>,
}

/// What `Workspace::prove_stops` has to do: the definitions to decide the sites of, each
/// with what they are kept under (`StopResults::key`), and the definitions whose sites
/// changed without deciding them again.
struct StopsToDecide {
    todo: Vec<(SymbolId, u64)>,
    changed: Vec<SymbolId>,
}

impl TestRun {
    /// The entry id of part `part` of example `i`.
    fn example(&self, i: usize, part: usize) -> SymbolId {
        EXAMPLE_IDS + (self.first + 3 * i + part) as SymbolId
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    /// How many examples ran, and the ones that failed.
    Examples {
        run: usize,
        failures: Vec<ExampleFailure>,
    },
    /// The first failure of a law, or `None` when it held for every case run.
    Law(Option<LawFailure>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LawFailure {
    /// The body returned false.
    False(LawCase),
    /// A run-time error or the step limit of a case stopped it: the message and the
    /// call stack, innermost first.
    Stopped(LawCase, String, Vec<Frame>),
    /// `requires` rejected this many inputs of the cases run.
    Rejected { rejected: usize, cases: usize },
}

/// One case of a law.
#[derive(Clone, Debug, PartialEq)]
pub struct LawCase {
    /// The case, counting from 1, and the number of cases the law has.
    pub number: usize,
    pub of: usize,
    /// Each parameter with its value as Rift writes it: `n: -5`.
    pub inputs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExampleFailure {
    /// Which example, counting from 0.
    pub index: usize,
    pub outcome: ExampleOutcome,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExampleOutcome {
    /// The condition is false. For a comparison of numbers, `Bool`s, or `Text`, the two
    /// sides as Rift writes them.
    False(Option<(String, String)>),
    /// A run-time error or the step limit stopped the example: the message and the call
    /// stack, innermost first, without the example itself.
    Stopped(String, Vec<Frame>),
}

/// One call frame of a stopped example or law: the definition as `module.name` and the
/// place in its text.
///
/// The definition is kept by name, not by id. Results are kept while the texts they
/// were found from are the same (`Workspace::example_key`), and in that time a
/// definition can be removed and written again, or move among the others of its file:
/// it then has another id or another line, and the same name and text. The name is
/// looked up, and the line found, when the diagnostic is made (`frame_note`).
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub name: String,
    pub span: Span,
}

/// The host examples and laws run with. The checker lets neither use an effect; this
/// host refuses every effect in case one is asked for anyway. It holds what is running:
/// "an example" or "a law".
/// The host of examples and laws, which refuses every effect: what runs (`"an example"`)
/// and whether it refused one, which ends the run (`Host::ended`). The checker keeps
/// effects out of examples and laws, so a refusal is a checker bug.
struct NoEffects(&'static str, bool);

impl Host for NoEffects {
    fn effect(&mut self, _: &TaskId, name: &str, _: &[Value]) -> Result<Value, String> {
        self.1 = true;
        Err(format!("{} cannot use effects; it called `{name}`", self.0))
    }

    fn ended(&self) -> bool {
        self.1
    }
}

/// A text literal for `s`, with the escapes Rift reads.
fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What definitions were before a transaction changed them. A definition is listed if it
/// was re-checked, including callers whose text did not change but whose names now
/// resolve to other definitions.
#[derive(Debug, Default)]
pub struct Recording {
    /// The body references each re-checked definition had before.
    pub body_refs: HashMap<SymbolId, Refs>,
    /// Whether each definition whose signature was re-resolved was an old version before.
    pub was_old: HashMap<SymbolId, bool>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BuildTimings {
    pub split_parse: Duration,
    pub register: Duration,
    pub ifaces: Duration,
    pub bodies: Duration,
    pub index: Duration,
}

impl BuildTimings {
    pub fn total(&self) -> Duration {
        self.split_parse + self.register + self.ifaces + self.bodies + self.index
    }
}

/// What an edit re-checked.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EditStats {
    pub ifaces_resolved: usize,
    pub bodies_checked: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Iface,
    Body,
}

/// Compact ordered set of `SymbolId`s: inline sorted `Vec` up to `ID_SET_SMALL` items
/// (avoiding a `BTreeSet` heap node for the vast majority of symbols with few dependents),
/// promoted to a `BTreeSet` past that so high-fan-in symbols stay O(log n) on removal.
const ID_SET_SMALL: usize = 64;

#[derive(Clone, Debug)]
enum IdSet {
    Small(Vec<SymbolId>),
    Large(BTreeSet<SymbolId>),
}

impl Default for IdSet {
    fn default() -> Self {
        IdSet::Small(Vec::new())
    }
}

enum IdSetIter<'a> {
    Small(std::slice::Iter<'a, SymbolId>),
    Large(std::collections::btree_set::Iter<'a, SymbolId>),
}

impl<'a> Iterator for IdSetIter<'a> {
    type Item = &'a SymbolId;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            IdSetIter::Small(it) => it.next(),
            IdSetIter::Large(it) => it.next(),
        }
    }
}

impl IdSet {
    fn is_empty(&self) -> bool {
        match self {
            IdSet::Small(v) => v.is_empty(),
            IdSet::Large(s) => s.is_empty(),
        }
    }

    fn iter(&self) -> IdSetIter<'_> {
        match self {
            IdSet::Small(v) => IdSetIter::Small(v.iter()),
            IdSet::Large(s) => IdSetIter::Large(s.iter()),
        }
    }

    fn insert(&mut self, id: SymbolId) {
        match self {
            IdSet::Small(v) => {
                if let Err(at) = v.binary_search(&id) {
                    v.insert(at, id);
                    if v.len() > ID_SET_SMALL {
                        let set: BTreeSet<SymbolId> = v.drain(..).collect();
                        *self = IdSet::Large(set);
                    }
                }
            }
            IdSet::Large(s) => {
                s.insert(id);
            }
        }
    }

    /// Cold-build insert when ids arrive in non-decreasing order.
    fn insert_ascending(&mut self, id: SymbolId) {
        match self {
            IdSet::Small(v) => {
                debug_assert!(v.last().is_none_or(|&last| last <= id));
                if v.last() == Some(&id) {
                    return;
                }
                v.push(id);
                if v.len() > ID_SET_SMALL {
                    let set: BTreeSet<SymbolId> = v.drain(..).collect();
                    *self = IdSet::Large(set);
                }
            }
            IdSet::Large(s) => {
                s.insert(id);
            }
        }
    }

    fn remove(&mut self, id: &SymbolId) {
        match self {
            IdSet::Small(v) => {
                if let Ok(at) = v.binary_search(id) {
                    v.remove(at);
                }
            }
            IdSet::Large(s) => {
                s.remove(id);
            }
        }
    }
}

type LazySlot<T> = OnceLock<Box<Result<T, String>>>;

pub struct Workspace {
    pub files: Vec<FileEntry>,
    /// Indexed by `SymbolId`. `None` marks a removed definition; ids are never reused.
    pub defs: Vec<Option<DefEntry>>,
    pub headers: Vec<Option<Header>>,
    pub ifaces: Vec<Option<Iface>>,
    pub modules: Modules,
    pub prelude: Option<ModuleId>,
    /// Definitions whose signature names this symbol.
    iface_dependents: Vec<IdSet>,
    /// Definitions whose body uses this symbol.
    body_dependents: Vec<IdSet>,
    /// Definitions that share a `(module, name)` with at least one other definition
    /// (plus transient entries between `claim`/`unclaim` and `reconcile`). A name with a
    /// single claimant lives only in `modules.items`.
    claims: HashMap<NameKey, Vec<SymbolId>>,
    /// Signatures that looked for a name that did not exist.
    missing_iface: HashMap<NameKey, BTreeSet<SymbolId>>,
    /// Bodies that looked for a name that did not exist.
    missing_body: HashMap<NameKey, BTreeSet<SymbolId>>,
    /// Bodies that looked for a name in every module, for the note about another module
    /// defining it. Only bodies reach that note, so there is no signature twin.
    anywhere_body: HashMap<Box<str>, BTreeSet<SymbolId>>,
    /// Signatures whose suggestions searched the names of each module.
    name_sets_iface: HashMap<ModuleId, BTreeSet<SymbolId>>,
    /// Bodies whose suggestions searched the names of each module.
    name_sets_body: HashMap<ModuleId, BTreeSet<SymbolId>>,
    /// Bytecode per definition, compiled on first use and dropped when the body is
    /// checked again. Allocated lazily on first run so cold checks pay nothing.
    code: OnceLock<Vec<OnceLock<Arc<Chunk>>>>,
    /// Resolved `vm::Extern` kind per definition, shared across all tasks of a run
    /// (avoiding per-task lookup vectors on idle connections).
    extern_kinds: OnceLock<Vec<OnceLock<crate::vm::Extern>>>,
    /// The typed form per definition (`tir::finish`), built on first use and dropped with
    /// the bytecode, or when an answer of `lending` it follows is dropped. `Err` for a
    /// definition that is not a checked function with a body. Boxed so an empty cell is
    /// small during cold builds. Allocated lazily on first run.
    typed: OnceLock<Vec<LazySlot<tir::Func>>>,
    /// The sites the typed form of each definition was made from (`analysed`), decided
    /// the first time the form is made and dropped with it. Allocated lazily on first run.
    analysed: OnceLock<Vec<OnceLock<Box<Analysed>>>>,
    /// The sites of each definition that `prove_stops` decides, while it does: decided once,
    /// by its threads or by a typed form that needs them first (`decide_stops_of`). Empty
    /// at any other time.
    deciding: HashMap<SymbolId, OnceLock<Option<crate::stops::Analysis>>>,
    /// Whether runs keep every check and report a stop at a proved site as a defect of
    /// Rift (`rift run --audit-proofs`, `audit_proofs`).
    audit: bool,
    /// See `process_ends_with`.
    last_entry: Option<SymbolId>,
    /// The functions of `tir::ending` for `last_entry`.
    #[cfg(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    last_functions: OnceLock<BTreeSet<SymbolId>>,
    /// How each definition's forms use their parameters (`tir::param_uses`), found the
    /// first time an answer of `lending` needs it, and dropped with the bytecode.
    /// Allocated lazily on first run.
    uses: OnceLock<Vec<LazySlot<tir::Uses>>>,
    /// The form `tir::lower_body` built for `uses`, until `typed` takes it, so a
    /// definition is lowered once. Allocated lazily on first run.
    bodies: OnceLock<Vec<Mutex<Option<Box<tir::Func>>>>>,
    /// Which parameters each definition's forms borrow, decided from `uses` (plan 068).
    /// `drop_code` drops what depended on the uses it drops, and the typed forms that
    /// followed those answers.
    lending: tir::Lending,
    /// The typed forms of each definition's `example` lines or law's `requires` lines
    /// (`tir::lower_tests`), built the first time its tests run in the `tir` or `typed`
    /// mode and dropped with the typed form. Allocated lazily on first run.
    tests: OnceLock<Vec<LazySlot<tir::Tests>>>,
    /// What runs decided from the typed forms about each function's call graph.
    /// `drop_code` drops what depended on a typed form it drops.
    answers: tir::Answers,
    /// The code of the typed interpreter of every function and every definition's tests
    /// that a run needed, each translated once. `drop_code` drops the code of a typed
    /// form it drops and of everything that names it.
    programs: tir::run::Programs,
    /// The machine code of every function and every definition's tests that a run
    /// needed, each generated once. `drop_code` drops the code of a typed form it drops
    /// and of everything that names it.
    machine: native::CodeStore,
    /// The machine code of the tests that the quick way leaves (`run_tests`) and of what
    /// they reach, kept apart from `machine` because it is plain
    /// (`native::CodeStore::plain`): a run of the program gets code of its own.
    tests_machine: native::CodeStore,
    /// How many times a definition's bytecode was compiled (`shared_chunk`).
    chunk_builds: AtomicU64,
    /// The steps the cases of every law run so far took (`run_law`).
    law_steps: AtomicU64,
    /// Definitions that have at least one diagnostic, so finding errors does not scan
    /// every definition.
    with_diags: std::collections::BTreeSet<SymbolId>,
    /// Cached `(example_counts, law_counts)` invalidated whenever test results change.
    test_counts: OnceLock<((usize, usize), (usize, usize))>,
    /// While a transaction runs, what each definition was before its first change.
    recording: Option<Recording>,
    /// Definitions whose text, names, or diagnostics may have changed since examples and
    /// laws last ran, or `all_examples_dirty` when every definition is dirty (cold build).
    examples_dirty: BTreeSet<SymbolId>,
    all_examples_dirty: bool,
    /// Definitions whose diagnostics changed since the last `prove_stops`, or
    /// `all_stops_dirty` when every definition is dirty (cold build).
    stops_dirty: BTreeSet<SymbolId>,
    all_stops_dirty: bool,
    /// Definitions whose checked body contains at least one `lemma` statement.
    /// Kept small (empty in most workspaces) so `prove_stops` can re-check their
    /// transitive lemma hash keys on edits without scanning the workspace.
    lemma_users: BTreeSet<SymbolId>,
    /// How many definitions `prove_stops` has decided the sites of.
    stops_decided: u64,
    /// How many definitions `analysed` decided because no sites were kept for them.
    stops_decided_for_code: AtomicU64,
    /// Whether every open site is a diagnostic (`STP001`): `rift check --deny-open`.
    pub deny_open: bool,
    /// Whether `prove_stops` decides the sites of the prelude's own code too. A check
    /// from the command line shows none of them and leaves them out.
    pub stops_of_prelude: bool,
    /// Embedded standard-library (`FileKind::Std`) definitions transitively reachable from
    /// any strict user root (`deny_open` or a `proved` file), as of the last `prove_stops`.
    strict_reachable_std: HashSet<SymbolId>,
    /// During `run_examples`, what each entry id from `EXAMPLE_IDS` runs: the function,
    /// the example, and 0 for the condition, 1 and 2 for the sides of a comparison. For
    /// a law: the law, the `requires` line, and 0, then the law, 0, and `LAW_BODY` for
    /// its body.
    example_entries: Vec<(SymbolId, u32, u8)>,
    /// How many examples this workspace has run.
    examples_executed: u64,
    /// How many times this workspace has run a law.
    laws_executed: u64,
    pub threads: usize,
    /// How bytecode is compiled. Change it before the first run: compiled code is kept.
    pub compile_options: Options,
    /// The one mode examples and laws run in (`vm::Limits::native`), or `None` for the
    /// quick way (`run_quickly`): `Native::of_tests` when the workspace is built. Tests
    /// change it to compare the modes.
    pub examples_native: Option<vm::Native>,
}

type NameKey = (ModuleId, Box<str>);

fn name_key(h: &Header) -> NameKey {
    (h.module, h.name.clone())
}

struct Split {
    pre_text: String,
    pre: Preamble,
    pre_diags: Vec<Diag>,
    defs: Vec<String>,
}

struct SplitParsed {
    pre_text: String,
    pre: Preamble,
    pre_diags: Vec<Diag>,
    defs: Vec<(String, ParsedDef)>,
}

fn index_body_extras(
    defs: &[Option<DefEntry>],
    missing: &mut HashMap<NameKey, BTreeSet<SymbolId>>,
    anywhere: &mut HashMap<Box<str>, BTreeSet<SymbolId>>,
    name_sets: &mut HashMap<ModuleId, BTreeSet<SymbolId>>,
) {
    for (idx, slot) in defs.iter().enumerate() {
        let Some(e) = slot.as_ref() else { continue };
        let id = idx as SymbolId;
        let deps = &e.body_deps;
        for k in &deps.missing {
            if let Some(set) = missing.get_mut(k) {
                set.insert(id);
            } else {
                let mut set = BTreeSet::new();
                set.insert(id);
                missing.insert(k.clone(), set);
            }
        }
        for k in &deps.missing_anywhere {
            if let Some(set) = anywhere.get_mut(k) {
                set.insert(id);
            } else {
                let mut set = BTreeSet::new();
                set.insert(id);
                anywhere.insert(k.clone(), set);
            }
        }
        for &m in &deps.name_sets {
            name_sets.entry(m).or_default().insert(id);
        }
    }
}

fn index_phase_deps(
    defs: &[Option<DefEntry>],
    phase: Phase,
    dependents: &mut [IdSet],
    missing: &mut HashMap<NameKey, BTreeSet<SymbolId>>,
    anywhere: Option<&mut HashMap<Box<str>, BTreeSet<SymbolId>>>,
    name_sets: &mut HashMap<ModuleId, BTreeSet<SymbolId>>,
) {
    let mut anywhere = anywhere;
    for (idx, slot) in defs.iter().enumerate() {
        let Some(e) = slot.as_ref() else { continue };
        let id = idx as SymbolId;
        let deps = match phase {
            Phase::Iface => &e.iface_deps,
            Phase::Body => &e.body_deps,
        };
        for &s in &deps.syms {
            dependents[s as usize].insert_ascending(id);
        }
        for k in &deps.missing {
            if let Some(set) = missing.get_mut(k) {
                set.insert(id);
            } else {
                let mut set = BTreeSet::new();
                set.insert(id);
                missing.insert(k.clone(), set);
            }
        }
        if let Some(anywhere) = anywhere.as_deref_mut() {
            for k in &deps.missing_anywhere {
                if let Some(set) = anywhere.get_mut(k) {
                    set.insert(id);
                } else {
                    let mut set = BTreeSet::new();
                    set.insert(id);
                    anywhere.insert(k.clone(), set);
                }
            }
        }
        for &m in &deps.name_sets {
            name_sets.entry(m).or_default().insert(id);
        }
    }
}

fn scope_of(file: &FileEntry) -> Option<Scope<'_>> {
    Some(Scope {
        module: file.module?,
        profile: file.preamble.profile,
        imports: &file.imports,
        import_insert: file.preamble.insert_at,
    })
}

fn resolve_entry(d: Option<&DefEntry>, files: &[FileEntry], env: &Env) -> IfaceOut {
    let Some(d) = d else {
        return IfaceOut::default();
    };
    let Some(def) = &d.parsed else {
        return IfaceOut::default();
    };
    let Some(scope) = scope_of(&files[d.file as usize]) else {
        return IfaceOut::default();
    };
    check::resolve_iface(def, env, &scope)
}

fn check_entry(
    id: SymbolId,
    d: Option<&DefEntry>,
    files: &[FileEntry],
    env: &Env,
) -> Option<BodyOut> {
    let d = d?;
    let def = d.parsed.as_ref()?;
    // Most prelude entries are declarations. Their signatures have already
    // been checked. There are no local bindings to prepare for a body pass
    // unless the declaration also contains a contract, example or handler.
    if matches!(&def.kind, DefKind::Function(f) if f.is_extern
        && f.body.is_none() && f.exprs.is_empty() && f.handlers.is_empty())
    {
        return None;
    }
    let scope = scope_of(&files[d.file as usize])?;
    match env.ifaces.get(id as usize)? {
        Some(Iface::Function(sig) | Iface::Law(sig)) => {
            Some(check::check_body(id, def, sig, env, &scope, &d.text))
        }
        Some(iface @ (Iface::Record { .. } | Iface::Union { .. } | Iface::Nominal { .. })) => {
            check::check_type_body(id, def, iface, env, &scope)
        }
        None => None,
    }
}

fn duplicate_diag(name: &str, module: &str, span: Span) -> Diag {
    Diag::error(
        "NAM002",
        format!("`{name}` is already defined in module `{module}`"),
        span,
    )
}

mod run_prelude;

impl Workspace {
    /// Checks a whole program from scratch. The prelude is added automatically.
    pub fn build(inputs: Vec<(String, String)>, threads: usize) -> (Workspace, BuildTimings) {
        Self::build_inputs(inputs, None, crate::PRELUDE.to_owned(), threads)
    }

    /// A single CLI source may contain statements instead of a module. Project
    /// builds keep the normal module grammar, even for one-file directories.
    pub fn build_standalone(
        path: String,
        text: String,
        threads: usize,
    ) -> (Workspace, BuildTimings) {
        Self::standalone(path, text, crate::PRELUDE.to_owned(), threads)
    }

    /// Only for executing a fixed source with the default entry. Diagnostics
    /// need the full prelude for suggestions, including misspelled names.
    /// Use `build_standalone` for edits, named entries and other commands.
    pub fn standalone_run(path: String, text: String, threads: usize) -> Workspace {
        if let Some(prelude) = run_prelude::select(&text) {
            let (ws, _) = Self::standalone(path.clone(), text.clone(), prelude, threads);
            if ws.error_count() == 0 {
                return ws;
            }
        }
        Self::build_standalone(path, text, threads).0
    }

    fn standalone(
        path: String,
        mut text: String,
        prelude: String,
        threads: usize,
    ) -> (Workspace, BuildTimings) {
        if text.starts_with("#!") {
            text.replace_range(..2, "//");
        }
        if crate::parser::script::is_script(&text) {
            Self::build_inputs(Vec::new(), Some((path, text)), prelude, threads)
        } else {
            Self::build_inputs(vec![(path, text)], None, prelude, threads)
        }
    }

    fn build_inputs(
        mut inputs: Vec<(String, String)>,
        script: Option<(String, String)>,
        prelude: String,
        threads: usize,
    ) -> (Workspace, BuildTimings) {
        inputs.insert(0, (PRELUDE_PATH.to_string(), prelude));
        let mut timings = BuildTimings::default();

        let t = Instant::now();
        let total_bytes: usize = inputs.iter().map(|(_, text)| text.len()).sum();
        let max_bytes = inputs.iter().map(|(_, text)| text.len()).max().unwrap_or(0);
        // A small script and its prelude fit in one parser job. Avoid
        // staging their definitions in separate text and file vectors.
        let fuse_files = threads <= 1
            || (inputs.len() <= 2 && total_bytes <= crate::PRELUDE.len() + 8192)
            || (inputs.len() >= threads * 2
                && max_bytes.saturating_mul(threads) <= total_bytes.saturating_mul(2));
        let (mut files, mut def_items): (Vec<FileEntry>, Vec<(FileId, String, ParsedDef)>) =
            if fuse_files {
                let chunks = par_map_chunks(
                    &inputs,
                    threads,
                    2,
                    4,
                    ParserScratch::default,
                    |scratch, _, (_, text)| {
                        let s = split_file(text);
                        let pre_text = text[s.preamble.clone()].to_string();
                        let (pre, pre_diags) = parse_preamble_with(&pre_text, scratch);
                        let mut defs = Vec::with_capacity(s.defs.len());
                        for r in s.defs {
                            let slice = &text[r];
                            let parsed = parse_def_with(slice, scratch);
                            defs.push((slice.to_string(), parsed));
                        }
                        SplitParsed {
                            pre_text,
                            pre,
                            pre_diags,
                            defs,
                        }
                    },
                );
                let total_defs: usize = chunks
                    .iter()
                    .flat_map(|c| c.iter())
                    .map(|s| s.defs.len())
                    .sum();
                let mut files = Vec::with_capacity(inputs.len());
                let mut def_items = Vec::with_capacity(total_defs);
                for (fi, ((path, _), s)) in inputs
                    .into_iter()
                    .zip(chunks.into_iter().flatten())
                    .enumerate()
                {
                    let start = def_items.len() as SymbolId;
                    let count = s.defs.len();
                    let mut chunks_ids = Vec::with_capacity(count);
                    for (offset, (text, parsed)) in s.defs.into_iter().enumerate() {
                        chunks_ids.push(start + offset as SymbolId);
                        def_items.push((fi as FileId, text, parsed));
                    }
                    files.push(FileEntry {
                        path,
                        kind: if fi == 0 {
                            FileKind::Prelude
                        } else {
                            FileKind::User
                        },
                        preamble_text: s.pre_text,
                        preamble: s.pre,
                        preamble_diags: s.pre_diags,
                        module: None,
                        imports: Vec::new(),
                        chunks: chunks_ids,
                        import_lints: OnceLock::new(),
                    });
                }
                (files, def_items)
            } else {
                let splits: Vec<Split> = par_map(&inputs, threads, |_, (_, text)| {
                    let s = split_file(text);
                    let pre_text = text[s.preamble.clone()].to_string();
                    let (pre, pre_diags) = parse_preamble(&pre_text);
                    let defs = s.defs.iter().map(|r| text[r.clone()].to_string()).collect();
                    Split {
                        pre_text,
                        pre,
                        pre_diags,
                        defs,
                    }
                });
                let total_defs: usize = splits.iter().map(|s| s.defs.len()).sum();
                let mut files = Vec::with_capacity(inputs.len());
                let mut def_texts = Vec::with_capacity(total_defs);
                let mut def_files = Vec::with_capacity(total_defs);
                for (fi, ((path, _), s)) in inputs.into_iter().zip(splits).enumerate() {
                    let mut chunks_ids = Vec::with_capacity(s.defs.len());
                    for d in s.defs {
                        chunks_ids.push(def_texts.len() as SymbolId);
                        def_files.push(fi as FileId);
                        def_texts.push(d);
                    }
                    files.push(FileEntry {
                        path,
                        kind: if fi == 0 {
                            FileKind::Prelude
                        } else {
                            FileKind::User
                        },
                        preamble_text: s.pre_text,
                        preamble: s.pre,
                        preamble_diags: s.pre_diags,
                        module: None,
                        imports: Vec::new(),
                        chunks: chunks_ids,
                        import_lints: OnceLock::new(),
                    });
                }
                let parsed_chunks = par_map_chunks(
                    &def_texts,
                    threads_for_source(total_bytes, threads),
                    0,
                    1,
                    ParserScratch::default,
                    |scratch, _, text| parse_def_with(text, scratch),
                );
                let mut def_items = Vec::with_capacity(total_defs);
                for ((file, text), parsed) in def_files
                    .into_iter()
                    .zip(def_texts)
                    .zip(parsed_chunks.into_iter().flatten())
                {
                    def_items.push((file, text, parsed));
                }
                (files, def_items)
            };

        if let Some((path, text)) = script {
            let script = crate::parser::script::parse(text);
            let id = def_items.len() as SymbolId;
            def_items.push((files.len() as FileId, script.body, script.main));
            files.push(FileEntry {
                path,
                kind: FileKind::User,
                preamble_text: script.preamble_text,
                preamble: script.preamble,
                preamble_diags: script.preamble_diags,
                module: None,
                imports: Vec::new(),
                chunks: vec![id],
                import_lints: OnceLock::new(),
            });
        }

        // Lazily load built-in standard modules referenced by `import` (including transitive
        // built-in imports), unless a user or package file already declares that module name.
        let needs_any_std = files.iter().any(|f| {
            f.preamble
                .imports
                .iter()
                .any(|imp| crate::std_module(&imp.text).is_some())
        });
        if needs_any_std {
            let mut defined_mods: HashSet<String> = files
                .iter()
                .filter_map(|f| f.preamble.module.as_ref().map(|m| m.text.to_string()))
                .collect();
            let mut std_queue: std::collections::VecDeque<&'static str> =
                std::collections::VecDeque::new();
            let mut std_queued: HashSet<&'static str> = HashSet::new();
            for f in &files {
                for imp in &f.preamble.imports {
                    if !defined_mods.contains(&*imp.text)
                        && let Some((name, _)) =
                            crate::STD_MODULES.iter().find(|(m, _)| *m == &*imp.text)
                        && std_queued.insert(*name)
                    {
                        std_queue.push_back(*name);
                    }
                }
            }
            if !std_queue.is_empty() {
                let mut scratch = ParserScratch::default();
                while let Some(name) = std_queue.pop_front() {
                    let Some(text) = crate::std_module(name) else {
                        continue;
                    };
                    defined_mods.insert(name.to_string());
                    let fi = files.len() as FileId;
                    let s = split_file(text);
                    let pre_text = text[s.preamble.clone()].to_string();
                    let (pre, pre_diags) = parse_preamble_with(&pre_text, &mut scratch);
                    for imp in &pre.imports {
                        if !defined_mods.contains(&*imp.text)
                            && let Some((dep, _)) =
                                crate::STD_MODULES.iter().find(|(m, _)| *m == &*imp.text)
                            && std_queued.insert(*dep)
                        {
                            std_queue.push_back(*dep);
                        }
                    }
                    let mut chunks_ids = Vec::with_capacity(s.defs.len());
                    for r in s.defs {
                        let slice = &text[r];
                        let parsed = parse_def_with(slice, &mut scratch);
                        chunks_ids.push(def_items.len() as SymbolId);
                        def_items.push((fi, slice.to_string(), parsed));
                    }
                    files.push(FileEntry {
                        path: std_module_path(name),
                        kind: FileKind::Std,
                        preamble_text: pre_text,
                        preamble: pre,
                        preamble_diags: pre_diags,
                        module: None,
                        imports: Vec::new(),
                        chunks: chunks_ids,
                        import_lints: OnceLock::new(),
                    });
                }
            }
        }
        timings.split_parse = t.elapsed();

        let t = Instant::now();
        let mut ws = Workspace {
            files,
            defs: Vec::new(),
            headers: Vec::new(),
            ifaces: Vec::new(),
            modules: Modules::default(),
            prelude: None,
            iface_dependents: Vec::new(),
            body_dependents: Vec::new(),
            claims: HashMap::new(),
            missing_iface: HashMap::new(),
            missing_body: HashMap::new(),
            anywhere_body: HashMap::new(),
            name_sets_iface: HashMap::new(),
            name_sets_body: HashMap::new(),
            code: OnceLock::new(),
            extern_kinds: OnceLock::new(),
            typed: OnceLock::new(),
            analysed: OnceLock::new(),
            deciding: HashMap::new(),
            audit: audit_from_env(),
            last_entry: None,
            #[cfg(all(
                any(target_arch = "aarch64", target_arch = "x86_64"),
                any(target_os = "macos", target_os = "linux")
            ))]
            last_functions: OnceLock::new(),
            uses: OnceLock::new(),
            bodies: OnceLock::new(),
            lending: tir::Lending::default(),
            tests: OnceLock::new(),
            answers: tir::Answers::default(),
            machine: native::CodeStore::default(),
            tests_machine: native::CodeStore::plain(),
            programs: tir::run::Programs::default(),
            chunk_builds: AtomicU64::new(0),
            law_steps: AtomicU64::new(0),
            with_diags: std::collections::BTreeSet::new(),
            test_counts: OnceLock::new(),
            recording: None,
            examples_dirty: BTreeSet::new(),
            all_examples_dirty: true,
            stops_dirty: BTreeSet::new(),
            all_stops_dirty: true,
            lemma_users: BTreeSet::new(),
            stops_decided: 0,
            stops_decided_for_code: AtomicU64::new(0),
            deny_open: false,
            stops_of_prelude: true,
            strict_reachable_std: HashSet::new(),
            example_entries: Vec::new(),
            examples_executed: 0,
            laws_executed: 0,
            threads,
            compile_options: Options::default(),
            examples_native: vm::Native::of_tests(),
        };
        for f in &mut ws.files {
            if let Some(m) = &f.preamble.module {
                f.module = Some(ws.modules.intern(&m.text));
                f.imports = f.preamble.imports.iter().map(|i| i.text.clone()).collect();
            }
        }
        ws.prelude = ws.modules.get("prelude");
        let n = def_items.len();
        ws.defs.reserve(n);
        ws.headers.reserve(n);
        for (file, text, p) in def_items {
            let name_span = p.name.as_ref().map_or(Span::default(), |n| n.span);
            let linear = p.def.as_ref().is_some_and(|d| d.linear);
            let header = ws.header_for_owned(file, p.name, p.shape, linear);
            ws.defs.push(Some(DefEntry {
                file,
                text,
                name_span,
                parsed: p.def,
                parse_diags: p.diags,
                ..DefEntry::default()
            }));
            ws.headers.push(header);
        }
        ws.ifaces = vec![None; n];
        ws.iface_dependents = vec![IdSet::default(); n];
        ws.body_dependents = vec![IdSet::default(); n];
        ws.lending = tir::Lending::new(n);
        ws.answers = tir::Answers::new(n);
        // Pre-size each module's name map to avoid rehashing during cold registration.
        let mut per_mod = vec![0usize; ws.modules.names.len()];
        for h in ws.headers.iter().flatten() {
            per_mod[h.module as usize] += 1;
        }
        for (items, &cap) in ws.modules.items.iter_mut().zip(&per_mod) {
            items.reserve(cap);
        }
        // Ids follow program order here, so the first claim of a name wins. Only names
        // with duplicates need an entry in `ws.claims`.
        for id in 0..n {
            let Some(h) = &ws.headers[id] else { continue };
            let items = &mut ws.modules.items[h.module as usize];
            if let Some(&first) = items.get(&h.name) {
                let module = &ws.modules.names[h.module as usize];
                if let Some(e) = ws.defs[id].as_mut() {
                    e.reg_diags = vec![duplicate_diag(&h.name, module, e.name_span)];
                }
                ws.claims
                    .entry(name_key(h))
                    .or_insert_with(|| vec![first])
                    .push(id as SymbolId);
            } else {
                items.insert(h.name.clone(), id as SymbolId);
            }
        }
        ws.check_preambles();
        timings.register = t.elapsed();

        let t = Instant::now();
        {
            let env = Env {
                modules: &ws.modules,
                headers: &ws.headers,
                ifaces: &[],
                prelude: ws.prelude,
            };
            let files = &ws.files;
            par_zip2_mut(
                &mut ws.defs,
                &mut ws.ifaces,
                threads,
                8_192,
                |_, defs, ifaces| {
                    for (slot, iface_slot) in defs.iter_mut().zip(ifaces.iter_mut()) {
                        let out = resolve_entry(slot.as_ref(), files, &env);
                        *iface_slot = out.iface;
                        if let Some(e) = slot.as_mut() {
                            e.iface_diags = out.diags;
                            e.iface_refs = out.refs;
                            e.iface_modules = out.modules;
                            e.iface_deps = out.deps;
                        }
                    }
                },
            );
        }
        timings.ifaces = t.elapsed();

        let t = Instant::now();
        let diag_chunks = {
            let env = Env {
                modules: &ws.modules,
                headers: &ws.headers,
                ifaces: &ws.ifaces,
                prelude: ws.prelude,
            };
            let files = &ws.files;
            let bytes = ws.defs.iter().flatten().map(|e| e.text.len()).sum();
            par_chunks_mut(
                &mut ws.defs,
                threads_for_source(bytes, threads),
                1,
                |base, defs, out: &mut (Vec<SymbolId>, Vec<SymbolId>)| {
                    for (j, slot) in defs.iter_mut().enumerate() {
                        let id = (base + j) as SymbolId;
                        let body = check_entry(id, slot.as_ref(), files, &env);
                        if let Some(e) = slot.as_mut() {
                            if let Some(body) = body {
                                let has_body = e.parsed.as_ref().is_some_and(|d| match &d.kind {
                                    DefKind::Function(f) => !f.is_extern,
                                    DefKind::Law(_) => true,
                                    _ => false,
                                });
                                let uses_lemma = has_body && !body.ann.lemmas.is_empty();
                                e.body_diags = body.diags;
                                e.body_refs = body.refs;
                                e.body_modules = body.modules;
                                e.match_work = body.match_work;
                                e.ann = has_body.then(|| Arc::new(body.ann));
                                e.body_deps = body.deps;
                                if uses_lemma {
                                    out.1.push(id);
                                }
                            }
                            if entry_diags(e).next().is_some() {
                                out.0.push(id);
                            }
                        }
                    }
                },
            )
        };
        for (diags, lemmas) in diag_chunks {
            ws.with_diags.extend(diags);
            ws.lemma_users.extend(lemmas);
        }
        timings.bodies = t.elapsed();

        let t = Instant::now();
        // For small projects the prelude alone passes 256 definitions.
        // Building both indexes here costs less than starting two threads.
        if threads > 1 && n >= 1_024 {
            let defs = &ws.defs;
            let iface_dependents = &mut ws.iface_dependents;
            let missing_iface = &mut ws.missing_iface;
            let name_sets_iface = &mut ws.name_sets_iface;
            let body_dependents = &mut ws.body_dependents;
            let missing_body = &mut ws.missing_body;
            let anywhere_body = &mut ws.anywhere_body;
            let name_sets_body = &mut ws.name_sets_body;
            let body_shards = threads.min(8).min(n.div_ceil(8_192)).max(1);
            let shard_size = n.div_ceil(body_shards);
            std::thread::scope(|s| {
                s.spawn(|| {
                    index_phase_deps(
                        defs,
                        Phase::Iface,
                        iface_dependents,
                        missing_iface,
                        None,
                        name_sets_iface,
                    );
                });
                s.spawn(|| {
                    index_body_extras(defs, missing_body, anywhere_body, name_sets_body);
                });
                let mut chunks = body_dependents.chunks_mut(shard_size);
                let first = chunks.next();
                for (si, slice) in chunks.enumerate() {
                    let lo = ((si + 1) * shard_size) as SymbolId;
                    let hi = lo + slice.len() as SymbolId;
                    s.spawn(move || {
                        for (idx, slot) in defs.iter().enumerate() {
                            let Some(e) = slot.as_ref() else { continue };
                            let id = idx as SymbolId;
                            for &sym in &e.body_deps.syms {
                                if sym >= lo && sym < hi {
                                    slice[(sym - lo) as usize].insert_ascending(id);
                                }
                            }
                        }
                    });
                }
                if let Some(slice) = first {
                    let hi = slice.len() as SymbolId;
                    for (idx, slot) in defs.iter().enumerate() {
                        let Some(e) = slot.as_ref() else { continue };
                        let id = idx as SymbolId;
                        for &sym in &e.body_deps.syms {
                            if sym < hi {
                                slice[sym as usize].insert_ascending(id);
                            }
                        }
                    }
                }
            });
        } else {
            let defs = &ws.defs;
            index_phase_deps(
                defs,
                Phase::Iface,
                &mut ws.iface_dependents,
                &mut ws.missing_iface,
                None,
                &mut ws.name_sets_iface,
            );
            index_phase_deps(
                defs,
                Phase::Body,
                &mut ws.body_dependents,
                &mut ws.missing_body,
                Some(&mut ws.anywhere_body),
                &mut ws.name_sets_body,
            );
        }
        timings.index = t.elapsed();
        (ws, timings)
    }

    fn header_for_owned(
        &self,
        file: FileId,
        name: Option<Ident>,
        shape: Option<Shape>,
        linear: bool,
    ) -> Option<Header> {
        let f = &self.files[file as usize];
        Some(Header {
            module: f.module?,
            name: name?.text,
            shape: shape?,
            profile: f.preamble.profile,
            linear,
        })
    }

    fn header_for(
        &self,
        file: FileId,
        name: Option<&Ident>,
        shape: Option<Shape>,
        linear: bool,
    ) -> Option<Header> {
        let f = &self.files[file as usize];
        Some(Header {
            module: f.module?,
            name: name?.text.clone(),
            shape: shape?,
            profile: f.preamble.profile,
            linear,
        })
    }

    /// Position in program order: the file, then the place in the file.
    fn order_key(&self, id: SymbolId) -> (FileId, usize) {
        let file = self.defs[id as usize]
            .as_ref()
            .map_or(FileId::MAX, |e| e.file);
        let pos = self
            .files
            .get(file as usize)
            .and_then(|f| f.chunks.iter().position(|&c| c == id))
            .unwrap_or(usize::MAX);
        (file, pos)
    }

    fn claim(&mut self, id: SymbolId, h: &Header) {
        let key = name_key(h);
        if let Some(list) = self.claims.get_mut(&key) {
            if !list.contains(&id) {
                list.push(id);
            }
        } else {
            let mut list = Vec::new();
            if let Some(&owner) = self.modules.items[h.module as usize].get(&h.name) {
                list.push(owner);
            }
            if !list.contains(&id) {
                list.push(id);
            }
            self.claims.insert(key, list);
        }
    }

    fn unclaim(&mut self, id: SymbolId, h: &Header) {
        let key = name_key(h);
        if let Some(list) = self.claims.get_mut(&key) {
            if let Some(i) = list.iter().position(|&c| c == id) {
                list.swap_remove(i);
            }
        } else if self.modules.items[h.module as usize].get(&h.name) == Some(&id) {
            self.claims.insert(key, Vec::new());
        }
    }

    /// Decides which definition owns a name: the claimant that comes first in program
    /// order, the same rule a cold build follows. Refreshes duplicate errors and queues
    /// every definition whose lookup of the name can change.
    fn reconcile(&mut self, key: &NameKey, resolve: &mut Vec<SymbolId>, check: &mut Vec<SymbolId>) {
        let claimants = match self.claims.get(key) {
            Some(list) => list.clone(),
            None => self.modules.items[key.0 as usize]
                .get(&key.1)
                .copied()
                .into_iter()
                .collect(),
        };
        if claimants.len() <= 1 {
            self.claims.remove(key);
        }
        let winner = claimants.iter().copied().min_by_key(|&c| self.order_key(c));
        let items = &mut self.modules.items[key.0 as usize];
        let prev = items.get(&key.1).copied();
        match winner {
            Some(w) => {
                items.insert(key.1.clone(), w);
            }
            None => {
                items.remove(&key.1);
            }
        }
        let module = &self.modules.names[key.0 as usize];
        for &c in &claimants {
            if let Some(e) = self.defs[c as usize].as_mut() {
                e.reg_diags = if Some(c) == winner {
                    Vec::new()
                } else {
                    vec![duplicate_diag(&key.1, module, e.name_span)]
                };
            }
        }
        for &c in &claimants {
            self.note_diags(c);
        }
        // A suggestion reads which names exist and of which kind each is (a type is
        // suggested only for a type), so a name appearing or disappearing wakes the
        // definitions that searched this module, and so does a new owner among
        // definitions with one name: it can be of another kind.
        if prev != winner {
            self.wake_name_sets(key.0, resolve, check);
        }
        if prev.is_some() != winner.is_some()
            && let Some(waiting) = self.anywhere_body.get(&key.1)
        {
            check.extend(waiting);
        }
        if prev == winner {
            return;
        }
        if let Some(p) = prev {
            resolve.extend(self.iface_dependents[p as usize].iter().copied());
            check.extend(self.body_dependents[p as usize].iter().copied());
        }
        if let Some(waiting) = self.missing_iface.remove(key) {
            resolve.extend(waiting);
        }
        if let Some(waiting) = self.missing_body.remove(key) {
            check.extend(waiting);
        }
    }

    /// Queues the definitions whose suggestions searched the names of `module`.
    fn wake_name_sets(
        &self,
        module: ModuleId,
        resolve: &mut Vec<SymbolId>,
        check: &mut Vec<SymbolId>,
    ) {
        if let Some(waiting) = self.name_sets_iface.get(&module) {
            resolve.extend(waiting);
        }
        if let Some(waiting) = self.name_sets_body.get(&module) {
            check.extend(waiting);
        }
    }

    fn check_preambles(&mut self) {
        for f in &mut self.files {
            let Some(m) = &f.preamble.module else {
                continue;
            };
            if f.kind != FileKind::Prelude && !crate::ast::is_lower_snake(&m.text) {
                let msg = format!("module names use lower_snake_case: `{}`", m.text);
                f.preamble_diags.push(Diag::error("NAM005", msg, m.span));
            }
            if &*m.text == "prelude" && f.kind != FileKind::Prelude {
                f.preamble_diags.push(Diag::error(
                    "NAM002",
                    "the module name `prelude` is reserved",
                    m.span,
                ));
            }
            let mut seen: Vec<&str> = Vec::new();
            for i in &f.preamble.imports {
                if self.modules.get(&i.text).is_none() {
                    let names = self
                        .modules
                        .names
                        .iter()
                        .map(|n| &**n)
                        .chain(crate::STD_MODULES.iter().map(|(name, _)| *name));
                    // The module list changes only when the workspace is rebuilt, so
                    // this suggestion cannot go stale and records no dependency.
                    let mut d =
                        Diag::error("NAM004", format!("unknown module `{}`", i.text), i.span);
                    if let Some(s) = check::suggest(&i.text, names) {
                        d = d.note(format!("did you mean `{s}`?"));
                    }
                    f.preamble_diags.push(d);
                } else if i.text == m.text {
                    f.preamble_diags.push(Diag::error(
                        "NAM004",
                        "a module cannot import itself",
                        i.span,
                    ));
                } else if seen.contains(&&*i.text) {
                    f.preamble_diags.push(Diag::error(
                        "NAM002",
                        format!("module `{}` is imported twice", i.text),
                        i.span,
                    ));
                }
                seen.push(&i.text);
            }
        }
    }

    fn set_deps(&mut self, id: SymbolId, phase: Phase, new: Deps) {
        let Some(e) = self.defs[id as usize].as_mut() else {
            return;
        };
        let slot = match phase {
            Phase::Iface => &mut e.iface_deps,
            Phase::Body => &mut e.body_deps,
        };
        if *slot == new {
            return;
        }
        let old = std::mem::replace(slot, new.clone());
        let dependents = match phase {
            Phase::Iface => &mut self.iface_dependents,
            Phase::Body => &mut self.body_dependents,
        };
        for s in old.syms {
            dependents[s as usize].remove(&id);
        }
        for s in new.syms {
            dependents[s as usize].insert(id);
        }
        let missing = match phase {
            Phase::Iface => &mut self.missing_iface,
            Phase::Body => &mut self.missing_body,
        };
        for k in old.missing {
            if let Some(list) = missing.get_mut(&k) {
                list.remove(&id);
                if list.is_empty() {
                    missing.remove(&k);
                }
            }
        }
        for k in new.missing {
            missing.entry(k).or_default().insert(id);
        }
        if phase == Phase::Body {
            for k in &old.missing_anywhere {
                if let Some(list) = self.anywhere_body.get_mut(k) {
                    list.remove(&id);
                    if list.is_empty() {
                        self.anywhere_body.remove(k);
                    }
                }
            }
            for k in &new.missing_anywhere {
                self.anywhere_body.entry(k.clone()).or_default().insert(id);
            }
        }
        let name_sets = match phase {
            Phase::Iface => &mut self.name_sets_iface,
            Phase::Body => &mut self.name_sets_body,
        };
        for m in old.name_sets {
            if let Some(list) = name_sets.get_mut(&m) {
                list.remove(&id);
                if list.is_empty() {
                    name_sets.remove(&m);
                }
            }
        }
        for m in new.name_sets {
            name_sets.entry(m).or_default().insert(id);
        }
    }

    /// Re-resolves one signature. Returns true when the resolved signature changed.
    fn resolve_one(&mut self, id: SymbolId) -> bool {
        let out = {
            let env = Env {
                modules: &self.modules,
                headers: &self.headers,
                ifaces: &[],
                prelude: self.prelude,
            };
            resolve_entry(self.defs[id as usize].as_ref(), &self.files, &env)
        };
        self.set_deps(id, Phase::Iface, out.deps);
        if let Some(e) = self.defs[id as usize].as_mut() {
            e.iface_diags = out.diags;
            e.iface_refs = out.refs;
            e.iface_modules = out.modules;
        }
        if let Some(rec) = &mut self.recording {
            let was_old = matches!(&self.ifaces[id as usize], Some(Iface::Function(sig)) if sig.replaced_by.is_some());
            rec.was_old.entry(id).or_insert(was_old);
        }
        let changed = self.ifaces[id as usize] != out.iface;
        self.ifaces[id as usize] = out.iface;
        if changed && let Some(v) = self.extern_kinds.get_mut() {
            v[id as usize] = OnceLock::new();
        }
        changed
    }

    fn check_bodies(&mut self, ids: &[SymbolId]) {
        let results = {
            let env = Env {
                modules: &self.modules,
                headers: &self.headers,
                ifaces: &self.ifaces,
                prelude: self.prelude,
            };
            let files = &self.files;
            let defs = &self.defs;
            par_map(ids, self.threads, |_, &id| {
                check_entry(id, defs[id as usize].as_ref(), files, &env)
            })
        };
        for (&id, body) in ids.iter().zip(results) {
            self.apply_body(id, body);
        }
    }

    fn apply_body(&mut self, id: SymbolId, body: Option<BodyOut>) {
        // Annotations exist only for a body that was actually checked.
        let checked = body.is_some();
        let body = body.unwrap_or_default();
        let has_body = checked
            && self.defs[id as usize]
                .as_ref()
                .and_then(|e| e.parsed.as_ref())
                .is_some_and(|d| match &d.kind {
                    DefKind::Function(f) => !f.is_extern,
                    DefKind::Law(_) => true,
                    _ => false,
                });
        self.set_deps(id, Phase::Body, body.deps);
        self.drop_code(id);
        if let Some(rec) = &mut self.recording {
            let before = self.defs[id as usize]
                .as_ref()
                .map_or_else(Vec::new, |e| e.body_refs.clone());
            rec.body_refs.entry(id).or_insert(before);
        }
        if let Some(e) = self.defs[id as usize].as_mut() {
            let uses_lemma = has_body && !body.ann.lemmas.is_empty();
            e.body_diags = body.diags;
            e.body_refs = body.refs;
            e.body_modules = body.modules;
            e.match_work = body.match_work;
            e.ann = has_body.then(|| Arc::new(body.ann));
            if uses_lemma {
                self.lemma_users.insert(id);
            } else {
                self.lemma_users.remove(&id);
            }
        }
    }

    /// Re-resolves signatures, follows changes to the bodies that use them, then
    /// re-checks those bodies.
    fn propagate(&mut self, mut resolve: Vec<SymbolId>, mut check: Vec<SymbolId>) -> EditStats {
        let mut stats = EditStats::default();
        let mut seen = HashSet::new();
        while let Some(r) = resolve.pop() {
            if !seen.insert(r) {
                continue;
            }
            stats.ifaces_resolved += 1;
            if self.resolve_one(r) {
                check.push(r);
                check.extend(self.body_dependents[r as usize].iter().copied());
            }
        }
        check.sort_unstable();
        check.dedup();
        check.retain(|&id| self.defs[id as usize].is_some());
        stats.bodies_checked = check.len();
        self.check_bodies(&check);
        for id in seen.into_iter().chain(check) {
            self.note_diags(id);
        }
        stats
    }

    /// Keeps `with_diags` in step with one definition's diagnostics, and marks the
    /// examples that can reach the definition to run again.
    fn note_diags(&mut self, id: SymbolId) {
        if !self.all_examples_dirty {
            self.examples_dirty.insert(id);
        }
        if !self.all_stops_dirty {
            self.stops_dirty.insert(id);
        }
        self.index_diags(id);
    }

    /// Keeps `with_diags` in step with one definition's diagnostics.
    fn index_diags(&mut self, id: SymbolId) {
        if self.test_counts.get().is_some() {
            self.test_counts = OnceLock::new();
        }
        if let Some(e) = &self.defs[id as usize] {
            let fi = e.file as usize;
            if self.files[fi].import_lints.get().is_some() {
                self.files[fi].import_lints = OnceLock::new();
            }
        }
        let has = self.defs[id as usize].as_ref().is_some_and(|e| {
            entry_diags(e).next().is_some() || failed_tests(e) || !self.stop_diags(id, e).is_empty()
        });
        if has {
            self.with_diags.insert(id);
        } else {
            self.with_diags.remove(&id);
        }
    }

    /// Replaces the text of one definition and re-checks what the change can affect.
    pub fn replace_def(&mut self, id: SymbolId, text: String) -> EditStats {
        let parsed = parse_def(&text);
        let file = self.defs[id as usize]
            .as_ref()
            .expect("replace_def on a removed definition")
            .file;
        let new_header = self.header_for(
            file,
            parsed.name.as_ref(),
            parsed.shape,
            parsed.def.as_ref().is_some_and(|d| d.linear),
        );
        let entry = self.defs[id as usize].as_mut().expect("checked above");
        entry.text = text;
        entry.name_span = parsed.name.as_ref().map_or(Span::default(), |n| n.span);
        entry.parsed = parsed.def;
        entry.parse_diags = parsed.diags;

        // The definition's own signature always re-resolves: even when its meaning is
        // unchanged, a comment edit moves the positions its errors point to.
        let mut resolve = vec![id];
        let mut check = vec![id];
        let old_header = self.headers[id as usize].clone();
        if old_header != new_header {
            if let Some(old) = &old_header {
                self.unclaim(id, old);
            }
            self.headers[id as usize] = new_header.clone();
            if let Some(h) = &new_header {
                self.claim(id, h);
            }
            // A name that keeps its id can still change kind, and suggestions filter
            // by kind, so wake the searchers of both modules.
            for h in old_header.iter().chain(new_header.iter()) {
                self.wake_name_sets(h.module, &mut resolve, &mut check);
            }
            if let Some(old) = &old_header {
                self.reconcile(&name_key(old), &mut resolve, &mut check);
            }
            resolve.extend(self.iface_dependents[id as usize].iter().copied());
            check.extend(self.body_dependents[id as usize].iter().copied());
        }
        if let Some(h) = &new_header {
            self.reconcile(&name_key(h), &mut resolve, &mut check);
        }
        self.propagate(resolve, check)
    }

    /// Appends a new definition to a file.
    pub fn add_def(&mut self, file: FileId, text: String) -> (SymbolId, EditStats) {
        let at = self.files[file as usize].chunks.len();
        self.insert_def(file, at, text)
    }

    /// Inserts a new definition at position `at` in a file.
    pub fn insert_def(&mut self, file: FileId, at: usize, text: String) -> (SymbolId, EditStats) {
        let id = self.defs.len() as SymbolId;
        self.defs.push(None);
        self.headers.push(None);
        self.ifaces.push(None);
        self.iface_dependents.push(IdSet::default());
        self.body_dependents.push(IdSet::default());
        if let Some(v) = self.code.get_mut() {
            v.push(OnceLock::new());
        }
        if let Some(v) = self.extern_kinds.get_mut() {
            v.push(OnceLock::new());
        }
        if let Some(v) = self.typed.get_mut() {
            v.push(OnceLock::new());
        }
        if let Some(v) = self.analysed.get_mut() {
            v.push(OnceLock::new());
        }
        if let Some(v) = self.uses.get_mut() {
            v.push(OnceLock::new());
        }
        if let Some(v) = self.bodies.get_mut() {
            v.push(Mutex::new(None));
        }
        self.lending.push();
        if let Some(v) = self.tests.get_mut() {
            v.push(OnceLock::new());
        }
        self.answers.push();
        (id, self.place(id, file, at, text))
    }

    /// Puts a removed definition back under its old id, so references to the id stay
    /// valid. Undo uses this.
    pub fn revive_def(&mut self, id: SymbolId, file: FileId, at: usize, text: String) -> EditStats {
        assert!(
            self.defs[id as usize].is_none(),
            "revive_def on a live definition"
        );
        self.place(id, file, at, text)
    }

    /// Fills the empty slot `id` with a definition at position `at` in `file`.
    fn place(&mut self, id: SymbolId, file: FileId, at: usize, text: String) -> EditStats {
        let parsed = parse_def(&text);
        let header = self.header_for(
            file,
            parsed.name.as_ref(),
            parsed.shape,
            parsed.def.as_ref().is_some_and(|d| d.linear),
        );
        self.defs[id as usize] = Some(DefEntry {
            file,
            text,
            name_span: parsed.name.as_ref().map_or(Span::default(), |n| n.span),
            parsed: parsed.def,
            parse_diags: parsed.diags,
            ..DefEntry::default()
        });
        self.headers[id as usize] = header.clone();
        self.ifaces[id as usize] = None;
        self.drop_code(id);
        let chunks = &mut self.files[file as usize].chunks;
        chunks.insert(at.min(chunks.len()), id);
        let mut resolve = vec![id];
        let mut check = vec![id];
        if let Some(h) = &header {
            self.claim(id, h);
            self.reconcile(&name_key(h), &mut resolve, &mut check);
        }
        // Definitions that named this id before it was removed may still list it.
        resolve.extend(self.iface_dependents[id as usize].iter().copied());
        check.extend(self.body_dependents[id as usize].iter().copied());
        self.propagate(resolve, check)
    }

    /// Removes a definition. Code that used it is re-checked and reports the missing name.
    pub fn remove_def(&mut self, id: SymbolId) -> EditStats {
        let mut resolve: Vec<SymbolId> =
            self.iface_dependents[id as usize].iter().copied().collect();
        let mut check: Vec<SymbolId> = self.body_dependents[id as usize].iter().copied().collect();
        self.set_deps(id, Phase::Iface, Deps::default());
        self.set_deps(id, Phase::Body, Deps::default());
        let header = self.headers[id as usize].take();
        if let Some(h) = &header {
            self.unclaim(id, h);
        }
        self.with_diags.remove(&id);
        self.lemma_users.remove(&id);
        if self.test_counts.get().is_some() {
            self.test_counts = OnceLock::new();
        }
        if let Some(e) = self.defs[id as usize].take() {
            let f = &mut self.files[e.file as usize];
            f.chunks.retain(|&c| c != id);
            if f.import_lints.get().is_some() {
                f.import_lints = OnceLock::new();
            }
        }
        self.ifaces[id as usize] = None;
        self.drop_code(id);
        if let Some(h) = &header {
            self.reconcile(&name_key(h), &mut resolve, &mut check);
        }
        resolve.retain(|&r| r != id);
        check.retain(|&c| c != id);
        self.propagate(resolve, check)
    }

    /// Drops the bytecode, the typed form, and the typed forms of the tests of a
    /// definition, to be built again on next use, how its forms use their parameters and
    /// every answer of `lending` decided from that, every answer about a call graph
    /// decided from that typed form, and the machine code generated from it and from
    /// what calls it (`native::CodeStore::forget`). The typed forms that followed a
    /// dropped answer of `lending` are dropped too (`drop_typed`): their calls pass
    /// arguments as the callee's answer said.
    fn code_slots(&self) -> &[OnceLock<Arc<Chunk>>] {
        self.code
            .get_or_init(|| (0..self.defs.len()).map(|_| OnceLock::new()).collect())
    }

    /// The resolved `vm::Extern` kind of `id`, cached once per workspace and shared
    /// lock-free across all concurrent tasks.
    #[allow(dead_code)]
    pub(crate) fn extern_kind(&self, id: SymbolId) -> crate::vm::Extern {
        let slots = self
            .extern_kinds
            .get_or_init(|| (0..self.defs.len()).map(|_| OnceLock::new()).collect());
        *slots[id as usize].get_or_init(|| crate::vm::resolve_extern(self, id))
    }

    fn typed_slots(&self) -> &[LazySlot<tir::Func>] {
        self.typed
            .get_or_init(|| (0..self.defs.len()).map(|_| OnceLock::new()).collect())
    }

    fn analysed_slots(&self) -> &[OnceLock<Box<Analysed>>] {
        self.analysed
            .get_or_init(|| (0..self.defs.len()).map(|_| OnceLock::new()).collect())
    }

    fn uses_slots(&self) -> &[LazySlot<tir::Uses>] {
        self.uses
            .get_or_init(|| (0..self.defs.len()).map(|_| OnceLock::new()).collect())
    }

    fn bodies_slots(&self) -> &[Mutex<Option<Box<tir::Func>>>] {
        self.bodies
            .get_or_init(|| (0..self.defs.len()).map(|_| Mutex::new(None)).collect())
    }

    fn tests_slots(&self) -> &[LazySlot<tir::Tests>] {
        self.tests
            .get_or_init(|| (0..self.defs.len()).map(|_| OnceLock::new()).collect())
    }

    fn drop_code(&mut self, id: SymbolId) {
        if let Some(v) = self.code.get_mut() {
            v[id as usize] = OnceLock::new();
        }
        if let Some(v) = self.extern_kinds.get_mut() {
            v[id as usize] = OnceLock::new();
        }
        if let Some(v) = self.uses.get_mut() {
            v[id as usize] = OnceLock::new();
        }
        if let Some(v) = self.bodies.get_mut() {
            *v[id as usize]
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner) = None;
        }
        let readers = self.lending.forget(id);
        self.drop_typed(id);
        for r in readers {
            if r != id {
                self.drop_typed(r);
            }
        }
        // The flags of a typed form come from the sites of its definition (plan 097),
        // which read direct callees' contracts and can inspect the bodies of
        // helpers that return refined values. A definition whose signature
        // changed is checked again, and so are its users, so one step of users is
        // every form whose sites can differ now.
        let made = |u: SymbolId| {
            self.typed
                .get()
                .is_some_and(|v| v[u as usize].get().is_some())
                || self
                    .analysed
                    .get()
                    .is_some_and(|v| v[u as usize].get().is_some())
        };
        let mut users: Vec<SymbolId> = [&self.iface_dependents, &self.body_dependents]
            .into_iter()
            .filter_map(|d| d.get(id as usize))
            .flat_map(IdSet::iter)
            .copied()
            .filter(|&u| u != id && made(u))
            .collect();
        // A definition using `lemma` depends on the proofs of every definition reachable
        // from its lemmas (which may be multiple hops away), and a direct caller of that
        // definition can evaluate a `lemma` inside its `requires` contract. Drop any
        // cached typed form or proof analysis for affected `lemma_users` and their
        // direct callers.
        if !self.lemma_users.is_empty() {
            let mut seen: HashSet<SymbolId> = HashSet::from([id]);
            let mut stack: Vec<SymbolId> = vec![id];
            let mut hit_lemma_users: Vec<SymbolId> = Vec::new();
            while let Some(cur) = stack.pop() {
                for deps in [&self.iface_dependents, &self.body_dependents] {
                    if let Some(set) = deps.get(cur as usize) {
                        for &u in set.iter() {
                            if seen.insert(u) {
                                if self.lemma_users.contains(&u) {
                                    hit_lemma_users.push(u);
                                }
                                stack.push(u);
                            }
                        }
                    }
                }
            }
            for u in hit_lemma_users {
                if u != id && made(u) {
                    users.push(u);
                }
                for deps in [&self.iface_dependents, &self.body_dependents] {
                    if let Some(set) = deps.get(u as usize) {
                        for &caller in set.iter() {
                            if caller != id && made(caller) {
                                users.push(caller);
                            }
                        }
                    }
                }
            }
            users.sort_unstable();
            users.dedup();
        }
        for u in users {
            self.drop_typed(u);
        }
    }

    /// Drops the typed form and the typed forms of the tests of a definition, every
    /// answer about a call graph decided from them, and the code made from them and from
    /// what calls it. Its bytecode and the uses of its parameters stay: its source did
    /// not change.
    fn drop_typed(&mut self, id: SymbolId) {
        if let Some(v) = self.typed.get_mut() {
            v[id as usize] = OnceLock::new();
        }
        if let Some(v) = self.analysed.get_mut() {
            v[id as usize] = OnceLock::new();
        }
        if let Some(v) = self.tests.get_mut() {
            v[id as usize] = OnceLock::new();
        }
        self.answers.forget(id);
        self.machine.forget(id);
        self.tests_machine.forget(id);
        self.programs.forget(id);
    }

    /// The typed form of a function with a body or of a law (`tir::finish`), built on
    /// first use from the checked source; it needs no bytecode. `Err` when `id` is not a
    /// checked function with a body or a checked law. Whether its call graph runs in the
    /// typed form is decided separately (`typed_answer`). The workspace must have no
    /// errors.
    pub fn typed(&self, id: SymbolId) -> Result<&tir::Func, &str> {
        let Some(cell) = self.typed_slots().get(id as usize) else {
            return Err("it is not a definition");
        };
        cell.get_or_init(|| {
            Box::new((|| {
                let kept = self.bodies.get().and_then(|v| {
                    v[id as usize]
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take()
                });
                let body = match kept {
                    Some(f) => *f,
                    None => tir::lower_body(self, id)?,
                };
                self.uses_slots()[id as usize].get_or_init(|| Box::new(Ok(tir::param_uses(&body))));
                Ok(tir::finish(self, id, body))
            })())
        })
        .as_ref()
        .as_ref()
        .map_err(String::as_str)
    }

    /// The sites the typed form of definition `id` is made from: the ones the last
    /// `prove_stops` kept when nothing changed since, so that a check and a run of one
    /// session decide them once, and else decided now, for this definition alone. The
    /// workspace must have no errors.
    pub fn analysed(&self, id: SymbolId) -> &Analysed {
        static NONE: OnceLock<Analysed> = OnceLock::new();
        let Some(cell) = self.analysed_slots().get(id as usize) else {
            return NONE.get_or_init(Analysed::default);
        };
        cell.get_or_init(|| {
            let kept = if self.deciding.contains_key(&id) {
                (self.decide_stops_of(id)).map(|a| (a.sites.clone(), a.gave_up))
            } else if self.stops_current() {
                let kept = self.defs[id as usize].as_ref();
                (kept.and_then(|e| e.stops.as_ref())).map(|r| (r.sites.clone(), r.gave_up))
            } else {
                None
            };
            let (sites, gave_up) = match kept {
                Some(kept) => kept,
                None => {
                    self.stops_decided_for_code.fetch_add(1, Ordering::Relaxed);
                    match crate::stops::analyse_whole(self, id) {
                        Some(a) => (a.sites, a.gave_up),
                        None => return Box::new(Analysed::default()),
                    }
                }
            };
            Box::new(Analysed {
                proofs: tir::Proofs::of(&sites, gave_up),
                sites: if self.audit { sites } else { Vec::new() },
            })
        })
        .as_ref()
    }

    /// The proved sites the typed form of definition `id` takes its flags from.
    pub fn proofs(&self, id: SymbolId) -> &tir::Proofs {
        &self.analysed(id).proofs
    }

    /// Whether runs of this workspace keep every check and report a stop at a proved
    /// site as a defect of Rift.
    pub fn audits_proofs(&self) -> bool {
        self.audit
    }

    /// Makes every run of this workspace keep every check and report a stop at a proved
    /// site (`rift run --audit-proofs`). Nothing outside the tests turns the audit off
    /// again, so the audit only adds checks.
    pub fn audit_proofs(&mut self) {
        self.set_audit(true);
    }

    /// Turns the audit of proofs off for this workspace, whatever `RIFT_AUDIT_PROOFS`
    /// says. Only for the tests that make the engine or a flag wrong on purpose and
    /// look at what a run without the audit then does.
    #[cfg(test)]
    pub(crate) fn no_audit_of_proofs(&mut self) {
        self.set_audit(false);
    }

    /// Says that the only run of this workspace is one of `entry`, after which the process
    /// ends, so its machine code gives nothing up at the end (`tir::ending`). Call it before
    /// the run. A workspace that runs more than once would lose that memory in each run.
    pub fn process_ends_with(&mut self, entry: SymbolId) {
        self.last_entry = Some(entry);
    }

    /// The functions whose machine code gives nothing up at their end.
    #[cfg(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    pub(crate) fn last_functions(&self) -> &BTreeSet<SymbolId> {
        self.last_functions.get_or_init(|| {
            self.last_entry
                .map_or_else(BTreeSet::new, |entry| tir::ending::of_entry(self, entry))
        })
    }

    /// Sets whether runs of this workspace audit proofs. The typed forms and the code
    /// made so far were made for the other answer, so they are dropped.
    fn set_audit(&mut self, audit: bool) {
        if self.audit == audit {
            return;
        }
        self.audit = audit;
        if self.typed.get().is_none() && self.analysed.get().is_none() && self.tests.get().is_none()
        {
            return;
        }
        for id in 0..self.defs.len() as SymbolId {
            self.drop_typed(id);
        }
    }

    /// How the forms of definition `id` use their parameters (`tir::param_uses`), found
    /// on first use from the form `tir::lower_body` builds, which `typed` then takes.
    /// `Err` when `id` has no typed form. The workspace must have no errors.
    pub fn param_uses(&self, id: SymbolId) -> Result<&tir::Uses, &str> {
        let Some(cell) = self.uses_slots().get(id as usize) else {
            return Err("it is not a definition");
        };
        cell.get_or_init(|| {
            Box::new((|| {
                let body = tir::lower_body(self, id)?;
                let uses = tir::param_uses(&body);
                if self
                    .typed
                    .get()
                    .is_none_or(|v| v[id as usize].get().is_none())
                {
                    *self.bodies_slots()[id as usize]
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(body));
                }
                Ok(uses)
            })())
        })
        .as_ref()
        .as_ref()
        .map_err(String::as_str)
    }

    /// The parameters each form of definition `id` borrows: the function's, then each of
    /// its function values' (`tir::Lending`). The typed form of `reader` follows the
    /// answer, and is dropped when the answer is. Empty when `id` has no typed form.
    pub fn lent(&self, id: SymbolId, reader: SymbolId) -> &[tir::Borrows] {
        self.lending.get(self, id, reader)
    }

    /// The typed forms of the `example` lines of function `id`, or of the `requires` lines
    /// of law `id`, with the definition's own form (`tir::lower_tests`), built on first
    /// use. `Err` when `id` has no typed form. The workspace must have no errors.
    pub fn tests(&self, id: SymbolId) -> Result<&tir::Tests, &str> {
        let Some(cell) = self.tests_slots().get(id as usize) else {
            return Err("it is not a definition");
        };
        cell.get_or_init(|| Box::new(tir::lower_tests(self, id)))
            .as_ref()
            .as_ref()
            .map_err(String::as_str)
    }

    /// Whether function `id` and its call graph run in the typed form, decided the first
    /// time a run asks and kept until a typed form it was decided from is dropped. `None`
    /// for an id that is not a definition.
    pub fn typed_answer(&self, id: SymbolId) -> Option<&tir::Answer> {
        self.answers.get(self, id)
    }

    /// How many times a run decided whether a call graph runs in the typed form.
    pub fn typed_decisions(&self) -> u64 {
        self.answers.decisions()
    }

    /// Whether the tests of definition `id` (`tests`) run in the typed form, decided the
    /// first time a run of them asks and kept as `typed_answer` keeps its answers. `None`
    /// for an id that is not a definition.
    pub fn tests_answer(&self, id: SymbolId) -> Option<&tir::Answer> {
        self.answers.get_tests(self, id)
    }

    /// The machine code where `start` runs, generated now with everything it can reach
    /// that has none yet, when it has none. `None` when the graph does not qualify or
    /// has no machine code.
    pub fn machine_code(&self, start: &tir::Start) -> Option<native::EntryCode> {
        if !start.answer.qualifies() {
            return None;
        }
        // A line's form has its definition's symbol.
        let symbol = start.func.symbol;
        let unit = match start.line {
            Some(_) => native::Unit::Tests(symbol),
            None => native::Unit::Func(symbol),
        };
        self.code_store().entry(self, unit, start.line)
    }

    /// The store of the machine code that runs now: the plain one while a check runs what
    /// the quick way left. `example_entries` is empty outside `run_examples`.
    pub(crate) fn code_store(&self) -> &native::CodeStore {
        if self.checks_quickly() && !self.example_entries.is_empty() {
            &self.tests_machine
        } else {
            &self.machine
        }
    }

    /// Whether tests run the quick way first: no mode is set for them, and the audit,
    /// which watches the instructions of machine code, is off.
    fn checks_quickly(&self) -> bool {
        self.examples_native.is_none() && !self.audits_proofs()
    }

    /// The code of the typed interpreter where `start` runs, translated now with
    /// everything it can reach that is not translated yet, and the index of its code.
    pub fn program(&self, start: &tir::Start) -> (Arc<tir::run::View>, u32) {
        self.programs.entry(self, start)
    }

    /// How many times this workspace translated a function for the typed interpreter:
    /// each function counts each time.
    pub fn functions_translated(&self) -> u64 {
        self.programs.functions_translated()
    }

    /// How many batches of machine code this workspace generated.
    pub fn code_batches(&self) -> u64 {
        self.machine.code_batches() + self.tests_machine.code_batches()
    }

    /// How many times this workspace generated the machine code of a function: each
    /// function counts each time its code is generated.
    pub fn functions_compiled(&self) -> u64 {
        self.machine.functions_compiled() + self.tests_machine.functions_compiled()
    }

    /// How many times the bound on mapped code dropped all machine code
    /// (`native::CodeStore::forget`).
    pub fn code_drops(&self) -> u64 {
        self.machine.code_drops() + self.tests_machine.code_drops()
    }

    /// The bytes of machine code mapped, and the bytes of the code still valid.
    pub fn code_bytes(&self) -> (usize, usize) {
        let (mapped, live) = self.machine.code_bytes();
        let (tests_mapped, tests_live) = self.tests_machine.code_bytes();
        (mapped + tests_mapped, live + tests_live)
    }

    /// The exhaustiveness work the last check of `id`'s body did: the pattern cells its
    /// matches visited and the comparisons they made, as the budget of `src/exhaust.rs`
    /// counts them. The tests of the checker's speed in `tests/patterns.rs`,
    /// `tests/review_budget.rs`, and `tests/review_or.rs` read it.
    #[doc(hidden)]
    pub fn match_work(&self, id: SymbolId) -> DefBudget {
        self.defs[id as usize]
            .as_ref()
            .map_or_else(DefBudget::default, |e| e.match_work)
    }

    /// How many times this workspace compiled the bytecode of a definition.
    pub fn chunk_builds(&self) -> u64 {
        self.chunk_builds.load(Ordering::Relaxed)
    }

    /// The steps the cases of every law this workspace ran took, `requires` lines
    /// included. `tests/review_laws.rs` reads it to check that `LAW_STEPS` stops a law.
    #[doc(hidden)]
    pub fn law_steps(&self) -> u64 {
        self.law_steps.load(Ordering::Relaxed)
    }

    /// Bytecode for a function with a body, compiled on first use. The workspace must
    /// have no errors.
    pub fn chunk(&self, id: SymbolId) -> Option<Arc<Chunk>> {
        self.shared_chunk(id).cloned()
    }

    /// The bytecode of `id` borrowed from the workspace, compiled on first use. It
    /// lives as long as the borrow, so a run can hold it without a reference count.
    /// During `run_examples`, an id from `EXAMPLE_IDS` names a part of an example, a
    /// `requires` line of a law, or a law's body.
    pub fn chunk_ref(&self, id: SymbolId) -> Option<&Chunk> {
        if id >= EXAMPLE_IDS {
            let &(func, n, part) = self.example_entries.get((id - EXAMPLE_IDS) as usize)?;
            let chunk = self.shared_chunk(func)?;
            if part == LAW_BODY {
                return Some(chunk);
            }
            let code = chunk.examples.get(n as usize)?;
            return match part {
                0 => Some(&code.test),
                1 => code.sides.as_ref().map(|s| &s.0),
                _ => code.sides.as_ref().map(|s| &s.1),
            };
        }
        self.shared_chunk(id).map(|chunk| &**chunk)
    }

    /// What entry `id` of a run of tests runs in the typed form, during `run_examples`:
    /// the definition, and the place of the line's part in `tir::Tests::parts`, or `None`
    /// for a law's body. `None` when `id` is not such an entry.
    pub fn test_entry(&self, id: SymbolId) -> Option<(SymbolId, Option<u32>)> {
        let at = id.checked_sub(EXAMPLE_IDS)?;
        let &(func, n, part) = self.example_entries.get(at as usize)?;
        if part == LAW_BODY {
            return Some((func, None));
        }
        let t = self.tests(func).ok()?;
        Some((func, Some(t.part(n as usize, part as usize)?)))
    }

    fn shared_chunk(&self, id: SymbolId) -> Option<&Arc<Chunk>> {
        let e = self.defs.get(id as usize)?.as_ref()?;
        let (f, law) = match &e.parsed.as_ref()?.kind {
            DefKind::Function(f) if !f.is_extern => (f, false),
            DefKind::Law(f) => (f, true),
            _ => return None,
        };
        let ann = e.ann.as_ref()?;
        let call_kind = |s: SymbolId| self.call_kind(s);
        let options = self.compile_options;
        Some(self.code_slots()[id as usize].get_or_init(|| {
            self.chunk_builds.fetch_add(1, Ordering::Relaxed);
            let chunk = if law {
                compile_law(id, f, ann, &e.text, &call_kind, options)
            } else {
                compile(id, f, ann, &e.text, &call_kind, options)
            };
            Arc::new(chunk)
        }))
    }

    /// How a call of `id` compiles. `list_update` and `map_update` are prelude functions
    /// that the compiler expands; their plain forms use other prelude functions. `wait`
    /// and the channel functions are instructions of their own.
    pub(crate) fn call_kind(&self, id: SymbolId) -> CallKind {
        let parsed = self.defs[id as usize]
            .as_ref()
            .and_then(|e| e.parsed.as_ref());
        if !matches!(parsed, Some(Def { kind: DefKind::Function(f), .. }) if f.is_extern) {
            return CallKind::Body;
        }
        let Some(prelude) = self.prelude else {
            return CallKind::Extern;
        };
        let in_prelude = |name: &str| self.modules.lookup(prelude, name);
        match self.headers[id as usize].as_ref() {
            Some(h) if h.module == prelude => match &*h.name {
                "list_update" => in_prelude("list_set")
                    .map_or(CallKind::Extern, |set| CallKind::ListUpdate { set }),
                "map_update" => match (in_prelude("map_get_or"), in_prelude("map_set")) {
                    (Some(get_or), Some(set)) => CallKind::MapUpdate { get_or, set },
                    _ => CallKind::Extern,
                },
                "wait" => CallKind::Wait,
                "channel" => CallKind::Channel(ChannelOp::Make),
                "send" => CallKind::Channel(ChannelOp::Send),
                "receive" => CallKind::Channel(ChannelOp::Receive),
                "close" => CallKind::Channel(ChannelOp::Close),
                "net_accept" => CallKind::NetSelect(crate::compile::NetSelectOp::Accept),
                "net_read" => CallKind::NetSelect(crate::compile::NetSelectOp::Read),
                "udp_recv" => CallKind::NetSelect(crate::compile::NetSelectOp::UdpRecv),
                "list_range" => CallKind::ListRange,
                _ => CallKind::Extern,
            },
            _ => CallKind::Extern,
        }
    }

    /// `module.name`.
    pub fn qualified_name(&self, id: SymbolId) -> String {
        match &self.headers[id as usize] {
            Some(h) => format!("{}.{}", self.modules.names[h.module as usize], h.name),
            None => format!("#{id}"),
        }
    }

    /// Functions with this name in any module, in program order.
    pub fn functions_named(&self, name: &str) -> Vec<SymbolId> {
        let mut out: Vec<SymbolId> = (0..self.headers.len() as SymbolId)
            .filter(|&id| {
                matches!(&self.headers[id as usize], Some(h) if &*h.name == name && h.shape == Shape::Function)
                    && self.modules.lookup(self.headers[id as usize].as_ref().map_or(0, |h| h.module), name) == Some(id)
            })
            .collect();
        out.sort_by_key(|&id| self.order_key(id));
        out
    }

    /// The file, line, and column of a span inside a definition.
    pub fn locate_span(&self, id: SymbolId, span: Span) -> Option<Location> {
        let base = self.first_line(id)?;
        self.locate_span_at(id, span, base)
    }

    /// The file, line, and column of a span inside a definition whose starting line
    /// (`base_line`, 1-based) is already known from a linear traversal of its file.
    pub fn locate_span_at(&self, id: SymbolId, span: Span, base_line: u32) -> Option<Location> {
        let e = self.defs.get(id as usize)?.as_ref()?;
        let f = &self.files[e.file as usize];
        Some(location(f, &e.text, span, base_line))
    }

    /// 1-based starting line of the first chunk in `file`.
    pub fn file_first_chunk_line(&self, file: &FileEntry) -> u32 {
        1 + count_newlines(&file.preamble_text)
    }

    /// Number of newlines in definition `id`'s source text.
    pub fn def_newlines(&self, id: SymbolId) -> u32 {
        count_newlines(self.def_text(id))
    }

    /// Whether `id` is an embedded standard-library definition reachable from strict user
    /// verification (`deny_open` or a `proved` module), as of the last `prove_stops`.
    pub fn is_strict_std_def(&self, id: SymbolId) -> bool {
        self.strict_reachable_std.contains(&id)
    }

    /// The line of its file on which a definition starts.
    fn first_line(&self, id: SymbolId) -> Option<u32> {
        let e = self.defs.get(id as usize)?.as_ref()?;
        let f = &self.files[e.file as usize];
        let mut base = 1 + count_newlines(&f.preamble_text);
        for &c in &f.chunks {
            if c == id {
                return Some(base);
            }
            base += count_newlines(self.def_text(c));
        }
        None
    }

    /// Whether `file` is the compiler-embedded prelude.
    pub fn is_prelude_file(&self, file: FileId) -> bool {
        self.files
            .get(file as usize)
            .is_some_and(|f| f.kind == FileKind::Prelude)
    }

    /// Whether `file` is an embedded built-in standard library module.
    pub fn is_std_file(&self, file: FileId) -> bool {
        self.files
            .get(file as usize)
            .is_some_and(|f| f.kind == FileKind::Std)
    }

    /// Whether `file` is compiler-embedded (the prelude or a built-in standard module).
    pub fn is_builtin_file(&self, file: FileId) -> bool {
        self.files
            .get(file as usize)
            .is_some_and(|f| f.kind != FileKind::User)
    }

    /// Whether `id` lives in the compiler-embedded prelude.
    pub fn is_prelude_def(&self, id: SymbolId) -> bool {
        self.defs
            .get(id as usize)
            .and_then(Option::as_ref)
            .is_some_and(|e| self.is_prelude_file(e.file))
    }

    /// Whether `id` lives in a compiler-embedded file (the prelude or a built-in standard module).
    pub fn is_builtin_def(&self, id: SymbolId) -> bool {
        self.defs
            .get(id as usize)
            .and_then(Option::as_ref)
            .is_some_and(|e| self.is_builtin_file(e.file))
    }

    /// Whether `id` lives in an embedded built-in standard library module.
    pub fn is_std_def(&self, id: SymbolId) -> bool {
        self.defs
            .get(id as usize)
            .and_then(Option::as_ref)
            .is_some_and(|e| self.is_std_file(e.file))
    }

    /// A hash of the project's files as they are now, to tell whether a trace was
    /// recorded against this program. The paths are the ones this workspace names its
    /// files by. Built-in compiler files (prelude and `<std>/*`) are left out (see `hash_program`).
    pub fn program_hash(&self) -> String {
        let user: Vec<(&str, String)> = (0..self.files.len())
            .filter(|&i| !self.is_builtin_file(i as FileId))
            .map(|i| (self.files[i].path.as_str(), self.file_text(i as FileId)))
            .collect();
        hash_program(user.iter().map(|(path, text)| (*path, text.as_str())))
    }

    /// Starts noting, for every definition re-checked from now on, what its body named
    /// and whether it was an old version before its first change.
    pub fn start_recording(&mut self) {
        self.recording = Some(Recording::default());
    }

    pub fn stop_recording(&mut self) -> Recording {
        self.recording.take().unwrap_or_default()
    }

    /// The definitions whose check read `id`, without `id` itself. A signature names a
    /// function or a law only in `replaced_by`, so an old version does not depend on the
    /// new one.
    pub fn dependents(&self, id: SymbolId) -> impl Iterator<Item = SymbolId> + '_ {
        let is_type =
            (self.headers[id as usize].as_ref()).is_some_and(|h| matches!(h.shape, Shape::Type(_)));
        let by_signature = is_type.then(|| self.iface_dependents[id as usize].iter());
        (by_signature.into_iter().flatten())
            .chain(self.body_dependents[id as usize].iter())
            .copied()
            .filter(move |&d| d != id)
    }

    /// Every place that names `id`: the definition that contains the name, and its span.
    pub fn references_to(&self, id: SymbolId) -> Vec<(SymbolId, Span)> {
        self.references(id, true)
    }

    /// Every place a function body names `id`. Signatures name functions only in
    /// `replaced_by`, which is not a call.
    pub fn calls_to(&self, id: SymbolId) -> Vec<(SymbolId, Span)> {
        self.references(id, false)
    }

    fn references(&self, id: SymbolId, with_signatures: bool) -> Vec<(SymbolId, Span)> {
        let mut holders: Vec<SymbolId> = self.iface_dependents[id as usize]
            .iter()
            .chain(self.body_dependents[id as usize].iter())
            .copied()
            .collect();
        holders.push(id);
        holders.sort_unstable();
        holders.dedup();
        let mut out = Vec::new();
        for h in holders {
            let Some(e) = &self.defs[h as usize] else {
                continue;
            };
            let sig_refs: &[(Span, SymbolId)] = if with_signatures { &e.iface_refs } else { &[] };
            let mut spans: Vec<Span> = sig_refs
                .iter()
                .chain(&e.body_refs)
                .filter(|(_, s)| *s == id)
                .map(|(span, _)| *span)
                .collect();
            spans.sort_by_key(|s| s.start);
            spans.dedup();
            out.extend(spans.into_iter().map(|s| (h, s)));
        }
        out
    }

    /// The position of a definition in its file.
    pub fn position_in_file(&self, id: SymbolId) -> Option<(FileId, usize)> {
        let file = self.defs.get(id as usize)?.as_ref()?.file;
        let pos = self.files[file as usize]
            .chunks
            .iter()
            .position(|&c| c == id)?;
        Some((file, pos))
    }

    /// Sorts definitions into program order: by file, then by place in the file. Ids
    /// are in that order only in a workspace that was just built: a definition added
    /// later has the highest id wherever it is. What a tool lists is in program order,
    /// so the answer does not depend on how the workspace came to be.
    pub fn sort_in_program_order<T>(&self, items: &mut [T], id: impl Fn(&T) -> SymbolId) {
        let wanted: HashSet<SymbolId> = items.iter().map(&id).collect();
        let files: BTreeSet<FileId> = wanted
            .iter()
            .filter_map(|&d| Some(self.defs.get(d as usize)?.as_ref()?.file))
            .collect();
        let mut place: HashMap<SymbolId, (FileId, usize)> = HashMap::new();
        for f in files {
            for (pos, c) in self.files[f as usize].chunks.iter().enumerate() {
                if wanted.contains(c) {
                    place.insert(*c, (f, pos));
                }
            }
        }
        // A removed definition has no place; it goes last, by id.
        items.sort_by_key(|item| {
            let d = id(item);
            (place.get(&d).copied().unwrap_or((FileId::MAX, 0)), d)
        });
    }

    pub fn lookup(&self, module: &str, name: &str) -> Option<SymbolId> {
        self.modules.lookup(self.modules.get(module)?, name)
    }

    pub fn def_text(&self, id: SymbolId) -> &str {
        self.defs[id as usize]
            .as_ref()
            .map_or("", |e| e.text.as_str())
    }

    pub fn file_id(&self, path: &str) -> Option<FileId> {
        self.files
            .iter()
            .position(|f| f.path == path)
            .map(|i| i as FileId)
    }

    /// The current source of a file, rebuilt from its definitions.
    pub fn file_text(&self, file: FileId) -> String {
        let f = &self.files[file as usize];
        let mut out = f.preamble_text.clone();
        for &id in &f.chunks {
            out.push_str(self.def_text(id));
        }
        out
    }

    pub fn definition_count(&self) -> usize {
        self.defs.iter().filter(|d| d.is_some()).count()
    }

    /// Errors only; lints are not counted.
    pub fn error_count(&self) -> usize {
        let defs: usize = self
            .with_diags
            .iter()
            .filter_map(|&id| self.defs[id as usize].as_ref())
            .map(|e| entry_diags(e).filter(|d| !is_lint(d.code)).count())
            .sum();
        let pre: usize = self.files.iter().map(|f| f.preamble_diags.len()).sum();
        defs + pre
    }

    /// Every diagnostic with its file, line, and column, in file order: errors, lints,
    /// failed examples, and failed laws.
    pub fn diagnostics(&self) -> Vec<Located> {
        self.collect(true)
    }

    /// Errors with their file, line, and column, in file order. This skips the work of
    /// finding lints.
    pub fn errors(&self) -> Vec<Located> {
        self.collect(false)
    }

    /// `lints` adds lints, failed examples, and failed laws to the errors.
    fn collect(&self, lints: bool) -> Vec<Located> {
        let mut out = Vec::new();
        let files_with_diags: HashSet<FileId> = self
            .with_diags
            .iter()
            .filter_map(|&id| self.defs[id as usize].as_ref().map(|e| e.file))
            .collect();
        for (fi, f) in self.files.iter().enumerate() {
            let import_lints: &[Diag] = if lints {
                f.import_lints
                    .get_or_init(|| self.unused_imports(fi as FileId))
                    .as_slice()
            } else {
                &[]
            };
            if f.preamble_diags.is_empty()
                && import_lints.is_empty()
                && !files_with_diags.contains(&(fi as FileId))
            {
                continue;
            }
            for d in f.preamble_diags.iter().chain(import_lints) {
                out.push(locate(f, d, &f.preamble_text, 1, None));
            }
            let mut base = 1 + count_newlines(&f.preamble_text);
            for &id in &f.chunks {
                let Some(e) = &self.defs[id as usize] else {
                    continue;
                };
                let symbol = self.headers[id as usize]
                    .as_ref()
                    .map(|h| h.name.to_string());
                for d in entry_diags(e).filter(|d| lints || !is_lint(d.code)) {
                    out.push(locate(f, d, &e.text, base, symbol.clone()));
                }
                if lints {
                    for d in self.test_diags(id, e).iter().chain(&self.stop_diags(id, e)) {
                        out.push(locate(f, d, &e.text, base, symbol.clone()));
                    }
                }
                base += count_newlines(&e.text);
            }
        }
        out
    }
}

impl Workspace {
    /// Runs the examples of every function, and every law, that can reach a definition
    /// changed since the last call, unless results for the same definitions are kept. A
    /// function or law is skipped while it or a definition it can reach has an error.
    /// Returns the definitions whose results changed, in id order.
    pub fn run_examples(&mut self) -> Vec<SymbolId> {
        let work = self.tests_to_run();
        let found = self.run_tests(&work.runs);
        self.keep_tests(work, found)
    }

    /// `prove_stops` and then `run_examples`, and what `run_examples` returns. In a
    /// workspace with no typed form made from sites yet, as one that was just built, the
    /// two go on at the same time: a test whose typed form needs the sites of a definition
    /// takes them, or decides them (`deciding`). In any other, forms made from sites that
    /// changed go first (`keep_stops`).
    pub fn prove_and_test(&mut self) -> Vec<SymbolId> {
        let stops = self.stops_to_decide();
        let tests = self.tests_to_run();
        let apart = self.threads <= 1
            || self.analysed.get().is_some()
            || stops.todo.is_empty()
            || tests.runs.is_empty();
        let found = if apart {
            self.decide_stops(&stops.todo);
            None
        } else {
            let ((), found) = par::both(
                || self.decide_stops(&stops.todo),
                || self.run_tests(&tests.runs),
            );
            Some(found)
        };
        self.keep_stops(stops);
        let found = found.unwrap_or_else(|| self.run_tests(&tests.runs));
        self.keep_tests(tests, found)
    }

    /// The tests that `run_examples` runs, each with its entry ids (`example_entries`).
    fn tests_to_run(&mut self) -> TestsToRun {
        let mut affected = Vec::new();
        if std::mem::take(&mut self.all_examples_dirty) {
            self.examples_dirty.clear();
            for (id, entry) in self.defs.iter().enumerate() {
                let Some(e) = entry else {
                    continue;
                };
                if self.is_std_file(e.file) {
                    continue;
                }
                if has_tests(e) || e.results.is_some() || e.results_before.is_some() {
                    affected.push(id as SymbolId);
                }
            }
        } else {
            let dirty = std::mem::take(&mut self.examples_dirty);
            let mut todo: Vec<SymbolId> = dirty.iter().copied().collect();
            let mut seen: HashSet<SymbolId> = dirty.into_iter().collect();
            while let Some(id) = todo.pop() {
                let Some(e) = self.defs.get(id as usize).and_then(Option::as_ref) else {
                    continue;
                };
                if !self.is_std_file(e.file)
                    && (has_tests(e) || e.results.is_some() || e.results_before.is_some())
                {
                    affected.push(id);
                }
                for &d in self.iface_dependents[id as usize]
                    .iter()
                    .chain(self.body_dependents[id as usize].iter())
                {
                    if seen.insert(d) {
                        todo.push(d);
                    }
                }
            }
            affected.sort_unstable();
        }
        let mut hashes = HashMap::new();
        let mut changed = Vec::new();
        let mut to_run = Vec::new();
        for id in affected {
            let e = self.defs[id as usize]
                .as_ref()
                .expect("affected ids are live");
            let key = if has_tests(e) {
                self.example_key(id, &mut hashes)
            } else {
                None
            };
            let e = self.defs[id as usize]
                .as_mut()
                .expect("affected ids are live");
            if !has_tests(e) {
                e.results_before = None;
            }
            match key {
                None => {
                    if let Some(r) = e.results.take() {
                        e.results_before = Some(r);
                        changed.push(id);
                    }
                }
                Some(k) if e.results.as_ref().is_some_and(|r| r.key == k) => {}
                Some(k) if e.results_before.as_ref().is_some_and(|r| r.key == k) => {
                    std::mem::swap(&mut e.results, &mut e.results_before);
                    changed.push(id);
                }
                Some(k) => to_run.push((id, k)),
            }
        }
        // Each part of each example, and each `requires` line of each law, to run gets
        // an entry id for `vm::run`.
        self.example_entries.clear();
        let mut runs = Vec::with_capacity(to_run.len());
        for (id, key) in to_run {
            let e = self.defs[id as usize].as_ref();
            let law = e.is_some_and(is_law);
            let n = e.map_or(0, |e| match e.parsed.as_ref().map(|d| &d.kind) {
                Some(DefKind::Function(f)) => f.examples.len(),
                Some(DefKind::Law(f)) => f.requires.len(),
                _ => 0,
            });
            let first = self.example_entries.len();
            for i in 0..n as u32 {
                let parts = if law { 1 } else { 3 };
                for part in 0..parts {
                    self.example_entries.push((id, i, part));
                }
            }
            if law {
                self.example_entries.push((id, 0, LAW_BODY));
            }
            runs.push(TestRun {
                id,
                key,
                first,
                n,
                law,
            });
        }
        TestsToRun { runs, changed }
    }

    /// Keeps what the tests of `work` found, and returns the definitions whose results
    /// changed, in id order.
    fn keep_tests(&mut self, work: TestsToRun, found: Vec<Found>) -> Vec<SymbolId> {
        let TestsToRun { runs, mut changed } = work;
        self.example_entries.clear();
        for (&TestRun { id, key, .. }, found) in runs.iter().zip(found) {
            match &found {
                Found::Examples { run, .. } => self.examples_executed += *run as u64,
                Found::Law(_) => self.laws_executed += 1,
            }
            let e = self.defs[id as usize].as_mut().expect("ran its tests");
            e.results_before = e.results.replace(TestResults { key, found });
            changed.push(id);
        }
        changed.sort_unstable();
        changed.dedup();
        for &id in &changed {
            self.index_diags(id);
        }
        changed
    }

    /// Runs the tests of `runs` and returns what each found, in their order.
    ///
    /// With no mode set (`examples_native`), each first runs the quick way, and what
    /// `run_quickly` leaves runs in the `typed` mode with plain code (`tests_machine`),
    /// which gives every failure that a check reports. A workspace that audits proofs
    /// runs them all in the `typed` mode.
    fn run_tests(&self, runs: &[TestRun]) -> Vec<Found> {
        if !self.checks_quickly() {
            let native = self.examples_native.unwrap_or(vm::Native::Typed);
            return self.run_tests_in(runs, native);
        }
        let found = par_map_slow(runs, self.threads, |_, run| self.run_quickly(run));
        let left: Vec<TestRun> = (runs.iter().zip(&found))
            .filter(|(_, found)| found.is_none())
            .map(|(&run, _)| run)
            .collect();
        let mut rest = self.run_tests_in(&left, vm::Native::Typed).into_iter();
        (found.into_iter())
            .map(|f| f.or_else(|| rest.next()).expect("a run has a result"))
            .collect()
    }

    /// Runs the tests of `runs` in mode `native`.
    fn run_tests_in(&self, runs: &[TestRun], native: vm::Native) -> Vec<Found> {
        if native != vm::Native::Off {
            self.prepare_tests_code(runs, native);
        }
        par_map_slow(runs, self.threads, |_, run| {
            if run.law {
                let (found, steps) = self.run_law(run, native, LAW_STEPS);
                self.law_steps.fetch_add(steps, Ordering::Relaxed);
                found
            } else {
                self.run_examples_of(run, native)
            }
        })
    }

    /// Runs the tests of `run` as bytecode with `QUICK_STEPS` steps for all of them.
    /// Returns what they found when every example is true, or the law holds for every
    /// case, within those steps, and `None` for anything else.
    ///
    /// Most examples and laws take a few hundred steps in functions that the check runs
    /// once. Bytecode is compiled for the functions a run reaches, in a small part of the
    /// time that the typed form and the machine code of every function in reach take. The
    /// modes agree on every result, so a test that passes here passes in each of them.
    fn run_quickly(&self, run: &TestRun) -> Option<Found> {
        if run.law {
            let (found, steps) = self.run_law(run, vm::Native::Off, QUICK_STEPS);
            let passed = found == Found::Law(None) && steps <= QUICK_STEPS;
            return passed.then(|| {
                self.law_steps.fetch_add(steps, Ordering::Relaxed);
                found
            });
        }
        let mut steps_left = QUICK_STEPS;
        for i in 0..run.n {
            let limits = Limits {
                max_steps: Some(steps_left),
                native: vm::Native::Off,
                tasks: 1,
            };
            let mut host = NoEffects("an example", false);
            let (result, stats) =
                vm::run_with_stats(self, run.example(i, 0), Vec::new(), &mut host, limits);
            if !matches!(result, Ok(Value::Bool(true))) {
                return None;
            }
            steps_left = steps_left.saturating_sub(stats.steps);
        }
        Some(Found::Examples {
            run: run.n,
            failures: Vec::new(),
        })
    }

    /// Makes the typed form of each definition that the tests of `runs` can reach through
    /// names, on the check's threads. Without it the first test to be answered makes the
    /// forms of its whole graph on one thread, and the tests that share the graph wait. A
    /// form reads what its callees do with their parameters, so those come first.
    fn make_typed_forms(&self, runs: &[TestRun]) {
        if self.threads <= 1 {
            return;
        }
        let mut reached: Vec<SymbolId> = runs.iter().map(|run| run.id).collect();
        let mut seen: HashSet<SymbolId> = reached.iter().copied().collect();
        let mut at = 0;
        while let Some(&id) = reached.get(at) {
            at += 1;
            let e = self.defs[id as usize]
                .as_ref()
                .expect("a test names live definitions");
            for &d in e.iface_deps.syms.iter().chain(&e.body_deps.syms) {
                if seen.insert(d) {
                    reached.push(d);
                }
            }
        }
        par_map_slow(&reached, self.threads, |_, &id| self.param_uses(id).is_ok());
        par_map_slow(&reached, self.threads, |_, &id| self.typed(id).is_ok());
    }

    /// Generates the code of every test of `runs` (`run_examples`) before they run, in
    /// the mode they run in, `native`: in one batch of machine code, or translated for the
    /// typed interpreter. The tests are the lines of each definition's tests, and each
    /// law's body. The answers, and with them the typed forms, are decided on the check's
    /// threads first.
    fn prepare_tests_code(&self, runs: &[TestRun], native: vm::Native) {
        self.make_typed_forms(runs);
        let units: Vec<Vec<native::Unit>> =
            par_map_slow(runs, self.threads, |_, &TestRun { id, n, law, .. }| {
                let Some(answer) = self.tests_answer(id) else {
                    return Vec::new();
                };
                if !answer.qualifies() {
                    return Vec::new();
                }
                let mut units = Vec::with_capacity(2);
                if n > 0 {
                    units.push(native::Unit::Tests(id));
                }
                if law {
                    units.push(native::Unit::Func(id));
                }
                units
            });
        let units = units.concat();
        match native {
            vm::Native::Typed => self.code_store().prepare(self, &units),
            _ => self.programs.prepare(self, &units),
        }
    }

    /// A hash of the definitions `id` can reach through what they name, `id` included, or
    /// `None` when one of them has an error. The hash does not depend on ids, so results
    /// keep their meaning in a rebuilt workspace. `hashes` keeps each definition's hash
    /// for one batch.
    fn example_key(&self, id: SymbolId, hashes: &mut HashMap<SymbolId, u64>) -> Option<u64> {
        let mut todo = vec![id];
        let mut seen = HashSet::from([id]);
        let mut key = 0u64;
        while let Some(s) = todo.pop() {
            let e = self.defs[s as usize].as_ref()?;
            if has_error(e) {
                return None;
            }
            let h = *hashes.entry(s).or_insert_with(|| {
                use std::hash::Hasher;
                let mut h = Fnv::new();
                h.write(self.files[e.file as usize].path.as_bytes());
                h.write(&[0]);
                h.write(e.text.as_bytes());
                h.finish()
            });
            key = key.wrapping_add(h);
            for &d in e.iface_deps.syms.iter().chain(&e.body_deps.syms) {
                if seen.insert(d) {
                    todo.push(d);
                }
            }
        }
        Some(key)
    }

    /// Runs the examples of `run` in mode `native`.
    fn run_examples_of(&self, run: &TestRun, native: vm::Native) -> Found {
        let &TestRun { id, n, .. } = run;
        let limits = Limits {
            max_steps: Some(EXAMPLE_STEPS),
            native,
            tasks: 1,
        };
        let module = self.headers[id as usize].as_ref().map_or(0, |h| h.module);
        let run = |i: usize, part: usize| {
            vm::run(
                self,
                run.example(i, part),
                Vec::new(),
                &mut NoEffects("an example", false),
                limits,
            )
        };
        let mut failures = Vec::new();
        for i in 0..n {
            let outcome = match run(i, 0) {
                Ok(Value::Bool(true)) => continue,
                Ok(_) => {
                    // An example that does not show its sides has no code for them.
                    let sides =
                        self.side_type(id, i, native)
                            .and_then(|t| match (run(i, 1), run(i, 2)) {
                                (Ok(l), Ok(r)) => {
                                    Some((self.shown(&l, t, module), self.shown(&r, t, module)))
                                }
                                _ => None,
                            });
                    ExampleOutcome::False(sides)
                }
                Err(trap) => {
                    let mut frames = trap.frames;
                    // The outermost frame is the example itself.
                    frames.pop();
                    frames.truncate(EXAMPLE_FRAMES);
                    ExampleOutcome::Stopped(trap.message, self.named_frames(&frames))
                }
            };
            failures.push(ExampleFailure { index: i, outcome });
        }
        Found::Examples { run: n, failures }
    }

    /// The type of the two sides of example `i` of function `id`, when it shows them: from
    /// the typed forms of its lines in the `tir` and `typed` modes, which run them, and
    /// from its bytecode in the others.
    fn side_type(&self, id: SymbolId, i: usize, native: vm::Native) -> Option<&Ty> {
        if native != vm::Native::Off {
            let line = self.tests(id).ok()?.lines.get(i)?;
            return line.sides.as_ref().map(|s| &s.2);
        }
        let code = self.chunk_ref(id)?.examples.get(i)?;
        code.sides.as_ref().map(|s| &s.2)
    }

    /// Runs the law of `run` in mode `native` on generated inputs until a case fails,
    /// every case has run, or the cases have taken `most` steps. Its `n` `requires` lines
    /// have the entry ids from `EXAMPLE_IDS + first`, and its body the one after those.
    /// The inputs depend only on the law's qualified name, so they are the same on every
    /// run and every machine. Returns the steps of the cases too, which are over `most`
    /// only when they ran out.
    fn run_law(&self, run: &TestRun, native: vm::Native, most: u64) -> (Found, u64) {
        let mut steps = 0;
        let found = self.law_cases(run, native, most, &mut steps);
        (Found::Law(found), steps)
    }

    /// `run_law`: the first failure, and in `steps` the steps the cases took.
    fn law_cases(
        &self,
        run: &TestRun,
        native: vm::Native,
        most: u64,
        steps: &mut u64,
    ) -> Option<LawFailure> {
        let &TestRun { id, first, n, .. } = run;
        let Some(Iface::Law(sig)) = &self.ifaces[id as usize] else {
            return None;
        };
        let module = self.headers[id as usize].as_ref().map_or(0, |h| h.module);
        let mut rng = Rng::new({
            use std::hash::Hasher;
            let mut h = Fnv::new();
            h.write(self.qualified_name(id).as_bytes());
            h.finish()
        });
        let mut generator = Generator::new(self);
        let mut host = NoEffects("a law", false);
        let constraints = self.defs[id as usize]
            .as_ref()
            .and_then(|d| d.parsed.as_ref())
            .and_then(|p| match &p.kind {
                DefKind::Law(f) => LawConstraints::from_fn(f, &sig.params),
                _ => None,
            });
        let cases = if sig.params.is_empty() { 1 } else { LAW_CASES };
        let mut kept = 0;
        for i in 0..cases {
            let size = (i / 10) as u32;
            let args: Vec<Value> = match &constraints {
                Some(c) => c.sample(&sig.params, &mut generator, size, i == 0, &mut rng),
                None => sig
                    .params
                    .iter()
                    .map(|(_, t)| generator.value(t, size, &mut rng))
                    .collect(),
            };
            let case = || LawCase {
                number: i + 1,
                of: cases,
                inputs: sig
                    .params
                    .iter()
                    .zip(&args)
                    .map(|((p, t), v)| format!("{p}: {}", self.shown(v, t, module)))
                    .collect(),
            };
            // Each `requires` line, then the body.
            let entries = (0..=n).map(|c| EXAMPLE_IDS + (first + c) as SymbolId);
            let mut rejected = false;
            for (k, entry) in entries.enumerate() {
                let limit = most.saturating_sub(*steps).min(LAW_CASE_STEPS);
                let limits = Limits {
                    max_steps: Some(limit),
                    native,
                    tasks: 1,
                };
                let (result, stats) =
                    vm::run_with_stats(self, entry, args.clone(), &mut host, limits);
                *steps += stats.steps;
                match result {
                    Ok(Value::Bool(true)) => {}
                    Ok(_) if k < n => {
                        rejected = true;
                        break;
                    }
                    Ok(_) => return Some(LawFailure::False(case())),
                    // The steps of the whole law ran out, not those of this case.
                    Err(_) if stats.steps > limit && limit < LAW_CASE_STEPS => {
                        return None;
                    }
                    Err(trap) => {
                        let mut frames = trap.frames;
                        frames.truncate(EXAMPLE_FRAMES);
                        let frames = self.named_frames(&frames);
                        return Some(LawFailure::Stopped(case(), trap.message, frames));
                    }
                }
            }
            if !rejected {
                kept += 1;
            }
        }
        if kept < LAW_MIN_CASES.min(cases) {
            return Some(LawFailure::Rejected {
                rejected: cases - kept,
                cases,
            });
        }
        None
    }

    /// A value as Rift source in `module`, cut to `EXAMPLE_VALUE_CHARS`: `-5`, `"a\n"`,
    /// `[1, 2]`, `Some(true)`, `Pair { name: "a", count: 1 }`, `Shape.Box(1, "x")`. A
    /// map is written with `map_set` and `map_empty`.
    fn shown(&self, v: &Value, t: &Ty, module: ModuleId) -> String {
        let mut text = String::new();
        // A character is at most four bytes, so this many bytes hold more than the cut.
        self.write_value(&mut text, v, t, module, 4 * EXAMPLE_VALUE_CHARS);
        match text.char_indices().nth(EXAMPLE_VALUE_CHARS) {
            Some((cut, _)) => format!("{}...", &text[..cut]),
            None => text,
        }
    }

    /// A value as Rift source in `module`, as an example's note shows it, cut to at most
    /// `bytes` bytes at a character boundary, and whether it was cut. A listener, a
    /// connection, and a channel show their ids (`Conn #3`), and a value of a type
    /// parameter `?`.
    pub fn value_text(&self, v: &Value, t: &Ty, module: ModuleId, bytes: usize) -> (String, bool) {
        let mut text = String::new();
        self.write_value(&mut text, v, t, module, bytes);
        if text.len() <= bytes {
            return (text, false);
        }
        let mut cut = bytes;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        (text, true)
    }

    /// Writes `v` as Rift source. It stops early once `out` holds more than `limit` bytes.
    fn write_value(&self, out: &mut String, v: &Value, t: &Ty, module: ModuleId, limit: usize) {
        use std::fmt::Write;
        if out.len() > limit {
            return;
        }
        let each = |out: &mut String, items: &mut dyn Iterator<Item = (&Value, &Ty)>| {
            for (i, (x, t)) in items.enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                self.write_value(out, x, t, module, limit);
            }
        };
        let payload = |v: &Value| match v {
            Value::Variant(_, Some(f)) => f.to_vec(),
            _ => Vec::new(),
        };
        match t {
            Ty::Unit => out.push_str("()"),
            Ty::Bool => out.push_str(if v.as_bool() { "true" } else { "false" }),
            Ty::Int(IntKind::U64) => {
                let _ = write!(out, "{}", v.as_int() as u64);
            }
            Ty::Int(_) => {
                let _ = write!(out, "{}", v.as_int());
            }
            Ty::F64 => out.push_str(crate::text::of_f64(v.as_f64()).as_text()),
            Ty::Text => out.push_str(&quoted(v.as_text())),
            Ty::Bytes => {
                out.push_str("bytes_of_hex(\"");
                for b in v.as_bytes().as_slice() {
                    let _ = write!(out, "{b:02x}");
                }
                out.push_str("\")");
            }
            Ty::List(e) => {
                out.push('[');
                let items: Vec<Value> = v.as_list().iter().collect();
                each(out, &mut items.iter().map(|x| (x, &**e)));
                out.push(']');
            }
            Ty::Map(k, x) => {
                let m = v.as_map();
                let types = format!(
                    "<{}, {}>",
                    self.type_source(k, module),
                    self.type_source(x, module)
                );
                for _ in 0..m.len() {
                    let _ = write!(out, "map_set{types}(");
                }
                let _ = write!(out, "map_empty{types}()");
                for (key, value) in m.iter() {
                    out.push_str(", ");
                    each(out, &mut [(key, &**k), (value, &**x)].into_iter());
                    out.push(')');
                }
            }
            Ty::Option(e) => match v {
                Value::Variant(0, Some(f)) => {
                    out.push_str("Some(");
                    self.write_value(out, &f[0], e, module, limit);
                    out.push(')');
                }
                _ => out.push_str("None"),
            },
            Ty::Result(ok, err) => {
                let (name, t) = match v {
                    Value::Variant(0, _) => ("Ok(", ok),
                    _ => ("Err(", err),
                };
                out.push_str(name);
                self.write_value(out, &payload(v)[0], t, module, limit);
                out.push(')');
            }
            Ty::Named(id, args) => {
                let name = self.type_source(&Ty::Named(*id, Vec::new()), module);
                match self.ifaces[*id as usize].as_ref() {
                    Some(Iface::Nominal { inner, .. }) => {
                        let _ = write!(out, "{name}(");
                        self.write_value(out, v, &check::subst(inner, args), module, limit);
                        out.push(')');
                    }
                    Some(Iface::Record { fields, .. }) => {
                        let Value::Record(values) = v else {
                            out.push('?');
                            return;
                        };
                        let _ = write!(out, "{} {{", self.type_source(t, module));
                        for (i, ((field, ft), x)) in fields.iter().zip(values.iter()).enumerate() {
                            let _ = write!(out, "{} {field}: ", if i > 0 { "," } else { "" });
                            self.write_value(out, x, &check::subst(ft, args), module, limit);
                        }
                        out.push_str(if fields.is_empty() { "}" } else { " }" });
                    }
                    Some(Iface::Union { variants, .. }) => {
                        let Value::Variant(tag, _) = v else {
                            out.push('?');
                            return;
                        };
                        let Some((case, tys)) = variants.get(*tag as usize) else {
                            out.push('?');
                            return;
                        };
                        let _ = write!(out, "{name}.{case}");
                        if !tys.is_empty() {
                            let tys: Vec<Ty> = tys.iter().map(|t| check::subst(t, args)).collect();
                            let values = payload(v);
                            out.push('(');
                            each(out, &mut values.iter().zip(&tys));
                            out.push(')');
                        }
                    }
                    _ => out.push('?'),
                }
            }
            Ty::Channel(_) | Ty::Listener | Ty::Conn | Ty::UdpSocket => match v {
                Value::Handle(h) => match h.view() {
                    crate::handle::View::Channel(c) => {
                        let _ = write!(out, "Channel {}", c.id());
                    }
                    crate::handle::View::Socket(s) => {
                        let kind = match t {
                            Ty::Listener => "Listener",
                            Ty::UdpSocket => "UdpSocket",
                            _ => "Conn",
                        };
                        let _ = write!(out, "{kind} {}", s.id());
                    }
                    crate::handle::View::Task(_) => out.push('?'),
                },
                _ => out.push('?'),
            },
            // A task has no id to show.
            Ty::Task(_) => out.push_str("Task"),
            Ty::Fn(_) | Ty::Param(_) | Ty::Error => out.push('?'),
        }
    }

    /// A type as Rift source in `module`: a type from another module, except the
    /// prelude, gets its module name.
    pub fn type_source(&self, t: &Ty, module: ModuleId) -> String {
        let list = |ts: &[&Ty]| {
            let parts: Vec<String> = ts.iter().map(|t| self.type_source(t, module)).collect();
            parts.join(", ")
        };
        match t {
            Ty::Unit => "Unit".into(),
            Ty::Bool => "Bool".into(),
            Ty::Text => "Text".into(),
            Ty::Bytes => "Bytes".into(),
            Ty::F64 => "F64".into(),
            Ty::Int(k) => k.name().into(),
            Ty::Option(x) => format!("Option<{}>", list(&[x])),
            Ty::List(x) => format!("List<{}>", list(&[x])),
            Ty::Task(x) => format!("Task<{}>", list(&[x])),
            Ty::Channel(x) => format!("Channel<{}>", list(&[x])),
            Ty::Listener => "Listener".into(),
            Ty::Conn => "Conn".into(),
            Ty::UdpSocket => "UdpSocket".into(),
            Ty::Result(a, b) => format!("Result<{}>", list(&[a, b])),
            Ty::Map(k, v) => format!("Map<{}>", list(&[k, v])),
            Ty::Named(id, args) => {
                let Some(h) = &self.headers[*id as usize] else {
                    return "?".into();
                };
                let mut s = String::new();
                if h.module != module && Some(h.module) != self.prelude {
                    s.push_str(&self.modules.names[h.module as usize]);
                    s.push('.');
                }
                s.push_str(&h.name);
                if !args.is_empty() {
                    let args: Vec<&Ty> = args.iter().collect();
                    s.push_str(&format!("<{}>", list(&args)));
                }
                s
            }
            Ty::Fn(_) | Ty::Param(_) | Ty::Error => "?".into(),
        }
    }

    /// The diagnostics of the examples of a definition, or of a law, that failed when they
    /// last ran.
    fn test_diags(&self, id: SymbolId, e: &DefEntry) -> Vec<Diag> {
        let (Some(r), Some(def)) = (&e.results, &e.parsed) else {
            return Vec::new();
        };
        if has_error(e) {
            return Vec::new();
        }
        let name = &def.name.text;
        let (DefKind::Function(f), Found::Examples { failures, .. }) = (&def.kind, &r.found) else {
            if let Found::Law(Some(failure)) = &r.found {
                return vec![self.law_diag(id, name, def.name.span, failure)];
            }
            return Vec::new();
        };
        let mut out = Vec::new();
        for failure in failures {
            let Some(at) = f.examples.get(failure.index) else {
                continue;
            };
            let span = f.exprs[at.0 as usize].span;
            let n = failure.index + 1;
            out.push(match &failure.outcome {
                ExampleOutcome::False(sides) => {
                    let msg = format!("example {n} of `{name}` is false");
                    let mut d = Diag::error("EXA001", msg, span);
                    if let Some((left, right)) = sides {
                        d = d
                            .note(format!("left: {left}"))
                            .note(format!("right: {right}"));
                    }
                    d
                }
                ExampleOutcome::Stopped(message, frames) => {
                    let msg = format!("example {n} of `{name}` stopped: {message}");
                    let mut d = Diag::error("EXA002", msg, span);
                    for frame in frames {
                        d = d.note(self.frame_note(frame));
                    }
                    d
                }
            });
        }
        out
    }

    /// The diagnostic of a law that failed, on the law's name. A law the checker proved
    /// for every input (`stops::law`) that is false, or that stops with an error a site
    /// stands for, shows a defect of Rift: the message is then the report of that, and
    /// a workspace that audits proofs panics with it, as for a proved site that stopped.
    fn law_diag(&self, id: SymbolId, name: &str, span: Span, failure: &LawFailure) -> Diag {
        let (code, case, stopped, frames) = match failure {
            LawFailure::False(case) => ("LAW001", case, None, &[][..]),
            LawFailure::Stopped(case, message, frames) => {
                ("LAW002", case, Some(message.as_str()), &frames[..])
            }
            LawFailure::Rejected { rejected, cases } => {
                return Diag::error(
                    "LAW006",
                    format!("the `requires` of law `{name}` rejected {rejected} of {cases} inputs"),
                    span,
                );
            }
        };
        let report = crate::stops::law::failed_proof(self, id, stopped, &case.inputs);
        if let (Some(report), true) = (&report, self.audit) {
            panic!("{report}");
        }
        let defect = report.is_some();
        let message = report.unwrap_or_else(|| match stopped {
            Some(message) => format!("law `{name}` stopped: {message}"),
            None => format!("law `{name}` is false"),
        });
        let mut d = Diag::error(code, message, span);
        for input in &case.inputs {
            d = d.note(input.clone());
        }
        for frame in frames {
            d = d.note(self.frame_note(frame));
        }
        d = d.note(format!("case {} of {}", case.number, case.of));
        if defect {
            d = d.note(
                "the checker proved this law for every input: this is a defect of Rift, not of the program",
            );
        }
        d
    }

    /// The frames of a run with each definition by its name.
    fn named_frames(&self, frames: &[(SymbolId, Span)]) -> Vec<Frame> {
        let named = |&(id, span): &(SymbolId, Span)| Frame {
            name: self.qualified_name(id),
            span,
        };
        frames.iter().map(named).collect()
    }

    /// The definition a frame names, as it is now.
    pub fn frame_definition(&self, frame: &Frame) -> Option<SymbolId> {
        let (module, name) = frame.name.split_once('.')?;
        self.lookup(module, name)
    }

    /// A note for one call frame: `at m.f (file.rift:3:10)`.
    fn frame_note(&self, frame: &Frame) -> String {
        let func = &frame.name;
        let at = self
            .frame_definition(frame)
            .and_then(|id| self.locate_span(id, frame.span));
        match at {
            Some(at) => format!("at {func} ({}:{}:{})", at.file, at.line, at.col),
            None => format!("at {func}"),
        }
    }

    /// The failed examples and laws of these definitions, with their file, line, and
    /// column, in file order.
    pub fn test_diagnostics(&self, ids: &[SymbolId]) -> Vec<Located> {
        let mut ids = ids.to_vec();
        ids.sort_by_key(|&id| self.order_key(id));
        let mut out = Vec::new();
        for id in ids {
            let (Some(e), Some(base)) = (self.defs[id as usize].as_ref(), self.first_line(id))
            else {
                continue;
            };
            let f = &self.files[e.file as usize];
            let symbol = self.headers[id as usize]
                .as_ref()
                .map(|h| h.name.to_string());
            for d in self.test_diags(id, e) {
                out.push(locate(f, &d, &e.text, base, symbol.clone()));
            }
        }
        out
    }

    fn cached_test_counts(&self) -> ((usize, usize), (usize, usize)) {
        *self.test_counts.get_or_init(|| {
            let mut ex = (0usize, 0usize);
            let mut law = (0usize, 0usize);
            for r in self
                .defs
                .iter()
                .flatten()
                .filter_map(|e| e.results.as_ref())
            {
                match &r.found {
                    Found::Examples { run, failures } => {
                        ex.0 += run;
                        ex.1 += failures.len();
                    }
                    Found::Law(failure) => {
                        law.0 += 1;
                        law.1 += usize::from(failure.is_some());
                    }
                }
            }
            (ex, law)
        })
    }

    /// How many examples ran, and how many of those failed, as of the last
    /// `run_examples`.
    pub fn example_counts(&self) -> (usize, usize) {
        self.cached_test_counts().0
    }

    /// How many laws ran, and how many of those failed, as of the last `run_examples`.
    pub fn law_counts(&self) -> (usize, usize) {
        self.cached_test_counts().1
    }

    /// How many examples this workspace has run, counting each run of each example.
    pub fn examples_executed(&self) -> u64 {
        self.examples_executed
    }

    /// How many times this workspace has run a law.
    pub fn laws_executed(&self) -> u64 {
        self.laws_executed
    }

    /// Takes the example and law results of `old` for the definitions of the same name,
    /// so that a rebuilt workspace runs only the examples and laws whose definitions
    /// changed. Results are reused only when their definitions hash the same here (see
    /// `example_key`).
    pub fn adopt_examples(&mut self, old: &Workspace) {
        if self.test_counts.get().is_some() {
            self.test_counts = OnceLock::new();
        }
        for id in 0..self.defs.len() as SymbolId {
            if self.is_std_def(id) || !self.defs[id as usize].as_ref().is_some_and(has_tests) {
                continue;
            }
            let name = self.qualified_name(id);
            let Some(prev) = name
                .split_once('.')
                .and_then(|(m, n)| old.lookup(m, n))
                .and_then(|o| old.defs[o as usize].as_ref())
            else {
                continue;
            };
            // Results hold no ids (`Frame`), so they are taken as they are.
            let (results, before) = (prev.results.clone(), prev.results_before.clone());
            let e = self.defs[id as usize].as_mut().expect("checked above");
            e.results = results;
            e.results_before = before;
            // A failed example is a diagnostic; `run_examples` indexes only the
            // definitions whose results it changes, and these it may keep.
            self.index_diags(id);
        }
    }

    /// Decides the sites (`crate::stops`) of every function and law that changed, or
    /// that names a definition that changed, since the last call, unless the sites kept
    /// were decided from the same texts (`stops_key`). A definition has no sites while
    /// it or a definition it names has an error. Returns the definitions decided, in id
    /// order.
    ///
    /// A caller that runs the tests too calls `prove_and_test`: the typed forms that
    /// examples and laws run take their flags from the sites decided here, and
    /// `run_examples` before this decides them again (`analysed`).
    pub fn prove_stops(&mut self) -> Vec<SymbolId> {
        let work = self.stops_to_decide();
        self.decide_stops(&work.todo);
        self.keep_stops(work)
    }

    /// The definitions that `prove_stops` decides, with a place for the sites of each in
    /// `deciding`.
    fn stops_to_decide(&mut self) -> StopsToDecide {
        let mut affected: Vec<SymbolId> = if std::mem::take(&mut self.all_stops_dirty) {
            self.stops_dirty.clear();
            (0..self.defs.len() as SymbolId).collect()
        } else {
            let dirty = std::mem::take(&mut self.stops_dirty);
            // Sites can read a direct callee's contracts or body. Their types
            // depend on the definitions the callee names. Follow two steps of users.
            let mut affected: BTreeSet<SymbolId> = dirty;
            for _ in 0..2 {
                let mut more = Vec::new();
                for &id in &affected {
                    for users in [&self.iface_dependents, &self.body_dependents] {
                        if let Some(set) = users.get(id as usize) {
                            more.extend(set.iter().copied());
                        }
                    }
                }
                affected.extend(more);
            }
            if !self.lemma_users.is_empty() && !affected.is_empty() {
                for &u in &self.lemma_users {
                    affected.insert(u);
                    for deps in [&self.iface_dependents, &self.body_dependents] {
                        if let Some(set) = deps.get(u as usize) {
                            affected.extend(set.iter().copied());
                        }
                    }
                }
            }
            affected.into_iter().collect()
        };
        // Any built-in standard module definition reachable from:
        //  (a) a user `law` (so `stops::law::verdict` can prove the law), or
        //  (b) a user definition under strict stop verification (`deny_open` or a `proved` file)
        // must have its stop sites decided so strict verification is sound across stdlib calls.
        let mut law_needed_std: HashSet<SymbolId> = HashSet::new();
        let mut new_strict_std: HashSet<SymbolId> = HashSet::new();
        if self.files.iter().any(|f| f.kind == FileKind::Std) {
            let mut law_stack: Vec<SymbolId> = Vec::new();
            let mut law_seen: HashSet<SymbolId> = HashSet::new();
            let mut strict_stack: Vec<SymbolId> = Vec::new();
            let mut strict_seen: HashSet<SymbolId> = HashSet::new();
            for (id, entry) in self.defs.iter().enumerate() {
                let Some(e) = entry else {
                    continue;
                };
                let f = &self.files[e.file as usize];
                if f.kind != FileKind::User {
                    continue;
                }
                let sym = id as SymbolId;
                if matches!(e.parsed.as_ref().map(|d| &d.kind), Some(DefKind::Law(_)))
                    && law_seen.insert(sym)
                {
                    law_stack.push(sym);
                }
                if (self.deny_open || f.preamble.proved.is_some()) && strict_seen.insert(sym) {
                    strict_stack.push(sym);
                }
            }
            while let Some(at) = law_stack.pop() {
                let Some(e) = self.defs.get(at as usize).and_then(Option::as_ref) else {
                    continue;
                };
                if self.is_std_file(e.file) {
                    law_needed_std.insert(at);
                }
                for &dep in e.iface_deps.syms.iter().chain(&e.body_deps.syms) {
                    if !self.is_prelude_def(dep) && law_seen.insert(dep) {
                        law_stack.push(dep);
                    }
                }
            }
            while let Some(at) = strict_stack.pop() {
                let Some(e) = self.defs.get(at as usize).and_then(Option::as_ref) else {
                    continue;
                };
                if self.is_std_file(e.file) {
                    new_strict_std.insert(at);
                }
                for &dep in e.iface_deps.syms.iter().chain(&e.body_deps.syms) {
                    if !self.is_prelude_def(dep) && strict_seen.insert(dep) {
                        strict_stack.push(dep);
                    }
                }
            }
        }
        let old_strict_std = std::mem::replace(&mut self.strict_reachable_std, new_strict_std);
        for &sym in self.strict_reachable_std.iter().chain(&law_needed_std) {
            let needs_check = !old_strict_std.contains(&sym)
                || self.defs[sym as usize]
                    .as_ref()
                    .is_some_and(|e| e.stops.is_none());
            if needs_check && !affected.contains(&sym) {
                affected.push(sym);
            }
        }
        let mut hashes = StopParts::default();
        let mut todo = Vec::new();
        let mut changed: Vec<SymbolId> = old_strict_std
            .symmetric_difference(&self.strict_reachable_std)
            .copied()
            .collect();
        for id in affected {
            if !self.stops_of_prelude
                && (self.is_prelude_def(id)
                    || (self.is_std_def(id)
                        && !self.strict_reachable_std.contains(&id)
                        && !law_needed_std.contains(&id)))
            {
                continue;
            }
            let key = self.stops_key(id, &mut hashes);
            let Some(e) = self.defs.get_mut(id as usize).and_then(Option::as_mut) else {
                continue;
            };
            match key {
                None => {
                    if e.stops.take().is_some() {
                        changed.push(id);
                    }
                }
                Some(k) if e.stops.as_ref().is_some_and(|r| r.key == k) => {}
                Some(k) if e.stops_before.as_ref().is_some_and(|r| r.key == k) => {
                    std::mem::swap(&mut e.stops, &mut e.stops_before);
                    changed.push(id);
                }
                Some(k) => todo.push((id, k)),
            }
        }
        self.deciding = todo.iter().map(|&(id, _)| (id, OnceLock::new())).collect();
        StopsToDecide { todo, changed }
    }

    /// Decides the sites of each definition of `todo`, on the check's threads.
    fn decide_stops(&self, todo: &[(SymbolId, u64)]) {
        par_map_slow(todo, self.threads, |_, &(id, _)| {
            self.decide_stops_of(id);
        });
    }

    /// The sites of definition `id`, decided now or by another thread, when `prove_stops`
    /// is to decide them.
    fn decide_stops_of(&self, id: SymbolId) -> Option<&crate::stops::Analysis> {
        let cell = self.deciding.get(&id)?;
        cell.get_or_init(|| crate::stops::analyse_whole(self, id))
            .as_ref()
    }

    /// Keeps the sites decided for `work`, drops the typed forms made from others, and
    /// returns the definitions whose sites changed, in id order.
    fn keep_stops(&mut self, work: StopsToDecide) -> Vec<SymbolId> {
        let StopsToDecide { todo, mut changed } = work;
        let mut decided = std::mem::take(&mut self.deciding);
        for (id, key) in todo {
            let whole = decided.remove(&id).and_then(OnceLock::into_inner).flatten();
            self.stops_decided += 1;
            let e = self.defs[id as usize].as_mut().expect("decided its sites");
            let new = whole.map(|a| StopResults {
                key,
                sites: a.sites,
                gave_up: a.gave_up,
            });
            e.stops_before = std::mem::replace(&mut e.stops, new);
            changed.push(id);
        }
        changed.sort_unstable();
        changed.dedup();
        for &id in &changed {
            self.index_diags(id);
            let stale = self
                .analysed
                .get()
                .and_then(|v| v[id as usize].get())
                .is_some_and(|cached| {
                    let next = self.defs[id as usize]
                        .as_ref()
                        .and_then(|e| e.stops.as_ref())
                        .map(|r| tir::Proofs::of(&r.sites, r.gave_up))
                        .unwrap_or_default();
                    cached.proofs != next
                });
            if stale {
                self.drop_typed(id);
            }
        }
        changed
    }

    /// Switches `deny_open` and updates stop proofs and diagnostic indices for every
    /// affected user and embedded standard-library definition.
    pub fn set_deny_open(&mut self, deny: bool) {
        if self.deny_open == deny {
            return;
        }
        self.deny_open = deny;
        self.prove_stops();
        let mut reindex: Vec<SymbolId> = Vec::new();
        for (id, entry) in self.defs.iter().enumerate() {
            let Some(e) = entry else {
                continue;
            };
            let f = &self.files[e.file as usize];
            if f.kind == FileKind::User && f.preamble.proved.is_none() && e.stops.is_some() {
                reindex.push(id as SymbolId);
            }
        }
        for id in reindex {
            self.index_diags(id);
        }
    }

    /// A hash of what the sites of `id` are decided from: its text, the text of each
    /// definition it names, and the text of each definition those name. `None` for a
    /// definition without a body, and while it or one of those has an error. `parts`
    /// keeps, per definition, the hash of its text and the sum of the hashes of what it
    /// names, or `None` while it or one of those has an error.
    fn stops_key(&self, id: SymbolId, parts: &mut StopParts) -> Option<u64> {
        let e = self.defs.get(id as usize)?.as_ref()?;
        let has_body = match &e.parsed.as_ref()?.kind {
            DefKind::Function(f) | DefKind::Law(f) => f.body.is_some(),
            _ => false,
        };
        if !has_body {
            return None;
        }
        let (own, named) = self.stops_part(id, parts)?;
        let mut key = own.wrapping_mul(3).wrapping_add(named);
        for &d in e.iface_deps.syms.iter().chain(&e.body_deps.syms) {
            if d != id && self.defs.get(d as usize).is_some_and(Option::is_some) {
                let (_, below) = self.stops_part(d, parts)?;
                key = key.wrapping_add(below.wrapping_mul(7));
            }
        }
        let mut lemma_roots: Vec<SymbolId> = Vec::new();
        if let Some(ann) = e.ann.as_deref() {
            lemma_roots.extend(ann.lemmas.values().copied());
        }
        for &d in e.iface_deps.syms.iter().chain(&e.body_deps.syms) {
            if d != id
                && self.lemma_users.contains(&d)
                && let Some(dep) = self.defs.get(d as usize).and_then(Option::as_ref)
                && let Some(ann) = dep.ann.as_deref()
            {
                lemma_roots.extend(ann.lemmas.values().copied());
            }
        }
        if !lemma_roots.is_empty() {
            // A `lemma` (in `id` itself or in a direct callee's contract) depends on the
            // proof of the named law and every non-prelude definition reachable from it,
            // at arbitrary depth.
            let in_prelude = |d: SymbolId| {
                let module = self
                    .headers
                    .get(d as usize)
                    .and_then(Option::as_ref)
                    .map(|h| h.module);
                module.is_some() && module == self.prelude
            };
            let mut seen: HashSet<SymbolId> = HashSet::from([id]);
            let mut stack: Vec<SymbolId> = Vec::new();
            for lsym in lemma_roots {
                if seen.insert(lsym) {
                    stack.push(lsym);
                }
            }
            while let Some(at) = stack.pop() {
                let Some(dep) = self.defs.get(at as usize).and_then(Option::as_ref) else {
                    continue;
                };
                let (h, _) = self.stops_part(at, parts)?;
                key = key.wrapping_add(h.wrapping_mul(11));
                for &next in dep.iface_deps.syms.iter().chain(&dep.body_deps.syms) {
                    if !in_prelude(next) && seen.insert(next) {
                        stack.push(next);
                    }
                }
            }
        }
        Some(key)
    }

    /// The entry of `stops_key`'s `parts` for `id`.
    fn stops_part(&self, id: SymbolId, parts: &mut StopParts) -> Option<(u64, u64)> {
        if let Some(known) = parts.named.get(&id) {
            return *known;
        }
        let mut text_hash = |d: SymbolId, e: &DefEntry| {
            *parts.texts.entry(d).or_insert_with(|| {
                use std::hash::Hasher;
                let mut h = Fnv::new();
                h.write(self.files[e.file as usize].path.as_bytes());
                h.write(&[0]);
                h.write(e.text.as_bytes());
                h.finish()
            })
        };
        let part = self
            .defs
            .get(id as usize)
            .and_then(Option::as_ref)
            .and_then(|e| {
                if has_error(e) {
                    return None;
                }
                let mut named = 0u64;
                for &d in e.iface_deps.syms.iter().chain(&e.body_deps.syms) {
                    if d == id {
                        continue;
                    }
                    let Some(dep) = self.defs.get(d as usize).and_then(Option::as_ref) else {
                        continue;
                    };
                    if has_error(dep) {
                        return None;
                    }
                    // A definition named in the signature and in the body counts twice,
                    // each time: the sum is still a function of the same texts.
                    named = named.wrapping_add(text_hash(d, dep).wrapping_mul(5));
                }
                Some((text_hash(id, e), named))
            });
        parts.named.insert(id, part);
        part
    }

    /// Whether the sites kept are those of the definitions as they are now: no
    /// definition changed since the last `prove_stops`.
    pub fn stops_current(&self) -> bool {
        !self.all_stops_dirty && self.stops_dirty.is_empty()
    }

    /// The sites of a definition, as of the last `prove_stops`.
    pub fn stop_sites(&self, id: SymbolId) -> Option<&[crate::stops::Site]> {
        let e = self.defs.get(id as usize)?.as_ref()?;
        e.stops.as_ref().map(|r| &r.sites[..])
    }

    /// How many definitions `prove_stops` has decided the sites of, counting each time.
    pub fn stops_decided(&self) -> u64 {
        self.stops_decided
    }

    /// How many definitions had their sites decided for their typed form, with none kept
    /// by `prove_stops`: the ones `prove_stops` skips, as those of the prelude, and every
    /// one when it did not run first.
    pub fn stops_decided_for_code(&self) -> u64 {
        self.stops_decided_for_code.load(Ordering::Relaxed)
    }

    /// Takes the sites of `old` for the definitions of the same name, so that a rebuilt
    /// workspace decides only the definitions whose texts changed (`stops_key`).
    pub fn adopt_stops(&mut self, old: &Workspace) {
        for id in 0..self.defs.len() as SymbolId {
            if self.defs[id as usize].is_none() {
                continue;
            }
            let name = self.qualified_name(id);
            let kept = name
                .split_once('.')
                .and_then(|(m, n)| old.lookup(m, n))
                .and_then(|o| old.defs[o as usize].as_ref())
                .and_then(|prev| prev.stops.clone());
            if let Some(e) = self.defs[id as usize].as_mut() {
                e.stops = kept;
            }
            // A site that stops every run is a diagnostic; `prove_stops` indexes only
            // the definitions whose sites it changes, and these it may keep.
            self.index_diags(id);
        }
    }

    /// The diagnostics of a definition's sites: `STP002` for a site that stops every
    /// run that reaches it, and `STP001` for a site that is not proved when the check
    /// denies open sites (`deny_open`) or the file has a `proved` line. For embedded
    /// standard-library definitions (`FileKind::Std`), stop diagnostics are emitted only
    /// when the definition is transitively reachable from a strict user root.
    fn stop_diags(&self, id: SymbolId, e: &DefEntry) -> Vec<Diag> {
        let Some(r) = &e.stops else {
            return Vec::new();
        };
        if has_error(e) {
            return Vec::new();
        }
        let f = &self.files[e.file as usize];
        let deny = if f.kind == FileKind::Std {
            if !self.strict_reachable_std.contains(&id) {
                return Vec::new();
            }
            true
        } else {
            self.deny_open || f.preamble.proved.is_some()
        };
        let mut out = Vec::new();
        // A `return` of a law stops no run: a law that is false is `LAW001`, with the
        // input, and a law that is not proved is a law that was tried.
        for site in (r.sites.iter()).filter(|s| s.kind != crate::stops::Kind::Law) {
            match &site.verdict {
                crate::stops::Verdict::Proved => {}
                                // The error of a spawned call stays in its task: the function that
                // spawned it goes on, and stops only if it waits for the task.
                crate::stops::Verdict::Fails if site.in_task => out.push(Diag::error(
                    "STP002",
                    format!(
                        "the task spawned here stops every time it runs: {}",
                        site.kind.happens()
                    ),
                    site.span,
                )
                .note("the function that spawns the task goes on; a `wait` for the task stops with this error")),
                crate::stops::Verdict::Fails => out.push(Diag::error(
                    "STP002",
                    format!(
                        "`{}` stops every run that reaches it: {}",
                        site.what,
                        site.kind.happens()
                    ),
                    site.span,
                )),
                crate::stops::Verdict::Open(condition) if deny => {
                                        let message = if site.in_task {
                        format!(
                            "`{}` is not proved for the task spawned here: {}",
                            site.what,
                            site.kind.describe()
                        )
                    } else {
                        format!("`{}` is not proved: {}", site.what, site.kind.describe())
                    };
                    let mut d = Diag::error("STP001", message, site.span)
                    .note(format!("proved when: {condition}"));
                    if site.gave_up {
                        d = d.note("the engine reached its bound on work for this definition");
                    }
                    out.push(d);
                }
                crate::stops::Verdict::Open(_) => {}
            }
        }
        out
    }

    /// LNT005: imports that no definition in the file names as a qualifier. Left out
    /// while the file has any error, because a definition that does not parse or resolve
    /// records no modules.
    fn unused_imports(&self, file: FileId) -> Vec<Diag> {
        let f = &self.files[file as usize];
        if f.preamble.imports.is_empty() || !f.preamble_diags.is_empty() {
            return Vec::new();
        }
        // Check `with_diags` first so we can exit the chunk scan early once every import
        // in the preamble has been seen.
        for &id in &self.with_diags {
            if let Some(e) = &self.defs[id as usize]
                && e.file == file
                && entry_diags(e).any(|d| !is_lint(d.code))
            {
                return Vec::new();
            }
        }
        let target: HashSet<&str> = f.preamble.imports.iter().map(|i| &*i.text).collect();
        let mut used: HashSet<&str> = HashSet::with_capacity(target.len());
        for &id in &f.chunks {
            let Some(e) = &self.defs[id as usize] else {
                continue;
            };
            for m in e.iface_modules.iter().chain(&e.body_modules) {
                let s = &**m;
                if target.contains(s) {
                    used.insert(s);
                }
            }
            if used.len() == target.len() {
                return Vec::new();
            }
        }
        let pre = &f.preamble;
        pre.imports
            .iter()
            .zip(&pre.import_spans)
            .filter(|(i, _)| !used.contains(&*i.text))
            .map(|(i, &span)| {
                let edits = import_removal(&f.preamble_text, span, i.span)
                    .into_iter()
                    .map(|s| Edit::preamble(s, ""))
                    .collect();
                Diag::error(
                    "LNT005",
                    format!("module `{}` is imported but never used", i.text),
                    i.span,
                )
                .repair(Repair::new(
                    "remove_import",
                    format!("Remove `import {}`", i.text),
                    edits,
                ))
            })
            .collect()
    }
}

impl Workspace {
    /// The first difference between what this workspace and `other` answer, or `None`
    /// when they answer the same: the files and the text of every definition, which
    /// definition owns each name, the diagnostics with their notes and repairs, the
    /// results of examples and laws, the sites with their verdicts, who names whom,
    /// and the program hash. Ids are not compared: a definition is the one at its
    /// place in its file.
    ///
    /// `Project::sync` compares the workspace it changed in place with one built from
    /// the same texts (plan 106), and the tests of that do too.
    #[doc(hidden)]
    pub fn differs_from(&self, other: &Workspace) -> Option<String> {
        if self.files.len() != other.files.len() {
            return Some(format!(
                "{} files against {}",
                self.files.len(),
                other.files.len()
            ));
        }
        let (mine, theirs) = (self.ranks(), other.ranks());
        for (a, b) in self.files.iter().zip(&other.files) {
            let path = &a.path;
            if a.path != b.path {
                return Some(format!("file `{path}` against `{}`", b.path));
            }
            if a.preamble_text != b.preamble_text || a.preamble_diags != b.preamble_diags {
                return Some(format!("{path}: the lines before the first definition"));
            }
            if a.chunks.len() != b.chunks.len() {
                return Some(format!(
                    "{path}: {} definitions against {}",
                    a.chunks.len(),
                    b.chunks.len()
                ));
            }
            for (pos, (&x, &y)) in a.chunks.iter().zip(&b.chunks).enumerate() {
                let (Some(ex), Some(ey)) = (&self.defs[x as usize], &other.defs[y as usize]) else {
                    return Some(format!("{path}: definition {pos} is removed in one"));
                };
                let differ = |what: &str, a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| {
                    let name = self.qualified_name(x);
                    Some(format!(
                        "{path}: definition {pos} (`{name}`): {what}: {a:?} against {b:?}"
                    ))
                };
                if ex.text != ey.text {
                    return differ("text", &ex.text, &ey.text);
                }
                let (nx, ny) = (self.qualified_name(x), other.qualified_name(y));
                let named = |h: &Option<Header>| h.as_ref().map(|h| h.shape);
                let (hx, hy) = (&self.headers[x as usize], &other.headers[y as usize]);
                if named(hx) != named(hy) || (hx.is_some() && nx != ny) {
                    return differ("name", &nx, &ny);
                }
                let (ox, oy) = (self.owns_its_name(x), other.owns_its_name(y));
                if ox != oy {
                    return differ("owns its name", &ox, &oy);
                }
                let found = |e: &DefEntry| e.results.as_ref().map(|r| r.found.clone());
                let (rx, ry) = (found(ex), found(ey));
                if rx != ry {
                    return differ("examples or law", &rx, &ry);
                }
                let sites = |e: &DefEntry| e.stops.as_ref().map(|r| (r.sites.clone(), r.gave_up));
                let (sx, sy) = (sites(ex), sites(ey));
                if sx != sy {
                    return differ("sites", &sx, &sy);
                }
                let (ux, uy) = (self.users_shown(x, &mine), other.users_shown(y, &theirs));
                if ux != uy {
                    return differ("named by", &ux, &uy);
                }
                let (ix, iy) = (self.iface_ranked(x, &mine), other.iface_ranked(y, &theirs));
                if ix != iy {
                    return differ("resolved signature", &ix, &iy);
                }
                let (dx, dy) = (deps_ranked(ex, &mine), deps_ranked(ey, &theirs));
                if dx != dy {
                    return differ("what its check read", &dx, &dy);
                }
            }
        }
        let (da, db) = (self.diagnostics(), other.diagnostics());
        if da != db {
            let first = da.iter().zip(&db).position(|(a, b)| a != b);
            let at = first.unwrap_or(da.len().min(db.len()));
            return Some(format!(
                "diagnostics: {} against {}, the first that differs: {:?} against {:?}",
                da.len(),
                db.len(),
                da.get(at),
                db.get(at)
            ));
        }
        let (ta, tb) = (self.tables_ranked(&mine), other.tables_ranked(&theirs));
        if ta != tb {
            let (a, b) = (format!("{ta:#?}"), format!("{tb:#?}"));
            let odd = a.lines().zip(b.lines()).position(|(a, b)| a != b);
            let from = odd.unwrap_or(0).saturating_sub(12);
            let part = |t: &str| t.lines().skip(from).take(24).collect::<Vec<_>>().join("\n");
            return Some(format!(
                "the tables of who waits for what:\n{}\nagainst\n{}",
                part(&a),
                part(&b)
            ));
        }
        let counts = |ws: &Workspace| (ws.error_count(), ws.example_counts(), ws.law_counts());
        if counts(self) != counts(other) {
            return Some(format!(
                "errors, examples, and laws: {:?} against {:?}",
                counts(self),
                counts(other)
            ));
        }
        if self.program_hash() != other.program_hash() {
            return Some("the program hash".into());
        }
        None
    }

    /// The place of every live definition in program order, counted from 0. Two
    /// workspaces with the same texts give a definition the same rank, whatever its id.
    fn ranks(&self) -> Ranks {
        let ids = self.files.iter().flat_map(|f| f.chunks.iter().copied());
        ids.enumerate().map(|(n, id)| (id, n as u32)).collect()
    }

    /// The resolved signature of a definition with ranks for ids.
    fn iface_ranked(&self, id: SymbolId, ranks: &Ranks) -> Option<Iface> {
        let mut iface = self.ifaces[id as usize].clone()?;
        match &mut iface {
            Iface::Nominal { inner, .. } => rank_type(inner, ranks),
            Iface::Record { fields, .. } => {
                fields.iter_mut().for_each(|f| rank_type(&mut f.1, ranks))
            }
            Iface::Union { variants, .. } => {
                let types = variants.iter_mut().flat_map(|v| v.1.iter_mut());
                types.for_each(|t| rank_type(t, ranks));
            }
            Iface::Function(sig) | Iface::Law(sig) => {
                sig.params
                    .iter_mut()
                    .for_each(|p| rank_type(&mut p.1, ranks));
                rank_type(&mut sig.ret, ranks);
                sig.replaced_by = sig.replaced_by.map(|r| rank_of(r, ranks));
            }
        }
        Some(iface)
    }

    /// The tables the edit functions keep to know what to check again, with ranks for
    /// ids: who claims each name, who waits for a name that is missing, who searched
    /// the names of a module, who has a diagnostic, and who depends on whom.
    fn tables_ranked(&self, ranks: &Ranks) -> impl PartialEq + std::fmt::Debug + use<> {
        use std::collections::BTreeMap;
        let set = |ids: &mut dyn Iterator<Item = SymbolId>| -> BTreeSet<u32> {
            ids.map(|id| rank_of(id, ranks)).collect()
        };
        let by_name =
            |table: &HashMap<NameKey, BTreeSet<SymbolId>>| -> BTreeMap<NameKey, BTreeSet<u32>> {
                let entries = table.iter().filter(|(_, ids)| !ids.is_empty());
                entries
                    .map(|(k, ids)| (k.clone(), set(&mut ids.iter().copied())))
                    .collect()
            };
        let by_module =
            |table: &HashMap<ModuleId, BTreeSet<SymbolId>>| -> BTreeMap<ModuleId, BTreeSet<u32>> {
                let entries = table.iter().filter(|(_, ids)| !ids.is_empty());
                entries
                    .map(|(k, ids)| (*k, set(&mut ids.iter().copied())))
                    .collect()
            };
        // Who depends on a definition that is gone does not count: its slot is only
        // read again if `revive_def` fills it.
        let dependents = |table: &[IdSet]| -> BTreeMap<u32, BTreeSet<u32>> {
            let live = table
                .iter()
                .enumerate()
                .filter(|(id, users)| ranks.contains_key(&(*id as SymbolId)) && !users.is_empty());
            live.map(|(id, users)| (ranks[&(id as SymbolId)], set(&mut users.iter().copied())))
                .collect()
        };
        let claims: BTreeMap<NameKey, BTreeSet<u32>> = (self.claims.iter())
            .map(|(k, ids)| (k.clone(), set(&mut ids.iter().copied())))
            .collect();
        let anywhere: BTreeMap<Box<str>, BTreeSet<u32>> = (self.anywhere_body.iter())
            .filter(|(_, ids)| !ids.is_empty())
            .map(|(k, ids)| (k.clone(), set(&mut ids.iter().copied())))
            .collect();
        (
            claims,
            by_name(&self.missing_iface),
            by_name(&self.missing_body),
            anywhere,
            by_module(&self.name_sets_iface),
            by_module(&self.name_sets_body),
            set(&mut self.with_diags.iter().copied()),
            dependents(&self.iface_dependents),
            dependents(&self.body_dependents),
        )
    }

    /// Whether a lookup of the definition's name finds this definition.
    fn owns_its_name(&self, id: SymbolId) -> bool {
        self.headers[id as usize]
            .as_ref()
            .is_some_and(|h| self.modules.lookup(h.module, &h.name) == Some(id))
    }

    /// Every place that names a definition, each by the place of its holder.
    fn users_shown(&self, id: SymbolId, places: &Ranks) -> Vec<(Option<u32>, Span)> {
        let mut out: Vec<_> = self
            .references_to(id)
            .into_iter()
            .map(|(holder, span)| (places.get(&holder).copied(), span))
            .collect();
        out.sort_by_key(|(place, span)| (*place, span.start, span.end));
        out
    }
}

/// The rank of each live definition; see `Workspace::ranks`.
type Ranks = HashMap<SymbolId, u32>;

/// The rank of a definition, or the highest number for one that is gone.
fn rank_of(id: SymbolId, ranks: &Ranks) -> u32 {
    ranks.get(&id).copied().unwrap_or(u32::MAX)
}

/// Puts the rank of each definition a type names in the place of its id.
fn rank_type(t: &mut Ty, ranks: &Ranks) {
    match t {
        Ty::Named(id, args) => {
            *id = rank_of(*id, ranks);
            args.iter_mut().for_each(|a| rank_type(a, ranks));
        }
        Ty::Option(x) | Ty::List(x) | Ty::Task(x) | Ty::Channel(x) => rank_type(x, ranks),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            rank_type(a, ranks);
            rank_type(b, ranks);
        }
        Ty::Fn(f) => {
            f.params.iter_mut().for_each(|p| rank_type(p, ranks));
            rank_type(&mut f.ret, ranks);
        }
        Ty::Unit | Ty::Bool | Ty::Text | Ty::Bytes | Ty::F64 | Ty::Int(_) => {}
        Ty::Listener | Ty::Conn | Ty::UdpSocket | Ty::Param(_) | Ty::Error => {}
    }
}

/// What the checks of a definition's signature and body read, with ranks for ids.
fn deps_ranked(e: &DefEntry, ranks: &Ranks) -> (Deps, Deps) {
    let ranked = |deps: &Deps| {
        let mut deps = deps.clone();
        deps.syms
            .iter_mut()
            .for_each(|id| *id = rank_of(*id, ranks));
        deps.syms.sort_unstable();
        deps
    };
    (ranked(&e.iface_deps), ranked(&e.body_deps))
}

/// What to delete to remove an import statement: its whole line, with one line break,
/// when nothing else is on the line; otherwise the statement alone. A comment inside the
/// statement stays: then only the `import` keyword and the module name go.
fn import_removal(text: &str, span: Span, name: Span) -> Vec<Span> {
    let (_, comments, _) = crate::lexer::lex_with_comments(text);
    if comments
        .iter()
        .any(|c| c.start < span.end && c.end > span.start)
    {
        let kw_end = span.start as usize + "import".len();
        return vec![Span::new(span.start as usize, kw_end), name];
    }
    vec![import_line(text, span)]
}

fn import_line(text: &str, span: Span) -> Span {
    let (start, end) = (span.start as usize, span.end as usize);
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |i| end + i);
    let blank = |s: &str| s.chars().all(|c| c == ' ' || c == '\t');
    if !blank(&text[line_start..start]) || !blank(&text[end..line_end]) {
        return span;
    }
    if line_end < text.len() {
        Span::new(line_start, line_end + 1)
    } else if line_start > 0 {
        Span::new(line_start - 1, line_end)
    } else {
        Span::new(line_start, line_end)
    }
}

/// Whether the environment asks every workspace to audit proofs: `RIFT_AUDIT_PROOFS=1`,
/// read once. `scripts/verify.sh` runs the whole suite so, as it does with `RIFT_NATIVE`.
fn audit_from_env() -> bool {
    static AUDIT: OnceLock<bool> = OnceLock::new();
    *AUDIT.get_or_init(|| std::env::var_os("RIFT_AUDIT_PROOFS").is_some_and(|v| v == "1"))
}

/// Whether a definition has an error, wherever it comes from.
pub(crate) fn has_error(e: &DefEntry) -> bool {
    entry_diags(e).any(|d| is_error(d.code))
}

/// Whether a definition is a function with `example` lines, or a law.
fn has_tests(e: &DefEntry) -> bool {
    match &e.parsed {
        Some(Def {
            kind: DefKind::Function(f),
            ..
        }) => !f.examples.is_empty(),
        _ => is_law(e),
    }
}

fn is_law(e: &DefEntry) -> bool {
    matches!(
        &e.parsed,
        Some(Def {
            kind: DefKind::Law(_),
            ..
        })
    )
}

/// Whether a definition has examples, or is a law, that failed when they last ran.
fn failed_tests(e: &DefEntry) -> bool {
    e.results.as_ref().is_some_and(|r| match &r.found {
        Found::Examples { failures, .. } => !failures.is_empty(),
        Found::Law(failure) => failure.is_some(),
    })
}

/// A definition's diagnostics. Lints are left out while the definition has any error,
/// wherever the error comes from. Failed examples are not included.
fn entry_diags(e: &DefEntry) -> impl Iterator<Item = &Diag> {
    let has_error = !e.parse_diags.is_empty()
        || !e.reg_diags.is_empty()
        || !e.iface_diags.is_empty()
        || e.body_diags.iter().any(|d| !is_lint(d.code));
    e.parse_diags
        .iter()
        .chain(&e.reg_diags)
        .chain(&e.iface_diags)
        .chain(
            e.body_diags
                .iter()
                .filter(move |d| !has_error || !is_lint(d.code)),
        )
}

#[derive(Clone, Debug, PartialEq)]
pub struct Location {
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocatedEdit {
    pub at: Location,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocatedRepair {
    pub kind: &'static str,
    pub title: String,
    pub edits: Vec<LocatedEdit>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Located {
    pub at: Location,
    pub file_kind: FileKind,
    pub symbol: Option<String>,
    pub code: &'static str,
    pub message: String,
    pub notes: Vec<String>,
    pub repairs: Vec<LocatedRepair>,
}

impl Located {
    /// Whether this diagnostic should be surfaced in user-facing diagnostics and checks.
    /// Prelude diagnostics are hidden; embedded standard-module lints are hidden while real
    /// errors (including `STP001`/`STP002` on stdlib definitions reachable from strict user
    /// verification) remain visible.
    pub fn visible_to_user(&self) -> bool {
        match self.file_kind {
            FileKind::User => true,
            FileKind::Prelude => false,
            FileKind::Std => is_error(self.code) || crate::diag::is_stop(self.code),
        }
    }
}

fn location(file: &FileEntry, text: &str, span: Span, base_line: u32) -> Location {
    let (l, c) = line_col(text, span.start);
    let (el, ec) = line_col(text, span.end);
    Location {
        file: file.path.clone(),
        line: base_line + l - 1,
        col: c,
        end_line: base_line + el - 1,
        end_col: ec,
    }
}

fn locate(
    file: &FileEntry,
    d: &Diag,
    text: &str,
    base_line: u32,
    symbol: Option<String>,
) -> Located {
    let repairs = d
        .repairs
        .iter()
        .map(|r| LocatedRepair {
            kind: r.kind,
            title: r.title.clone(),
            edits: r
                .edits
                .iter()
                .map(|e| {
                    let at = if e.preamble {
                        location(file, &file.preamble_text, e.span, 1)
                    } else {
                        location(file, text, e.span, base_line)
                    };
                    LocatedEdit {
                        at,
                        text: e.text.clone(),
                    }
                })
                .collect(),
        })
        .collect();
    Located {
        at: location(file, text, d.span, base_line),
        file_kind: file.kind,
        symbol,
        code: d.code,
        message: d.message.clone(),
        notes: d.notes.clone(),
        repairs,
    }
}

/// Linear inequality constraints extracted from a `law`'s `requires` clauses so random
/// input generation samples inside coupled integer domains instead of tripping `LAW006`.
/// Every generated input still passes through the VM `requires` check unchanged.
struct LawConstraints {
    constrained: Vec<bool>,
    lo: Vec<i128>,
    hi: Vec<i128>,
    /// `a - b <= k`
    diffs: Vec<(usize, usize, i128)>,
    /// `a + b <= k`
    sum_hi: Vec<(usize, usize, i128)>,
    /// `a + b >= k`
    sum_lo: Vec<(usize, usize, i128)>,
}

enum LawLin {
    Const(i128),
    Var(usize, i8, i128),
    Pair(usize, i8, usize, i8, i128),
}

impl LawLin {
    fn neg(self) -> Option<Self> {
        Some(match self {
            LawLin::Const(c) => LawLin::Const(c.checked_neg()?),
            LawLin::Var(p, s, c) => LawLin::Var(p, -s, c.checked_neg()?),
            LawLin::Pair(a, sa, b, sb, c) => LawLin::Pair(a, -sa, b, -sb, c.checked_neg()?),
        })
    }

    fn add(self, other: Self) -> Option<Self> {
        Some(match (self, other) {
            (LawLin::Const(c1), LawLin::Const(c2)) => LawLin::Const(c1.checked_add(c2)?),
            (LawLin::Var(p, s, c1), LawLin::Const(c2))
            | (LawLin::Const(c2), LawLin::Var(p, s, c1)) => LawLin::Var(p, s, c1.checked_add(c2)?),
            (LawLin::Pair(a, sa, b, sb, c1), LawLin::Const(c2))
            | (LawLin::Const(c2), LawLin::Pair(a, sa, b, sb, c1)) => {
                LawLin::Pair(a, sa, b, sb, c1.checked_add(c2)?)
            }
            (LawLin::Var(p1, s1, c1), LawLin::Var(p2, s2, c2)) => {
                let c = c1.checked_add(c2)?;
                if p1 == p2 {
                    if s1 + s2 == 0 {
                        LawLin::Const(c)
                    } else {
                        return None;
                    }
                } else {
                    LawLin::Pair(p1, s1, p2, s2, c)
                }
            }
            _ => return None,
        })
    }

    fn sub(self, other: Self) -> Option<Self> {
        self.add(other.neg()?)
    }
}

impl LawConstraints {
    fn from_fn(f: &FnDef, params: &[(Box<str>, Ty)]) -> Option<Self> {
        if f.requires.is_empty() || params.is_empty() {
            return None;
        }
        let n = params.len();
        let mut c = LawConstraints {
            constrained: vec![false; n],
            lo: vec![0; n],
            hi: vec![0; n],
            diffs: Vec::new(),
            sum_hi: Vec::new(),
            sum_lo: Vec::new(),
        };
        for (i, (_, ty)) in params.iter().enumerate() {
            if let Ty::Int(kind) = ty {
                let (lo, hi) = int_bounds(*kind);
                c.lo[i] = lo;
                c.hi[i] = hi;
            }
        }
        for &req in &f.requires {
            if !c.extract_clause(f, req, params) {
                break;
            }
        }
        if !c.constrained.iter().any(|&b| b) {
            return None;
        }
        if (0..n).any(|i| c.constrained[i] && c.lo[i] > c.hi[i]) {
            return None;
        }
        Some(c)
    }

    /// Extracts non-trapping linear inequalities in exact left-to-right evaluation order.
    /// Returns `false` (halting further extraction) as soon as a conjunct could trap under
    /// the bounds established by earlier conjuncts, so constrained sampling never hides a
    /// `LAW002` trap inside `requires`.
    fn extract_clause(&mut self, f: &FnDef, id: ExprId, params: &[(Box<str>, Ty)]) -> bool {
        let ExprKind::Binary(op, l, r) = &f.exprs[id.0 as usize].kind else {
            return false;
        };
        if *op == BinOp::And {
            return self.extract_clause(f, *l, params) && self.extract_clause(f, *r, params);
        }
        let (lhs, rhs, strict) = match op {
            BinOp::Le => (*l, *r, false),
            BinOp::Lt => (*l, *r, true),
            BinOp::Ge => (*r, *l, false),
            BinOp::Gt => (*r, *l, true),
            // Intentionally do not extract `==` / `!=` so exact equality predicates
            // (such as `requires n == 12345`) keep their `LAW006` rejection behavior.
            _ => return false,
        };
        let Some(kind) =
            Self::find_int_kind(f, lhs, params).or_else(|| Self::find_int_kind(f, rhs, params))
        else {
            return false;
        };
        let (Some((a, _, _)), Some((b, _, _))) = (
            self.extract_lin_safe(f, lhs, params, kind),
            self.extract_lin_safe(f, rhs, params, kind),
        ) else {
            return false;
        };
        let Some(diff) = a.sub(b) else {
            return true;
        };
        let diff = if strict {
            let Some(d) = diff.add(LawLin::Const(1)) else {
                return true;
            };
            d
        } else {
            diff
        };
        // `diff <= 0`
        match diff {
            LawLin::Const(_) => {}
            LawLin::Var(p, s, k) => {
                self.constrained[p] = true;
                if s > 0 {
                    if let Some(ub) = k.checked_neg() {
                        self.hi[p] = self.hi[p].min(ub);
                    }
                } else {
                    self.lo[p] = self.lo[p].max(k);
                }
            }
            LawLin::Pair(a, sa, b, sb, k) => {
                self.constrained[a] = true;
                self.constrained[b] = true;
                match (sa, sb) {
                    (1, -1) => {
                        if let Some(ub) = k.checked_neg() {
                            self.diffs.push((a, b, ub));
                        }
                    }
                    (-1, 1) => {
                        if let Some(ub) = k.checked_neg() {
                            self.diffs.push((b, a, ub));
                        }
                    }
                    (1, 1) => {
                        if let Some(ub) = k.checked_neg() {
                            self.sum_hi.push((a, b, ub));
                        }
                    }
                    (-1, -1) => {
                        self.sum_lo.push((a, b, k));
                    }
                    _ => {}
                }
            }
        }
        let mut lo = self.lo.clone();
        let mut hi = self.hi.clone();
        self.propagate(&mut lo, &mut hi);
        self.lo = lo;
        self.hi = hi;
        true
    }

    fn find_int_kind(f: &FnDef, id: ExprId, params: &[(Box<str>, Ty)]) -> Option<IntKind> {
        match &f.exprs[id.0 as usize].kind {
            ExprKind::Name(n) => params.iter().find_map(|(pname, ty)| match ty {
                Ty::Int(k) if pname.as_ref() == n.text.as_ref() => Some(*k),
                _ => None,
            }),
            ExprKind::Unary(UnOp::Neg, x) => Self::find_int_kind(f, *x, params),
            ExprKind::Binary(BinOp::Add | BinOp::Sub, l, r) => {
                Self::find_int_kind(f, *l, params).or_else(|| Self::find_int_kind(f, *r, params))
            }
            _ => None,
        }
    }

    /// Extracts a linear form together with its sound `[min, max]` range under the bounds
    /// already established by earlier `requires` clauses, returning `None` if any `Add`,
    /// `Sub`, or `Neg` inside `id` could overflow `kind` and trap at runtime.
    fn extract_lin_safe(
        &self,
        f: &FnDef,
        id: ExprId,
        params: &[(Box<str>, Ty)],
        kind: IntKind,
    ) -> Option<(LawLin, i128, i128)> {
        let (ty_lo, ty_hi) = int_bounds(kind);
        match &f.exprs[id.0 as usize].kind {
            ExprKind::Int(v) => {
                let c = *v as i128;
                (c >= ty_lo && c <= ty_hi).then_some((LawLin::Const(c), c, c))
            }
            ExprKind::Name(n) => params
                .iter()
                .position(|(pname, ty)| pname.as_ref() == n.text.as_ref() && *ty == Ty::Int(kind))
                .map(|p| (LawLin::Var(p, 1, 0), self.lo[p], self.hi[p])),
            ExprKind::Unary(UnOp::Neg, x) => {
                // Negative integer literal (e.g., `-9223372036854775808`) cannot trap.
                if let ExprKind::Int(v) = &f.exprs[x.0 as usize].kind {
                    let c = -(*v as i128);
                    return (c >= ty_lo && c <= ty_hi).then_some((LawLin::Const(c), c, c));
                }
                let (lin, xlo, xhi) = self.extract_lin_safe(f, *x, params, kind)?;
                let nlo = xhi.checked_neg()?;
                let nhi = xlo.checked_neg()?;
                if nlo < ty_lo || nhi > ty_hi {
                    return None;
                }
                Some((lin.neg()?, nlo, nhi))
            }
            ExprKind::Binary(BinOp::Add, l, r) => {
                let (l_lin, llo, lhi) = self.extract_lin_safe(f, *l, params, kind)?;
                let (r_lin, rlo, rhi) = self.extract_lin_safe(f, *r, params, kind)?;
                let slo = llo.checked_add(rlo)?;
                let shi = lhi.checked_add(rhi)?;
                if slo < ty_lo || shi > ty_hi {
                    return None;
                }
                Some((l_lin.add(r_lin)?, slo, shi))
            }
            ExprKind::Binary(BinOp::Sub, l, r) => {
                let (l_lin, llo, lhi) = self.extract_lin_safe(f, *l, params, kind)?;
                let (r_lin, rlo, rhi) = self.extract_lin_safe(f, *r, params, kind)?;
                let dlo = llo.checked_sub(rhi)?;
                let dhi = lhi.checked_sub(rlo)?;
                if dlo < ty_lo || dhi > ty_hi {
                    return None;
                }
                Some((l_lin.sub(r_lin)?, dlo, dhi))
            }
            _ => None,
        }
    }

    fn propagate(&self, lo: &mut [i128], hi: &mut [i128]) {
        let rounds = (lo.len() + 2).min(16);
        for _ in 0..rounds {
            let mut changed = false;
            for &(a, b, k) in &self.diffs {
                // a - b <= k  ==>  a <= b + k,  b >= a - k
                let new_hi_a = hi[b].saturating_add(k);
                if new_hi_a < hi[a] {
                    hi[a] = new_hi_a;
                    changed = true;
                }
                let new_lo_b = lo[a].saturating_sub(k);
                if new_lo_b > lo[b] {
                    lo[b] = new_lo_b;
                    changed = true;
                }
            }
            for &(a, b, k) in &self.sum_hi {
                // a + b <= k  ==>  a <= k - b,  b <= k - a
                let new_hi_a = k.saturating_sub(lo[b]);
                if new_hi_a < hi[a] {
                    hi[a] = new_hi_a;
                    changed = true;
                }
                let new_hi_b = k.saturating_sub(lo[a]);
                if new_hi_b < hi[b] {
                    hi[b] = new_hi_b;
                    changed = true;
                }
            }
            for &(a, b, k) in &self.sum_lo {
                // a + b >= k  ==>  a >= k - b,  b >= k - a
                let new_lo_a = k.saturating_sub(hi[b]);
                if new_lo_a > lo[a] {
                    lo[a] = new_lo_a;
                    changed = true;
                }
                let new_lo_b = k.saturating_sub(hi[a]);
                if new_lo_b > lo[b] {
                    lo[b] = new_lo_b;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn sample(
        &self,
        params: &[(Box<str>, Ty)],
        generator: &mut Generator<'_>,
        size: u32,
        first: bool,
        rng: &mut Rng,
    ) -> Vec<Value> {
        let mut lo = self.lo.clone();
        let mut hi = self.hi.clone();
        let mut out = Vec::with_capacity(params.len());
        for (p, (_, ty)) in params.iter().enumerate() {
            if self.constrained[p]
                && let Ty::Int(kind) = *ty
                && lo[p] <= hi[p]
            {
                let (raw, chosen) = if first {
                    let chosen = 0i128.clamp(lo[p], hi[p]);
                    let raw = if kind == IntKind::U64 {
                        chosen as u64 as i64
                    } else {
                        chosen as i64
                    };
                    (raw, chosen)
                } else {
                    let raw = int_in_range(kind, lo[p], hi[p], size.max(1), rng);
                    let chosen: i128 = if kind == IntKind::U64 {
                        raw as u64 as i128
                    } else {
                        raw as i128
                    };
                    (raw, chosen)
                };
                lo[p] = chosen;
                hi[p] = chosen;
                self.propagate(&mut lo, &mut hi);
                out.push(Value::Int(raw));
            } else {
                out.push(generator.value(ty, size, rng));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_host_refuses_every_effect_and_performs_none() {
        let path =
            concat!(env!("CARGO_MANIFEST_DIR"), "/target/no-effects-test.txt").replace('\\', "/");
        let _ = std::fs::remove_file(&path);
        let src = format!(
            "module m\n\nfunction say() -> Unit\neffects {{ io }}\n{{\n  print(\"hello\")\n}}\n\nfunction write() -> Unit\neffects {{ io, fs }}\n{{\n  match file_write(\"{path}\", \"x\") {{\n    Ok(_) => print(\"written\")\n    Err(_) => print(\"failed\")\n  }}\n}}\n\nfunction clock() -> I64\neffects {{ clock }}\n{{\n  return now_ms()\n}}\n"
        );
        let (ws, _) = Workspace::build(vec![("m.rift".into(), src)], 1);
        assert_eq!(ws.error_count(), 0, "{:#?}", ws.errors());
        let limits = Limits {
            max_steps: Some(EXAMPLE_STEPS),
            ..Limits::default()
        };
        for (name, effect) in [
            ("say", "print"),
            ("write", "file_write"),
            ("clock", "now_ms"),
        ] {
            let id = ws.lookup("m", name).unwrap();
            for what in ["an example", "a law"] {
                let trap =
                    vm::run(&ws, id, Vec::new(), &mut NoEffects(what, false), limits).unwrap_err();
                assert_eq!(
                    trap.message,
                    format!("{what} cannot use effects; it called `{effect}`")
                );
            }
        }
        assert!(!std::path::Path::new(&path).exists());
    }

    /// Functions with sites, and tests that take more than `QUICK_STEPS`, so that they run
    /// as machine code, whose typed forms read the sites. One example is false and one
    /// law stops.
    fn with_long_tests() -> String {
        let mut text = String::from("module m\n");
        for k in 0..40 {
            text += &format!(
                "
function sum{k}(n: I64) -> I64
  example sum{k}(3) == {}
  example sum{k}(20000) > 0
{{
  var s = {k}
  var i = 0
  while i < n {{
    s = s + i % ({k} + 7)
    i = i + 1
  }}
  return s
}}
",
                // Wrong for the function 5.
                k + 3 + usize::from(k == 5)
            );
        }
        text + "
law sums_divide(n: I64)
  requires n >= 0
  requires n < 3
{
  return 100 / (sum1(20000 + n) % 1) == n
}
"
    }

    #[test]
    fn stops_and_tests_decided_at_the_same_time_give_what_they_give_one_after_the_other() {
        let build = |threads| {
            let (mut ws, _) = Workspace::build(vec![("m.rift".into(), with_long_tests())], threads);
            assert_eq!(ws.error_count(), 0, "{:#?}", ws.errors());
            ws.stops_of_prelude = false;
            ws
        };
        let mut apart = build(1);
        apart.prove_stops();
        let ran = apart.run_examples();
        assert_eq!(ran.len(), 41);
        let decided = |ws: &Workspace| (ws.stops_decided(), ws.stops_decided_for_code());
        for _ in 0..20 {
            let mut together = build(8);
            assert_eq!(together.prove_and_test(), ran);
            assert_eq!(together.differs_from(&apart), None);
            assert_eq!(decided(&together), decided(&apart));
            assert!(together.deciding.is_empty());
        }
    }
}
