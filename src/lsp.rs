//! Language Server Protocol requests for a single Rift project.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::ast::DefKind;
use crate::check::SymbolId;
use crate::json::{self, Json};
use crate::parser::split_file;
use crate::span::Span;
use crate::store::{FileId, Located, Location, Workspace};

fn obj<const N: usize>(fields: [(&str, Json); N]) -> Json {
    Json::Object(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}
fn s(value: &str) -> Json {
    Json::Str(value.into())
}
fn num(value: impl ToString) -> Json {
    Json::Num(value.to_string())
}
fn string<'a>(j: &'a Json, key: &str) -> Option<&'a str> {
    match j.get(key)? {
        Json::Str(v) => Some(v),
        _ => None,
    }
}
fn number<T: std::str::FromStr>(j: &Json, key: &str) -> Option<T> {
    match j.get(key)? {
        Json::Num(n) => n.parse().ok(),
        _ => None,
    }
}
fn range(start: Json, end: Json) -> Json {
    obj([("start", start), ("end", end)])
}
fn position(line: usize, character: usize) -> Json {
    obj([("line", num(line)), ("character", num(character))])
}

struct Document {
    text: String,
    starts: Vec<usize>,
}
impl Document {
    fn new(text: String) -> Self {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { text, starts }
    }
    fn line(&self, line: usize) -> Option<&str> {
        let start = *self.starts.get(line)?;
        let end = self.starts.get(line + 1).map_or(self.text.len(), |i| i - 1);
        let text = &self.text[start..end];
        Some(text.strip_suffix('\r').unwrap_or(text))
    }
    fn position(&self, offset: usize) -> Json {
        let line = self.starts.partition_point(|&i| i <= offset) - 1;
        let start = self.starts[line];
        let end = offset.min(start + self.line(line).unwrap().len());
        position(line, self.text[start..end].encode_utf16().count())
    }
    fn offset(&self, pos: &Json) -> Option<usize> {
        let line = number(pos, "line")?;
        let mut left: usize = number(pos, "character")?;
        let text = self.line(line)?;
        for (byte, ch) in text.char_indices() {
            if left == 0 {
                return Some(self.starts[line] + byte);
            }
            left = left.checked_sub(ch.len_utf16())?;
        }
        Some(self.starts[line] + text.len())
    }
    fn range(&self, base: usize, span: Span) -> Json {
        range(
            self.position(base + span.start as usize),
            self.position(base + span.end as usize),
        )
    }
    // The checker counts Unicode scalar values from one.
    fn located_offset(&self, line: u32, col: u32) -> usize {
        let line = line as usize - 1;
        let Some(text) = self.line(line) else {
            return self.text.len();
        };
        self.starts[line]
            + text
                .char_indices()
                .nth(col as usize - 1)
                .map_or(text.len(), |(i, _)| i)
    }
    fn located(&self, at: &Location) -> (usize, usize) {
        (
            self.located_offset(at.line, at.col),
            self.located_offset(at.end_line, at.end_col),
        )
    }
    fn located_range(&self, at: &Location) -> Json {
        let (a, b) = self.located(at);
        range(self.position(a), self.position(b))
    }
}

fn file_uri(path: &Path) -> String {
    let path = path
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    let mut out = String::from("file://");
    if !path.starts_with('/') {
        out.push('/');
    }
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~:".contains(&byte) {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(out, "%{byte:02X}").unwrap();
        }
    }
    out
}
fn uri_path(uri: &str) -> Option<PathBuf> {
    let raw = uri.strip_prefix("file://")?;
    let raw = raw
        .strip_prefix("localhost/")
        .or_else(|| raw.strip_prefix('/'))?;
    if raw.contains(['?', '#']) {
        return None;
    }
    let mut path = if cfg!(windows) {
        Vec::new()
    } else {
        vec![b'/']
    };
    let mut bytes = raw.bytes();
    while let Some(b) = bytes.next() {
        path.push(if b == b'%' {
            let hi = (bytes.next()? as char).to_digit(16)?;
            let lo = (bytes.next()? as char).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            b
        });
    }
    Some(PathBuf::from(String::from_utf8(path).ok()?))
}

struct Open {
    uri: String,
    version: i32,
}
struct Server {
    root: PathBuf,
    ws: Workspace,
    docs: BTreeMap<String, Document>,
    open: BTreeMap<String, Open>,
    diagnostics: BTreeMap<String, Vec<Located>>,
}

impl Server {
    fn path(&self, uri: &str) -> Option<String> {
        let path = uri_path(uri)?;
        let relative = path
            .strip_prefix(&self.root)
            .ok()
            .map(Path::to_path_buf)
            .or_else(|| {
                let parent = path.parent()?.canonicalize().ok()?;
                Some(
                    parent
                        .strip_prefix(self.root.canonicalize().ok()?)
                        .ok()?
                        .join(path.file_name()?),
                )
            })?;
        if !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
            || relative.extension()? != "rift"
        {
            return None;
        }
        Some(relative.to_str()?.replace(std::path::MAIN_SEPARATOR, "/"))
    }
    fn uri(&self, path: &str) -> String {
        self.open
            .get(path)
            .map_or_else(|| file_uri(&self.root.join(path)), |d| d.uri.clone())
    }
    fn update(&mut self, path: &str, text: Option<String>) {
        if self.docs.get(path).map(|d| &d.text) == text.as_ref() {
            return;
        }
        if let Some(text) = text {
            let split = split_file(&text);
            if self.docs.contains_key(path)
                && let Some(file) = self.ws.file_id(path)
                && !self.ws.is_builtin_file(file)
                && self.ws.files[file as usize].preamble_text == text[split.preamble]
            {
                // Keep both unchanged ends, including their symbol IDs.
                let ids = self.ws.files[file as usize].chunks.clone();
                let parts: Vec<_> = split.defs.into_iter().map(|r| &text[r]).collect();
                let prefix = ids
                    .iter()
                    .zip(&parts)
                    .take_while(|(id, p)| self.ws.def_text(**id) == **p)
                    .count();
                let suffix = ids[prefix..]
                    .iter()
                    .rev()
                    .zip(parts[prefix..].iter().rev())
                    .take_while(|(id, p)| self.ws.def_text(**id) == **p)
                    .count();
                let old = &ids[prefix..ids.len() - suffix];
                let new = &parts[prefix..parts.len() - suffix];
                for (&id, &part) in old.iter().zip(new) {
                    if self.ws.def_text(id) != part {
                        self.ws.replace_def(id, part.into());
                    }
                }
                for &id in old.iter().skip(new.len()) {
                    self.ws.remove_def(id);
                }
                for (i, &part) in new.iter().enumerate().skip(old.len()) {
                    self.ws.insert_def(file, prefix + i, part.into());
                }
                self.docs.insert(path.into(), Document::new(text));
                return;
            }
            self.docs.insert(path.into(), Document::new(text));
        } else {
            self.docs.remove(path);
        }
        // A file or preamble change can change the workspace module table.
        self.ws = Workspace::build(
            self.docs
                .iter()
                .map(|(p, d)| (p.clone(), d.text.clone()))
                .collect(),
            1,
        )
        .0;
    }
    fn collect_diagnostics(ws: &Workspace) -> BTreeMap<String, Vec<Located>> {
        let mut current = BTreeMap::<String, Vec<Located>>::new();
        for d in ws.diagnostics() {
            if d.file_kind == crate::store::FileKind::User {
                current.entry(d.at.file.clone()).or_default().push(d);
            }
        }
        current
    }

    fn publish(&mut self, changed: &str, uri: &str, out: &mut impl Write) -> io::Result<()> {
        let current = Self::collect_diagnostics(&self.ws);
        let paths: BTreeSet<_> = current
            .keys()
            .chain(self.diagnostics.keys())
            .map(String::as_str)
            .chain([changed])
            .collect();
        for path in paths {
            if path != changed && current.get(path) == self.diagnostics.get(path) {
                continue;
            }
            let items = current
                .get(path)
                .into_iter()
                .flatten()
                .map(|d| {
                    obj([
                        ("range", self.docs[path].located_range(&d.at)),
                        ("source", s("rift")),
                        ("code", s(d.code)),
                        ("message", s(&d.message)),
                        (
                            "severity",
                            num(if crate::diag::is_lint(d.code) { 2 } else { 1 }),
                        ),
                    ])
                })
                .collect();
            let mut params = vec![
                (
                    "uri".into(),
                    Json::Str(if path == changed {
                        uri.to_owned()
                    } else {
                        self.uri(path)
                    }),
                ),
                ("diagnostics".into(), Json::Array(items)),
            ];
            if let Some(open) = self.open.get(path) {
                params.push(("version".into(), num(open.version)));
            }
            send(
                out,
                obj([
                    ("jsonrpc", s("2.0")),
                    ("method", s("textDocument/publishDiagnostics")),
                    ("params", Json::Object(params)),
                ]),
            )?;
        }
        self.diagnostics = current;
        Ok(())
    }
    fn notify(&mut self, method: &str, params: &Json, out: &mut impl Write) -> io::Result<()> {
        let Some(doc) = params.get("textDocument") else {
            return Ok(());
        };
        let Some(uri) = string(doc, "uri") else {
            return Ok(());
        };
        let Some(path) = self.path(uri) else {
            return Ok(());
        };
        match method {
            "textDocument/didOpen" => {
                let (Some(text), Some(version)) = (string(doc, "text"), number(doc, "version"))
                else {
                    return Ok(());
                };
                self.open.insert(
                    path.clone(),
                    Open {
                        uri: uri.into(),
                        version,
                    },
                );
                self.update(&path, Some(text.into()));
            }
            "textDocument/didChange" => {
                let (Some(open), Some(version), Some(Json::Array(changes))) = (
                    self.open.get_mut(&path),
                    number(doc, "version"),
                    params.get("contentChanges"),
                ) else {
                    return Ok(());
                };
                if version <= open.version
                    || changes
                        .iter()
                        .any(|c| c.get("range").is_some() || string(c, "text").is_none())
                {
                    return Ok(());
                }
                let Some(text) = changes.last().and_then(|c| string(c, "text")) else {
                    return Ok(());
                };
                open.version = version;
                self.update(&path, Some(text.into()));
            }
            "textDocument/didSave" if self.open.contains_key(&path) => {
                if let Some(text) = string(params, "text") {
                    self.update(&path, Some(text.into()));
                }
            }
            "textDocument/didClose" if self.open.contains_key(&path) => {
                let disk = match crate::project::safe_join(&self.root, &path, true)
                    .map_err(io::Error::other)
                    .and_then(std::fs::read_to_string)
                {
                    Ok(text) => Some(text),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    Err(e) => {
                        let params = obj([
                            ("type", num(2)),
                            ("message", s(&format!("Cannot read {path}: {e}"))),
                        ]);
                        send(
                            out,
                            obj([
                                ("jsonrpc", s("2.0")),
                                ("method", s("window/logMessage")),
                                ("params", params),
                            ]),
                        )?;
                        None
                    }
                };
                self.open.remove(&path);
                self.update(&path, disk);
            }
            _ => return Ok(()),
        }
        self.publish(&path, uri, out)
    }

    fn chunks(&self, file: FileId) -> impl Iterator<Item = (usize, SymbolId)> + '_ {
        let f = &self.ws.files[file as usize];
        f.chunks.iter().scan(f.preamble_text.len(), |offset, &id| {
            let base = *offset;
            *offset += self.ws.def_text(id).len();
            Some((base, id))
        })
    }
    fn symbol_info(&self, file: FileId, byte: usize, hover: bool) -> Option<Json> {
        let (base, id) = self
            .chunks(file)
            .find(|(base, id)| byte < base + self.ws.def_text(*id).len())?;
        let offset = byte.checked_sub(base)? as u32;
        let contains = |span: Span| span.start <= offset && offset < span.end;
        let entry = self.ws.defs[id as usize].as_ref()?;
        let target = entry
            .iface_refs
            .iter()
            .chain(&entry.body_refs)
            .find(|(span, _)| contains(*span))
            .map(|(_, id)| *id)
            .or_else(|| contains(entry.name_span).then_some(id));
        if let Some(target) = target {
            let def = self.ws.defs[target as usize].as_ref()?;
            let parsed = def.parsed.as_ref()?;
            if hover {
                let end = match &parsed.kind {
                    DefKind::Function(f) | DefKind::Law(f) => {
                        f.body.as_ref().map(|b| b.span.start as usize)
                    }
                    _ => None,
                }
                .unwrap_or(def.text.len());
                return Some(hover_text(def.text[..end].trim()));
            }
            let path = &self.ws.files[def.file as usize].path;
            let doc = self.docs.get(path)?;
            let (base, _) = self.chunks(def.file).find(|(_, id)| *id == target)?;
            return Some(obj([
                ("uri", s(&self.uri(path))),
                ("range", doc.range(base, def.name_span)),
            ]));
        }
        if !hover {
            return None;
        }
        let parsed = entry.parsed.as_ref()?;
        let (DefKind::Function(f) | DefKind::Law(f)) = &parsed.kind else {
            return None;
        };
        if let Some((_, ty)) = f.params.iter().find(|(name, _)| contains(name.span)) {
            return Some(hover_text(
                &entry.text[ty.span.start as usize..ty.span.end as usize],
            ));
        }
        let (i, _) = f
            .exprs
            .iter()
            .enumerate()
            .filter(|(_, e)| contains(e.span))
            .min_by_key(|(_, e)| e.span.end - e.span.start)?;
        let ty = entry.ann.as_ref()?.tys.get(i)?;
        let module = self.ws.files[file as usize].module?;
        Some(hover_text(&self.ws.type_source(ty, module)))
    }
    fn actions(&self, path: &str, start: usize, end: usize) -> Json {
        let doc = &self.docs[path];
        let mut actions = Vec::new();
        for d in self.diagnostics.get(path).into_iter().flatten() {
            let (a, b) = doc.located(&d.at);
            // A cursor or an empty diagnostic can select its exact start.
            let overlaps = start == a || (start < b && a < end);
            if !overlaps {
                continue;
            }
            for r in &d.repairs {
                let mut changes = BTreeMap::<String, Vec<Json>>::new();
                for edit in &r.edits {
                    changes
                        .entry(self.uri(&edit.at.file))
                        .or_default()
                        .push(obj([
                            ("range", self.docs[&edit.at.file].located_range(&edit.at)),
                            ("newText", s(&edit.text)),
                        ]));
                }
                let changes = Json::Object(
                    changes
                        .into_iter()
                        .map(|(uri, v)| (uri, Json::Array(v)))
                        .collect(),
                );
                actions.push(obj([
                    ("title", s(&r.title)),
                    ("kind", s("quickfix")),
                    ("edit", obj([("changes", changes)])),
                ]));
            }
        }
        Json::Array(actions)
    }
    fn request(&self, method: &str, params: &Json) -> Result<Json, (i32, &'static str)> {
        const INVALID: (i32, &str) = (-32602, "Invalid document or position");
        if !matches!(
            method,
            "textDocument/hover"
                | "textDocument/definition"
                | "textDocument/documentSymbol"
                | "textDocument/formatting"
                | "textDocument/codeAction"
        ) {
            return Err((-32601, "Method not found"));
        }
        let uri = params
            .get("textDocument")
            .and_then(|d| string(d, "uri"))
            .ok_or(INVALID)?;
        let path = self.path(uri).ok_or(INVALID)?;
        let file = self.ws.file_id(&path).ok_or(INVALID)?;
        let doc = &self.docs[&path];
        match method {
            "textDocument/hover" | "textDocument/definition" => {
                let byte = params
                    .get("position")
                    .and_then(|p| doc.offset(p))
                    .ok_or(INVALID)?;
                Ok(self
                    .symbol_info(file, byte, method == "textDocument/hover")
                    .unwrap_or(Json::Null))
            }
            "textDocument/formatting" => {
                let formatted = crate::format::format_file(&doc.text);
                let edits = (formatted != doc.text).then(|| {
                    obj([
                        ("range", range(position(0, 0), doc.position(doc.text.len()))),
                        ("newText", Json::Str(formatted)),
                    ])
                });
                Ok(Json::Array(edits.into_iter().collect()))
            }
            "textDocument/documentSymbol" => Ok(Json::Array(
                self.chunks(file)
                    .filter_map(|(base, id)| {
                        let def = self.ws.defs[id as usize].as_ref()?;
                        let parsed = def.parsed.as_ref()?;
                        let kind = match parsed.kind {
                            DefKind::Function(_) | DefKind::Law(_) => 12,
                            DefKind::Union { .. } => 10,
                            DefKind::Record { .. } => 23,
                            DefKind::Nominal { .. } => 5,
                        };
                        Some(obj([
                            ("name", s(&parsed.name.text)),
                            ("kind", num(kind)),
                            (
                                "range",
                                range(
                                    doc.position(base),
                                    doc.position(base + def.text.trim_end().len()),
                                ),
                            ),
                            ("selectionRange", doc.range(base, def.name_span)),
                        ]))
                    })
                    .collect(),
            )),
            _ => {
                let r = params.get("range").ok_or(INVALID)?;
                let start = r.get("start").and_then(|p| doc.offset(p)).ok_or(INVALID)?;
                let end = r.get("end").and_then(|p| doc.offset(p)).ok_or(INVALID)?;
                if start > end {
                    return Err(INVALID);
                }
                if let Some(Json::Array(kinds)) = params.get("context").and_then(|c| c.get("only"))
                    && !kinds.iter().any(
                        |k| matches!(k, Json::Str(kind) if kind == "quickfix" || kind.is_empty()),
                    )
                {
                    return Ok(Json::Array(Vec::new()));
                }
                Ok(self.actions(&path, start, end))
            }
        }
    }
}
fn hover_text(value: &str) -> Json {
    obj([(
        "contents",
        obj([("kind", s("plaintext")), ("value", s(value))]),
    )])
}

fn capabilities() -> Json {
    obj([(
        "capabilities",
        obj([
            ("positionEncoding", s("utf-16")),
            (
                "textDocumentSync",
                obj([
                    ("openClose", Json::Bool(true)),
                    ("change", num(1)),
                    ("save", obj([("includeText", Json::Bool(true))])),
                ]),
            ),
            ("hoverProvider", Json::Bool(true)),
            ("definitionProvider", Json::Bool(true)),
            ("codeActionProvider", Json::Bool(true)),
            ("documentFormattingProvider", Json::Bool(true)),
            ("documentSymbolProvider", Json::Bool(true)),
        ]),
    )])
}
fn send(out: &mut impl Write, msg: Json) -> io::Result<()> {
    let text = msg.to_string();
    write!(out, "Content-Length: {}\r\n\r\n{text}", text.len())?;
    out.flush()
}
fn frame(reader: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid LSP header");
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if line.trim_end_matches(['\r', '\n']).is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').ok_or_else(invalid)?;
        if key.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() {
                return Err(invalid());
            }
            length = Some(value.trim().parse::<u64>().map_err(|_| invalid())?);
        }
    }
    let length = length.ok_or_else(invalid)?;
    let mut bytes = Vec::new();
    reader.take(length).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != length {
        return Ok(None);
    }
    Ok(Some(bytes))
}

fn reply(out: &mut impl Write, id: Json, result: Result<Json, (i32, &str)>) -> io::Result<()> {
    let field = match result {
        Ok(v) => ("result", v),
        Err((code, msg)) => ("error", obj([("code", num(code)), ("message", s(msg))])),
    };
    send(out, obj([("jsonrpc", s("2.0")), ("id", id), field]))
}

/// Serve one editor session. Source paths are relative to the project directory.
/// Return false if the client sends exit before shutdown.
pub fn serve_io(
    root: &Path,
    sources: Vec<(String, String)>,
    input: impl Read,
    mut output: impl Write,
) -> io::Result<bool> {
    let ws = Workspace::build(sources.clone(), 1).0;
    let mut server = Server {
        root: std::path::absolute(root)?,
        diagnostics: Server::collect_diagnostics(&ws),
        ws,
        docs: sources
            .into_iter()
            .map(|(p, t)| (p, Document::new(t)))
            .collect(),
        open: BTreeMap::new(),
    };
    let mut reader = BufReader::new(input);
    let mut initialized = false;
    let mut shutdown = false;
    while let Some(bytes) = frame(&mut reader)? {
        let Some(msg) = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|t| json::parse(t).ok())
        else {
            reply(&mut output, Json::Null, Err((-32700, "Parse error")))?;
            continue;
        };
        let id = msg.get("id");
        let method = string(&msg, "method");
        if string(&msg, "jsonrpc") != Some("2.0")
            || method.is_none()
            || !matches!(id, None | Some(Json::Num(_) | Json::Str(_) | Json::Null))
        {
            reply(&mut output, Json::Null, Err((-32600, "Invalid request")))?;
            continue;
        }
        let method = method.unwrap();
        let params = msg.get("params").unwrap_or(&Json::Null);
        if let Some(id) = id {
            let result = match method {
                _ if shutdown => Err((-32600, "Server has shut down")),
                "initialize" if !initialized => {
                    initialized = true;
                    Ok(capabilities())
                }
                _ if !initialized => Err((-32002, "Server not initialized")),
                "initialize" => Err((-32600, "Server already initialized")),
                "shutdown" => {
                    shutdown = true;
                    Ok(Json::Null)
                }
                _ => server.request(method, params),
            };
            reply(&mut output, id.clone(), result)?;
        } else if method == "exit" {
            return Ok(shutdown);
        } else if initialized && !shutdown {
            server.notify(method, params, &mut output)?;
        }
    }
    Ok(true)
}
