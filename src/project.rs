//! A project on disk: the workspace, its files, revisions, transactions, and a journal.
//!
//! Files on disk stay the source of truth. Every committed transaction is first saved
//! in the write-ahead log (`.rift/wal.log`, see `wal.rs`), then written back to the files
//! and appended to `.rift/journal.jsonl`. Edits made outside Rift (by a
//! person, an editor, or git) are picked up before each request.
//!
//! Every definition has a revision: the snapshot at which its text last changed. An
//! edit names the revisions it read. If any of them is out of date, nothing is applied
//! and the edit gets back the current text instead. Several agents can therefore edit
//! one project at the same time without overwriting each other.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::Hasher;
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::ast::{
    Block, DefKind, Else, ExprId, ExprKind, FnDef, Ident, PatKind, Pattern, Select, Shape, Stmt,
    is_lower_snake, is_upper_camel,
};
use crate::check::{Annotations, Iface, Res, SymbolId, Ty, subst};
use crate::format;
use crate::fsafe::{Dir, Kind, Lock, Taken};
use crate::json::{self, Json};
use crate::lexer::Fnv;
use crate::parser::{parse_def, split_file};
use crate::span::{Span, count_newlines, offset_of};
use crate::store::{EditStats, FileId, FileKind, Located, LocatedEdit, Workspace};
use crate::wal;

/// Resolves `rel` inside `root`. Refuses absolute paths, `..`, hidden names (unless
/// `allow_hidden`), and symbolic links anywhere on the way.
pub fn safe_join(root: &Path, rel: &str, allow_hidden: bool) -> Result<PathBuf, String> {
    let bad = || format!("`{rel}` must be a relative path inside the project");
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') || rel.contains('\0') {
        return Err(bad());
    }
    let mut cur = root.to_path_buf();
    for comp in rel.split('/') {
        if comp.is_empty()
            || comp == "."
            || comp == ".."
            || (!allow_hidden && comp.starts_with('.'))
        {
            return Err(bad());
        }
        cur.push(comp);
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "`{rel}` goes through a symbolic link; Rift does not follow them"
            ));
        }
    }
    Ok(cur)
}

fn hash(text: &str) -> u64 {
    let mut h = Fnv::new();
    h.write(text.as_bytes());
    h.finish()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// One change in a transaction. Symbols are written `module.name`; files are paths
/// relative to the project root.
/// Transactional evolution of a `record` or `union` type across all user modules.
#[derive(Clone, Debug, PartialEq)]
pub enum TypeChange {
    /// Appends `field: field_type` to a `record` type and inserts `field: default` into
    /// every full record construction literal (`base.is_none()`). Record updates
    /// (`Type { ..base, ... }`) inherit the field automatically.
    AddField {
        field: String,
        field_type: String,
        default: String,
    },
    /// Renames `field` to `new_name` on a `record` type, in every construction literal,
    /// record update, and `.field` access resolving to that type.
    RenameField { field: String, new_name: String },
    /// Removes `field` from a `record` type and every construction literal or update.
    /// Refuses if any expression still reads `.field` on that type.
    RemoveField { field: String },
    /// Renames `variant` to `new_name` on a `union` type, in every constructor
    /// expression and `match` pattern across the project.
    RenameVariant { variant: String, new_name: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Replace {
        symbol: String,
        text: String,
        expected: u64,
    },
    /// Adds a definition to `file`, or to the first file of `module`, after the
    /// definition `after` when given, otherwise at the end.
    Add {
        file: Option<String>,
        module: Option<String>,
        after: Option<String>,
        text: String,
    },
    Remove {
        symbol: String,
        expected: u64,
    },
    /// Renames a definition and every reference to it, in every module.
    Rename {
        symbol: String,
        new_name: String,
        expected: u64,
    },
    /// Replaces a function with a new signature. When the signature changes and the
    /// function has callers, the current definition is kept as `name_vN` with
    /// `replaced_by name`, and every existing caller is pointed at it, so nothing breaks.
    /// Callers then move to the new version one by one.
    ChangeSignature {
        symbol: String,
        text: String,
        expected: u64,
        keep_old: bool,
    },
    /// Evolves a `record` or `union` type and migrates every literal, update, field
    /// access, constructor, or pattern match across all user modules in one transaction.
    ChangeType {
        symbol: String,
        expected: u64,
        change: TypeChange,
    },
    /// Replaces a whole file, including its `module` and `import` lines, or creates it.
    /// `expected` is the file's revision, or `None` for a new file.
    WriteFile {
        file: String,
        text: String,
        expected: Option<u64>,
    },
}

impl Op {
    fn to_json(&self) -> Json {
        let s = |v: &str| Json::Str(v.to_string());
        let n = |v: u64| Json::Num(v.to_string());
        let fields = match self {
            Op::Replace {
                symbol,
                text,
                expected,
            } => vec![
                ("op", s("replace")),
                ("symbol", s(symbol)),
                ("expected_revision", n(*expected)),
                ("text", s(text)),
            ],
            Op::Add {
                file,
                module,
                after,
                text,
            } => {
                let mut f = vec![("op", s("add"))];
                if let Some(v) = file {
                    f.push(("file", s(v)));
                }
                if let Some(v) = module {
                    f.push(("module", s(v)));
                }
                if let Some(v) = after {
                    f.push(("after", s(v)));
                }
                f.push(("text", s(text)));
                f
            }
            Op::Remove { symbol, expected } => vec![
                ("op", s("remove")),
                ("symbol", s(symbol)),
                ("expected_revision", n(*expected)),
            ],
            Op::Rename {
                symbol,
                new_name,
                expected,
            } => vec![
                ("op", s("rename")),
                ("symbol", s(symbol)),
                ("new_name", s(new_name)),
                ("expected_revision", n(*expected)),
            ],
            Op::ChangeSignature {
                symbol,
                text,
                expected,
                keep_old,
            } => vec![
                ("op", s("change_signature")),
                ("symbol", s(symbol)),
                ("expected_revision", n(*expected)),
                ("keep_old", Json::Bool(*keep_old)),
                ("text", s(text)),
            ],
            Op::ChangeType {
                symbol,
                expected,
                change,
            } => {
                let mut f = vec![
                    ("op", s("change_type")),
                    ("symbol", s(symbol)),
                    ("expected_revision", n(*expected)),
                ];
                match change {
                    TypeChange::AddField {
                        field,
                        field_type,
                        default,
                    } => {
                        f.push(("action", s("add_field")));
                        f.push(("field", s(field)));
                        f.push(("field_type", s(field_type)));
                        f.push(("default", s(default)));
                    }
                    TypeChange::RenameField { field, new_name } => {
                        f.push(("action", s("rename_field")));
                        f.push(("field", s(field)));
                        f.push(("new_name", s(new_name)));
                    }
                    TypeChange::RemoveField { field } => {
                        f.push(("action", s("remove_field")));
                        f.push(("field", s(field)));
                    }
                    TypeChange::RenameVariant { variant, new_name } => {
                        f.push(("action", s("rename_variant")));
                        f.push(("variant", s(variant)));
                        f.push(("new_name", s(new_name)));
                    }
                }
                f
            }
            Op::WriteFile {
                file,
                text,
                expected,
            } => {
                let mut f = vec![("op", s("write_file")), ("file", s(file))];
                if let Some(e) = expected {
                    f.push(("expected_revision", n(*e)));
                }
                f.push(("text", s(text)));
                f
            }
        };
        Json::Object(
            fields
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    }
}

/// An out-of-date revision. Nothing in the transaction was applied.
#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    /// A symbol or a file.
    pub target: String,
    pub expected: Option<u64>,
    /// `None` when the target does not exist.
    pub current: Option<u64>,
    pub current_text: Option<String>,
}

/// Project-level commit gates loaded from `.rift/policy.json`.
///
/// `.rift/` is refused by `safe_join`, so `rift_edit` cannot modify or weaken this file;
/// humans or CI configure it on disk and the daemon enforces it on every transaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// Refuse transactions that modify, rename, or remove any existing `law` definition.
    pub lock_laws: bool,
    /// Refuse transactions while any law in the project fails (`LAW001`, `LAW002`, `LAW006`).
    pub block_failed_laws: bool,
    /// Refuse transactions while any law in the project is not statically `proved`.
    pub block_unproved_laws: bool,
    /// Refuse transactions while any stop site in the project is `open` or `fails`
    /// (or while errors prevent deciding stops).
    pub block_open_stops: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TxOptions {
    /// Check the result, then roll it back.
    pub dry_run: bool,
    /// Commit only if the transaction adds no errors.
    pub reject_new_errors: bool,
    /// Commit only if no law in the project fails.
    pub reject_failed_laws: bool,
    /// Commit only if every law in the project is statically `proved`.
    pub reject_unproved_laws: bool,
    /// Commit only if every stop site in the project is `proved` (and there are no errors).
    pub reject_open_stops: bool,
    /// Who made the change, for the journal.
    pub author: String,
    /// Allow new references to old versions (functions with `replaced_by`).
    pub allow_old_versions: bool,
}

/// An old version created by `change_signature`.
#[derive(Clone, Debug, PartialEq)]
pub struct NewMigration {
    pub old: String,
    pub new: String,
    /// The callers moved to the old version.
    pub callers: usize,
}

/// An old version and the code that still uses it.
#[derive(Clone, Debug, PartialEq)]
pub struct Migration {
    pub old: String,
    pub new: String,
    pub old_signature: String,
    pub new_signature: String,
    /// Definitions that still name the old version.
    pub callers: Vec<String>,
    /// Who made the change and at which snapshot, from the journal.
    pub owner: Option<String>,
    pub since: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct TxResult {
    pub committed: bool,
    /// The snapshot after the transaction.
    pub snapshot: u64,
    /// Why the transaction was not committed.
    pub reason: Option<String>,
    pub conflicts: Vec<Conflict>,
    /// Errors in the project after the transaction (or that it would have).
    pub errors: usize,
    /// Errors the transaction added.
    pub new_errors: Vec<Located>,
    /// How many errors the transaction removed.
    pub fixed: usize,
    /// The failed examples of every function whose examples ran again because of the
    /// transaction.
    pub failed_examples: Vec<Located>,
    /// The failed laws whose results changed because of the transaction.
    pub failed_laws: Vec<Located>,
    /// Each symbol the transaction changed and its new revision; `None` if removed.
    pub revisions: Vec<(String, Option<u64>)>,
    /// Old versions the transaction created.
    pub migrations: Vec<NewMigration>,
    /// Problems after the commit point. The commit stands; see each message.
    pub warnings: Vec<String>,
    /// The path and text of every file as the changes would leave it. Set only by
    /// `transact_preview`, and only for a dry run that reached the roll back.
    pub preview: Option<Vec<(String, String)>>,
}

impl TxResult {
    fn rejected(snapshot: u64, reason: String, conflicts: Vec<Conflict>) -> TxResult {
        TxResult {
            committed: false,
            snapshot,
            reason: Some(reason),
            conflicts,
            errors: 0,
            new_errors: Vec::new(),
            fixed: 0,
            failed_examples: Vec::new(),
            failed_laws: Vec::new(),
            revisions: Vec::new(),
            migrations: Vec::new(),
            warnings: Vec::new(),
            preview: None,
        }
    }
}

/// How to undo one applied change.
enum Undo {
    Replace(SymbolId, String),
    Remove(SymbolId),
    /// Puts a removed definition back under its old id.
    Insert(SymbolId, FileId, usize, String),
    /// Restores a file's preamble text/parse when `Add` appended a separating newline.
    Preamble(
        FileId,
        String,
        crate::parser::Preamble,
        Vec<crate::diag::Diag>,
    ),
}

/// Whether a workspace file path belongs to a read-only locked package in `.rift/store/`.
fn is_locked_pkg_path(path: &str) -> bool {
    path.starts_with(".rift/store/")
}

/// Metadata stamp of `rift.lock` if present in `root`.
fn lock_stamp(root: &Path) -> Option<Stamp> {
    fs::metadata(root.join(crate::pkg::LOCK_FILE))
        .ok()
        .map(|m| Stamp::of(&m))
}

/// Snapshot of every project `law` definition as `(file, module.name) -> trimmed text`.
fn law_snapshots(ws: &Workspace) -> BTreeMap<(String, String), String> {
    let mut out = BTreeMap::new();
    for f in &ws.files {
        if f.kind != FileKind::User || is_locked_pkg_path(&f.path) {
            continue;
        }
        for &id in &f.chunks {
            if ws.headers[id as usize]
                .as_ref()
                .is_some_and(|h| h.shape == Shape::Law)
            {
                out.insert(
                    (f.path.clone(), ws.qualified_name(id)),
                    ws.def_text(id).trim().to_string(),
                );
            }
        }
    }
    out
}

/// Checks that every previously existing `law` still exists in the same file with the
/// same text. Returns the rejection message on the first modified or removed law.
fn locked_law_violation(
    before: &BTreeMap<(String, String), String>,
    after: &BTreeMap<(String, String), String>,
) -> Option<String> {
    for ((file, name), old_text) in before {
        match after.get(&(file.clone(), name.clone())) {
            None => {
                return Some(format!(
                    "law `{name}` in `{file}` is locked by .rift/policy.json and cannot be removed or renamed; the transaction was rolled back"
                ));
            }
            Some(new_text) if new_text != old_text => {
                return Some(format!(
                    "law `{name}` in `{file}` is locked by .rift/policy.json and cannot be modified; the transaction was rolled back"
                ));
            }
            Some(_) => {}
        }
    }
    None
}

/// Parses `.rift/policy.json`, failing closed on invalid JSON, unknown keys, or wrong types.
pub fn parse_policy(text: &str) -> Result<Policy, String> {
    let val = json::parse(text).map_err(|e| format!("invalid .rift/policy.json: {e}"))?;
    let Json::Object(fields) = val else {
        return Err("invalid .rift/policy.json: expected a JSON object".into());
    };
    let mut p = Policy::default();
    for (k, v) in fields {
        let Json::Bool(b) = v else {
            return Err(format!(
                "invalid .rift/policy.json: `{k}` must be true or false"
            ));
        };
        match k.as_str() {
            "lock_laws" => p.lock_laws = b,
            "block_failed_laws" => p.block_failed_laws = b,
            "block_unproved_laws" => p.block_unproved_laws = b,
            "block_open_stops" => p.block_open_stops = b,
            _ => return Err(format!("invalid .rift/policy.json: unknown key `{k}`")),
        }
    }
    Ok(p)
}

impl Policy {
    /// Reads `<dir>/.rift/policy.json` if present, or returns `(Policy::default(), false)`.
    pub fn load(dir: &Path) -> Result<(Policy, bool), String> {
        let path = dir.join(".rift").join("policy.json");
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok((parse_policy(&text)?, true)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((Policy::default(), false)),
            Err(e) => Err(format!("cannot read `{}`: {e}", path.display())),
        }
    }

    /// Writes `<dir>/.rift/policy.json`, creating `<dir>/.rift/` if needed.
    pub fn save(&self, dir: &Path) -> Result<PathBuf, String> {
        let rift_dir = dir.join(".rift");
        std::fs::create_dir_all(&rift_dir)
            .map_err(|e| format!("cannot create `{}`: {e}", rift_dir.display()))?;
        let path = rift_dir.join("policy.json");
        std::fs::write(&path, self.to_json_pretty())
            .map_err(|e| format!("cannot write `{}`: {e}", path.display()))?;
        Ok(path)
    }

    /// Renders this policy as pretty-printed JSON with a trailing newline.
    pub fn to_json_pretty(&self) -> String {
        format!(
            "{{\n  \"lock_laws\": {},\n  \"block_failed_laws\": {},\n  \"block_unproved_laws\": {},\n  \"block_open_stops\": {}\n}}\n",
            self.lock_laws, self.block_failed_laws, self.block_unproved_laws, self.block_open_stops
        )
    }

    /// Returns whether any gate is enabled.
    pub fn any_enabled(&self) -> bool {
        self.lock_laws
            || self.block_failed_laws
            || self.block_unproved_laws
            || self.block_open_stops
    }
}

/// Key for comparing errors before and after an edit. Lines are left out because
/// unrelated edits move them.
fn error_key(d: &Located) -> (String, Option<String>, &'static str, String) {
    (
        d.at.file.clone(),
        d.symbol.clone(),
        d.code,
        d.message.clone(),
    )
}

pub struct Project {
    pub root: PathBuf,
    pub ws: Workspace,
    /// The project root, opened once. Every file is reached from it without following
    /// links (see `fsafe`).
    dir: Dir,
    /// `.rift`, opened once.
    rift: Dir,
    /// Held while the project is open, so no other Rift process opens it.
    lock: Option<Lock>,
    /// Set when `load` finishes. A project that failed to load, or that was abandoned,
    /// writes nothing when it is dropped.
    ready: bool,
    threads: usize,
    /// Increments on every committed change, including changes found on disk.
    pub snapshot: u64,
    /// The snapshot at which each definition's text last changed, by `module.name`.
    revisions: HashMap<String, u64>,
    def_hashes: HashMap<String, u64>,
    /// The snapshot at which each file last changed, by relative path.
    file_revisions: HashMap<String, u64>,
    file_hashes: HashMap<String, u64>,
    /// What each file looked like on disk when Rift last read or wrote it.
    disk: HashMap<String, Stamp>,
    /// What `rift.lock` looked like when locked packages were last loaded.
    lock_stamp: Option<Stamp>,
    /// Revisions changed since `.rift/state.json` was last written.
    dirty: bool,
    /// The length of `.rift/wal.log` as this project wrote it.
    wal_len: u64,
    /// Files written since the last checkpoint. A checkpoint flushes them to the disk.
    pending: BTreeSet<String>,
    /// Committed files that could not be put in place. A checkpoint writes them from
    /// the log.
    unplaced: BTreeSet<String>,
    /// A journal entry is in the log but could not be appended to the journal.
    journal_behind: bool,
    /// Set when Rift cannot tell whether a log record is on the disk: a failed write
    /// could not be undone for certain. Nothing is written after that; the project must
    /// be opened again, and recovery settles the outcome.
    poisoned: std::cell::RefCell<Option<String>>,
    /// What the syncs of this project did; see `SyncStats`.
    synced: SyncStats,
}

/// What the syncs of a project that found a change on disk did, counted since the
/// project was opened. The tests of plan 106 and the benchmark read it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    /// Syncs that built the workspace again from every file.
    pub rebuilds: u64,
    /// Syncs that changed the workspace in place.
    pub in_place: u64,
    /// Definitions those added, replaced, moved, or removed.
    pub definitions: u64,
    /// Signatures those resolved again and bodies they checked again, as the edit
    /// functions count them (`EditStats`).
    pub signatures: u64,
    pub bodies: u64,
}

/// Records bigger than this together cause a checkpoint at the end of a commit.
const WAL_LIMIT: u64 = 64 << 20;

/// A tag that is unique per commit, even within one millisecond and across restarts.
fn new_tag(snapshot: u64) -> String {
    static COMMITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = COMMITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    format!("s{snapshot}-p{}-t{}-n{count}", std::process::id(), now_ms())
}

/// Tags become parts of file names, so only letters, digits, and `-` are allowed.
fn valid_tag(tag: &str) -> Result<(), String> {
    if tag.is_empty()
        || tag.len() > 100
        || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(format!(
            "`.rift/wal.log` has a record with the tag `{tag}`, which Rift does not write; move the file away to open the project"
        ));
    }
    Ok(())
}

fn tagged(entry: &Json, tag: &str) -> Json {
    let mut entry = entry.clone();
    if let Json::Object(fields) = &mut entry {
        fields.push(("commit".into(), Json::Str(tag.into())));
    }
    entry
}

/// The temporary name for `name` during the commit `tag`.
fn tmp_name(name: &str, tag: &str) -> String {
    format!("{name}.tmp-{tag}")
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = Fnv::new();
    h.write(bytes);
    h.finish()
}

/// What `persist` saved.
struct Persisted {
    /// The hash of each written file's new text.
    hashes: Vec<(String, u64)>,
    warnings: Vec<String>,
}

/// Revisions as saved in `.rift/state.json`: for each name, its revision and text hash.
struct SavedState {
    snapshot: u64,
    defs: HashMap<String, (u64, u64)>,
    files: HashMap<String, (u64, u64)>,
}

impl Drop for Project {
    fn drop(&mut self) {
        // Best effort. The log keeps every commit until a checkpoint succeeds, and a
        // missing state file only makes the next load hand out new revisions.
        if self.ready && self.poisoned.borrow().is_none() {
            let _ = self.save();
        }
    }
}

/// Enough file metadata to notice any change. The change time (`ctime`) and inode move
/// even when a program sets the modification time back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
    ino: u64,
}

impl Stamp {
    /// Sentinel stamp that matches no real file on disk, forcing the next `sync` to read
    /// the file while keeping `self.disk.contains_key(path)` true for in-place sync.
    const STALE: Stamp = Stamp {
        len: u64::MAX,
        mtime: (i64::MIN, 0),
        ctime: (i64::MIN, 0),
        ino: 0,
    };

    #[cfg(unix)]
    fn of(meta: &fs::Metadata) -> Stamp {
        Stamp {
            len: meta.len(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
            ino: meta.ino(),
        }
    }

    #[cfg(windows)]
    fn of(meta: &fs::Metadata) -> Stamp {
        use std::os::windows::fs::MetadataExt;
        Stamp {
            len: meta.len(),
            mtime: (meta.last_write_time() as i64, 0),
            ctime: (meta.creation_time() as i64, 0),
            ino: meta.file_attributes() as u64,
        }
    }
}

/// Reads `name` in `dir` and returns its disk stamp only when the file's content hash
/// still matches `expected_hash` and its metadata did not change during the read. If
/// another writer replaced or modified the file between Rift's rename and this check,
/// returns `Stamp::STALE` so the next `sync` reads the outside save (plan 114).
fn verified_stamp(dir: &Dir, name: &str, expected_hash: u64) -> Stamp {
    let Ok(mut file) = dir.open_regular(name, false, false) else {
        return Stamp::STALE;
    };
    let Ok(before) = file.metadata().map(|m| Stamp::of(&m)) else {
        return Stamp::STALE;
    };
    let mut h = Fnv::new();
    let mut buf = [0u8; 65_536];
    loop {
        match std::io::Read::read(&mut file, &mut buf) {
            Ok(0) => break,
            Ok(n) => h.write(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Stamp::STALE,
        }
    }
    let Ok(after) = file.metadata().map(|m| Stamp::of(&m)) else {
        return Stamp::STALE;
    };
    if before == after && h.finish() == expected_hash {
        before
    } else {
        Stamp::STALE
    }
}

#[cfg(test)]
type AfterPlaceHook = Box<dyn FnMut(&str)>;

#[cfg(test)]
thread_local! {
    /// Hook run immediately after Rift renames a file into place and before it reads the
    /// file's stamp, to deterministically test outside-save races (plan 114).
    static AFTER_PLACE_HOOK: std::cell::RefCell<Option<AfterPlaceHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn run_after_place_hook(path: &str) {
    AFTER_PLACE_HOOK.with(|slot| {
        if let Some(f) = slot.borrow_mut().as_mut() {
            f(path);
        }
    });
}

#[cfg(unix)]
fn file_identity(file: &fs::File) -> std::io::Result<(u64, u64)> {
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()))
}

#[cfg(windows)]
fn file_identity(file: &fs::File) -> std::io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct ByHandleFileInformation {
        dw_file_attributes: u32,
        ft_creation_time: [u32; 2],
        ft_last_access_time: [u32; 2],
        ft_last_write_time: [u32; 2],
        dw_volume_serial_number: u32,
        n_file_size_high: u32,
        n_file_size_low: u32,
        n_number_of_links: u32,
        n_file_index_high: u32,
        n_file_index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(
            h_file: *mut std::ffi::c_void,
            lp_file_information: *mut ByHandleFileInformation,
        ) -> i32;
    }
    let mut info = std::mem::MaybeUninit::<ByHandleFileInformation>::zeroed();
    // SAFETY: `file` keeps the OS file handle alive for the duration of the call, and
    // `info` points to valid writable storage of `ByHandleFileInformation`.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `GetFileInformationByHandle` succeeded and initialized `info`.
    let info = unsafe { info.assume_init() };
    let ino = ((info.n_file_index_high as u64) << 32) | (info.n_file_index_low as u64);
    Ok((info.dw_volume_serial_number as u64, ino))
}

/// Every `.rift` file under `root`, skipping hidden directories, `target`, and symbolic
/// links (which could point outside the project).
fn scan(root: &Path) -> Result<Vec<(String, Stamp)>, String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries =
            fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "target" {
                continue;
            }
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|e| e == "rift") {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                let meta = entry.metadata().map_err(|e| e.to_string())?;
                out.push((rel, Stamp::of(&meta)));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

impl Project {
    /// Opens a project. Revisions saved in `.rift/state.json` are kept for definitions
    /// whose text did not change; anything that changed while Rift was not running gets
    /// a new revision, so an edit based on an old read cannot overwrite it.
    pub fn load(root: &Path, threads: usize) -> Result<Project, String> {
        Project::load_waiting(root, threads, || false)?.ok_or_else(|| {
            "another Rift process opened this project at the same time (`.rift/lock`)".into()
        })
    }

    /// Opens a project as `load` does. While another process holds `.rift/lock`, `wait`
    /// is called after each try and returns whether to try again. `Ok(None)` means the
    /// lock passed to another process after the first try; that process opened the
    /// project, and this one gave up.
    pub fn load_waiting(
        root: &Path,
        threads: usize,
        wait: impl FnMut() -> bool,
    ) -> Result<Option<Project>, String> {
        let root = root
            .canonicalize()
            .map_err(|e| format!("cannot open {}: {e}", root.display()))?;
        let dir = Dir::open(&root).map_err(|e| format!("cannot open {}: {e}", root.display()))?;
        let rift_kind = dir.kind(".rift").map_err(|e| e.to_string())?;
        if rift_kind == Some(Kind::Link) {
            return Err("`.rift` is a symbolic link; Rift does not follow them".into());
        }
        let rift = dir
            .child(".rift", true)
            .map_err(|e| format!("cannot open `.rift`: {e}"))?;
        if rift_kind.is_none() {
            dir.flush()
                .map_err(|e| format!("cannot flush the project folder: {e}"))?;
        }
        let lock = match Lock::take(&rift, "lock", wait)
            .map_err(|e| format!("cannot lock the project: {e}"))?
        {
            Taken::Got(lock) => lock,
            Taken::Held => {
                return Err("another Rift process has this project open (`.rift/lock`)".into());
            }
            Taken::Passed => return Ok(None),
        };
        let mut p = Project {
            ws: Workspace::build(Vec::new(), threads).0,
            root,
            dir,
            rift,
            lock: Some(lock),
            ready: false,
            threads,
            snapshot: 0,
            revisions: HashMap::new(),
            def_hashes: HashMap::new(),
            file_revisions: HashMap::new(),
            file_hashes: HashMap::new(),
            disk: HashMap::new(),
            lock_stamp: None,
            dirty: false,
            wal_len: 0,
            pending: BTreeSet::new(),
            unplaced: BTreeSet::new(),
            journal_behind: false,
            poisoned: std::cell::RefCell::new(None),
            synced: SyncStats::default(),
        };
        p.recover()?;
        let saved = p.read_state();
        let journal_last = p.last_journal_snapshot();
        let base = journal_last.max(saved.as_ref().map_or(0, |s| s.snapshot));
        // Saved revisions count only if nothing was committed after they were saved.
        // Otherwise a definition could have changed and changed back, and its old
        // revision would match again; every definition gets a new revision instead.
        let current = saved.as_ref().filter(|s| s.snapshot >= journal_last);
        if let Some(st) = current {
            p.revisions = st.defs.iter().map(|(k, (r, _))| (k.clone(), *r)).collect();
            p.def_hashes = st.defs.iter().map(|(k, (_, h))| (k.clone(), *h)).collect();
            p.file_revisions = st.files.iter().map(|(k, (r, _))| (k.clone(), *r)).collect();
            p.file_hashes = st.files.iter().map(|(k, (_, h))| (k.clone(), *h)).collect();
        }
        // A project with no history has handed out no revisions; it starts at 0. That is
        // logged at once, so after a crash it is not "new" a second time.
        let fresh = saved.is_none()
            && p.rift
                .kind("journal.jsonl")
                .map_err(|e| e.to_string())?
                .is_none();
        if fresh {
            p.reload()?;
            p.log_entry(Json::Object(vec![
                ("snapshot".into(), Json::Num("0".into())),
                ("time_ms".into(), Json::Num(now_ms().to_string())),
                ("author".into(), Json::Str("init".into())),
            ]))?;
            p.dirty = true;
        } else {
            // Whatever differs from the saved state gets the next snapshot.
            p.snapshot = base + 1;
            let changed_files = p.reload()?;
            let changed_defs = p.revisions.values().any(|&r| r == p.snapshot);
            if saved.is_some() && changed_files.is_empty() && !changed_defs {
                p.snapshot = base;
            } else {
                p.journal_disk_change(changed_files)?;
                p.dirty = true;
            }
        }
        p.ready = true;
        p.save()?;
        Ok(Some(p))
    }

    /// Saves, then lets `.rift/lock` go, so another process can open the project. The
    /// project writes nothing after this. The daemon calls it as it stops, and keeps the
    /// project under its mutex until the process exits.
    pub fn close(&mut self) -> Result<(), String> {
        let saved = self.save();
        self.ready = false;
        self.lock = None;
        saved
    }

    /// Drops the project without writing anything, the way a crash would. The lock is
    /// released. Used after an internal error, and by tests.
    pub fn abandon(mut self) {
        self.ready = false;
    }

    /// Opens the project again from disk, discarding everything in memory. Used after an
    /// internal error left the workspace in an unknown state.
    pub fn reopen(&mut self) -> Result<(), String> {
        self.ready = false;
        self.lock = None;
        let fresh = Project::load(&self.root, self.threads)?;
        drop(std::mem::replace(self, fresh));
        Ok(())
    }

    /// Checks a path read from the log, without changing anything.
    fn check_rel(&self, rel: &str) -> Result<(), String> {
        safe_join(&self.root, rel, false)?;
        if !rel.ends_with(".rift") {
            return Err(format!(
                "`.rift/wal.log` names `{rel}`, which is not a .rift file"
            ));
        }
        Ok(())
    }

    /// Puts every committed file in place after a crash, using `.rift/wal.log`, then
    /// makes a checkpoint. A record that a crash cut short was never committed and is
    /// dropped. Nothing is changed until every record checks out, and the log is kept
    /// until everything in it is on the disk.
    fn recover(&mut self) -> Result<(), String> {
        let bytes = match self.rift.kind("wal.log").map_err(|e| e.to_string())? {
            None => return Ok(()),
            Some(Kind::File) => self
                .rift
                .read("wal.log")
                .map_err(|e| format!("cannot read `.rift/wal.log`: {e}"))?,
            Some(_) => return Err("`.rift/wal.log` is not a regular file".into()),
        };
        let wal::LogRead {
            records,
            valid,
            next_complete,
        } = wal::read_records(&bytes);
        if let Some(next) = next_complete {
            return Err(format!(
                "`.rift/wal.log` is damaged at byte {valid}, and a complete commit follows at byte {next}. Rift changed nothing. Keep a copy of `.rift/wal.log`, then remove it to open the project without the commits in it, or restore the files from your own backup."
            ));
        }
        for r in &records {
            valid_tag(&r.tag)?;
            for f in &r.files {
                self.check_rel(&f.path)?;
            }
        }
        if valid < bytes.len() as u64 {
            self.rift
                .open_regular("wal.log", true, false)
                .and_then(|f| f.set_len(valid))
                .map_err(|e| format!("cannot drop an unfinished record from the log: {e}"))?;
        }
        self.wal_len = valid;
        let all: BTreeSet<String> = records
            .iter()
            .flat_map(|r| r.files.iter().map(|f| f.path.clone()))
            .collect();
        let (kept, _) = self.place_from_log(&records, &all)?;
        // Every file in the log is flushed before the log is emptied, also the ones
        // whose text already looks right: it may exist only in the system's cache.
        self.pending.extend(all);
        for r in &records {
            for f in &r.files {
                if let Ok((dir, name)) = self.dir.parent_of(&f.path, false) {
                    let _ = dir.remove(&tmp_name(name, &r.tag));
                }
            }
        }
        self.replay_journal(&records)?;
        self.journal_kept(kept)?;
        self.checkpoint()
    }

    /// Writes each file in `only` with its last committed text from `records`, unless it
    /// has that text already. A file whose text matches no text in the log was changed
    /// outside Rift: it is first copied to `.rift/recovered/<tag>/`, and the copy is on
    /// the disk before the file is replaced. Returns the files that were copied and each
    /// placed file's verified disk stamp.
    fn place_from_log(
        &mut self,
        records: &[wal::Record],
        only: &BTreeSet<String>,
    ) -> Result<(Vec<String>, HashMap<String, Stamp>), String> {
        let mut known: HashMap<&str, HashSet<u64>> = HashMap::new();
        let mut last: BTreeMap<&str, (&wal::WalFile, &str)> = BTreeMap::new();
        for r in records {
            for f in &r.files {
                let set = known.entry(&f.path).or_default();
                set.extend(f.old);
                set.insert(f.new);
                last.insert(&f.path, (f, &r.tag));
            }
        }
        let mut kept = Vec::new();
        let mut stamps = HashMap::new();
        for (rel, (f, tag)) in last {
            if !only.contains(rel) {
                continue;
            }
            let fail = |e: std::io::Error| format!("cannot write {rel}: {e}");
            let (dir, name) = self.dir.parent_of(rel, true).map_err(fail)?;
            let current = match dir.kind(name).map_err(fail)? {
                None => None,
                Some(Kind::File) => Some(dir.read(name).map_err(fail)?),
                Some(_) => return Err(format!("cannot write {rel}: it is not a regular file")),
            };
            let current_hash = current.as_deref().map(hash_bytes);
            if current_hash == Some(f.new) {
                stamps.insert(rel.to_string(), verified_stamp(&dir, name, f.new));
                continue;
            }
            if let (Some(text), Some(h)) = (&current, current_hash)
                && !text.is_empty()
                && !known[rel].contains(&h)
            {
                let keep_err = |e: std::io::Error| format!("cannot keep a copy of {rel}: {e}");
                let base = format!("recovered/{tag}/{rel}");
                let (cdir, cname) = self.rift.parent_of(&base, true).map_err(keep_err)?;
                // An earlier, interrupted recovery may have kept another version already.
                // Every version keeps its own name; none is replaced.
                let mut n = 0;
                let file = loop {
                    let name = if n == 0 {
                        cname.to_string()
                    } else {
                        format!("{cname}.{n}")
                    };
                    match cdir.kind(&name).map_err(keep_err)? {
                        None => {
                            let file = cdir.create_new(&name).map_err(keep_err)?;
                            (&file).write_all(text).map_err(keep_err)?;
                            break file;
                        }
                        // Kept by an earlier recovery that may have failed before the copy
                        // reached the disk; it is flushed again below.
                        Some(Kind::File) if cdir.read(&name).map_err(keep_err)? == *text => {
                            break cdir.open_regular(&name, false, false).map_err(keep_err)?;
                        }
                        _ => n += 1,
                    }
                };
                // The copy is on the disk before the file it saves is replaced.
                wal::flush(&file).map_err(keep_err)?;
                self.rift.flush_path(&base).map_err(keep_err)?;
                wal::barrier(&file).map_err(keep_err)?;
                kept.push(rel.to_string());
            }
            let tmp = tmp_name(name, tag);
            let written = dir
                .create_fresh(&tmp)
                .and_then(|mut t| t.write_all(&f.text))
                .and_then(|_| dir.rename(&tmp, name));
            if let Err(e) = written {
                let _ = dir.remove(&tmp);
                return Err(fail(e));
            }
            #[cfg(test)]
            run_after_place_hook(rel);
            self.pending.insert(rel.to_string());
            stamps.insert(rel.to_string(), verified_stamp(&dir, name, f.new));
        }
        Ok((kept, stamps))
    }

    /// Notes in the journal which files `place_from_log` copied.
    fn journal_kept(&mut self, kept: Vec<String>) -> Result<(), String> {
        if kept.is_empty() {
            return Ok(());
        }
        self.append_journal(&Json::Object(vec![
            ("time_ms".into(), Json::Num(now_ms().to_string())),
            ("author".into(), Json::Str("recovery".into())),
            (
                "kept".into(),
                Json::Array(kept.into_iter().map(Json::Str).collect()),
            ),
        ]))
    }

    /// Appends the journal entries of these records that the journal does not have.
    fn replay_journal(&mut self, records: &[wal::Record]) -> Result<(), String> {
        if records.is_empty() {
            return Ok(());
        }
        let journal = match self.rift.kind("journal.jsonl").map_err(|e| e.to_string())? {
            None => String::new(),
            Some(_) => self.read_journal()?,
        };
        let logged: HashSet<String> = journal
            .lines()
            .filter_map(|l| match json::parse(l).ok()?.get("commit") {
                Some(Json::Str(t)) => Some(t.clone()),
                _ => None,
            })
            .collect();
        for r in records {
            if !logged.contains(&r.tag) {
                self.append_journal(&r.entry)?;
            }
        }
        self.journal_behind = false;
        Ok(())
    }

    /// The journal as text. A crash can cut a line in the middle of a character; that
    /// line does not parse and is skipped like any other broken line.
    fn read_journal(&self) -> Result<String, String> {
        let bytes = self
            .rift
            .read("journal.jsonl")
            .map_err(|e| format!("cannot read the journal: {e}"))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Fails if Rift may no longer write: the outcome of a commit is unknown, or another
    /// process removed or replaced `.rift/lock`.
    fn guard(&self) -> Result<(), String> {
        if let Some(why) = self.poisoned.borrow().as_ref() {
            return Err(format!(
                "{why}; Rift stopped writing to this project. Open it again (restart the daemon) so recovery can settle the outcome."
            ));
        }
        let held = match &self.lock {
            Some(lock) => lock
                .still_held(&self.rift, "lock")
                .map_err(|e| format!("cannot check `.rift/lock`: {e}"))?,
            None => false,
        };
        let same_dir = self
            .dir
            .is_child(".rift", &self.rift)
            .map_err(|e| format!("cannot check `.rift`: {e}"))?;
        if !held || !same_dir {
            return Err(
                "`.rift` or `.rift/lock` was removed or replaced, so another process may write this project; Rift stopped writing. Open the project again."
                    .into(),
            );
        }
        Ok(())
    }

    fn read_log(&self) -> Result<Vec<wal::Record>, String> {
        let bytes = self
            .rift
            .read("wal.log")
            .map_err(|e| format!("cannot read the log: {e}"))?;
        Ok(wal::read_records(&bytes).records)
    }

    /// Appends one record to the log and waits until the disk has stored it. Returns
    /// the record's length. On failure the log is cut back to where it was.
    fn append_record(
        &self,
        header: &wal::Header,
        write_file: impl FnMut(usize, &mut dyn std::io::Write) -> std::io::Result<u64>,
    ) -> Result<u64, String> {
        use std::io::{Seek, SeekFrom};
        self.guard()?;
        let created = self
            .rift
            .kind("wal.log")
            .map_err(|e| format!("cannot open the log: {e}"))?
            .is_none();
        let mut f = self
            .rift
            .open_regular("wal.log", true, true)
            .map_err(|e| format!("cannot open the log: {e}"))?;
        // Cuts the log back and makes that durable. If even that fails, a complete
        // record may survive on the disk, and recovery would apply it; the outcome is
        // unknown, so the project stops writing.
        let fail = |f: &fs::File, e: String| {
            if let Err(undo) = f.set_len(self.wal_len).and_then(|_| wal::barrier(f)) {
                let why =
                    format!("a commit failed ({e}) and could not be undone for certain ({undo})");
                *self.poisoned.borrow_mut() = Some(why.clone());
                return Err(format!(
                    "{why}; the commit may still apply when the project is opened again"
                ));
            }
            Err(format!("cannot write the log: {e}"))
        };
        // The log ends where this project last left it. Anything longer is left from a
        // write that failed; anything shorter means it was changed behind Rift's back,
        // and appending there would leave a gap that hides the record.
        let len = f
            .metadata()
            .map_err(|e| format!("cannot open the log: {e}"))?
            .len();
        if len < self.wal_len {
            return Err(
                "`.rift/wal.log` is shorter than Rift left it; open the project again".into(),
            );
        }
        if let Err(e) = f
            .set_len(self.wal_len)
            .and_then(|_| f.seek(SeekFrom::Start(self.wal_len)))
        {
            return fail(&f, e.to_string());
        }
        let payload_bytes: usize = header
            .files
            .iter()
            .map(|(_, _, len)| (*len).min(1 << 20) as usize)
            .sum();
        let buf_cap = (payload_bytes + 4096).clamp(4096, 1 << 20);
        let written = {
            let mut out = std::io::BufWriter::with_capacity(buf_cap, &f);
            wal::write_record(&mut out, header, write_file).and_then(|n| out.flush().map(|_| n))
        };
        let n = match written {
            Ok(n) => n,
            Err(e) => return fail(&f, e.to_string()),
        };
        if created && let Err(e) = self.rift.flush() {
            return fail(&f, e.to_string());
        }
        if let Err(e) = wal::barrier(&f) {
            return fail(&f, e.to_string());
        }
        Ok(n)
    }

    /// Saves a journal entry that changes no file, such as a change found on disk, so
    /// its snapshot is never handed out again after a crash.
    fn log_entry(&mut self, entry: Json) -> Result<(), String> {
        let tag = new_tag(self.snapshot);
        let entry = tagged(&entry, &tag);
        let header = wal::Header {
            tag: &tag,
            entry: &entry,
            files: Vec::new(),
        };
        self.wal_len += self.append_record(&header, |_, _| Ok(0))?;
        if self.append_journal(&entry).is_err() {
            self.journal_behind = true;
        }
        Ok(())
    }

    /// Flushes every file written since the last checkpoint, the directories on the way
    /// to them, and the journal, then empties the log. After this, the log is not needed
    /// to recover them. On any failure the log stays as it is.
    pub fn checkpoint(&mut self) -> Result<(), String> {
        self.guard()?;
        if self.wal_len == 0 {
            return Ok(());
        }
        if !self.unplaced.is_empty() || self.journal_behind {
            let records = self.read_log()?;
            if !self.unplaced.is_empty() {
                let only = self.unplaced.clone();
                let (kept, stamps) = self.place_from_log(&records, &only)?;
                // Rift wrote these files, so record only verified stamps (plan 114): if
                // another writer overwrote a file right after placement, leave it stale so
                // the next `sync` picks up the outside save.
                for rel in &only {
                    let stamp = stamps.get(rel).copied().unwrap_or(Stamp::STALE);
                    self.disk.insert(rel.clone(), stamp);
                }
                self.unplaced.clear();
                self.journal_kept(kept)?;
            }
            if self.journal_behind {
                self.replay_journal(&records)?;
            }
        }
        let flush_err = |what: &str, e: std::io::Error| format!("cannot flush {what}: {e}");
        let mut dirs: BTreeSet<&str> = BTreeSet::new();
        for rel in &self.pending {
            match self.dir.parent_of(rel, false) {
                Ok((dir, name)) => match dir.open_regular(name, cfg!(windows), false) {
                    Ok(f) => wal::flush(&f).map_err(|e| flush_err(rel, e))?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(flush_err(rel, e)),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(flush_err(rel, e)),
            }
            // Every directory from the root down, so new directories are reachable.
            let mut at = 0;
            while let Some(i) = rel[at..].find('/') {
                dirs.insert(&rel[..at + i]);
                at += i + 1;
            }
        }
        self.dir
            .flush()
            .map_err(|e| flush_err("the project folder", e))?;
        for d in &dirs {
            match self.dir.walk(d, false) {
                Ok(dir) => dir.flush().map_err(|e| flush_err(d, e))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(flush_err(d, e)),
            }
        }
        if self.rift.kind("journal.jsonl").map_err(|e| e.to_string())? == Some(Kind::File) {
            let journal = self
                .rift
                .open_regular("journal.jsonl", cfg!(windows), false)
                .map_err(|e| flush_err("the journal", e))?;
            wal::flush(&journal).map_err(|e| flush_err("the journal", e))?;
        }
        self.rift.flush().map_err(|e| flush_err("`.rift`", e))?;
        let log = self
            .rift
            .open_regular("wal.log", true, false)
            .map_err(|e| format!("cannot open the log: {e}"))?;
        // One wait for the disk covers everything flushed above.
        wal::barrier(&log).map_err(|e| flush_err("the log", e))?;
        let len = log.metadata().map_err(|e| e.to_string())?.len();
        if len != self.wal_len {
            return Err("`.rift/wal.log` was changed by another process".into());
        }
        if let Err(e) = log.set_len(0) {
            // The length is now unknown; appending at the wrong place could lose a record.
            let why = format!("the log could not be emptied ({e})");
            *self.poisoned.borrow_mut() = Some(why.clone());
            return Err(why);
        }
        // Everything in the log is on the disk, so a log that comes back longer after a
        // crash does no harm: recovery would only write the same text again.
        self.wal_len = 0;
        self.pending.clear();
        wal::flush(&log).map_err(|e| format!("cannot flush the emptied log: {e}"))
    }

    /// Makes a checkpoint and saves revisions.
    pub fn save(&mut self) -> Result<(), String> {
        let flushed = self.checkpoint();
        self.save_state()?;
        flushed
    }

    /// The highest snapshot in the journal. Entries can be out of order: an entry that
    /// could not be appended at first is appended later.
    fn last_journal_snapshot(&self) -> u64 {
        let Ok(text) = self.read_journal() else {
            return 0;
        };
        text.lines()
            .filter_map(|l| match json::parse(l).ok()?.get("snapshot") {
                Some(Json::Num(n)) => n.parse::<u64>().ok(),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    }

    fn read_state(&self) -> Option<SavedState> {
        let text = self.rift.read_text("state.json").ok()?;
        let j = json::parse(&text).ok()?;
        let snapshot = match j.get("snapshot")? {
            Json::Num(n) => n.parse().ok()?,
            _ => return None,
        };
        let table = |key: &str| -> Option<HashMap<String, (u64, u64)>> {
            let Json::Object(items) = j.get(key)? else {
                return None;
            };
            items
                .iter()
                .map(|(k, v)| match v {
                    Json::Array(pair) => match pair.as_slice() {
                        [Json::Num(r), Json::Num(h)] => {
                            Some((k.clone(), (r.parse().ok()?, h.parse().ok()?)))
                        }
                        _ => None,
                    },
                    _ => None,
                })
                .collect()
        };
        Some(SavedState {
            snapshot,
            defs: table("defs")?,
            files: table("files")?,
        })
    }

    /// Writes revisions to `.rift/state.json` if they changed since the last save.
    pub fn save_state(&mut self) -> Result<(), String> {
        if !self.dirty || !self.ready {
            return Ok(());
        }
        self.guard()?;
        // A file whose hash is not known yet gets one here.
        for i in 0..self.ws.files.len() {
            if self.ws.files[i].kind != FileKind::User {
                continue;
            }
            let path = self.ws.files[i].path.clone();
            if !is_locked_pkg_path(&path) && !self.file_hashes.contains_key(&path) {
                let h = hash(&self.ws.file_text(i as FileId));
                self.file_hashes.insert(path, h);
            }
        }
        let pairs = |revs: &HashMap<String, u64>, hashes: &HashMap<String, u64>| {
            let mut items: Vec<(String, Json)> = revs
                .iter()
                .filter_map(|(k, r)| {
                    let h = hashes.get(k)?;
                    Some((
                        k.clone(),
                        Json::Array(vec![Json::Num(r.to_string()), Json::Num(h.to_string())]),
                    ))
                })
                .collect();
            items.sort_by(|a, b| a.0.cmp(&b.0));
            Json::Object(items)
        };
        let state = Json::Object(vec![
            ("snapshot".into(), Json::Num(self.snapshot.to_string())),
            ("defs".into(), pairs(&self.revisions, &self.def_hashes)),
            (
                "files".into(),
                pairs(&self.file_revisions, &self.file_hashes),
            ),
        ]);
        let tmp = format!("state.json.tmp-{}", std::process::id());
        let saved = self
            .rift
            .create_fresh(&tmp)
            .and_then(|mut f| f.write_all(format!("{state}\n").as_bytes()))
            .and_then(|_| self.rift.rename(&tmp, "state.json"));
        if let Err(e) = saved {
            let _ = self.rift.remove(&tmp);
            return Err(format!("cannot save revisions: {e}"));
        }
        self.dirty = false;
        Ok(())
    }

    fn journal_disk_change(&mut self, files: Vec<String>) -> Result<(), String> {
        let entry = Json::Object(vec![
            ("snapshot".into(), Json::Num(self.snapshot.to_string())),
            ("time_ms".into(), Json::Num(now_ms().to_string())),
            ("author".into(), Json::Str("disk".into())),
            (
                "files".into(),
                Json::Array(files.into_iter().map(Json::Str).collect()),
            ),
        ]);
        self.log_entry(entry)
    }

    /// Rebuilds from disk. Definitions and files whose text changed get the current snapshot.
    fn reload(&mut self) -> Result<Vec<String>, String> {
        let scanned = scan(&self.root)?;
        let mut inputs = Vec::with_capacity(scanned.len());
        let mut disk = HashMap::new();
        for (rel, stamp) in &scanned {
            let text = self
                .dir
                .parent_of(rel, false)
                .and_then(|(dir, name)| dir.read_text(name))
                .map_err(|e| format!("cannot read {rel}: {e}"))?;
            disk.insert(rel.clone(), *stamp);
            inputs.push((rel.clone(), text));
        }
        for (disp, _rel, text) in crate::pkg::load_locked_sources(&self.root)? {
            inputs.push((disp, text));
        }
        self.disk = disk;
        self.lock_stamp = lock_stamp(&self.root);
        let mut names: Vec<String> = self.revisions.keys().cloned().collect();
        let mut ws = Workspace::build(inputs, self.threads).0;
        ws.adopt_examples(&self.ws);
        ws.adopt_stops(&self.ws);
        ws.run_examples();
        ws.prove_stops();
        self.ws = ws;
        names.extend(self.all_names());
        names.sort();
        names.dedup();
        let changed_files = self.refresh_files(None);
        self.refresh_revisions(names);
        Ok(changed_files)
    }

    /// Picks up edits made outside Rift. Returns true when anything changed.
    ///
    /// A save that changes definitions inside files the project already has is taken
    /// in place: only the changed files are read, and only the changed definitions and
    /// what depends on them are checked again (`disk_change` says which saves these
    /// are). Every other change builds the workspace again from the disk (`reload`).
    pub fn sync(&mut self) -> Result<bool, String> {
        self.sync_with(true)
    }

    /// `sync` as it was before plan 106: whatever changed, the workspace is built again
    /// from the disk. The tests compare `sync` with it.
    #[doc(hidden)]
    pub fn sync_by_rebuild(&mut self) -> Result<bool, String> {
        self.sync_with(false)
    }

    fn sync_with(&mut self, in_place: bool) -> Result<bool, String> {
        let scanned = scan(&self.root)?;
        let lock_now = lock_stamp(&self.root);
        let lock_changed = lock_now != self.lock_stamp;
        let same = !lock_changed
            && scanned.len() == self.disk.len()
            && scanned
                .iter()
                .all(|(rel, stamp)| self.disk.get(rel) == Some(stamp));
        if same {
            return Ok(false);
        }
        // Flush earlier file commits first. A crash later then cannot bring their text back
        // over the change made outside Rift. When no Rift file commits are pending in the
        // log (e.g. only earlier disk-sync markers), nothing can overwrite the outside save.
        let places = !self.unplaced.is_empty();
        if places || !self.pending.is_empty() || self.wal_len > WAL_LIMIT {
            self.checkpoint()?;
        }
        // A checkpoint that put a committed file in place changed that file's stamp,
        // so the stamps are taken again, after it, as `reload` takes them.
        let scanned = if places { scan(&self.root)? } else { scanned };
        let mut files: BTreeSet<String> = scanned
            .iter()
            .filter(|(rel, stamp)| self.disk.get(rel) != Some(stamp))
            .map(|(rel, _)| rel.clone())
            .collect();
        let live: HashSet<&str> = scanned.iter().map(|(rel, _)| rel.as_str()).collect();
        files.extend(
            self.disk
                .keys()
                .filter(|rel| !live.contains(rel.as_str()))
                .cloned(),
        );
        // Reading the changed files changes nothing, so it can come before the journal
        // entry. A file that cannot be read fails the sync here, with no snapshot used.
        let change = if in_place && !lock_changed {
            self.disk_change(&scanned)?
        } else {
            DiskChange::Rebuild
        };
        // The snapshot is on the disk before any revision that uses it can be read.
        self.snapshot += 1;
        if let Err(e) = self.journal_disk_change(files.into_iter().collect()) {
            self.snapshot -= 1;
            return Err(e);
        }
        match change {
            DiskChange::Rebuild => {
                self.reload()?;
                self.synced.rebuilds += 1;
            }
            DiskChange::Edits(edits) => {
                self.apply_disk_edits(edits, scanned);
                self.synced.in_place += 1;
            }
        }
        Ok(true)
    }

    /// What the syncs of this project did since it was opened.
    pub fn sync_stats(&self) -> SyncStats {
        self.synced
    }

    /// Decides how `sync` takes in what the scan found, and reads the changed files.
    ///
    /// In place (`DiskChange::Edits`), when every file whose stamp changed is a file the
    /// workspace has, its lines before the first definition are the same, and each
    /// definition that is new or has a new text parses:
    ///
    /// - a definition with the same name and a new text is replaced (`replace_def`);
    /// - a name only on disk is inserted at its place (`insert_def`);
    /// - a name only in the workspace is removed (`remove_def`);
    /// - a definition whose order among the others changed is removed and put back
    ///   under its id at the new place (`remove_def`, `revive_def`);
    /// - a stamp that changed over the same text changes nothing in the workspace.
    ///
    /// This is right because these are the functions an edit transaction uses: each
    /// leaves the workspace as a build from the same texts would, whatever the order
    /// of the calls, and they check again the definition and, when its signature or
    /// its name changed, what names it. The file is cut by `split_file`, as
    /// `Workspace::build` cuts it, so both agree on where a definition ends.
    ///
    /// By a rebuild (`DiskChange::Rebuild`):
    ///
    /// - a file added, removed, or renamed: the set of modules and the order of files
    ///   decide which definition owns a name, and no edit function changes them;
    /// - a change in the lines before the first definition (`module`, `proved`,
    ///   `import`, and comments there): they decide the module of every definition of
    ///   the file and what its names resolve to. A file made empty is one of these;
    /// - a changed or new definition that does not parse: its text may hold what the
    ///   author meant as several definitions, or none, and its name may be missing, so
    ///   a match by name says little about which definition it was;
    /// - more changed definitions than `IN_PLACE_LIMIT` allows: the edit functions
    ///   check one definition after the other, and a build checks them on all threads.
    fn disk_change(&self, scanned: &[(String, Stamp)]) -> Result<DiskChange, String> {
        if scanned.len() != self.disk.len() {
            return Ok(DiskChange::Rebuild);
        }
        let mut edits = Vec::new();
        let mut changes = 0;
        for (rel, stamp) in scanned {
            match self.disk.get(rel) {
                Some(known) if known == stamp => continue,
                Some(_) => {}
                None => return Ok(DiskChange::Rebuild),
            }
            let Some(file) = self.ws.file_id(rel) else {
                return Ok(DiskChange::Rebuild);
            };
            let text = self
                .dir
                .parent_of(rel, false)
                .and_then(|(dir, name)| dir.read_text(name))
                .map_err(|e| format!("cannot read {rel}: {e}"))?;
            let Some(edit) = self.file_edits(file, text) else {
                return Ok(DiskChange::Rebuild);
            };
            changes += edit.changes();
            if changes > IN_PLACE_LIMIT && changes * IN_PLACE_SHARE > self.ws.definition_count() {
                return Ok(DiskChange::Rebuild);
            }
            edits.push(edit);
        }
        Ok(DiskChange::Edits(edits))
    }

    /// The edits that turn the definitions of `file` into those of `text`, or `None`
    /// when the change is one `disk_change` leaves to a rebuild.
    ///
    /// Definitions are matched first by their text, in order, then by their name. A
    /// matched definition keeps its id. The longest run of matched definitions that are
    /// in the same order in both stays where it is; the others move.
    fn file_edits(&self, file: FileId, text: String) -> Option<FileEdits> {
        let f = &self.ws.files[file as usize];
        let split = split_file(&text);
        if text[split.preamble.clone()] != f.preamble_text {
            return None;
        }
        let new: Vec<&str> = split.defs.iter().map(|r| &text[r.clone()]).collect();
        let old = &f.chunks;
        let same = |id: SymbolId, t: &str| self.ws.def_text(id) == t;
        let shorter = old.len().min(new.len());
        let mut head = 0;
        while head < shorter && same(old[head], new[head]) {
            head += 1;
        }
        let mut tail = 0;
        while tail < shorter - head && same(old[old.len() - 1 - tail], new[new.len() - 1 - tail]) {
            tail += 1;
        }
        let old = &old[head..old.len() - tail];
        let new = &new[head..new.len() - tail];

        // For each new definition, the old one it continues.
        let mut from: Vec<Option<usize>> = vec![None; new.len()];
        let mut taken = vec![false; old.len()];
        let mut by_text: HashMap<&str, std::collections::VecDeque<usize>> = HashMap::new();
        for (i, &id) in old.iter().enumerate() {
            by_text
                .entry(self.ws.def_text(id))
                .or_default()
                .push_back(i);
        }
        for (j, t) in new.iter().enumerate() {
            if let Some(i) = by_text.get_mut(t).and_then(|q| q.pop_front()) {
                from[j] = Some(i);
                taken[i] = true;
            }
        }
        let unmatched =
            from.iter().filter(|m| m.is_none()).count() + taken.iter().filter(|t| !**t).count();
        if unmatched > IN_PLACE_LIMIT && unmatched * IN_PLACE_SHARE > self.ws.definition_count() {
            return None;
        }
        let mut by_name: HashMap<Box<str>, std::collections::VecDeque<usize>> = HashMap::new();
        for (i, &id) in old.iter().enumerate() {
            if !taken[i]
                && let Some(name) = parse_def(self.ws.def_text(id)).name
            {
                by_name.entry(name.text).or_default().push_back(i);
            }
        }
        for (j, t) in new.iter().enumerate() {
            if from[j].is_some() {
                continue;
            }
            let parsed = parse_def(t);
            parsed.def.as_ref()?;
            let name = parsed.name.map(|n| n.text);
            if let Some(i) = name.and_then(|n| by_name.get_mut(&n)?.pop_front()) {
                from[j] = Some(i);
                taken[i] = true;
            }
        }

        let pairs: Vec<(usize, usize)> = from
            .iter()
            .enumerate()
            .filter_map(|(j, m)| m.map(|i| (j, i)))
            .collect();
        let olds: Vec<usize> = pairs.iter().map(|&(_, i)| i).collect();
        let mut stays = vec![false; new.len()];
        for k in longest_rising(&olds) {
            stays[pairs[k].0] = true;
        }
        let middle = new
            .iter()
            .enumerate()
            .map(|(j, t)| match from[j] {
                None => DiskDef::Added(t.to_string()),
                Some(i) if !stays[j] => DiskDef::Moved(old[i], t.to_string()),
                Some(i) if same(old[i], t) => DiskDef::Kept(old[i]),
                Some(i) => DiskDef::Replaced(old[i], t.to_string()),
            })
            .collect();
        let removed = (0..old.len())
            .filter(|&i| !taken[i])
            .map(|i| old[i])
            .collect();
        Some(FileEdits {
            file,
            hash: hash(&text),
            tail,
            middle,
            removed,
            text,
        })
    }

    /// Changes the workspace in place as `edits` say, then does for the changed part
    /// what `reload` does for everything: the stamps of the scan, the examples and laws
    /// that can reach a changed definition, the sites of the changed definitions and of
    /// what names them, and the revisions of the changed names and files. `run_examples`,
    /// `prove_stops`, and `refresh_revisions` are the ones an edit transaction calls.
    ///
    /// Definitions that are new go in first, then the new texts, then the removals, so
    /// a function renamed together with its callers is checked once and not once for
    /// each state between.
    fn apply_disk_edits(&mut self, mut edits: Vec<FileEdits>, scanned: Vec<(String, Stamp)>) {
        let check = checks_sync().then(|| self.expectation(&edits));
        let mut names = Vec::new();
        let mut done = EditStats::default();
        let mut count = |s: EditStats| {
            done.ifaces_resolved += s.ifaces_resolved;
            done.bodies_checked += s.bodies_checked;
        };
        let note = |ws: &Workspace, id: SymbolId, names: &mut Vec<String>| {
            if ws.headers[id as usize].is_some() {
                names.push(ws.qualified_name(id));
            }
        };
        // A definition that moves leaves first: `revive_def` fills an empty slot.
        for e in &edits {
            for c in &e.middle {
                if let DiskDef::Moved(id, _) = c {
                    note(&self.ws, *id, &mut names);
                    count(self.ws.remove_def(*id));
                }
            }
        }
        // From the last definition to the first, `at` is the place of the definition
        // that follows the one in hand; definitions still to be removed lie between.
        for e in &mut edits {
            let mut at = self.ws.files[e.file as usize].chunks.len() - e.tail;
            for c in e.middle.iter_mut().rev() {
                match c {
                    DiskDef::Added(text) => {
                        let (id, s) = self.ws.insert_def(e.file, at, std::mem::take(text));
                        count(s);
                        note(&self.ws, id, &mut names);
                    }
                    DiskDef::Moved(id, text) => {
                        count(self.ws.revive_def(*id, e.file, at, std::mem::take(text)));
                        note(&self.ws, *id, &mut names);
                    }
                    DiskDef::Kept(id) | DiskDef::Replaced(id, _) => {
                        let chunks = &self.ws.files[e.file as usize].chunks;
                        at = chunks[..at]
                            .iter()
                            .rposition(|c| *c == *id)
                            .expect("a definition that stays is before the one after it");
                    }
                }
            }
        }
        for e in &mut edits {
            for c in &mut e.middle {
                if let DiskDef::Replaced(id, text) = c {
                    note(&self.ws, *id, &mut names);
                    count(self.ws.replace_def(*id, std::mem::take(text)));
                    note(&self.ws, *id, &mut names);
                }
            }
        }
        for e in &edits {
            for &id in &e.removed {
                note(&self.ws, id, &mut names);
                count(self.ws.remove_def(id));
            }
        }
        self.synced.definitions += edits.iter().map(|e| e.changes() as u64).sum::<u64>();
        self.synced.signatures += done.ifaces_resolved as u64;
        self.synced.bodies += done.bodies_checked as u64;
        self.ws.run_examples();
        self.ws.prove_stops();
        self.disk = scanned.into_iter().collect();
        names.sort();
        names.dedup();
        self.refresh_revisions(names);
        for e in &edits {
            let path = &self.ws.files[e.file as usize].path;
            if self.file_hashes.get(path) != Some(&e.hash) {
                self.file_hashes.insert(path.clone(), e.hash);
                self.file_revisions.insert(path.clone(), self.snapshot);
                self.dirty = true;
            }
        }
        if let Some(expected) = check
            && let Some(difference) = self.differs_from_expected(expected)
        {
            panic!(
                "a sync in place left the project different from a rebuild of the same files: {difference}"
            );
        }
    }

    /// What a rebuild would make of the project with `edits` applied: every file's
    /// text, and the revisions and hashes as they are before the edits. Taken before
    /// the edits are applied, for `differs_from_expected` after.
    fn expectation(&self, edits: &[FileEdits]) -> Expected {
        let files = (0..self.ws.files.len() as FileId)
            .filter(|&f| !self.ws.is_builtin_file(f))
            .map(|f| {
                let text = match edits.iter().find(|e| e.file == f) {
                    Some(e) => e.text.clone(),
                    None => self.ws.file_text(f),
                };
                (self.ws.files[f as usize].path.clone(), text)
            })
            .collect();
        Expected {
            files,
            revisions: self.revisions.clone(),
            def_hashes: self.def_hashes.clone(),
            file_revisions: self.file_revisions.clone(),
            file_hashes: self.file_hashes.clone(),
        }
    }

    /// Builds a workspace from the texts of `expected`, runs its examples and laws and
    /// decides its sites, and gives the first difference between it and this project:
    /// in what the workspace answers (`Workspace::differs_from`), or in the revisions,
    /// which a rebuild gives to exactly the names and files whose text changed.
    fn differs_from_expected(&self, expected: Expected) -> Option<String> {
        let mut fresh = Workspace::build(expected.files, self.threads).0;
        fresh.deny_open = self.ws.deny_open;
        fresh.stops_of_prelude = self.ws.stops_of_prelude;
        fresh.examples_native = self.ws.examples_native;
        fresh.compile_options = self.ws.compile_options;
        fresh.run_examples();
        fresh.prove_stops();
        if let Some(d) = self.ws.differs_from(&fresh) {
            return Some(d);
        }
        let mut revisions = HashMap::new();
        let mut def_hashes = HashMap::new();
        for id in 0..fresh.headers.len() as SymbolId {
            let Some(h) = &fresh.headers[id as usize] else {
                continue;
            };
            if fresh.is_builtin_def(id)
                || fresh.modules.lookup(h.module, &h.name) != Some(id)
                || fresh
                    .position_in_file(id)
                    .is_some_and(|(fid, _)| is_locked_pkg_path(&fresh.files[fid as usize].path))
            {
                continue;
            }
            let name = fresh.qualified_name(id);
            let h = hash(body_of(fresh.def_text(id)));
            let kept = expected.def_hashes.get(&name) == Some(&h);
            let revision = match expected.revisions.get(&name) {
                Some(r) if kept => *r,
                _ => self.snapshot,
            };
            revisions.insert(name.clone(), revision);
            def_hashes.insert(name, h);
        }
        if revisions != self.revisions || def_hashes != self.def_hashes {
            let mut names: Vec<&String> = revisions.keys().chain(self.revisions.keys()).collect();
            names.sort();
            names.dedup();
            let odd = names.into_iter().find(|n| {
                revisions.get(*n) != self.revisions.get(*n)
                    || def_hashes.get(*n) != self.def_hashes.get(*n)
            });
            return Some(format!(
                "the revision of `{}`: {:?} against {:?}",
                odd.map_or("?", |n| n.as_str()),
                odd.and_then(|n| self.revisions.get(n)),
                odd.and_then(|n| revisions.get(n)),
            ));
        }
        for (fid, f) in fresh.files.iter().enumerate() {
            if f.kind != FileKind::User || is_locked_pkg_path(&f.path) {
                continue;
            }
            let h = hash(&fresh.file_text(fid as FileId));
            let revision = if expected.file_hashes.get(&f.path) == Some(&h) {
                expected.file_revisions.get(&f.path).copied()
            } else {
                Some(self.snapshot)
            };
            if self.file_hashes.get(&f.path) != Some(&h)
                || self.file_revisions.get(&f.path).copied() != revision
            {
                return Some(format!(
                    "the revision of the file `{}`: {:?} against {:?}",
                    f.path,
                    self.file_revisions.get(&f.path),
                    revision
                ));
            }
        }
        None
    }

    /// The first difference between this project and one built now from the files on
    /// disk, in what the workspace answers, or `None`. The tests call it after a sync.
    #[doc(hidden)]
    pub fn differs_from_rebuild(&self) -> Result<Option<String>, String> {
        let mut inputs = Vec::new();
        for (rel, _) in scan(&self.root)? {
            inputs.push((rel.clone(), self.read_file(&rel, false)?));
        }
        for (disp, _rel, text) in crate::pkg::load_locked_sources(&self.root)? {
            inputs.push((disp, text));
        }
        let mut fresh = Workspace::build(inputs, self.threads).0;
        fresh.deny_open = self.ws.deny_open;
        fresh.stops_of_prelude = self.ws.stops_of_prelude;
        fresh.examples_native = self.ws.examples_native;
        fresh.compile_options = self.ws.compile_options;
        fresh.run_examples();
        fresh.prove_stops();
        Ok(self.ws.differs_from(&fresh))
    }

    /// Reads a file inside the project, refusing links and special files. Hidden paths
    /// are allowed only with `allow_hidden`.
    pub fn read_file(&self, rel: &str, allow_hidden: bool) -> Result<String, String> {
        safe_join(&self.root, rel, allow_hidden)?;
        self.dir
            .parent_of(rel, false)
            .and_then(|(dir, name)| dir.read_text(name))
            .map_err(|e| format!("cannot read {rel}: {e}"))
    }

    /// Reads regular file `rel` without following symlinks, returning `Ok(None)` if it
    /// exceeds `max_bytes` (bounding memory before reading the whole file).
    pub fn read_file_capped(
        &self,
        rel: &str,
        allow_hidden: bool,
        max_bytes: usize,
    ) -> Result<Option<String>, String> {
        safe_join(&self.root, rel, allow_hidden)?;
        self.dir
            .parent_of(rel, false)
            .and_then(|(dir, name)| dir.read_text_capped(name, max_bytes))
            .map_err(|e| format!("cannot read {rel}: {e}"))
    }

    /// Reads at most `max_bytes` of the first line of regular file `rel` without following symlinks.
    pub fn read_file_first_line_capped(
        &self,
        rel: &str,
        allow_hidden: bool,
        max_bytes: usize,
    ) -> Result<String, String> {
        safe_join(&self.root, rel, allow_hidden)?;
        self.dir
            .parent_of(rel, false)
            .and_then(|(dir, name)| dir.read_first_line_capped(name, max_bytes))
            .map_err(|e| format!("cannot read {rel}: {e}"))
    }

    /// Writes a new file at `rel` inside `.rift`, replacing any file there. Only
    /// `daemon.json` and files in `traces/` may be written this way.
    pub fn write_rift_file(&self, rel: &str, bytes: &[u8]) -> Result<(), String> {
        // Only these: on a case-insensitive disk, other names can alias Rift's own files.
        let allowed = rel == "daemon.json"
            || rel
                .strip_prefix("traces/")
                .is_some_and(|name| !name.is_empty() && !name.contains('/'));
        if !allowed {
            return Err(format!(
                "`.rift/{rel}` belongs to Rift and cannot be written"
            ));
        }
        safe_join(&self.root, &format!(".rift/{rel}"), true)?;
        self.rift
            .parent_of(rel, true)
            .and_then(|(dir, name)| dir.create_fresh(name))
            .and_then(|mut f| f.write_all(bytes))
            .map_err(|e| format!("cannot write `.rift/{rel}`: {e}"))
    }

    /// `module.name` of every live project definition, in program order.
    fn all_names(&self) -> Vec<String> {
        (0..self.ws.headers.len() as SymbolId)
            .filter(|&id| {
                self.ws.headers[id as usize].is_some()
                    && !self.is_prelude(id)
                    && !self.ws.is_std_def(id)
                    && !self.is_locked_pkg(id)
            })
            .map(|id| self.ws.qualified_name(id))
            .collect()
    }

    fn is_prelude(&self, id: SymbolId) -> bool {
        self.ws.headers[id as usize]
            .as_ref()
            .is_some_and(|h| Some(h.module) == self.ws.prelude)
    }

    fn is_locked_pkg(&self, id: SymbolId) -> bool {
        self.ws
            .position_in_file(id)
            .is_some_and(|(fid, _)| is_locked_pkg_path(&self.ws.files[fid as usize].path))
    }

    /// Updates revisions for these names: a changed or new text gets the current snapshot,
    /// and a name that no longer exists is dropped.
    fn refresh_revisions(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            match self.resolve(&name) {
                Some(id) => {
                    // Blank lines after a definition are spacing, not part of it.
                    let h = hash(body_of(self.ws.def_text(id)));
                    if self.def_hashes.get(&name) != Some(&h) {
                        self.def_hashes.insert(name.clone(), h);
                        self.revisions.insert(name, self.snapshot);
                        self.dirty = true;
                    }
                }
                None => {
                    self.def_hashes.remove(&name);
                    if self.revisions.remove(&name).is_some() {
                        self.dirty = true;
                    }
                }
            }
        }
    }

    /// Updates file hashes and revisions. Returns the files whose text changed.
    /// Updates the hashes and revisions of the files in `only`, or of every file. Returns
    /// the files whose text changed.
    fn refresh_files(&mut self, only: Option<&[FileId]>) -> Vec<String> {
        let all: Vec<FileId> = (0..self.ws.files.len() as FileId).collect();
        let mut changed = Vec::new();
        for &i in only.unwrap_or(&all) {
            if self.ws.is_builtin_file(i) {
                continue;
            }
            let path = self.ws.files[i as usize].path.clone();
            if is_locked_pkg_path(&path) {
                continue;
            }
            let h = hash(&self.ws.file_text(i));
            if self.file_hashes.get(&path) != Some(&h) {
                self.file_hashes.insert(path.clone(), h);
                self.file_revisions.insert(path.clone(), self.snapshot);
                self.dirty = true;
                changed.push(path);
            }
        }
        if only.is_none() {
            let live: std::collections::HashSet<&str> =
                self.ws.files.iter().map(|f| f.path.as_str()).collect();
            self.file_hashes.retain(|p, _| live.contains(p.as_str()));
            self.file_revisions.retain(|p, _| live.contains(p.as_str()));
        }
        changed
    }

    /// The definition a `module.name` symbol names.
    pub fn resolve(&self, symbol: &str) -> Option<SymbolId> {
        let (m, n) = symbol.split_once('.')?;
        self.ws.lookup(m, n)
    }

    pub fn revision(&self, symbol: &str) -> Option<u64> {
        self.revisions.get(symbol).copied()
    }

    pub fn file_revision(&self, file: &str) -> Option<u64> {
        self.file_revisions.get(file).copied()
    }

    /// Errors, without lints.
    pub fn errors(&self) -> Vec<Located> {
        self.ws
            .errors()
            .into_iter()
            .filter(Located::visible_to_user)
            .collect()
    }

    /// Errors and lints, in file order.
    pub fn diagnostics(&self) -> Vec<Located> {
        self.ws
            .diagnostics()
            .into_iter()
            .filter(Located::visible_to_user)
            .collect()
    }

    fn append_journal(&self, entry: &Json) -> Result<(), String> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = self
            .rift
            .open_regular("journal.jsonl", true, true)
            .map_err(|e| format!("cannot open the journal: {e}"))?;
        // A crash during an earlier append can leave half a line. End it first, so this
        // entry stays readable; the broken line is skipped when the journal is read.
        let len = f
            .seek(SeekFrom::End(0))
            .map_err(|e| format!("cannot read the journal: {e}"))?;
        if len > 0 {
            let mut last = [0u8; 1];
            f.seek(SeekFrom::Start(len - 1))
                .and_then(|_| f.read_exact(&mut last))
                .map_err(|e| format!("cannot read the journal: {e}"))?;
            if last[0] != b'\n' {
                f.write_all(b"\n")
                    .map_err(|e| format!("cannot write the journal: {e}"))?;
            }
        }
        writeln!(f, "{entry}").map_err(|e| format!("cannot write the journal: {e}"))
    }

    /// Refuses to create `rel` when the disk already has a file, a link, or a special
    /// file at that name. A directory is left to the placement step. The
    /// workspace holds every `.rift` file `sync` can see under the spelling the disk
    /// lists, so a name the workspace does not know but the disk finds is another
    /// spelling of a tracked file (different case or Unicode form), a link, or a file
    /// Rift does not track. Writing it would replace that file without a revision check.
    fn refuse_existing(&self, rel: &str) -> Result<(), String> {
        let Ok((dir, name)) = self.dir.parent_of(rel, false) else {
            // A parent directory is missing, or a parent is a link or not a directory.
            // Either way `persist` fails on this path before it changes anything.
            return Ok(());
        };
        match dir.kind(name) {
            Ok(None) => Ok(()),
            // A rename cannot replace a directory, so the commit stands and the file is
            // placed later (the "cannot write it yet" warning).
            Ok(Some(Kind::Dir)) => Ok(()),
            Ok(Some(Kind::File | Kind::Link | Kind::Other)) => Err(format!(
                "`{rel}` already exists on disk under another spelling, or is not a file Rift tracks; read the existing file and write it with its revision"
            )),
            Err(e) => Err(format!("cannot look up `{rel}`: {e}")),
        }
    }

    /// Saves a commit.
    ///
    /// 1. Each file is written to a temporary file.
    /// 2. One record with the new text of every file goes to the log, and the disk stores
    ///    it. This is the commit point. A failure before it changes nothing.
    /// 3. The temporary files replace the files, and the journal gets the entry.
    ///
    /// The files are not flushed here; a checkpoint does that for many commits at once.
    /// Until then, `recover` can write them again from the log.
    fn persist(&mut self, only: Option<&[FileId]>, entry: &Json) -> Result<Persisted, String> {
        let all: Vec<FileId> = (0..self.ws.files.len() as FileId).collect();
        let mut writes: Vec<(String, FileId)> = Vec::new();
        for &i in only.unwrap_or(&all) {
            if self.ws.is_builtin_file(i) {
                continue;
            }
            let path = self.ws.files[i as usize].path.clone();
            if is_locked_pkg_path(&path) {
                continue;
            }
            // In a full rebuild, files whose text did not change stay as they are.
            if only.is_none()
                && self.disk.contains_key(&path)
                && self.file_hashes.get(&path) == Some(&hash(&self.ws.file_text(i)))
            {
                continue;
            }
            safe_join(&self.root, &path, false)?;
            writes.push((path, i));
        }
        let tag = new_tag(self.snapshot + 1);
        let entry = tagged(entry, &tag);

        // 1. Assemble each file once and write temporary files without following links.
        let mut dirs: Vec<(Dir, String)> = Vec::with_capacity(writes.len());
        let mut payloads: Vec<Vec<u8>> = Vec::with_capacity(writes.len());
        let mut hashes = Vec::with_capacity(writes.len());
        let remove_tmps = |dirs: &[(Dir, String)]| {
            for (dir, name) in dirs {
                let _ = dir.remove(&tmp_name(name, &tag));
            }
        };
        for (path, fid) in &writes {
            let (bytes, h) = self.assemble_file(*fid);
            let written = self.dir.parent_of(path, true).and_then(|(dir, name)| {
                let name = name.to_string();
                let mut file = dir.create_fresh(&tmp_name(&name, &tag))?;
                dirs.push((dir, name));
                file.write_all(&bytes)
            });
            match written {
                Ok(()) => {
                    payloads.push(bytes);
                    hashes.push((path.clone(), h));
                }
                Err(e) => {
                    remove_tmps(&dirs);
                    return Err(format!("cannot write {path}: {e}"));
                }
            }
        }
        // Two paths of one transaction can be one file on this disk (names that differ
        // only in case). The second temporary file replaced the first, so both names
        // now resolve to one file. Refuse before the commit point.
        if writes.len() > 1 {
            let mut seen: HashMap<(u64, u64), &str> = HashMap::new();
            for ((path, _), (dir, name)) in writes.iter().zip(&dirs) {
                let id = dir
                    .open_regular(&tmp_name(name, &tag), false, false)
                    .and_then(|f| file_identity(&f));
                let clash = match id {
                    Ok(id) => seen.insert(id, path).map(|other| {
                        format!("`{other}` and `{path}` are the same file on this disk")
                    }),
                    Err(e) => Some(format!("cannot write {path}: {e}")),
                };
                if let Some(reason) = clash {
                    remove_tmps(&dirs);
                    return Err(reason);
                }
            }
        }
        // 2. The log record.
        let header = wal::Header {
            tag: &tag,
            entry: &entry,
            files: writes
                .iter()
                .zip(&payloads)
                .map(|((path, _), bytes)| {
                    let old = self
                        .disk
                        .contains_key(path)
                        .then(|| self.file_hashes.get(path).copied())
                        .flatten();
                    (path.as_str(), old, bytes.len() as u64)
                })
                .collect(),
        };
        let logged = self.append_record(&header, |i, out| {
            out.write_all(&payloads[i])?;
            Ok(hashes[i].1)
        });
        let n = match logged {
            Ok(n) => n,
            Err(e) => {
                remove_tmps(&dirs);
                return Err(e);
            }
        };
        self.wal_len += n;
        // 3. The commit stands. Put the files in place.
        let mut warnings = Vec::new();
        for (((path, _), (_, expected_hash)), (dir, name)) in writes.iter().zip(&hashes).zip(&dirs)
        {
            let tmp = tmp_name(name, &tag);
            if let Err(e) = dir.rename(&tmp, name) {
                let _ = dir.remove(&tmp);
                self.unplaced.insert(path.clone());
                warnings.push(format!(
                    "{path} is committed, but Rift cannot write it yet: {e}. Rift tries again at the next checkpoint and when the project opens."
                ));
                self.pending.insert(path.clone());
                continue;
            }
            #[cfg(test)]
            run_after_place_hook(path);
            self.pending.insert(path.clone());
            self.disk
                .insert(path.clone(), verified_stamp(dir, name, *expected_hash));
        }
        if self.append_journal(&entry).is_err() {
            self.journal_behind = true;
        }
        if self.wal_len > WAL_LIMIT
            && let Err(e) = self.checkpoint()
        {
            warnings.push(format!("the checkpoint failed: {e}"));
        }
        Ok(Persisted { hashes, warnings })
    }

    /// Writes a file's current text to `out`, chunk by chunk, without building it in
    /// memory. Returns the hash of the text.
    fn assemble_file(&self, fid: FileId) -> (Vec<u8>, u64) {
        let f = &self.ws.files[fid as usize];
        let cap = f.preamble_text.len()
            + f.chunks
                .iter()
                .map(|&c| self.ws.def_text(c).len())
                .sum::<usize>();
        let mut bytes = Vec::with_capacity(cap);
        bytes.extend_from_slice(f.preamble_text.as_bytes());
        for &c in &f.chunks {
            bytes.extend_from_slice(self.ws.def_text(c).as_bytes());
        }
        let h = hash_bytes(&bytes);
        (bytes, h)
    }

    /// Checks every revision a transaction names. Returns the conflicts.
    fn check_revisions(&self, ops: &[Op]) -> Vec<Conflict> {
        let mut out = Vec::new();
        for op in ops {
            let (target, expected, current, text) = match op {
                Op::Replace {
                    symbol, expected, ..
                }
                | Op::ChangeSignature {
                    symbol, expected, ..
                }
                | Op::ChangeType {
                    symbol, expected, ..
                }
                | Op::Remove { symbol, expected }
                | Op::Rename {
                    symbol, expected, ..
                } => {
                    let id = self.resolve(symbol);
                    (
                        symbol,
                        Some(*expected),
                        self.revision(symbol).filter(|_| id.is_some()),
                        id.map(|id| self.ws.def_text(id).to_string()),
                    )
                }
                Op::WriteFile { file, expected, .. } => {
                    let fid = self.ws.file_id(file);
                    (
                        file,
                        *expected,
                        self.file_revision(file).filter(|_| fid.is_some()),
                        fid.map(|f| self.ws.file_text(f)),
                    )
                }
                Op::Add { .. } => continue,
            };
            if expected != current {
                out.push(Conflict {
                    target: target.clone(),
                    expected,
                    current,
                    current_text: text,
                });
            }
        }
        out
    }

    /// The path and text of every editable file in the project, except built-in compiler files and locked packages.
    pub fn file_texts(&self) -> Vec<(String, String)> {
        (0..self.ws.files.len() as u32)
            .filter(|&f| {
                let entry = &self.ws.files[f as usize];
                entry.kind == FileKind::User && !is_locked_pkg_path(&entry.path)
            })
            .map(|f| (self.ws.files[f as usize].path.clone(), self.ws.file_text(f)))
            .collect()
    }

    /// The path and text of every non-builtin source file in the workspace, including locked
    /// package sources, matching what static verification checked.
    pub fn all_source_texts(&self) -> Vec<(String, String)> {
        (0..self.ws.files.len() as u32)
            .filter(|&f| !self.ws.is_builtin_file(f))
            .map(|f| (self.ws.files[f as usize].path.clone(), self.ws.file_text(f)))
            .collect()
    }

    /// Reads `.rift/policy.json` through the project `.rift` directory handle (refusing
    /// symlinks), returning `(policy, present)`. Fails closed on read or parse errors.
    pub fn policy_status(&self) -> Result<(Policy, bool), String> {
        match self.rift.read_text("policy.json") {
            Ok(text) => Ok((parse_policy(&text)?, true)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((Policy::default(), false)),
            Err(e) => Err(format!("cannot read .rift/policy.json: {e}")),
        }
    }

    /// Reads `.rift/policy.json` if present, or returns the default (all gates off).
    /// Fails closed if the file exists and cannot be read or parsed.
    pub fn policy(&self) -> Result<Policy, String> {
        self.policy_status().map(|(pol, _)| pol)
    }

    /// Applies a transaction: every change or none.
    pub fn transact(&mut self, ops: Vec<Op>, opts: &TxOptions) -> Result<TxResult, String> {
        self.transact_with(ops, opts, false, true)
    }

    /// Like `transact`, when the caller has already called `sync` under the project lock.
    pub(crate) fn transact_synced(
        &mut self,
        ops: Vec<Op>,
        opts: &TxOptions,
    ) -> Result<TxResult, String> {
        self.transact_with(ops, opts, false, false)
    }

    /// Like `transact`. A dry run also returns the files as the changes would leave
    /// them, in `TxResult::preview`, before it rolls the changes back.
    pub fn transact_preview(&mut self, ops: Vec<Op>, opts: &TxOptions) -> Result<TxResult, String> {
        self.transact_with(ops, opts, true, true)
    }

    /// Like `transact_preview`, when the caller has already called `sync` under the lock.
    pub(crate) fn transact_preview_synced(
        &mut self,
        ops: Vec<Op>,
        opts: &TxOptions,
    ) -> Result<TxResult, String> {
        self.transact_with(ops, opts, true, false)
    }

    fn transact_with(
        &mut self,
        ops: Vec<Op>,
        opts: &TxOptions,
        preview: bool,
        do_sync: bool,
    ) -> Result<TxResult, String> {
        if do_sync {
            self.sync()?;
        }
        let policy = self.policy()?;
        let locked_before = policy.lock_laws.then(|| law_snapshots(&self.ws));
        // Every text a transaction writes is in Rift's one layout.
        let ops: Vec<Op> = ops.into_iter().map(formatted).collect();
        if ops.is_empty() {
            return Ok(TxResult::rejected(
                self.snapshot,
                "the transaction has no changes".into(),
                Vec::new(),
            ));
        }
        for op in &ops {
            match op {
                Op::Replace { symbol, .. }
                | Op::ChangeSignature { symbol, .. }
                | Op::ChangeType { symbol, .. }
                | Op::Remove { symbol, .. }
                | Op::Rename { symbol, .. } => {
                    if self
                        .resolve(symbol)
                        .is_some_and(|id| self.ws.is_std_def(id))
                    {
                        return Err(format!(
                            "`{symbol}` is in a built-in standard module, which cannot be edited"
                        ));
                    }
                    if self
                        .resolve(symbol)
                        .is_some_and(|id| self.is_locked_pkg(id))
                    {
                        return Err(format!(
                            "`{symbol}` is in a locked package, which cannot be edited"
                        ));
                    }
                }
                Op::WriteFile { file, .. }
                    if self
                        .ws
                        .file_id(file)
                        .is_some_and(|fid| self.ws.is_std_file(fid)) =>
                {
                    return Err("a built-in standard module cannot be edited".into());
                }
                Op::WriteFile { file, .. } if is_locked_pkg_path(file) => {
                    return Err("a locked package cannot be edited".into());
                }
                Op::Add { file: Some(f), .. }
                    if self
                        .ws
                        .file_id(f)
                        .is_some_and(|fid| self.ws.is_std_file(fid)) =>
                {
                    return Err("a built-in standard module cannot be edited".into());
                }
                Op::Add { file: Some(f), .. } if is_locked_pkg_path(f) => {
                    return Err("a locked package cannot be edited".into());
                }
                _ => {}
            }
        }
        let conflicts = self.check_revisions(&ops);
        if !conflicts.is_empty() {
            return Ok(TxResult::rejected(
                self.snapshot,
                "some revisions are out of date; read the current text and try again".into(),
                conflicts,
            ));
        }
        let before = self.errors();
        let rewrites_files = ops.iter().any(|op| matches!(op, Op::WriteFile { .. }));
        // After a rebuild every name can have changed; an incremental edit knows what it touched.
        let names_before = if rewrites_files {
            self.all_names()
        } else {
            Vec::new()
        };
        let outcome = if rewrites_files {
            self.apply_by_rebuild(&ops)
        } else {
            self.apply_incremental(&ops)
        };
        let applied = match outcome {
            Ok(a) => a,
            Err(reason) => return Ok(TxResult::rejected(self.snapshot, reason, Vec::new())),
        };
        let ran = self.ws.run_examples();
        self.ws.prove_stops();
        let (failed_laws, failed_examples) = self
            .ws
            .test_diagnostics(&ran)
            .into_iter()
            .filter(|d| d.file_kind == FileKind::User)
            .partition(|d| crate::diag::is_law(d.code));

        let after = self.errors();
        let mut remaining: HashMap<_, usize> = HashMap::new();
        for d in &before {
            *remaining.entry(error_key(d)).or_default() += 1;
        }
        let mut new_errors = Vec::new();
        for d in &after {
            match remaining.get_mut(&error_key(d)) {
                Some(n) if *n > 0 => *n -= 1,
                _ => new_errors.push(d.clone()),
            }
        }
        let fixed = remaining.values().sum();
        let mut result = TxResult {
            committed: false,
            snapshot: self.snapshot,
            reason: None,
            conflicts: Vec::new(),
            errors: after.len(),
            new_errors,
            fixed,
            failed_examples,
            failed_laws,
            revisions: Vec::new(),
            migrations: Vec::new(),
            warnings: Vec::new(),
            preview: None,
        };
        if let Applied::Incremental { touched, .. } = &applied {
            for (old, new) in &touched.migrations {
                let callers = self.resolve(old).map_or(0, |vid| {
                    self.ws
                        .calls_to(vid)
                        .iter()
                        .filter(|(h, _)| *h != vid)
                        .count()
                });
                result.migrations.push(NewMigration {
                    old: old.clone(),
                    new: new.clone(),
                    callers,
                });
            }
        }

        // Locked laws (`.rift/policy.json`: `lock_laws`) cannot be altered, renamed, or
        // removed by `rift_edit`, even through `write_file` or a sibling rename.
        if let Some(before_laws) = &locked_before {
            let after_laws = law_snapshots(&self.ws);
            if let Some(reason) = locked_law_violation(before_laws, &after_laws) {
                applied.roll_back(self);
                result.reason = Some(reason);
                return Ok(result);
            }
        }

        // Code may move away from old versions, never toward them.
        if !opts.allow_old_versions {
            let violation = match &applied {
                Applied::Incremental { touched, .. } => self.calls_to_old_versions(touched),
                Applied::Rebuilt(old_ws) => self.more_calls_after_rebuild(old_ws),
            };
            if let Some(reason) = violation {
                applied.roll_back(self);
                result.reason = Some(reason);
                return Ok(result);
            }
        }

        if opts.dry_run && preview {
            result.preview = Some(self.all_source_texts());
        }
        let refuse = if opts.dry_run {
            Some("dry run: the changes were checked and rolled back".to_string())
        } else if opts.reject_new_errors && !result.new_errors.is_empty() {
            Some(format!(
                "the transaction adds {} error(s); it was rolled back",
                result.new_errors.len()
            ))
        } else if opts.reject_failed_laws || policy.block_failed_laws {
            let failing: Vec<Located> = self
                .ws
                .diagnostics()
                .into_iter()
                .filter(|d| d.file_kind == FileKind::User && crate::diag::is_law(d.code))
                .collect();
            if !failing.is_empty() {
                if result.failed_laws.is_empty() {
                    result.failed_laws = failing.clone();
                }
                let first = failing[0].symbol.as_deref().unwrap_or(&failing[0].at.file);
                Some(format!(
                    "{} law(s) failed (first: `{first}`: {}); the transaction was rolled back",
                    failing.len(),
                    failing[0].message
                ))
            } else {
                None
            }
        } else {
            None
        };
        let refuse = refuse.or_else(|| {
            if opts.dry_run {
                return None;
            }
            if opts.reject_unproved_laws || policy.block_unproved_laws {
                let undecided = crate::stops::law::undecided(&self.ws);
                if let Some(first) = undecided.first() {
                    return Some(format!(
                        "{} law(s) could not be proved due to errors (first: `{first}`); the transaction was rolled back",
                        undecided.len()
                    ));
                }
                let rows = crate::stops::law::rows(&self.ws);
                let unproved: Vec<_> = rows
                    .iter()
                    .filter(|r| r.verdict != crate::stops::law::LawVerdict::Proved)
                    .collect();
                if let Some(first) = unproved.first() {
                    let why = match &first.verdict {
                        crate::stops::law::LawVerdict::Tried(s) => s.as_str(),
                        crate::stops::law::LawVerdict::Fails => "law fails",
                        crate::stops::law::LawVerdict::Proved => unreachable!(),
                    };
                    return Some(format!(
                        "{} law(s) are not proved (first: `{}`: {why}); the transaction was rolled back",
                        unproved.len(),
                        first.law
                    ));
                }
            }
            if opts.reject_open_stops || policy.block_open_stops {
                if !after.is_empty() {
                    return Some(format!(
                        "cannot verify stop proofs while the project has {} error(s); the transaction was rolled back",
                        after.len()
                    ));
                }
                let prev_deny = self.ws.deny_open;
                if !prev_deny {
                    self.ws.set_deny_open(true);
                }
                let filter = crate::stops::report::Filter {
                    open: true,
                    prelude: false,
                    ..Default::default()
                };
                let open = crate::stops::report::rows(&self.ws, &filter);
                if !prev_deny {
                    self.ws.set_deny_open(false);
                }
                if let Some(first) = open.first() {
                    let detail = match &first.site.verdict {
                        crate::stops::Verdict::Open(cond) => format!("needs `{cond}`"),
                        crate::stops::Verdict::Fails => "always stops".to_string(),
                        crate::stops::Verdict::Proved => unreachable!(),
                    };
                    return Some(format!(
                        "{} stop site(s) are not proved (first: `{}` at {}:{} {} `{}`: {detail}); the transaction was rolled back",
                        open.len(),
                        first.function,
                        first.at.file,
                        first.at.line,
                        first.site.kind.name(),
                        first.site.what
                    ));
                }
            }
            None
        });
        if let Some(reason) = refuse {
            applied.roll_back(self);
            result.reason = Some(reason);
            return Ok(result);
        }

        let snapshot = self.snapshot + 1;
        let (mut names, files) = match &applied {
            Applied::Incremental { touched, .. } => {
                (touched.names.clone(), Some(touched.files.clone()))
            }
            Applied::Rebuilt(_) => {
                let mut n = names_before;
                n.extend(self.all_names());
                (n, None)
            }
        };
        let entry = Json::Object(vec![
            ("snapshot".into(), Json::Num(snapshot.to_string())),
            ("time_ms".into(), Json::Num(now_ms().to_string())),
            ("author".into(), Json::Str(opts.author.clone())),
            (
                "ops".into(),
                Json::Array(ops.iter().map(Op::to_json).collect()),
            ),
            ("errors".into(), Json::Num(result.errors.to_string())),
            (
                "migrations".into(),
                Json::Array(
                    result
                        .migrations
                        .iter()
                        .map(|m| {
                            Json::Object(vec![
                                ("old".into(), Json::Str(m.old.clone())),
                                ("new".into(), Json::Str(m.new.clone())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]);
        let persisted = match self.persist(files.as_deref(), &entry) {
            Ok(p) => p,
            Err(e) => {
                applied.roll_back(self);
                result.reason = Some(if self.poisoned.borrow().is_some() {
                    e
                } else {
                    format!("{e}; nothing was changed")
                });
                return Ok(result);
            }
        };
        result.warnings = persisted.warnings;
        // Saved: only now does the commit count.
        self.snapshot = snapshot;
        names.sort();
        names.dedup();
        let old: Vec<Option<u64>> = names
            .iter()
            .map(|n| self.revisions.get(n).copied())
            .collect();
        self.refresh_revisions(names.clone());
        for (name, old) in names.into_iter().zip(old) {
            let now = self.revisions.get(&name).copied();
            if now != old {
                result.revisions.push((name, now));
            }
        }
        match &files {
            Some(_) => {
                // `persist` hashed each file while writing it.
                for (path, h) in persisted.hashes {
                    self.file_hashes.insert(path.clone(), h);
                    self.file_revisions.insert(path, snapshot);
                }
                self.dirty = true;
            }
            None => {
                self.refresh_files(None);
            }
        }
        result.committed = true;
        result.snapshot = snapshot;
        Ok(result)
    }

    fn target_file(
        &self,
        file: &Option<String>,
        module: &Option<String>,
        after: &Option<String>,
    ) -> Result<(FileId, usize), String> {
        if let Some(a) = after {
            let id = self
                .resolve(a)
                .ok_or(format!("`after`: there is no definition `{a}`"))?;
            let (f, pos) = self
                .ws
                .position_in_file(id)
                .ok_or(format!("`{a}` has no file"))?;
            return Ok((f, pos + 1));
        }
        let fid = match (file, module) {
            (Some(path), _) => self.ws.file_id(path).ok_or(format!(
                "there is no file `{path}`; create it with write_file"
            ))?,
            (None, Some(m)) => {
                let mid = self
                    .ws
                    .modules
                    .get(m)
                    .ok_or(format!("there is no module `{m}`"))?;
                self.ws
                    .files
                    .iter()
                    .position(|f| f.module == Some(mid) && f.kind == FileKind::User)
                    .ok_or(format!("module `{m}` has no file"))? as FileId
            }
            (None, None) => return Err("`add` needs `file`, `module`, or `after`".into()),
        };
        Ok((fid, self.ws.files[fid as usize].chunks.len()))
    }

    fn preamble_needs_newline(&self, fid: FileId) -> bool {
        let pre = &self.ws.files[fid as usize].preamble_text;
        !pre.is_empty() && !pre.ends_with('\n')
    }

    /// Like `target_file`, but refuses the prelude, which lives in the compiler.
    fn add_target(
        &self,
        file: &Option<String>,
        module: &Option<String>,
        after: &Option<String>,
    ) -> Result<(FileId, usize), String> {
        let (fid, pos) = self.target_file(file, module, after)?;
        if self.ws.is_prelude_file(fid) {
            return Err("the prelude cannot be edited".into());
        }
        if self.ws.is_std_file(fid) {
            return Err("a built-in standard module cannot be edited".into());
        }
        if is_locked_pkg_path(&self.ws.files[fid as usize].path) {
            return Err("a locked package cannot be edited".into());
        }
        Ok((fid, pos))
    }

    /// New texts for every definition that must change to rename `id`.
    fn rename_texts(
        &self,
        id: SymbolId,
        new_name: &str,
    ) -> Result<Vec<(SymbolId, String)>, String> {
        self.check_new_name(id, new_name)?;
        self.retarget(id, new_name, true)
    }

    /// Whether `new_name` can name the definition `id`.
    fn check_new_name(&self, id: SymbolId, new_name: &str) -> Result<(), String> {
        let header = self.ws.headers[id as usize]
            .as_ref()
            .ok_or("the definition has no name")?;
        let (ok, style) = match header.shape {
            Shape::Type(_) => (is_upper_camel(new_name), "UpperCamelCase"),
            Shape::Function | Shape::Law => (is_lower_snake(new_name), "lower_snake_case"),
        };
        if !ok {
            return Err(format!(
                "`{new_name}` is not a valid name here; use {style}"
            ));
        }
        let module = &self.ws.modules.names[header.module as usize];
        if self.ws.lookup(module, new_name).is_some() {
            return Err(format!("module `{module}` already has `{new_name}`"));
        }
        if self.ws.lookup("prelude", new_name).is_some() {
            // The new name would hide the prelude item from the rest of the module.
            return Err(format!("the prelude already has `{new_name}`"));
        }
        Ok(())
    }

    /// The texts of `id` and of every definition that names it, with each reference to
    /// `id` (and `id`'s own name) changed to `new_name`.
    /// With `with_signatures` false, only references inside bodies change.
    fn retarget(
        &self,
        id: SymbolId,
        new_name: &str,
        with_signatures: bool,
    ) -> Result<Vec<(SymbolId, String)>, String> {
        let header = self.ws.headers[id as usize]
            .as_ref()
            .ok_or("the definition has no name")?;
        let module = &self.ws.modules.names[header.module as usize];
        let mut spans: HashMap<SymbolId, Vec<Span>> = HashMap::new();
        let refs = if with_signatures {
            self.ws.references_to(id)
        } else {
            self.ws.calls_to(id)
        };
        for (holder, span) in refs {
            if self.is_prelude(holder) {
                return Err(format!(
                    "`{}` is referenced by the prelude, which cannot be edited",
                    self.ws.qualified_name(id)
                ));
            }
            if self.ws.is_std_def(holder) {
                return Err(format!(
                    "`{}` is referenced by built-in standard module `{}`, which cannot be edited",
                    self.ws.qualified_name(id),
                    self.ws.qualified_name(holder)
                ));
            }
            if self.is_locked_pkg(holder) {
                return Err(format!(
                    "`{}` is referenced by locked package `{}`, which cannot be edited",
                    self.ws.qualified_name(id),
                    self.ws.qualified_name(holder)
                ));
            }
            spans.entry(holder).or_default().push(span);
        }
        let own = self.ws.defs[id as usize]
            .as_ref()
            .ok_or("the definition was removed")?;
        spans.entry(id).or_default().push(own.name_span);
        let mut out = Vec::new();
        let qualified = format!("{module}.{new_name}");
        for (holder, mut list) in spans {
            list.sort_by_key(|s| std::cmp::Reverse(s.start));
            list.dedup();
            // A local with the new name would capture an unqualified reference, so
            // write those references with the module name.
            let shadowed = self.local_names(holder).contains(new_name);
            let mut text = self.ws.def_text(holder).to_string();
            for s in list {
                let (start, end) = (s.start as usize, s.end as usize);
                let after_dot = start > 0 && text.as_bytes()[start - 1] == b'.';
                let is_definition = holder == id && s == own.name_span;
                let with = if shadowed && !after_dot && !is_definition {
                    &qualified
                } else {
                    new_name
                };
                text.replace_range(start..end, with);
            }
            out.push((holder, text));
        }
        Ok(out)
    }

    fn change_signature(
        &mut self,
        symbol: &str,
        text: &str,
        keep_old: bool,
        undo: &mut Vec<Undo>,
        touched: &mut Touched,
    ) -> Result<(), String> {
        let id = self.symbol_id(symbol)?;
        let text = one_definition(text)?;
        let parsed = parse_def(&text);
        let Some(new_def) = parsed.def else {
            let why = parsed
                .diags
                .first()
                .map_or(String::new(), |d| format!(": {}", d.message));
            return Err(format!("the new text of `{symbol}` does not parse{why}"));
        };
        let current = self.ws.defs[id as usize]
            .as_ref()
            .and_then(|e| e.parsed.as_ref())
            .ok_or(format!("`{symbol}` does not parse now; use replace"))?;
        if matches!(current.kind, DefKind::Law(_)) {
            return Err("a law has no versions; change it with replace".into());
        }
        let both_functions = matches!(new_def.kind, DefKind::Function(_))
            && matches!(current.kind, DefKind::Function(_));
        if !both_functions {
            return Err("only functions have versions; change a type with replace".into());
        }
        if new_def.name.text != current.name.text {
            return Err("change_signature keeps the name; use rename to change it".into());
        }
        let callers: Vec<(SymbolId, Span)> = self
            .ws
            .calls_to(id)
            .into_iter()
            .filter(|(h, _)| *h != id)
            .collect();
        if !keep_old || callers.is_empty() || current.iface_hash == new_def.iface_hash {
            self.replace_touching(id, text, undo, touched);
            return Ok(());
        }
        let name = current.name.text.to_string();
        let module = self.ws.modules.names[self.ws.headers[id as usize]
            .as_ref()
            .map_or(0, |h| h.module) as usize]
            .to_string();
        let version = (1..)
            .map(|n| format!("{name}_v{n}"))
            .find(|v| self.ws.lookup(&module, v).is_none())
            .expect("some version name is free");
        self.check_new_name(id, &version)?;
        // Only calls move; a `replaced_by` clause that names this function keeps naming it.
        let mut texts = self.retarget(id, &version, false)?;
        let own = texts
            .iter()
            .position(|(h, _)| *h == id)
            .expect("retarget includes the definition");
        let (_, mut old_text) = texts.swap_remove(own);
        // Mark the copy as an old version of `name`. If the function was itself an old
        // version, its existing clause now points at `name`, so there is one clause.
        let (body_start, clause) = match parse_def(&old_text).def.map(|d| d.kind) {
            Some(DefKind::Function(f)) => (
                f.body.map(|b| b.span.start as usize),
                f.replaced_by.map(|r| r.span),
            ),
            _ => (None, None),
        };
        match clause {
            Some(target) => {
                old_text.replace_range(target.start as usize..target.end as usize, &name)
            }
            None => {
                let at = body_start.ok_or("the current definition has no body to keep")?;
                old_text.insert_str(at, &format!("replaced_by {name}\n"));
            }
        }

        // 1. The old version goes right after the current definition.
        let (fid, pos) = self
            .ws
            .position_in_file(id)
            .ok_or("the definition has no file")?;
        let (vid, _) = self.ws.insert_def(fid, pos + 1, separated(&old_text));
        undo.push(Undo::Remove(vid));
        touched.copies.push((vid, id));
        self.touch(vid, touched);
        // 2. Existing callers keep the old signature and behavior.
        for (holder, t) in texts {
            self.replace_touching(holder, t, undo, touched);
        }
        // 3. The function gets its new definition.
        self.replace_touching(id, text, undo, touched);

        let moved = self
            .ws
            .calls_to(vid)
            .iter()
            .filter(|(h, _)| *h != vid)
            .count();
        if moved != callers.len() || self.ws.lookup(&module, &version) != Some(vid) {
            return Err(format!(
                "could not move every caller of `{symbol}` to `{module}.{version}`"
            ));
        }
        touched
            .migrations
            .push((format!("{module}.{version}"), symbol.to_string()));
        Ok(())
    }

    fn change_type(
        &mut self,
        symbol: &str,
        change: &TypeChange,
        undo: &mut Vec<Undo>,
        touched: &mut Touched,
    ) -> Result<(), String> {
        let id = self.symbol_id(symbol)?;
        for (holder, _) in self.ws.references_to(id) {
            if self.is_prelude(holder) {
                return Err(format!(
                    "`{symbol}` is referenced by the prelude, which cannot be edited"
                ));
            }
            if self.ws.is_std_def(holder) {
                return Err(format!(
                    "`{symbol}` is referenced by built-in standard module `{}`, which cannot be edited",
                    self.ws.qualified_name(holder)
                ));
            }
            if self.is_locked_pkg(holder) {
                return Err(format!(
                    "`{symbol}` is referenced by locked package `{}`, which cannot be edited",
                    self.ws.qualified_name(holder)
                ));
            }
        }
        let type_text = self.ws.def_text(id).to_string();
        let current = self.ws.defs[id as usize]
            .as_ref()
            .and_then(|e| e.parsed.as_ref())
            .ok_or(format!("`{symbol}` does not parse now; use replace"))?
            .clone();

        let mut edits_by_holder: HashMap<SymbolId, Vec<(usize, usize, String)>> = HashMap::new();
        match change {
            TypeChange::AddField {
                field,
                field_type,
                default,
            } => {
                let DefKind::Record { fields, .. } = &current.kind else {
                    return Err(format!(
                        "`add_field` requires a record type; `{symbol}` is not a record"
                    ));
                };
                if !is_valid_field_name(field) {
                    return Err(format!(
                        "`{field}` is not a valid field name; use lower_snake_case"
                    ));
                }
                if fields
                    .iter()
                    .any(|(f, _)| f.text.as_ref() == field.as_str())
                {
                    return Err(format!("`{symbol}` already has field `{field}`"));
                }
                let ty_check = format!("type __Check = record {{\n  f: {field_type}\n}}\n");
                let parsed_ty = parse_def(&ty_check);
                if parsed_ty.def.is_none() || !parsed_ty.diags.is_empty() {
                    let why = parsed_ty
                        .diags
                        .first()
                        .map_or(String::new(), |d| format!(": {}", d.message));
                    return Err(format!("`{field_type}` is not a valid field type{why}"));
                }
                let expr_check =
                    format!("function __check() -> Unit {{\n  const _x = ({default})\n}}\n");
                let parsed_expr = parse_def(&expr_check);
                if parsed_expr.def.is_none() || !parsed_expr.diags.is_empty() {
                    let why = parsed_expr
                        .diags
                        .first()
                        .map_or(String::new(), |d| format!(": {}", d.message));
                    return Err(format!(
                        "`{default}` is not a valid default expression{why}"
                    ));
                }
                let close = crate::lexer::lex(&type_text)
                    .0
                    .iter()
                    .rev()
                    .find(|t| t.tok == crate::lexer::Tok::RBrace)
                    .map(|t| t.span.start as usize)
                    .ok_or(format!("could not find closing `}}` in `{symbol}`"))?;
                let prefix = if type_text[..close].ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                edits_by_holder.entry(id).or_default().push((
                    close,
                    close,
                    format!("{prefix}  {field}: {field_type}\n"),
                ));

                for (holder, fn_def, ann, text) in self.user_bodies() {
                    for (idx, expr) in fn_def.exprs.iter().enumerate() {
                        let ExprKind::Record {
                            base: None,
                            fields: lit_fields,
                            ..
                        } = &expr.kind
                        else {
                            continue;
                        };
                        if !matches!(ann.tys.get(idx), Some(Ty::Named(sym, _)) if *sym == id) {
                            continue;
                        }
                        let end = expr.span.end as usize;
                        let slice = &text[expr.span.start as usize..end];
                        let (toks, _) = crate::lexer::lex(slice);
                        let Some(close_idx) = toks
                            .iter()
                            .rposition(|t| t.tok == crate::lexer::Tok::RBrace)
                        else {
                            continue;
                        };
                        let close_at =
                            expr.span.start as usize + toks[close_idx].span.start as usize;
                        let has_trailing_comma =
                            close_idx > 0 && toks[close_idx - 1].tok == crate::lexer::Tok::Comma;
                        let insertion = if lit_fields.is_empty() {
                            format!(" {field}: {default} ")
                        } else if has_trailing_comma {
                            format!(" {field}: {default}")
                        } else {
                            format!(", {field}: {default}")
                        };
                        edits_by_holder
                            .entry(holder)
                            .or_default()
                            .push((close_at, close_at, insertion));
                    }
                }
            }
            TypeChange::RenameField { field, new_name } => {
                let DefKind::Record { fields, .. } = &current.kind else {
                    return Err(format!(
                        "`rename_field` requires a record type; `{symbol}` is not a record"
                    ));
                };
                let Some(field_idx) = fields
                    .iter()
                    .position(|(f, _)| f.text.as_ref() == field.as_str())
                else {
                    return Err(format!("`{symbol}` has no field `{field}`"));
                };
                if !is_valid_field_name(new_name) {
                    return Err(format!(
                        "`{new_name}` is not a valid field name; use lower_snake_case"
                    ));
                }
                if fields
                    .iter()
                    .any(|(f, _)| f.text.as_ref() == new_name.as_str())
                {
                    return Err(format!("`{symbol}` already has field `{new_name}`"));
                }
                let decl_span = fields[field_idx].0.span;
                edits_by_holder.entry(id).or_default().push((
                    decl_span.start as usize,
                    decl_span.end as usize,
                    new_name.clone(),
                ));

                for (holder, fn_def, ann, _) in self.user_bodies() {
                    for (idx, expr) in fn_def.exprs.iter().enumerate() {
                        match &expr.kind {
                            ExprKind::Record {
                                fields: lit_fields, ..
                            } if matches!(ann.tys.get(idx), Some(Ty::Named(sym, _)) if *sym == id) => {
                                for (fname, _) in lit_fields {
                                    if fname.text.as_ref() == field.as_str() {
                                        edits_by_holder.entry(holder).or_default().push((
                                            fname.span.start as usize,
                                            fname.span.end as usize,
                                            new_name.clone(),
                                        ));
                                    }
                                }
                            }
                            ExprKind::Field(recv, fname)
                                if matches!(ann.res.get(idx), Some(Res::Field(pos)) if *pos as usize == field_idx)
                                    && matches!(ann.tys.get(recv.0 as usize), Some(Ty::Named(sym, _)) if *sym == id) =>
                            {
                                edits_by_holder.entry(holder).or_default().push((
                                    fname.span.start as usize,
                                    fname.span.end as usize,
                                    new_name.clone(),
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }
            TypeChange::RemoveField { field } => {
                let DefKind::Record { fields, .. } = &current.kind else {
                    return Err(format!(
                        "`remove_field` requires a record type; `{symbol}` is not a record"
                    ));
                };
                let Some(field_idx) = fields
                    .iter()
                    .position(|(f, _)| f.text.as_ref() == field.as_str())
                else {
                    return Err(format!("`{symbol}` has no field `{field}`"));
                };
                if fields.len() <= 1 {
                    return Err(format!(
                        "cannot remove the only field `{field}` of `{symbol}`"
                    ));
                }
                let mut readers = Vec::new();
                for (holder, fn_def, ann, _) in self.user_bodies() {
                    for (idx, expr) in fn_def.exprs.iter().enumerate() {
                        if let ExprKind::Field(recv, fname) = &expr.kind
                            && matches!(ann.res.get(idx), Some(Res::Field(pos)) if *pos as usize == field_idx)
                            && matches!(ann.tys.get(recv.0 as usize), Some(Ty::Named(sym, _)) if *sym == id)
                        {
                            let loc = self.ws.locate_span(holder, fname.span).map_or_else(
                                || self.ws.qualified_name(holder),
                                |a| format!("{}:{}:{}", a.file, a.line, a.col),
                            );
                            readers.push(loc);
                        }
                    }
                }
                if !readers.is_empty() {
                    let preview: Vec<&str> = readers.iter().take(5).map(String::as_str).collect();
                    let extra = if readers.len() > 5 {
                        format!(" (+{} more)", readers.len() - 5)
                    } else {
                        String::new()
                    };
                    return Err(format!(
                        "cannot remove field `{field}` of `{symbol}`: still read at {}{extra}",
                        preview.join(", ")
                    ));
                }

                let decl_start = fields[field_idx].0.span.start as usize;
                let mut decl_end = fields[field_idx].1.span.end as usize;
                let bytes = type_text.as_bytes();
                let mut line_start = decl_start;
                while line_start > 0 && matches!(bytes[line_start - 1], b' ' | b'\t') {
                    line_start -= 1;
                }
                let own_line_start = line_start == 0 || bytes[line_start - 1] == b'\n';
                while decl_end < bytes.len()
                    && matches!(bytes[decl_end], b' ' | b'\t' | b',' | b'\r')
                {
                    decl_end += 1;
                }
                let own_line_end = decl_end < bytes.len() && bytes[decl_end] == b'\n';
                let (rem_start, rem_end) = if own_line_start && own_line_end {
                    (line_start, decl_end + 1)
                } else if field_idx + 1 < fields.len() {
                    (decl_start, fields[field_idx + 1].0.span.start as usize)
                } else {
                    (fields[field_idx - 1].1.span.end as usize, decl_end)
                };
                edits_by_holder
                    .entry(id)
                    .or_default()
                    .push((rem_start, rem_end, String::new()));

                for (holder, fn_def, ann, text) in self.user_bodies() {
                    for (idx, expr) in fn_def.exprs.iter().enumerate() {
                        let ExprKind::Record {
                            base,
                            fields: lit_fields,
                            ..
                        } = &expr.kind
                        else {
                            continue;
                        };
                        if !matches!(ann.tys.get(idx), Some(Ty::Named(sym, _)) if *sym == id) {
                            continue;
                        }
                        let Some(k) = lit_fields
                            .iter()
                            .position(|(f, _)| f.text.as_ref() == field.as_str())
                        else {
                            continue;
                        };
                        if let Some(base_id) = base
                            && lit_fields.len() == 1
                        {
                            let base_expr = &fn_def.exprs[base_id.0 as usize];
                            let bs = base_expr.span;
                            let (open, close) = match base_expr.kind {
                                ExprKind::Name(_)
                                | ExprKind::Field(_, _)
                                | ExprKind::Call { .. }
                                | ExprKind::Record { .. } => ("", ""),
                                _ => ("(", ")"),
                            };
                            edits_by_holder.entry(holder).or_default().push((
                                expr.span.start as usize,
                                bs.start as usize,
                                open.to_string(),
                            ));
                            edits_by_holder.entry(holder).or_default().push((
                                bs.end as usize,
                                expr.span.end as usize,
                                close.to_string(),
                            ));
                            continue;
                        }
                        let (rem_start, rem_end) =
                            record_field_removal_span(text, fn_def, lit_fields, k);
                        edits_by_holder.entry(holder).or_default().push((
                            rem_start,
                            rem_end,
                            String::new(),
                        ));
                    }
                }
            }
            TypeChange::RenameVariant { variant, new_name } => {
                let DefKind::Union { variants, .. } = &current.kind else {
                    return Err(format!(
                        "`rename_variant` requires a union type; `{symbol}` is not a union"
                    ));
                };
                let Some(var_idx) = variants
                    .iter()
                    .position(|(v, _)| v.text.as_ref() == variant.as_str())
                else {
                    return Err(format!("`{symbol}` has no variant `{variant}`"));
                };
                if !is_upper_camel(new_name) {
                    return Err(format!(
                        "`{new_name}` is not a valid variant name; use UpperCamelCase"
                    ));
                }
                if variants
                    .iter()
                    .any(|(v, _)| v.text.as_ref() == new_name.as_str())
                {
                    return Err(format!("`{symbol}` already has variant `{new_name}`"));
                }
                let decl_span = variants[var_idx].0.span;
                edits_by_holder.entry(id).or_default().push((
                    decl_span.start as usize,
                    decl_span.end as usize,
                    new_name.clone(),
                ));

                for (holder, fn_def, ann, _) in self.user_bodies() {
                    for (idx, expr) in fn_def.exprs.iter().enumerate() {
                        match &expr.kind {
                            ExprKind::Field(_, vname) | ExprKind::Name(vname)
                                if matches!(ann.res.get(idx), Some(Res::Variant(tag)) if *tag as usize == var_idx)
                                    && matches!(ann.tys.get(idx), Some(Ty::Named(sym, _)) if *sym == id) =>
                            {
                                edits_by_holder.entry(holder).or_default().push((
                                    vname.span.start as usize,
                                    vname.span.end as usize,
                                    new_name.clone(),
                                ));
                            }
                            ExprKind::Call { callee, .. }
                                if matches!(ann.res.get(idx), Some(Res::Variant(tag)) if *tag as usize == var_idx)
                                    && matches!(ann.tys.get(idx), Some(Ty::Named(sym, _)) if *sym == id) =>
                            {
                                let span = match &fn_def.exprs[callee.0 as usize].kind {
                                    ExprKind::Field(_, vname) => Some(vname.span),
                                    ExprKind::Name(vname) => Some(vname.span),
                                    _ => None,
                                };
                                if let Some(s) = span {
                                    edits_by_holder.entry(holder).or_default().push((
                                        s.start as usize,
                                        s.end as usize,
                                        new_name.clone(),
                                    ));
                                }
                            }
                            _ => {}
                        }
                    }
                    let mut pat_spans = Vec::new();
                    collect_variant_pattern_spans(
                        &self.ws,
                        fn_def,
                        ann,
                        id,
                        var_idx as u16,
                        &mut pat_spans,
                    );
                    for s in pat_spans {
                        edits_by_holder.entry(holder).or_default().push((
                            s.start as usize,
                            s.end as usize,
                            new_name.clone(),
                        ));
                    }
                }
            }
        }

        let mut holders: Vec<SymbolId> = edits_by_holder.keys().copied().collect();
        holders.sort_unstable();
        for holder in holders {
            let mut edits = edits_by_holder.remove(&holder).unwrap();
            let text = apply_span_edits(self.ws.def_text(holder), &mut edits);
            let formatted = format::format_def(&text);
            self.replace_touching(holder, formatted, undo, touched);
        }
        Ok(())
    }

    /// All user-defined functions and laws with parsed ASTs and type annotations.
    fn user_bodies(&self) -> Vec<(SymbolId, &FnDef, &Annotations, &str)> {
        let mut out = Vec::new();
        for (i, entry) in self.ws.defs.iter().enumerate() {
            let holder = i as SymbolId;
            let Some(e) = entry else {
                continue;
            };
            if self.is_prelude(holder) || self.ws.is_std_def(holder) || self.is_locked_pkg(holder) {
                continue;
            }
            let (Some(def), Some(ann)) = (&e.parsed, &e.ann) else {
                continue;
            };
            let fn_def = match &def.kind {
                DefKind::Function(f) | DefKind::Law(f) => f.as_ref(),
                _ => continue,
            };
            out.push((holder, fn_def, ann.as_ref(), e.text.as_str()));
        }
        out
    }

    fn is_old_version(&self, id: SymbolId) -> bool {
        matches!(&self.ws.ifaces[id as usize], Some(Iface::Function(sig)) if sig.replaced_by.is_some())
    }

    /// How often a definition's body names each other definition.
    fn refs_of(&self, holder: SymbolId) -> HashMap<SymbolId, usize> {
        let mut out = HashMap::new();
        let Some(e) = &self.ws.defs[holder as usize] else {
            return out;
        };
        let mut seen = std::collections::HashSet::new();
        for (span, target) in &e.body_refs {
            if *target != holder && seen.insert((span.start, *target)) {
                *out.entry(*target).or_default() += 1;
            }
        }
        out
    }

    /// Why an incremental transaction must be refused because it adds calls to a
    /// definition that was an old version before it, if it does.
    ///
    /// The store recorded every definition the transaction re-checked, with what its
    /// body named before: changed definitions, and callers whose names now resolve to
    /// other definitions. A copy made by `change_signature` counts together with the
    /// definition it was copied from, since together they make the same calls as before.
    fn calls_to_old_versions(&self, touched: &Touched) -> Option<String> {
        let rec = &touched.recording;
        let group_of = |id: SymbolId| {
            touched
                .copies
                .iter()
                .find(|(copy, _)| *copy == id)
                .map_or(id, |(_, original)| *original)
        };
        let was_old = |t: SymbolId| {
            rec.was_old
                .get(&t)
                .copied()
                .unwrap_or_else(|| self.is_old_version(t))
        };
        let mut before: HashMap<(SymbolId, SymbolId), usize> = HashMap::new();
        let mut after: HashMap<(SymbolId, SymbolId), usize> = HashMap::new();
        for (&holder, refs) in &rec.body_refs {
            let mut seen = std::collections::HashSet::new();
            for (span, target) in refs {
                if *target != holder && seen.insert((span.start, *target)) {
                    *before.entry((group_of(holder), *target)).or_default() += 1;
                }
            }
            for (target, n) in self.refs_of(holder) {
                *after.entry((group_of(holder), target)).or_default() += n;
            }
        }
        let mut found = Vec::new();
        for ((group, target), n) in &after {
            let was = before.get(&(*group, *target)).copied().unwrap_or(0);
            if was_old(*target) && *n > was {
                found.push(format!(
                    "`{}` adds calls to `{}`, an old version of `{}`",
                    self.ws.qualified_name(*group),
                    self.ws.qualified_name(*target),
                    self.newer_name(*target)
                ));
            }
        }
        if found.is_empty() {
            return None;
        }
        found.sort();
        found.dedup();
        Some(format!(
            "{}; call the newer version, or set allow_old_versions",
            found.join("; ")
        ))
    }

    fn newer_name(&self, old: SymbolId) -> String {
        match &self.ws.ifaces[old as usize] {
            Some(Iface::Function(sig)) => sig.replaced_by.map(|n| self.ws.qualified_name(n)),
            _ => None,
        }
        .unwrap_or_else(|| "its newer version".into())
    }

    /// Why a file-rewriting transaction must be refused. Rewritten files lose definition
    /// identity, so this works by name: for every name that is an old version before or
    /// after, the calls to the definition with that name may not grow. An old version
    /// renamed in a file rewrite therefore needs `allow_old_versions`; `rename` keeps
    /// identity and does not.
    fn more_calls_after_rebuild(&self, old_ws: &Workspace) -> Option<String> {
        let calls = |ws: &Workspace, name: &str| {
            name.split_once('.')
                .and_then(|(m, n)| ws.lookup(m, n))
                .map_or(0, |id| {
                    ws.calls_to(id).iter().filter(|(h, _)| *h != id).count()
                })
        };
        let old_names = |ws: &Workspace| -> Vec<String> {
            (0..ws.ifaces.len() as SymbolId)
                .filter(|&id| {
                    ws.headers[id as usize].is_some()
                        && matches!(&ws.ifaces[id as usize], Some(Iface::Function(sig)) if sig.replaced_by.is_some())
                })
                .map(|id| ws.qualified_name(id))
                .collect()
        };
        let mut names = old_names(old_ws);
        names.extend(old_names(&self.ws));
        names.sort();
        names.dedup();
        let mut found = Vec::new();
        for name in names {
            let (was, now) = (calls(old_ws, &name), calls(&self.ws, &name));
            if now > was {
                found.push(format!("`{name}` has {now} call(s), up from {was}"));
            }
        }
        (!found.is_empty()).then(|| {
            format!(
                "this change adds calls to old versions: {}; call the newer versions, or set allow_old_versions",
                found.join("; ")
            )
        })
    }

    /// Every old version and the definitions that still use it.
    pub fn migrations(&self) -> Vec<Migration> {
        // Who made each old version, from the journal.
        let mut made: HashMap<String, (String, u64)> = HashMap::new();
        if let Ok(text) = self.read_journal() {
            for line in text.lines() {
                let Ok(entry) = json::parse(line) else {
                    continue;
                };
                let (Some(Json::Array(list)), Some(Json::Str(author)), Some(Json::Num(snap))) = (
                    entry.get("migrations"),
                    entry.get("author"),
                    entry.get("snapshot"),
                ) else {
                    continue;
                };
                for m in list {
                    if let Some(Json::Str(old)) = m.get("old") {
                        made.insert(old.clone(), (author.clone(), snap.parse().unwrap_or(0)));
                    }
                }
            }
        }
        let mut out = Vec::new();
        for id in 0..self.ws.ifaces.len() as SymbolId {
            let Some(Iface::Function(sig)) = &self.ws.ifaces[id as usize] else {
                continue;
            };
            let (Some(newer), Some(_)) = (sig.replaced_by, &self.ws.headers[id as usize]) else {
                continue;
            };
            let old = self.ws.qualified_name(id);
            let mut callers: Vec<String> = self
                .ws
                .calls_to(id)
                .into_iter()
                .filter(|(h, _)| *h != id)
                .map(|(h, _)| self.ws.qualified_name(h))
                .collect();
            callers.sort();
            callers.dedup();
            let origin = made.get(&old);
            let migration = Migration {
                new: self.ws.qualified_name(newer),
                old_signature: self.signature_text(id),
                new_signature: self.signature_text(newer),
                callers,
                owner: origin.map(|o| o.0.clone()),
                since: origin.map(|o| o.1),
                old,
            };
            out.push((id, migration));
        }
        // By name, and old versions with one name (all but the first have `NAM002`) in
        // program order: an id says only when a definition was added.
        self.ws.sort_in_program_order(&mut out, |(id, _)| *id);
        out.sort_by(|a, b| a.1.old.cmp(&b.1.old));
        out.into_iter().map(|(_, m)| m).collect()
    }

    /// Every parameter, variable, and pattern binding name in a function.
    fn local_names(&self, id: SymbolId) -> std::collections::HashSet<String> {
        use crate::ast::{Block, Else, Stmt};
        fn walk(b: &Block, out: &mut std::collections::HashSet<String>) {
            for st in &b.stmts {
                match st {
                    Stmt::Let { name, .. } => {
                        out.insert(name.text.to_string());
                    }
                    Stmt::If { then, els, .. } => {
                        walk(then, out);
                        match els.as_deref() {
                            Some(Else::Block(e)) => walk(e, out),
                            Some(Else::If(s)) => walk(
                                &Block {
                                    stmts: vec![s.clone()],
                                    span: Span::default(),
                                },
                                out,
                            ),
                            None => {}
                        }
                    }
                    Stmt::While { body, .. } => walk(body, out),
                    Stmt::For { name, body, .. } => {
                        out.insert(name.text.to_string());
                        walk(body, out);
                    }
                    Stmt::Match { arms, .. } => {
                        for arm in arms {
                            out.extend(arm.pat.binds().iter().map(|b| b.text.to_string()));
                            walk(&arm.body, out);
                        }
                    }
                    Stmt::Select { select, .. } => {
                        for arm in &select.arms {
                            out.extend(arm.bind.iter().map(|b| b.text.to_string()));
                            walk(&arm.body, out);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut out = std::collections::HashSet::new();
        let parsed = self.ws.defs[id as usize]
            .as_ref()
            .and_then(|e| e.parsed.as_ref());
        if let Some(crate::ast::Def {
            kind: DefKind::Function(f),
            ..
        }) = parsed
        {
            out.extend(f.params.iter().map(|(p, _)| p.text.to_string()));
            if let Some(body) = &f.body {
                walk(body, &mut out);
            }
            // Function values written in the body have their own parameters and locals.
            for e in &f.exprs {
                match &e.kind {
                    crate::ast::ExprKind::Lambda(l) => {
                        out.extend(l.params.iter().map(|(p, _)| p.text.to_string()));
                        walk(&l.body, &mut out);
                    }
                    // A value block declares names too.
                    crate::ast::ExprKind::Block(b, _) => walk(b, &mut out),
                    // A `match` value's arms bind names too.
                    crate::ast::ExprKind::Match(_, arms) => {
                        for (pat, _) in arms {
                            out.extend(pat.binds().iter().map(|b| b.text.to_string()));
                        }
                    }
                    // So do the arms of a `select` value.
                    crate::ast::ExprKind::Select(s) => {
                        for arm in &s.arms {
                            out.extend(arm.bind.iter().map(|b| b.text.to_string()));
                        }
                    }
                    _ => {}
                }
            }
            if !f.ensures.is_empty() {
                out.insert("result".into());
            }
        }
        out
    }

    fn symbol_id(&self, symbol: &str) -> Result<SymbolId, String> {
        let id = self
            .resolve(symbol)
            .ok_or(format!("there is no definition `{symbol}`"))?;
        if self.is_prelude(id) {
            return Err(format!(
                "`{symbol}` is in the prelude, which cannot be edited"
            ));
        }
        if self.ws.is_std_def(id) {
            return Err(format!(
                "`{symbol}` is in a built-in standard module, which cannot be edited"
            ));
        }
        if self.is_locked_pkg(id) {
            return Err(format!(
                "`{symbol}` is in a locked package, which cannot be edited"
            ));
        }
        Ok(id)
    }

    fn apply_incremental(&mut self, ops: &[Op]) -> Result<Applied, String> {
        let mut undo = Vec::new();
        let mut touched = Touched::default();
        self.ws.start_recording();
        for op in ops {
            let step = self.apply_one(op, &mut undo, &mut touched);
            if let Err(e) = step {
                self.ws.stop_recording();
                Applied::Incremental {
                    undo,
                    touched: Box::new(touched),
                }
                .roll_back(self);
                return Err(e);
            }
        }
        touched.files.sort_unstable();
        touched.files.dedup();
        // One blank line between definitions and one newline at the end, in every file
        // the transaction changed.
        for &fid in &touched.files.clone() {
            let bad: Vec<(SymbolId, bool)> = {
                let chunks = &self.ws.files[fid as usize].chunks;
                let len = chunks.len();
                chunks
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &c)| {
                        let last = i + 1 == len;
                        (!is_spaced(self.ws.def_text(c), last)).then_some((c, last))
                    })
                    .collect()
            };
            for (c, last) in bad {
                let want = spaced(self.ws.def_text(c), last);
                self.replace_touching(c, want, &mut undo, &mut touched);
            }
        }
        touched.recording = self.ws.stop_recording();
        touched.files.sort_unstable();
        touched.files.dedup();
        Ok(Applied::Incremental {
            undo,
            touched: Box::new(touched),
        })
    }

    /// Notes a definition's name and file, before and after a change.
    fn touch(&self, id: SymbolId, touched: &mut Touched) {
        if self.ws.headers[id as usize].is_some() {
            touched.names.push(self.ws.qualified_name(id));
        }
        if let Some(file) = self
            .ws
            .defs
            .get(id as usize)
            .and_then(Option::as_ref)
            .map(|e| e.file)
        {
            touched.files.push(file);
        }
    }

    fn replace_touching(
        &mut self,
        id: SymbolId,
        text: String,
        undo: &mut Vec<Undo>,
        touched: &mut Touched,
    ) {
        self.touch(id, touched);
        let old = self.ws.def_text(id).to_string();
        self.ws.replace_def(id, text);
        undo.push(Undo::Replace(id, old));
        self.touch(id, touched);
    }

    fn apply_one(
        &mut self,
        op: &Op,
        undo: &mut Vec<Undo>,
        touched: &mut Touched,
    ) -> Result<(), String> {
        match op {
            Op::Replace { symbol, text, .. } => {
                let id = self.symbol_id(symbol)?;
                let mut defs = split_definitions(text)?;
                let first = defs.remove(0);
                self.replace_touching(id, first, undo, touched);
                if !defs.is_empty() {
                    let (fid, mut pos) = self
                        .ws
                        .position_in_file(id)
                        .ok_or("the definition has no file")?;
                    for def in defs {
                        pos += 1;
                        let (new_id, _) = self.ws.insert_def(fid, pos, separated(&def));
                        undo.push(Undo::Remove(new_id));
                        self.touch(new_id, touched);
                    }
                }
            }
            Op::Add {
                file,
                module,
                after,
                text,
            } => {
                let (fid, mut pos) = self.add_target(file, module, after)?;
                let defs = split_definitions(text)?;
                // The definition before must end its last line, or the new one would not
                // start at column 0 on disk.
                if pos > 0 {
                    let prev = self.ws.files[fid as usize].chunks[pos - 1];
                    let prev_text = self.ws.def_text(prev);
                    if !prev_text.ends_with('\n') {
                        let fixed = format!("{prev_text}\n");
                        self.replace_touching(prev, fixed, undo, touched);
                    }
                } else if self.preamble_needs_newline(fid) {
                    let file_entry = &mut self.ws.files[fid as usize];
                    let old_text = file_entry.preamble_text.clone();
                    let old_pre = file_entry.preamble.clone();
                    let old_diags = file_entry.preamble_diags.clone();
                    let mut fixed = body_of(&old_text).to_string();
                    fixed.push_str("\n\n");
                    let (new_pre, new_diags) = crate::parser::parse_preamble(&fixed);
                    file_entry.preamble_text = fixed;
                    file_entry.preamble = new_pre;
                    file_entry.preamble_diags = new_diags;
                    undo.push(Undo::Preamble(fid, old_text, old_pre, old_diags));
                    touched.files.push(fid);
                }
                for def in defs {
                    let (id, _) = self.ws.insert_def(fid, pos, separated(&def));
                    undo.push(Undo::Remove(id));
                    self.touch(id, touched);
                    pos += 1;
                }
            }
            Op::Remove { symbol, .. } => {
                let id = self.symbol_id(symbol)?;
                let (fid, pos) = self
                    .ws
                    .position_in_file(id)
                    .ok_or("the definition has no file")?;
                self.touch(id, touched);
                let old = self.ws.def_text(id).to_string();
                self.ws.remove_def(id);
                undo.push(Undo::Insert(id, fid, pos, old));
            }
            Op::Rename {
                symbol, new_name, ..
            } => {
                let id = self.symbol_id(symbol)?;
                let before = self.ws.references_to(id).len();
                for (holder, text) in self.rename_texts(id, new_name)? {
                    self.replace_touching(holder, text, undo, touched);
                }
                // Every reference must still name the same definition.
                let module = &self.ws.modules.names[self.ws.headers[id as usize]
                    .as_ref()
                    .map_or(0, |h| h.module)
                    as usize];
                let renamed = self.ws.lookup(module, new_name) == Some(id);
                if !renamed || self.ws.references_to(id).len() != before {
                    return Err(format!(
                        "renaming `{symbol}` to `{new_name}` would change what some references name"
                    ));
                }
            }
            Op::ChangeSignature {
                symbol,
                text,
                keep_old,
                ..
            } => self.change_signature(symbol, text, *keep_old, undo, touched)?,
            Op::ChangeType { symbol, change, .. } => {
                self.change_type(symbol, change, undo, touched)?
            }
            Op::WriteFile { .. } => unreachable!("handled by apply_by_rebuild"),
        }
        Ok(())
    }

    /// Applies a transaction that rewrites whole files by building a new workspace
    /// from the resulting texts. Slower than incremental edits, but it can change
    /// `module` and `import` lines and create files.
    fn apply_by_rebuild(&mut self, ops: &[Op]) -> Result<Applied, String> {
        // The files this transaction changes; only these get their spacing normalized.
        let mut changed: HashSet<String> = HashSet::new();
        // Each file as its preamble plus (symbol, text) chunks; rewritten chunks have no symbol.
        let mut files: Vec<DraftFile> = self
            .ws
            .files
            .iter()
            .filter(|f| f.kind == FileKind::User)
            .map(|f| {
                let chunks = f
                    .chunks
                    .iter()
                    .map(|&c| (Some(c), self.ws.def_text(c).to_string()))
                    .collect();
                (f.path.clone(), f.preamble_text.clone(), chunks)
            })
            .collect();
        let find = |files: &[DraftFile], id: SymbolId| {
            files.iter().enumerate().find_map(|(fi, (_, _, chunks))| {
                chunks
                    .iter()
                    .position(|(c, _)| *c == Some(id))
                    .map(|pos| (fi, pos))
            })
        };
        for op in ops {
            match op {
                Op::Replace { symbol, .. } | Op::Remove { symbol, .. } => {
                    let id = self.symbol_id(symbol)?;
                    let (fi, pos) = find(&files, id)
                        .ok_or(format!("`{symbol}` is in a file this transaction rewrites"))?;
                    changed.insert(files[fi].0.clone());
                    match op {
                        Op::Replace { text, .. } => {
                            let mut defs = split_definitions(text)?;
                            files[fi].2[pos].1 = defs.remove(0);
                            for (offset, def) in defs.into_iter().enumerate() {
                                files[fi]
                                    .2
                                    .insert(pos + 1 + offset, (None, separated(&def)));
                            }
                        }
                        _ => {
                            files[fi].2.remove(pos);
                        }
                    }
                }
                Op::Add {
                    file,
                    module,
                    after,
                    text,
                } => {
                    let (fid, pos) = self.add_target(file, module, after)?;
                    let path = &self.ws.files[fid as usize].path;
                    let entry = files
                        .iter_mut()
                        .find(|(p, _, _)| p == path)
                        .ok_or(format!("`{path}` is rewritten by this transaction"))?;
                    changed.insert(path.clone());
                    let at = match after {
                        Some(a) => {
                            let id = self.symbol_id(a)?;
                            entry
                                .2
                                .iter()
                                .position(|(c, _)| *c == Some(id))
                                .map_or(entry.2.len(), |p| p + 1)
                        }
                        None => pos.min(entry.2.len()),
                    };
                    if at == 0 {
                        if !entry.1.is_empty() && !entry.1.ends_with('\n') {
                            entry.1.push('\n');
                        }
                    } else if !entry.2[at - 1].1.ends_with('\n') {
                        entry.2[at - 1].1.push('\n');
                    }
                    let defs = split_definitions(text)?;
                    for (offset, def) in defs.into_iter().enumerate() {
                        entry.2.insert(at + offset, (None, separated(&def)));
                    }
                }
                Op::Rename { .. } => {
                    return Err(
                        "`rename` cannot be combined with `write_file` in one transaction".into(),
                    );
                }
                Op::ChangeSignature { .. } => {
                    return Err(
                        "`change_signature` cannot be combined with `write_file` in one transaction"
                            .into(),
                    );
                }
                Op::ChangeType { .. } => {
                    return Err(
                        "`change_type` cannot be combined with `write_file` in one transaction"
                            .into(),
                    );
                }
                Op::WriteFile { file, text, .. } => {
                    if self
                        .ws
                        .file_id(file)
                        .is_some_and(|fid| self.ws.is_std_file(fid))
                    {
                        return Err("a built-in standard module cannot be edited".into());
                    }
                    if is_locked_pkg_path(file) {
                        return Err("a locked package cannot be edited".into());
                    }
                    if file.split('/').any(|c| c == "target") {
                        return Err(format!(
                            "`{file}` is under `target/`, which is not part of the project"
                        ));
                    }
                    if !file.ends_with(".rift") {
                        return Err(format!("`{file}` must name a .rift file"));
                    }
                    safe_join(&self.root, file, false)?;
                    if self.ws.file_id(file).is_none() {
                        self.refuse_existing(file)?;
                    }
                    changed.insert(file.clone());
                    let split = split_file(text);
                    let preamble = text[split.preamble.clone()].to_string();
                    let chunks = split
                        .defs
                        .iter()
                        .map(|r| (None, text[r.clone()].to_string()))
                        .collect();
                    match files.iter_mut().find(|(p, _, _)| p == file) {
                        Some(entry) => {
                            entry.1 = preamble;
                            entry.2 = chunks;
                        }
                        None => files.push((file.clone(), preamble, chunks)),
                    }
                }
            }
        }
        let mut inputs: Vec<(String, String)> = files
            .into_iter()
            .map(|(path, preamble, chunks)| {
                let normalize = changed.contains(&path);
                let mut text = preamble;
                if normalize && !chunks.is_empty() && !text.trim_end().is_empty() {
                    text.truncate(body_of(&text).len());
                    text.push_str("\n\n");
                }
                let n = chunks.len();
                for (i, (_, c)) in chunks.into_iter().enumerate() {
                    if normalize {
                        text.push_str(&spaced(&c, i + 1 == n));
                    } else {
                        text.push_str(&c);
                    }
                }
                (path, text)
            })
            .collect();
        // The same file order as loading from disk, so duplicates resolve the same way.
        inputs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut new_ws = Workspace::build(inputs, self.threads).0;
        new_ws.adopt_examples(&self.ws);
        new_ws.adopt_stops(&self.ws);
        let old_ws = std::mem::replace(&mut self.ws, new_ws);
        Ok(Applied::Rebuilt(Box::new(old_ws)))
    }

    /// Turns the edits of a repair into a transaction. Edits inside a definition become
    /// a `replace`; an edit to `module` or `import` lines rewrites the file.
    pub fn repair_ops(&self, edits: &[LocatedEdit]) -> Result<Vec<Op>, String> {
        // By path, so the changes of a repair are in one order whatever a hash gives.
        let mut by_file: BTreeMap<&str, Vec<&LocatedEdit>> = BTreeMap::new();
        for e in edits {
            by_file.entry(e.at.file.as_str()).or_default().push(e);
        }
        let mut ops = Vec::new();
        for (path, list) in by_file {
            let fid = self
                .ws
                .file_id(path)
                .ok_or(format!("there is no file `{path}`"))?;
            let f = &self.ws.files[fid as usize];
            // The first line of each chunk.
            let mut starts = Vec::new();
            let mut line = 1 + count_newlines(&f.preamble_text);
            for &c in &f.chunks {
                starts.push((c, line));
                line += count_newlines(self.ws.def_text(c));
            }
            let chunk_of = |line: u32| starts.iter().rev().find(|(_, l)| *l <= line).copied();
            let in_preamble = list.iter().any(|e| chunk_of(e.at.line).is_none());
            let all_in_one = list
                .iter()
                .map(|e| chunk_of(e.at.line).map(|c| c.0))
                .collect::<Vec<_>>();
            if in_preamble || all_in_one.windows(2).any(|w| w[0] != w[1]) {
                let mut text = self.ws.file_text(fid);
                apply_edits(&mut text, &list, 1);
                ops.push(Op::WriteFile {
                    file: path.to_string(),
                    text,
                    expected: self.file_revision(path),
                });
            } else {
                let (id, first_line) = chunk_of(list[0].at.line).expect("checked above");
                let mut text = self.ws.def_text(id).to_string();
                apply_edits(&mut text, &list, first_line);
                let symbol = self.ws.qualified_name(id);
                ops.push(Op::Replace {
                    expected: self.revision(&symbol).unwrap_or(0),
                    symbol,
                    text,
                });
            }
        }
        Ok(ops)
    }

    /// The text of a definition up to its body: its docs and signature.
    pub fn signature_text(&self, id: SymbolId) -> String {
        let text = self.ws.def_text(id);
        let parsed = self.ws.defs[id as usize]
            .as_ref()
            .and_then(|e| e.parsed.as_ref());
        let end = match parsed.map(|d| &d.kind) {
            Some(DefKind::Function(f) | DefKind::Law(f)) => f
                .body
                .as_ref()
                .map_or(text.len(), |b| b.span.start as usize),
            _ => text.len(),
        };
        text[..end].trim_end().to_string()
    }
}

/// Applies located edits to `text`, whose first line is `first_line` in the file.
fn apply_edits(text: &mut String, edits: &[&LocatedEdit], first_line: u32) {
    let mut spans: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            let start = offset_of(text, e.at.line - first_line + 1, e.at.col);
            let end = offset_of(text, e.at.end_line - first_line + 1, e.at.end_col);
            (start, end, e.text.as_str())
        })
        .collect();
    spans.sort_by_key(|s| std::cmp::Reverse(s.0));
    for (start, end, t) in spans {
        text.replace_range(start..end, t);
    }
}

/// A `change_signature` holds exactly one definition starting at column 0, so memory
/// and disk split into the same definitions. Returns it without blank lines before it
/// and with a newline at the end.
fn one_definition(text: &str) -> Result<String, String> {
    let split = split_file(text);
    if split.defs.len() != 1 || !text[split.preamble.clone()].trim().is_empty() {
        return Err("each `change_signature` must hold exactly one definition, starting at column 0 with `type`, `function`, or `extern`".into());
    }
    Ok(ensure_newline(&text[split.defs[0].start..]))
}

/// A `replace` or `add` holds one or more definitions starting at column 0, with no
/// preamble before the first. Splitting them here keeps memory and disk in agreement.
fn split_definitions(text: &str) -> Result<Vec<String>, String> {
    let split = split_file(text);
    if split.defs.is_empty() || !text[split.preamble.clone()].trim().is_empty() {
        return Err("each `replace` or `add` must hold one or more definitions, starting at column 0 with `type`, `function`, `law`, or `extern`".into());
    }
    Ok(split
        .defs
        .iter()
        .map(|r| ensure_newline(&text[r.clone()]))
        .collect())
}

/// Definition text ends with a newline so the next definition starts at column 0.
fn ensure_newline(text: &str) -> String {
    let mut t = text.to_string();
    if !t.ends_with('\n') {
        t.push('\n');
    }
    t
}

/// A new definition ends with a blank line, like the others.
/// The op with its text formatted.
fn formatted(op: Op) -> Op {
    match op {
        Op::Replace {
            symbol,
            text,
            expected,
        } => Op::Replace {
            symbol,
            text: format::format_def(&text),
            expected,
        },
        Op::Add {
            file,
            module,
            after,
            text,
        } => Op::Add {
            file,
            module,
            after,
            text: format::format_def(&text),
        },
        Op::ChangeSignature {
            symbol,
            text,
            expected,
            keep_old,
        } => Op::ChangeSignature {
            symbol,
            text: format::format_def(&text),
            expected,
            keep_old,
        },
        Op::WriteFile {
            file,
            text,
            expected,
        } => Op::WriteFile {
            file,
            text: format::format_file(&text),
            expected,
        },
        other => other,
    }
}

/// Whether `name` is both `lower_snake_case` and a single non-keyword identifier token.
fn is_valid_field_name(name: &str) -> bool {
    if !is_lower_snake(name) {
        return false;
    }
    let (toks, diags) = crate::lexer::lex(name);
    diags.is_empty()
        && matches!(
            toks.as_slice(),
            [t, eof] if t.tok == crate::lexer::Tok::Ident && eof.tok == crate::lexer::Tok::Eof
        )
}

/// Computes the byte span to remove for field index `k` in a record literal/update with
/// at least 2 fields (or 1 field on a `base: Some` update is handled separately), taking
/// care of the separating comma and whitespace cleanly.
fn record_field_removal_span(
    text: &str,
    fn_def: &FnDef,
    lit_fields: &[(Ident, ExprId)],
    k: usize,
) -> (usize, usize) {
    let bytes = text.as_bytes();
    let fstart = lit_fields[k].0.span.start as usize;
    let fend = fn_def.exprs[lit_fields[k].1.0 as usize].span.end as usize;
    if k + 1 < lit_fields.len() {
        let next_start = lit_fields[k + 1].0.span.start as usize;
        (fstart, next_start)
    } else if k > 0 {
        let prev_end = fn_def.exprs[lit_fields[k - 1].1.0 as usize].span.end as usize;
        let mut end = fend;
        while end < bytes.len() && matches!(bytes[end], b' ' | b'\t' | b',' | b'\r') {
            end += 1;
        }
        (prev_end, end)
    } else {
        // Only field in a record update with `..base` was handled by caller, or empty-after-remove.
        let mut end = fend;
        while end < bytes.len() && matches!(bytes[end], b' ' | b'\t' | b',' | b'\r') {
            end += 1;
        }
        (fstart, end)
    }
}

/// Applies non-overlapping text replacements `(start, end, replacement)` safely even when
/// nested edits exist (an edit strictly inside an outer replacement is dropped).
fn apply_span_edits(src: &str, edits: &mut Vec<(usize, usize, String)>) -> String {
    edits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    let mut kept: Vec<(usize, usize, String)> = Vec::with_capacity(edits.len());
    for edit in edits.drain(..) {
        if let Some(prev) = kept.last() {
            if edit.0 == prev.0 && edit.1 == prev.1 && edit.2 == prev.2 {
                continue;
            }
            if edit.0 >= prev.0 && edit.1 <= prev.1 && prev.0 < prev.1 {
                // Strictly contained inside an outer replacement (e.g., nested record
                // update collapsed into its base).
                continue;
            }
        }
        kept.push(edit);
    }
    let mut out = src.to_string();
    for (start, end, repl) in kept.into_iter().rev() {
        out.replace_range(start..end, &repl);
    }
    out
}

/// Collects every `PatKind::Ctor` variant-name span inside `fn_def` (in both `Stmt::Match`
/// and `ExprKind::Match`, including nested patterns such as `Some(Status.Pending)`).
fn collect_variant_pattern_spans(
    ws: &Workspace,
    fn_def: &FnDef,
    ann: &Annotations,
    union_id: SymbolId,
    var_tag: u16,
    out: &mut Vec<Span>,
) {
    if let Some(body) = &fn_def.body {
        walk_block_for_patterns(ws, fn_def, ann, union_id, var_tag, body, out);
    }
    for expr in &fn_def.exprs {
        match &expr.kind {
            ExprKind::Match(scrut, arms) => {
                let ty = ann.tys.get(scrut.0 as usize).cloned().unwrap_or(Ty::Error);
                for (pat, _) in arms {
                    walk_pattern(ws, ann, pat, &ty, union_id, var_tag, out);
                }
            }
            ExprKind::Block(block, _) => {
                walk_block_for_patterns(ws, fn_def, ann, union_id, var_tag, block, out);
            }
            ExprKind::Lambda(lam) => {
                walk_block_for_patterns(ws, fn_def, ann, union_id, var_tag, &lam.body, out);
            }
            _ => {}
        }
    }
}

fn walk_block_for_patterns(
    ws: &Workspace,
    fn_def: &FnDef,
    ann: &Annotations,
    union_id: SymbolId,
    var_tag: u16,
    block: &Block,
    out: &mut Vec<Span>,
) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Match { scrut, arms, .. } => {
                let ty = ann.tys.get(scrut.0 as usize).cloned().unwrap_or(Ty::Error);
                for arm in arms {
                    walk_pattern(ws, ann, &arm.pat, &ty, union_id, var_tag, out);
                    walk_block_for_patterns(ws, fn_def, ann, union_id, var_tag, &arm.body, out);
                }
            }
            Stmt::If { then, els, .. } => {
                walk_block_for_patterns(ws, fn_def, ann, union_id, var_tag, then, out);
                if let Some(e) = els {
                    walk_else_for_patterns(ws, fn_def, ann, union_id, var_tag, e, out);
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => {
                walk_block_for_patterns(ws, fn_def, ann, union_id, var_tag, body, out);
            }
            Stmt::Select { select, .. } => {
                walk_select_for_patterns(ws, fn_def, ann, union_id, var_tag, select, out);
            }
            _ => {}
        }
    }
}

fn walk_else_for_patterns(
    ws: &Workspace,
    fn_def: &FnDef,
    ann: &Annotations,
    union_id: SymbolId,
    var_tag: u16,
    els: &Else,
    out: &mut Vec<Span>,
) {
    match els {
        Else::Block(b) => walk_block_for_patterns(ws, fn_def, ann, union_id, var_tag, b, out),
        Else::If(Stmt::If { then, els, .. }) => {
            walk_block_for_patterns(ws, fn_def, ann, union_id, var_tag, then, out);
            if let Some(next) = els {
                walk_else_for_patterns(ws, fn_def, ann, union_id, var_tag, next, out);
            }
        }
        Else::If(_) => {}
    }
}

fn walk_select_for_patterns(
    ws: &Workspace,
    fn_def: &FnDef,
    ann: &Annotations,
    union_id: SymbolId,
    var_tag: u16,
    select: &Select<Block>,
    out: &mut Vec<Span>,
) {
    for arm in &select.arms {
        walk_block_for_patterns(ws, fn_def, ann, union_id, var_tag, &arm.body, out);
    }
}

fn walk_pattern(
    ws: &Workspace,
    ann: &Annotations,
    pat: &Pattern,
    ty: &Ty,
    union_id: SymbolId,
    var_tag: u16,
    out: &mut Vec<Span>,
) {
    match &pat.kind {
        PatKind::Or(alts) => {
            for a in alts {
                walk_pattern(ws, ann, a, ty, union_id, var_tag, out);
            }
        }
        PatKind::Ctor { path, args } => {
            let tag = ann.patterns.get(&pat.span.start).copied();
            match ty {
                Ty::Named(sym, targs) => {
                    if *sym == union_id
                        && tag == Some(var_tag)
                        && let Some(last) = path.last()
                    {
                        out.push(last.span);
                    }
                    if let Some(t) = tag
                        && let Some(Some(Iface::Union { variants, .. })) =
                            ws.ifaces.get(*sym as usize)
                        && let Some((_, payload_tys)) = variants.get(t as usize)
                    {
                        for (arg, pty) in args.iter().zip(payload_tys) {
                            let concrete = subst(pty, targs);
                            walk_pattern(ws, ann, arg, &concrete, union_id, var_tag, out);
                        }
                    }
                }
                Ty::Option(inner) => {
                    if tag == Some(0)
                        && let Some(arg) = args.first()
                    {
                        walk_pattern(ws, ann, arg, inner, union_id, var_tag, out);
                    }
                }
                Ty::Result(ok_ty, err_ty) => {
                    if tag == Some(0)
                        && let Some(arg) = args.first()
                    {
                        walk_pattern(ws, ann, arg, ok_ty, union_id, var_tag, out);
                    } else if tag == Some(1)
                        && let Some(arg) = args.first()
                    {
                        walk_pattern(ws, ann, arg, err_ty, union_id, var_tag, out);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// Whether the text lexes. Text that does not may end inside a token (an unfinished
/// text literal, even one ending in `\`), so none of the whitespace at its end is
/// spacing.
fn lexes(text: &str) -> bool {
    crate::lexer::lex(text).1.is_empty()
}

/// The text without the whitespace after its last token or comment; all of it when the
/// text does not lex.
fn body_of(text: &str) -> &str {
    if lexes(text) { text.trim_end() } else { text }
}

/// A definition followed by one blank line, or by one newline when it ends the file. A
/// definition that does not lex is left as it is.
fn spaced(text: &str, last: bool) -> String {
    if !lexes(text) {
        return text.to_string();
    }
    let mut t = text.trim_end().to_string();
    t.push_str(if last { "\n" } else { "\n\n" });
    t
}

/// Whether `spaced` would leave `text` as it is. Checked without lexing first, since
/// nearly every definition passes.
fn is_spaced(text: &str, last: bool) -> bool {
    let want = if last { "\n" } else { "\n\n" };
    &text[text.trim_end().len()..] == want || !lexes(text)
}

fn separated(text: &str) -> String {
    let mut t = text.trim_end().to_string();
    t.push_str("\n\n");
    t
}

/// A file during a rebuild: its path, its preamble, and its definitions. A definition
/// rewritten by the transaction has no symbol yet.
type DraftFile = (String, String, Vec<(Option<SymbolId>, String)>);

/// How `Project::sync` takes in what changed on disk; see `Project::disk_change`.
enum DiskChange {
    /// The workspace is built again from every file (`Project::reload`).
    Rebuild,
    /// The workspace is changed in place, file by file.
    Edits(Vec<FileEdits>),
}

/// A sync in place goes to a rebuild when it would change more definitions than
/// `IN_PLACE_LIMIT` and more than one in `IN_PLACE_SHARE` of all definitions, the
/// prelude's included.
///
/// Measured on 2026-11-22 on 28 threads with 100,000 definitions: each definition
/// changed in place adds about 19 microseconds to a sync. A rebuild of 500 files takes
/// 630 ms, as much as 29,000 changes in place, and a rebuild of one file of 5.3 MB
/// takes 250 ms, as much as 10,500. One in 16 is 6,250 changes, about 170 ms in the
/// one file. A rebuild checks on every thread and the edit functions on one, so with
/// fewer threads a sync in place is ahead for longer.
const IN_PLACE_LIMIT: usize = 256;
const IN_PLACE_SHARE: usize = 16;

/// What one file changed by a save outside Rift needs.
struct FileEdits {
    file: FileId,
    /// The hash of the file's new text.
    hash: u64,
    /// How many definitions at the end of the file are as they were. Those at the
    /// start that are as they were are not listed either.
    tail: usize,
    /// The definitions between those, as the disk has them now, in order.
    middle: Vec<DiskDef>,
    /// Definitions the file no longer has.
    removed: Vec<SymbolId>,
    /// The file's new text, for the comparison with a rebuild.
    text: String,
}

impl FileEdits {
    /// How many definitions the edits add, change, move, or remove.
    fn changes(&self) -> usize {
        let kept = |d: &&DiskDef| matches!(d, DiskDef::Kept(_));
        self.middle.len() - self.middle.iter().filter(kept).count() + self.removed.len()
    }
}

/// One definition of a file as a save outside Rift left it.
enum DiskDef {
    /// The same text at the same place among the others.
    Kept(SymbolId),
    /// The same name with a new text.
    Replaced(SymbolId, String),
    /// A definition of the workspace at another place among the others, with its text
    /// on disk.
    Moved(SymbolId, String),
    /// A definition the workspace does not have.
    Added(String),
}

/// What a rebuild would start from; see `Project::expectation`.
struct Expected {
    files: Vec<(String, String)>,
    revisions: HashMap<String, u64>,
    def_hashes: HashMap<String, u64>,
    file_revisions: HashMap<String, u64>,
    file_hashes: HashMap<String, u64>,
}

/// Whether each sync in place is compared with a rebuild of the same texts: in a debug
/// build always, and in a release build when `RIFT_CHECK_SYNC` is `1`, which only tests
/// set. The comparison costs a rebuild.
fn checks_sync() -> bool {
    static ASKED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(debug_assertions)
        || *ASKED.get_or_init(|| std::env::var_os("RIFT_CHECK_SYNC").is_some_and(|v| v == "1"))
}

/// The places in `values` of one longest run of values that rise from left to right.
fn longest_rising(values: &[usize]) -> Vec<usize> {
    // `ends[n]` is the place of the smallest value that ends a rising run of n + 1
    // values, and `before[k]` the place of the value before `values[k]` in its run.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = vec![None; values.len()];
    for (k, &v) in values.iter().enumerate() {
        let n = ends.partition_point(|&e| values[e] < v);
        before[k] = n.checked_sub(1).map(|n| ends[n]);
        if n == ends.len() {
            ends.push(k);
        } else {
            ends[n] = k;
        }
    }
    let mut out = Vec::with_capacity(ends.len());
    let mut at = ends.last().copied();
    while let Some(k) = at {
        out.push(k);
        at = before[k];
    }
    out.reverse();
    out
}

/// The names and files an incremental transaction changed.
#[derive(Default)]
struct Touched {
    names: Vec<String>,
    files: Vec<FileId>,
    /// Old versions created by `change_signature`: (old, new).
    migrations: Vec<(String, String)>,
    /// What the re-checked definitions were before the transaction.
    recording: crate::store::Recording,
    /// Copies made by `change_signature`: (copy, original).
    copies: Vec<(SymbolId, SymbolId)>,
}

enum Applied {
    Incremental {
        undo: Vec<Undo>,
        touched: Box<Touched>,
    },
    /// The workspace before the transaction.
    Rebuilt(Box<Workspace>),
}

impl Applied {
    fn roll_back(self, p: &mut Project) {
        match self {
            Applied::Incremental { undo, .. } => {
                for u in undo.into_iter().rev() {
                    match u {
                        Undo::Replace(id, text) => {
                            p.ws.replace_def(id, text);
                        }
                        Undo::Remove(id) => {
                            p.ws.remove_def(id);
                        }
                        Undo::Insert(id, file, pos, text) => {
                            p.ws.revive_def(id, file, pos, text);
                        }
                        Undo::Preamble(fid, text, pre, diags) => {
                            let f = &mut p.ws.files[fid as usize];
                            f.preamble_text = text;
                            f.preamble = pre;
                            f.preamble_diags = diags;
                        }
                    }
                }
            }
            Applied::Rebuilt(old) => p.ws = *old,
        }
        p.ws.run_examples();
        p.ws.prove_stops();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_of_clamps_past_line_end() {
        assert_eq!(offset_of("ab\ncd", 1, 9), 2);
        assert_eq!(offset_of("ab\ncd", 2, 2), 4);
        assert_eq!(offset_of("ab\ncd", 3, 1), 5);
    }

    #[test]
    fn the_longest_rising_run_is_found() {
        let run = |values: &[usize]| -> Vec<usize> {
            longest_rising(values)
                .into_iter()
                .map(|k| values[k])
                .collect()
        };
        assert_eq!(run(&[]), Vec::<usize>::new());
        assert_eq!(run(&[0, 1, 2, 3]), vec![0, 1, 2, 3]);
        // The last moved to the front: the rest stays.
        assert_eq!(run(&[3, 0, 1, 2]), vec![0, 1, 2]);
        // Two swapped: one of them stays.
        assert_eq!(run(&[0, 2, 1, 3]).len(), 3);
        assert_eq!(run(&[4, 3, 2, 1, 0]).len(), 1);
        assert_eq!(
            run(&[2, 5, 3, 7, 11, 8, 10, 13, 6]),
            vec![2, 3, 7, 8, 10, 13]
        );
    }

    #[test]
    fn outside_save_right_after_commit_rename_is_not_stamped_as_rifts_text() {
        let dir =
            std::env::temp_dir().join(format!("rift-p114-{}-{}", std::process::id(), now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("app.rift");
        fs::write(
            &file_path,
            "module app\n\nfunction f() -> I64 {\n  return 1\n}\n",
        )
        .unwrap();

        let mut p = Project::load(&dir, 1).unwrap();
        let outside_path = file_path.clone();
        // Overwrite with same-length text right between Rift's rename and stamp read.
        AFTER_PLACE_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |rel: &str| {
                if rel == "app.rift" {
                    fs::write(
                        &outside_path,
                        "module app\n\nfunction f() -> I64 {\n  return 9\n}\n",
                    )
                    .unwrap();
                }
            }));
        });
        let rev = p.revision("app.f").unwrap();
        let outcome = p
            .transact(
                vec![Op::Replace {
                    symbol: "app.f".into(),
                    expected: rev,
                    text: "function f() -> I64 {\n  return 2\n}".into(),
                }],
                &TxOptions::default(),
            )
            .unwrap();
        AFTER_PLACE_HOOK.with(|slot| *slot.borrow_mut() = None);
        assert!(outcome.committed);

        // Next sync MUST detect the outside edit instead of mistaking its stamp for Rift's.
        assert!(p.sync().unwrap(), "sync missed the outside save");
        let id = p.ws.lookup("app", "f").unwrap();
        assert!(
            p.ws.def_text(id).contains("return 9"),
            "expected outside text `return 9`, got:\n{}",
            p.ws.def_text(id)
        );
        drop(p);
        let _ = fs::remove_dir_all(&dir);
    }
}
