//! A project on disk: the workspace, its files, revisions, transactions, and a journal.
//!
//! Files on disk stay the source of truth. Every committed transaction is written back
//! to the files and appended to `.rift/journal.jsonl`. Edits made outside Rift (by a
//! person, an editor, or git) are picked up before each request.
//!
//! Every definition has a revision: the snapshot at which its text last changed. An
//! edit names the revisions it read. If any of them is out of date, nothing is applied
//! and the edit gets back the current text instead. Several agents can therefore edit
//! one project at the same time without overwriting each other.

use std::collections::HashMap;
use std::fs;
use std::hash::Hasher;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::ast::{DefKind, Shape, is_lower_snake, is_upper_camel};
use crate::check::SymbolId;
use crate::json::{self, Json};
use crate::lexer::Fnv;
use crate::parser::split_file;
use crate::span::{Span, count_newlines, offset_of};
use crate::store::{FileId, Located, LocatedEdit, PRELUDE_PATH, Workspace};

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

#[derive(Clone, Debug, Default)]
pub struct TxOptions {
    /// Check the result, then roll it back.
    pub dry_run: bool,
    /// Commit only if the transaction adds no errors.
    pub reject_new_errors: bool,
    /// Who made the change, for the journal.
    pub author: String,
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
    /// Each symbol the transaction changed and its new revision; `None` if removed.
    pub revisions: Vec<(String, Option<u64>)>,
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
            revisions: Vec::new(),
        }
    }
}

/// How to undo one applied change.
enum Undo {
    Replace(SymbolId, String),
    Remove(SymbolId),
    Insert(FileId, usize, String),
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
    threads: usize,
    /// Increments on every committed change, including changes found on disk.
    pub snapshot: u64,
    /// The snapshot at which each definition's text last changed, by `module.name`.
    revisions: HashMap<String, u64>,
    def_hashes: HashMap<String, u64>,
    /// The snapshot at which each file last changed, by relative path.
    file_revisions: HashMap<String, u64>,
    file_hashes: HashMap<String, u64>,
    /// Size and modification time of each file when Rift last read or wrote it.
    disk: HashMap<String, (u64, SystemTime)>,
}

/// Every `.rift` file under `root`, skipping hidden directories and `target`.
fn scan(root: &Path) -> Result<Vec<(String, u64, SystemTime)>, String> {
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
            let meta = entry.metadata().map_err(|e| e.to_string())?;
            if meta.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rift") {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                out.push((rel, meta.len(), mtime));
            }
        }
    }
    out.sort();
    Ok(out)
}

impl Project {
    pub fn load(root: &Path, threads: usize) -> Result<Project, String> {
        let root = root
            .canonicalize()
            .map_err(|e| format!("cannot open {}: {e}", root.display()))?;
        let mut p = Project {
            ws: Workspace::build(Vec::new(), threads).0,
            root,
            threads,
            snapshot: 0,
            revisions: HashMap::new(),
            def_hashes: HashMap::new(),
            file_revisions: HashMap::new(),
            file_hashes: HashMap::new(),
            disk: HashMap::new(),
        };
        p.snapshot = p.last_journal_snapshot();
        p.reload()?;
        Ok(p)
    }

    fn journal_path(&self) -> PathBuf {
        self.root.join(".rift").join("journal.jsonl")
    }

    fn last_journal_snapshot(&self) -> u64 {
        let Ok(text) = fs::read_to_string(self.journal_path()) else {
            return 0;
        };
        text.lines()
            .rev()
            .find_map(|l| match json::parse(l).ok()?.get("snapshot") {
                Some(Json::Num(n)) => n.parse().ok(),
                _ => None,
            })
            .unwrap_or(0)
    }

    /// Rebuilds from disk. Definitions and files whose text changed get the current snapshot.
    fn reload(&mut self) -> Result<Vec<String>, String> {
        let scanned = scan(&self.root)?;
        let mut inputs = Vec::with_capacity(scanned.len());
        let mut disk = HashMap::new();
        for (rel, len, mtime) in &scanned {
            let text = fs::read_to_string(self.root.join(rel))
                .map_err(|e| format!("cannot read {rel}: {e}"))?;
            disk.insert(rel.clone(), (*len, *mtime));
            inputs.push((rel.clone(), text));
        }
        self.disk = disk;
        self.ws = Workspace::build(inputs, self.threads).0;
        let names = self.all_names();
        let changed_files = self.refresh_files(None);
        self.refresh_revisions(names);
        Ok(changed_files)
    }

    /// Picks up edits made outside Rift. Returns true when anything changed.
    pub fn sync(&mut self) -> Result<bool, String> {
        let scanned = scan(&self.root)?;
        let same = scanned.len() == self.disk.len()
            && scanned
                .iter()
                .all(|(rel, len, mtime)| self.disk.get(rel) == Some(&(*len, *mtime)));
        if same {
            return Ok(false);
        }
        let before: Vec<String> = self.all_names();
        self.snapshot += 1;
        let changed = self.reload()?;
        self.refresh_revisions(before);
        let entry = Json::Object(vec![
            ("snapshot".into(), Json::Num(self.snapshot.to_string())),
            ("time_ms".into(), Json::Num(now_ms().to_string())),
            ("author".into(), Json::Str("disk".into())),
            (
                "files".into(),
                Json::Array(changed.into_iter().map(Json::Str).collect()),
            ),
        ]);
        self.append_journal(&entry)?;
        Ok(true)
    }

    /// `module.name` of every live definition, in program order.
    fn all_names(&self) -> Vec<String> {
        (0..self.ws.headers.len() as SymbolId)
            .filter(|&id| self.ws.headers[id as usize].is_some() && !self.is_prelude(id))
            .map(|id| self.ws.qualified_name(id))
            .collect()
    }

    fn is_prelude(&self, id: SymbolId) -> bool {
        self.ws.headers[id as usize]
            .as_ref()
            .is_some_and(|h| Some(h.module) == self.ws.prelude)
    }

    /// Updates revisions for these names: a changed or new text gets the current snapshot,
    /// and a name that no longer exists is dropped.
    fn refresh_revisions(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            match self.resolve(&name) {
                Some(id) => {
                    let h = hash(self.ws.def_text(id));
                    if self.def_hashes.get(&name) != Some(&h) {
                        self.def_hashes.insert(name.clone(), h);
                        self.revisions.insert(name, self.snapshot);
                    }
                }
                None => {
                    self.def_hashes.remove(&name);
                    self.revisions.remove(&name);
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
            let path = self.ws.files[i as usize].path.clone();
            if path == PRELUDE_PATH {
                continue;
            }
            let h = hash(&self.ws.file_text(i));
            if self.file_hashes.get(&path) != Some(&h) {
                self.file_hashes.insert(path.clone(), h);
                self.file_revisions.insert(path.clone(), self.snapshot);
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

    pub fn errors(&self) -> Vec<Located> {
        self.ws
            .diagnostics()
            .into_iter()
            .filter(|d| d.at.file != PRELUDE_PATH)
            .collect()
    }

    fn append_journal(&self, entry: &Json) -> Result<(), String> {
        let path = self.journal_path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("cannot open the journal: {e}"))?;
        writeln!(f, "{entry}").map_err(|e| format!("cannot write the journal: {e}"))
    }

    /// Writes every file whose text differs from what is on disk.
    /// Writes the files in `only` (or every file) whose text differs from what is on disk.
    fn write_back(&mut self, only: Option<&[FileId]>) -> Result<(), String> {
        let all: Vec<FileId> = (0..self.ws.files.len() as FileId).collect();
        for &i in only.unwrap_or(&all) {
            let i = i as usize;
            let path = self.ws.files[i].path.clone();
            if path == PRELUDE_PATH {
                continue;
            }
            let text = self.ws.file_text(i as FileId);
            if self.file_hashes.get(&path) == Some(&hash(&text)) && self.disk.contains_key(&path) {
                continue;
            }
            let abs = self.root.join(&path);
            if let Some(dir) = abs.parent() {
                fs::create_dir_all(dir)
                    .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
            }
            // Write a temporary file and rename it, so a reader never sees half a file.
            let tmp = abs.with_extension(format!("rift.tmp-{}", std::process::id()));
            fs::write(&tmp, &text).map_err(|e| format!("cannot write {path}: {e}"))?;
            fs::rename(&tmp, &abs).map_err(|e| format!("cannot write {path}: {e}"))?;
            let meta = fs::metadata(&abs).map_err(|e| e.to_string())?;
            self.disk
                .insert(path, (meta.len(), meta.modified().unwrap_or(UNIX_EPOCH)));
        }
        Ok(())
    }

    /// Checks every revision a transaction names. Returns the conflicts.
    fn check_revisions(&self, ops: &[Op]) -> Vec<Conflict> {
        let mut out = Vec::new();
        for op in ops {
            let (target, expected, current, text) = match op {
                Op::Replace {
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

    /// Applies a transaction: every change or none.
    pub fn transact(&mut self, ops: Vec<Op>, opts: &TxOptions) -> Result<TxResult, String> {
        self.sync()?;
        if ops.is_empty() {
            return Ok(TxResult::rejected(
                self.snapshot,
                "the transaction has no changes".into(),
                Vec::new(),
            ));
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
            revisions: Vec::new(),
        };

        let refuse = if opts.dry_run {
            Some("dry run: the changes were checked and rolled back".to_string())
        } else if opts.reject_new_errors && !result.new_errors.is_empty() {
            Some(format!(
                "the transaction adds {} error(s); it was rolled back",
                result.new_errors.len()
            ))
        } else {
            None
        };
        if let Some(reason) = refuse {
            applied.roll_back(self);
            result.reason = Some(reason);
            return Ok(result);
        }

        self.snapshot += 1;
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
        self.write_back(files.as_deref())?;
        self.refresh_files(files.as_deref());
        result.committed = true;
        result.snapshot = self.snapshot;
        let entry = Json::Object(vec![
            ("snapshot".into(), Json::Num(self.snapshot.to_string())),
            ("time_ms".into(), Json::Num(now_ms().to_string())),
            ("author".into(), Json::Str(opts.author.clone())),
            (
                "ops".into(),
                Json::Array(ops.iter().map(Op::to_json).collect()),
            ),
            ("errors".into(), Json::Num(result.errors.to_string())),
        ]);
        self.append_journal(&entry)?;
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
                    .position(|f| f.module == Some(mid) && f.path != PRELUDE_PATH)
                    .ok_or(format!("module `{m}` has no file"))? as FileId
            }
            (None, None) => return Err("`add` needs `file`, `module`, or `after`".into()),
        };
        Ok((fid, self.ws.files[fid as usize].chunks.len()))
    }

    /// New texts for every definition that must change to rename `id`.
    fn rename_texts(
        &self,
        id: SymbolId,
        new_name: &str,
    ) -> Result<Vec<(SymbolId, String)>, String> {
        let header = self.ws.headers[id as usize]
            .as_ref()
            .ok_or("the definition has no name")?;
        let ok = match header.shape {
            Shape::Type(_) => is_upper_camel(new_name),
            Shape::Function => is_lower_snake(new_name),
        };
        if !ok {
            let style = if matches!(header.shape, Shape::Function) {
                "lower_snake_case"
            } else {
                "UpperCamelCase"
            };
            return Err(format!(
                "`{new_name}` is not a valid name here; use {style}"
            ));
        }
        let module = &self.ws.modules.names[header.module as usize];
        if self.ws.lookup(module, new_name).is_some() {
            return Err(format!("module `{module}` already has `{new_name}`"));
        }
        let mut spans: HashMap<SymbolId, Vec<Span>> = HashMap::new();
        for (holder, span) in self.ws.references_to(id) {
            spans.entry(holder).or_default().push(span);
        }
        let own = self.ws.defs[id as usize]
            .as_ref()
            .ok_or("the definition was removed")?;
        spans.entry(id).or_default().push(own.name_span);
        let mut out = Vec::new();
        for (holder, mut list) in spans {
            list.sort_by_key(|s| std::cmp::Reverse(s.start));
            list.dedup();
            let mut text = self.ws.def_text(holder).to_string();
            for s in list {
                text.replace_range(s.start as usize..s.end as usize, new_name);
            }
            out.push((holder, text));
        }
        Ok(out)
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
        Ok(id)
    }

    fn apply_incremental(&mut self, ops: &[Op]) -> Result<Applied, String> {
        let mut undo = Vec::new();
        let mut touched = Touched::default();
        for op in ops {
            let step = self.apply_one(op, &mut undo, &mut touched);
            if let Err(e) = step {
                Applied::Incremental { undo, touched }.roll_back(self);
                return Err(e);
            }
        }
        touched.files.sort_unstable();
        touched.files.dedup();
        Ok(Applied::Incremental { undo, touched })
    }

    /// Notes a definition's name and file, before and after a change.
    fn touch(&self, id: SymbolId, touched: &mut Touched) {
        if self.ws.headers[id as usize].is_some() {
            touched.names.push(self.ws.qualified_name(id));
        }
        if let Some((file, _)) = self.ws.position_in_file(id) {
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
                self.replace_touching(id, ensure_newline(text), undo, touched);
            }
            Op::Add {
                file,
                module,
                after,
                text,
            } => {
                let (fid, pos) = self.target_file(file, module, after)?;
                let (id, _) = self.ws.insert_def(fid, pos, separated(text));
                undo.push(Undo::Remove(id));
                self.touch(id, touched);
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
                undo.push(Undo::Insert(fid, pos, old));
            }
            Op::Rename {
                symbol, new_name, ..
            } => {
                let id = self.symbol_id(symbol)?;
                for (holder, text) in self.rename_texts(id, new_name)? {
                    self.replace_touching(holder, text, undo, touched);
                }
            }
            Op::WriteFile { .. } => unreachable!("handled by apply_by_rebuild"),
        }
        Ok(())
    }

    /// Applies a transaction that rewrites whole files by building a new workspace
    /// from the resulting texts. Slower than incremental edits, but it can change
    /// `module` and `import` lines and create files.
    fn apply_by_rebuild(&mut self, ops: &[Op]) -> Result<Applied, String> {
        // Each file as its preamble plus (symbol, text) chunks; rewritten chunks have no symbol.
        let mut files: Vec<DraftFile> = self
            .ws
            .files
            .iter()
            .filter(|f| f.path != PRELUDE_PATH)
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
                    match op {
                        Op::Replace { text, .. } => files[fi].2[pos].1 = ensure_newline(text),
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
                    let (fid, pos) = self.target_file(file, module, after)?;
                    let path = &self.ws.files[fid as usize].path;
                    let entry = files
                        .iter_mut()
                        .find(|(p, _, _)| p == path)
                        .ok_or(format!("`{path}` is rewritten by this transaction"))?;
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
                    entry.2.insert(at, (None, separated(text)));
                }
                Op::Rename { .. } => {
                    return Err(
                        "`rename` cannot be combined with `write_file` in one transaction".into(),
                    );
                }
                Op::WriteFile { file, text, .. } => {
                    if !file.ends_with(".rift")
                        || file.starts_with('/')
                        || file.split('/').any(|p| p == ".." || p.starts_with('.'))
                    {
                        return Err(format!(
                            "`{file}` must be a relative path to a .rift file inside the project"
                        ));
                    }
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
        let inputs: Vec<(String, String)> = files
            .into_iter()
            .map(|(path, preamble, chunks)| {
                let mut text = preamble;
                for (_, c) in chunks {
                    text.push_str(&c);
                }
                (path, text)
            })
            .collect();
        let new_ws = Workspace::build(inputs, self.threads).0;
        let old_ws = std::mem::replace(&mut self.ws, new_ws);
        Ok(Applied::Rebuilt(Box::new(old_ws)))
    }

    /// Turns the edits of a repair into a transaction. Edits inside a definition become
    /// a `replace`; an edit to `module` or `import` lines rewrites the file.
    pub fn repair_ops(&self, edits: &[LocatedEdit]) -> Result<Vec<Op>, String> {
        let mut by_file: HashMap<&str, Vec<&LocatedEdit>> = HashMap::new();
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
            Some(DefKind::Function(f)) => f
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

/// Definition text ends with a newline so the next definition starts at column 0.
fn ensure_newline(text: &str) -> String {
    let mut t = text.to_string();
    if !t.ends_with('\n') {
        t.push('\n');
    }
    t
}

/// A new definition ends with a blank line, like the others.
fn separated(text: &str) -> String {
    let mut t = text.trim_end().to_string();
    t.push_str("\n\n");
    t
}

/// A file during a rebuild: its path, its preamble, and its definitions. A definition
/// rewritten by the transaction has no symbol yet.
type DraftFile = (String, String, Vec<(Option<SymbolId>, String)>);

/// The names and files an incremental transaction changed.
#[derive(Default)]
struct Touched {
    names: Vec<String>,
    files: Vec<FileId>,
}

enum Applied {
    Incremental {
        undo: Vec<Undo>,
        touched: Touched,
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
                        Undo::Insert(file, pos, text) => {
                            p.ws.insert_def(file, pos, text);
                        }
                    }
                }
            }
            Applied::Rebuilt(old) => p.ws = *old,
        }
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
}
