//! Project scaffolding for `rift new <dir> [--template basic|web|fullstack|worker|ui]`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::json;
use crate::law_lock::LawLock;
use crate::pkg;
use crate::project::Policy;
use crate::store::Workspace;

/// Project starter template selected by `rift new --template`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Template {
    Basic,
    Web,
    Fullstack,
    Worker,
    Ui,
}

impl Template {
    /// Parses a template name (`basic`, `web`, `fullstack`, `worker`, or `ui`).
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "basic" => Ok(Self::Basic),
            "web" => Ok(Self::Web),
            "fullstack" => Ok(Self::Fullstack),
            "worker" => Ok(Self::Worker),
            "ui" => Ok(Self::Ui),
            other => Err(format!(
                "unknown template `{other}` (expected `basic`, `web`, `fullstack`, `worker`, or `ui`)"
            )),
        }
    }

    /// Canonical CLI name for this template.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Basic => "basic",
            Self::Web => "web",
            Self::Fullstack => "fullstack",
            Self::Worker => "worker",
            Self::Ui => "ui",
        }
    }
}

/// Summary of a completed scaffold operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScaffoldReport {
    pub dir: PathBuf,
    pub name: String,
    pub template: Template,
    pub files: Vec<String>,
}

impl ScaffoldReport {
    /// Formats the report as a compact JSON object (`{"dir":...,"template":...,"files":[...]}`).
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        let mut first = true;
        json::key(&mut out, &mut first, "dir");
        json::string(&mut out, &self.dir.to_string_lossy());
        json::key(&mut out, &mut first, "template");
        json::string(&mut out, self.template.as_str());
        json::key(&mut out, &mut first, "files");
        out.push('[');
        for (idx, file) in self.files.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            json::string(&mut out, file);
        }
        out.push_str("]}");
        out
    }
}

/// Creates a new Rift project in `dir` from `template`.
///
/// Refuses existing non-empty directories and non-directory paths.
pub fn create(
    dir: &Path,
    template: Template,
    name: Option<&str>,
) -> Result<ScaffoldReport, String> {
    if dir.as_os_str().is_empty() {
        return Err("target directory cannot be empty".into());
    }
    let pkg_name = resolve_package_name(dir, name)?;
    prepare_empty_dir(dir)?;

    let mut files = Vec::new();
    match template {
        Template::Basic => scaffold_basic(dir, &pkg_name, &mut files)?,
        Template::Web => scaffold_web(dir, &pkg_name, &mut files)?,
        Template::Fullstack => scaffold_fullstack(dir, &pkg_name, &mut files)?,
        Template::Worker => scaffold_worker(dir, &pkg_name, &mut files)?,
        Template::Ui => scaffold_ui(dir, &pkg_name, &mut files)?,
    }

    Ok(ScaffoldReport {
        dir: dir.to_path_buf(),
        name: pkg_name,
        template,
        files,
    })
}

fn resolve_package_name(dir: &Path, explicit: Option<&str>) -> Result<String, String> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("package name cannot be empty".into());
        }
        if trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.bytes().any(|b| b.is_ascii_control())
        {
            return Err(format!("invalid package name `{trimmed}`"));
        }
        return Ok(trimmed.to_string());
    }
    let inferred = dir
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .map(str::to_string)
        .or_else(|| {
            dir.canonicalize()
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "app".to_string());
    Ok(inferred)
}

fn prepare_empty_dir(dir: &Path) -> Result<(), String> {
    if dir.exists() {
        if !dir.is_dir() {
            return Err(format!("`{}` exists and is not a directory", dir.display()));
        }
        let mut entries = fs::read_dir(dir)
            .map_err(|e| format!("cannot read target directory `{}`: {e}", dir.display()))?;
        if entries.next().is_some() {
            return Err(format!("target directory `{}` is not empty", dir.display()));
        }
        return Ok(());
    }
    fs::create_dir_all(dir)
        .map_err(|e| format!("cannot create target directory `{}`: {e}", dir.display()))
}

fn write_rel(root: &Path, rel: &str, content: &str, files: &mut Vec<String>) -> Result<(), String> {
    let mut path = root.to_path_buf();
    for part in rel.split('/') {
        path.push(part);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create `{}`: {e}", parent.display()))?;
    }
    fs::write(&path, content).map_err(|e| format!("cannot write `{}`: {e}", path.display()))?;
    files.push(rel.to_string());
    Ok(())
}

fn starter_policy() -> Policy {
    Policy {
        lock_laws: true,
        block_failed_laws: true,
        block_unproved_laws: false,
        block_open_stops: false,
        allow_run_process: false,
        allow_run_ffi: false,
    }
}

/// Records the laws of the project at `dir`, whose files are all written, for
/// `lock_laws`. `prefix` is its path in the scaffolded directory, as `files` has it.
fn lock_starter_laws(dir: &Path, prefix: &str, files: &mut Vec<String>) -> Result<(), String> {
    let mut sources = Vec::new();
    for rel in files.iter().filter_map(|f| f.strip_prefix(prefix)) {
        if rel.ends_with(".rift") {
            let path = dir.join(rel);
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
            sources.push((rel.to_string(), text));
        }
    }
    let (ws, _) = Workspace::build(sources, 1);
    LawLock::of(&ws).save(dir)?;
    files.push(format!("{prefix}.rift/laws.json"));
    Ok(())
}

fn scaffold_basic(dir: &Path, pkg_name: &str, files: &mut Vec<String>) -> Result<(), String> {
    pkg::init(dir, Some(pkg_name))?;
    files.push("rift.json".into());

    starter_policy().save(dir)?;
    files.push(".rift/policy.json".into());

    write_rel(dir, "main.rift", BASIC_MAIN_RIFT, files)?;
    lock_starter_laws(dir, "", files)?;
    Ok(())
}

fn scaffold_web(dir: &Path, pkg_name: &str, files: &mut Vec<String>) -> Result<(), String> {
    pkg::init(dir, Some(pkg_name))?;
    files.push("rift.json".into());

    starter_policy().save(dir)?;
    files.push(".rift/policy.json".into());

    write_rel(dir, "app.rift", WEB_APP_RIFT, files)?;
    write_rel(dir, "README.md", &web_readme(pkg_name), files)?;
    lock_starter_laws(dir, "", files)?;
    Ok(())
}

fn scaffold_fullstack(dir: &Path, pkg_name: &str, files: &mut Vec<String>) -> Result<(), String> {
    let server_dir = dir.join("server");
    fs::create_dir_all(&server_dir)
        .map_err(|e| format!("cannot create `{}`: {e}", server_dir.display()))?;

    pkg::init(&server_dir, Some(pkg_name))?;
    files.push("server/rift.json".into());

    starter_policy().save(&server_dir)?;
    files.push("server/.rift/policy.json".into());

    write_rel(dir, "server/validate.rift", FULLSTACK_VALIDATE_RIFT, files)?;
    write_rel(dir, "server/app.rift", FULLSTACK_APP_RIFT, files)?;
    write_rel(
        dir,
        "web/package.json",
        &fullstack_package_json(pkg_name),
        files,
    )?;
    write_rel(dir, "web/tsconfig.json", FULLSTACK_TSCONFIG_JSON, files)?;
    write_rel(dir, "web/src/App.tsx", FULLSTACK_APP_TSX, files)?;
    write_rel(dir, "README.md", &fullstack_readme(pkg_name), files)?;
    lock_starter_laws(&server_dir, "server/", files)?;
    Ok(())
}

fn scaffold_worker(dir: &Path, pkg_name: &str, files: &mut Vec<String>) -> Result<(), String> {
    pkg::init(dir, Some(pkg_name))?;
    files.push("rift.json".into());

    starter_policy().save(dir)?;
    files.push(".rift/policy.json".into());

    write_rel(dir, "main.rift", WORKER_MAIN_RIFT, files)?;
    lock_starter_laws(dir, "", files)?;
    Ok(())
}

fn scaffold_ui(dir: &Path, pkg_name: &str, files: &mut Vec<String>) -> Result<(), String> {
    pkg::init(dir, Some(pkg_name))?;
    files.push("rift.json".into());

    starter_policy().save(dir)?;
    files.push(".rift/policy.json".into());

    write_rel(dir, "main.rift", UI_MAIN_RIFT, files)?;
    lock_starter_laws(dir, "", files)?;
    Ok(())
}

const BASIC_MAIN_RIFT: &str = r#"module main

type Counter = record {
  label: Text
  value: I64
  limit: I64
}

function clamp_value(value: I64, limit: I64) -> I64
ensures result >= 0
ensures limit < 0 || result <= limit
example clamp_value(3, 10) == 3
example clamp_value(15, 10) == 10
example clamp_value(-2, 10) == 0
{
  if value < 0 || limit < 0 { return 0 }
  if value > limit { return limit }
  return value
}

function set_counter(c: Counter, next: I64) -> Counter
example set_counter(Counter { label: "requests", value: 0, limit: 10 }, 3).value == 3
example set_counter(Counter { label: "requests", value: 0, limit: 10 }, 25).value == 10
{
  return Counter { ..c, value: clamp_value(next, c.limit) }
}

law clamp_value_within_limit(value: I64, limit: I64)
requires limit >= 0
{
  const clamped = clamp_value(value, limit)
  return clamped >= 0 && clamped <= limit
}

function main() -> Result<Unit, Text>
effects { io }
{
  const counter = Counter { label: "requests", value: 0, limit: 10 }
  const updated = set_counter(counter, 3)
  print(updated.label + ": " + text_of_int(updated.value))
  return Ok(())
}
"#;

const WEB_APP_RIFT: &str = r#"module app
import web_auth
import web_db
import web_http
import web_migrate
import web_sqlite

type Item = record {
  id: I64
  title: Text
}

function migrations() -> List<web_migrate.Migration> {
  return [
    web_migrate.migration(
      1,
      "create_items",
      "CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, tenant TEXT NOT NULL, title TEXT NOT NULL)"
    ),
    web_migrate.migration(
      2,
      "index_items_by_tenant",
      "CREATE INDEX IF NOT EXISTS items_by_tenant ON items(tenant, id)"
    )
  ]
}

function setting(name: Text, fallback: Text) -> Text
effects { env }
{
  return match env_get(name) { Some(v) => v None => fallback }
}

function item_of_row(row: web_db.Row) -> Result<Item, web_db.DbError> {
  return Ok(Item {
    id: web_db.row_int(row, "id")?,
    title: web_db.row_text(row, "title")?
  })
}

function item_json(item: Item) -> Json {
  var fields = map_set<Text, Json>(map_empty<Text, Json>(), "id", Json.Int(item.id))
  fields = map_set<Text, Json>(fields, "title", Json.Text(item.title))
  return Json.Object(fields)
}

function authorize(req: web_http.Request, secret: Bytes) -> Result<web_auth.TenantScope, web_http.Response>
effects { clock }
{
  const token = match map_get<Text, Text>(req.headers, "authorization") {
    Some(header) => web_auth.bearer_token(header)
    None => map_get<Text, Text>(req.cookies, "session")
  }
  const credentials = match token {
    Some(v) => v
    None => { return Err(web_http.unauthorized("session required")) }
  }
  const session = match web_auth.verify_session(secret, credentials, now_ms()) {
    Ok(s) => s
    Err(_) => { return Err(web_http.unauthorized("invalid session")) }
  }
  const tenant = map_get_or<Text, Text>(req.params, "tenant", "")
  return match web_auth.scope_for(session, tenant) {
    Ok(scope) => Ok(scope)
    Err(_) => Err(web_http.forbidden("tenant mismatch"))
  }
}

function list_items(conn: web_sqlite.SqliteConn, scope: web_auth.TenantScope) -> Result<web_http.Response, web_http.Response>
effects { ffi }
{
  const sql = "SELECT id, title FROM items WHERE tenant = $1 ORDER BY id DESC LIMIT 100"
  const rows = match web_sqlite.query(conn, sql, [web_db.SqlValue.Text(scope.tenant_id)]) {
    Ok(r) => r.rows
    Err(_) => { return Err(web_http.internal_error("database error")) }
  }
  var out: List<Json> = []
  for row in rows {
    match item_of_row(row) {
      Ok(item) => { out = list_push<Json>(out, item_json(item)) }
      Err(_) => { return Err(web_http.internal_error("database error")) }
    }
  }
  return Ok(web_http.json_response(200, Json.Array(out)))
}

function create_item(req: web_http.Request, conn: web_sqlite.SqliteConn, scope: web_auth.TenantScope) -> Result<web_http.Response, web_http.Response>
effects { ffi }
{
  const fields = match web_http.body_json(req) {
    Ok(Json.Object(m)) => m
    _ => { return Err(web_http.bad_request("expected JSON object")) }
  }
  const title = match map_get<Text, Json>(fields, "title") {
    Some(Json.Text(s)) => text_trim(s)
    _ => { return Err(web_http.bad_request("expected text field title")) }
  }
  if title == "" { return Err(web_http.bad_request("title is required")) }
  const sql = "INSERT INTO items(tenant, title) VALUES($1, $2) RETURNING id, title"
  const params = [web_db.SqlValue.Text(scope.tenant_id), web_db.SqlValue.Text(title)]
  const row = match web_sqlite.query_one(conn, sql, params) {
    Ok(Some(r)) => r
    _ => { return Err(web_http.internal_error("database error")) }
  }
  return match item_of_row(row) {
    Ok(item) => Ok(web_http.json_response(201, item_json(item)))
    Err(_) => Err(web_http.internal_error("database error"))
  }
}

function dispatch(req: web_http.Request, conn: web_sqlite.SqliteConn, secret: Bytes) -> web_http.Response
effects { ffi, clock }
{
  if req.method == "GET" && req.path == "/health" {
    return web_http.json_response(200, Json.Object(map_set<Text, Json>(map_empty<Text, Json>(), "ok", Json.Bool(true))))
  }
  match web_http.match_route(req, "GET", "/tenants/:tenant/items") {
    Some(route) => {
      return match authorize(route, secret) {
        Ok(scope) => match list_items(conn, scope) { Ok(r) => r Err(r) => r }
        Err(r) => r
      }
    }
    None => {}
  }
  match web_http.match_route(req, "POST", "/tenants/:tenant/items") {
    Some(route) => {
      return match authorize(route, secret) {
        Ok(scope) => match create_item(route, conn, scope) { Ok(r) => r Err(r) => r }
        Err(r) => r
      }
    }
    None => {}
  }
  return web_http.not_found("route not found")
}

function main() -> Result<Unit, Text>
effects { env, ffi, net, clock, io }
{
  const secret = setting("APP_SECRET", "")
  if secret == "" { return Err("set APP_SECRET") }
  const port = match int_of_text(setting("APP_PORT", "8080")) {
    Some(n) => if n >= 0 && n <= 65535 { n } else { return Err("invalid APP_PORT") }
    None => { return Err("invalid APP_PORT") }
  }
  const conn = match web_sqlite.open(setting("APP_SQLITE_PATH", "app.db")) {
    Ok(c) => c
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  match web_migrate.migrate_sqlite(conn, migrations()) {
    Ok(_) => {}
    Err(e) => {
      const _ = web_sqlite.close(conn)
      return Err(web_db.format_error(e))
    }
  }
  const cfg = web_http.ServeConfig {
    host: "127.0.0.1",
    port: port,
    read_timeout_ms: 5000,
    max_body_bytes: 65536,
    max_keep_alive: 1
  }
  const listener = net_listen(cfg.host + ":" + text_of_int(port))?
  print(net_listener_address(listener))
  while true {
    const client = match net_accept(listener) {
      Ok(c) => c
      Err(e) => {
        net_close_listener(listener)
        const _ = web_sqlite.close(conn)
        return Err(e)
      }
    }
    var input = web_http.Input { data: b"", pos: 0 }
    const response = match web_http.read_buffered(client, cfg, inout input, 4096) {
      Ok(req) => dispatch(req, conn, bytes_of_text(secret))
      Err(status) => web_http.text_response(status, web_http.reason(status))
    }
    const _ = net_write_within(client, web_http.serialize_response(response, false), cfg.read_timeout_ms)
    net_close(client)
  }
  net_close_listener(listener)
  const _ = web_sqlite.close(conn)
  return Ok(())
}
"#;

fn web_readme(pkg_name: &str) -> String {
    format!(
        r#"# {pkg_name}

A Rift HTTP/SQLite service using `rift-web` (`web_http`, `web_auth`, `web_migrate`, `web_sqlite`).

## Setup

Install the `rift-web` package from a local checkout or Git URL:

```sh
rift pkg add rift-web /path/to/rift/packages/rift-web
rift pkg audit
rift check .
```

## Run

```sh
APP_SECRET=dev-secret APP_PORT=8080 rift run .
```

## Record and Replay

```sh
APP_SECRET=dev-secret rift run . --record run.trace
rift run . --replay run.trace
```
"#
    )
}

const FULLSTACK_VALIDATE_RIFT: &str = r#"module validate
proved

function is_valid_length(len: I64, max_len: I64) -> Bool
example !is_valid_length(0, 120)
example is_valid_length(12, 120)
example !is_valid_length(121, 120)
{
  return len > 0 && len <= max_len
}

function clamp_length(len: I64, max_len: I64) -> I64
ensures result >= 0
ensures max_len < 0 || result <= max_len
example clamp_length(12, 120) == 12
example clamp_length(200, 120) == 120
{
  if len < 0 || max_len < 0 { return 0 }
  if len > max_len { return max_len }
  return len
}

law clamp_length_in_bounds(len: I64, max_len: I64)
requires max_len >= 0
{
  const bounded = clamp_length(len, max_len)
  return bounded >= 0 && bounded <= max_len
}

function trim_ascii(text: Text) -> Text
example trim_ascii("  hello  ") == "hello"
example trim_ascii("   ") == ""
{
  const spaces = " \t\n\r"
  var start = 0
  var end = text_length(text)
  while start < end {
    if !text_contains(spaces, text_slice(text, start, start + 1)) { break }
    start = start + 1
  }
  while end > start {
    if !text_contains(spaces, text_slice(text, end - 1, end)) { break }
    end = end - 1
  }
  return text_slice(text, start, end)
}

function validate_item(title: Text) -> Result<Text, Text>
example validate_item("  Ship release  ") == Ok("Ship release")
example validate_item("   ") == Err("Title is required.")
{
  const trimmed = trim_ascii(title)
  const len = text_length(trimmed)
  if len == 0 { return Err("Title is required.") }
  if !is_valid_length(len, 120) { return Err("Title exceeds 120 characters.") }
  return Ok(trimmed)
}
"#;

const FULLSTACK_APP_RIFT: &str = r#"module app
import prelude
import validate
import web_auth
import web_db
import web_http
import web_migrate
import web_sqlite
import web_ws

type Item = record {
  id: I64
  title: Text
}

type ItemEvent = union {
  Created(Item)
}

type Subscriber = record {
  id: I64
  tenant: Text
  out: Channel<Text>
}

type HubMsg = union {
  Join(Text, Channel<Text>, Channel<I64>),
  Leave(I64),
  Broadcast(Text, Text),
  Shutdown
}

function migrations() -> List<web_migrate.Migration> {
  return [
    web_migrate.migration(
      1,
      "create_items",
      "CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, tenant TEXT NOT NULL, title TEXT NOT NULL)"
    )
  ]
}

function setting(name: Text, fallback: Text) -> Text
effects { env }
{
  return match env_get(name) { Some(v) => v None => fallback }
}

function item_json(item: Item) -> Json {
  var fields = map_set<Text, Json>(map_empty<Text, Json>(), "id", Json.Int(item.id))
  fields = map_set<Text, Json>(fields, "title", Json.Text(item.title))
  return Json.Object(fields)
}

function created_event_json(item: Item) -> Text {
  var obj = map_set<Text, Json>(map_empty<Text, Json>(), "tag", Json.Text("Created"))
  obj = map_set<Text, Json>(obj, "value", item_json(item))
  return json_text(Json.Object(obj))
}

function run_hub(inbox: Channel<HubMsg>) -> Unit {
  var next_id = 1
  var subs: List<Subscriber> = []
  while true {
    match receive<HubMsg>(inbox) {
      None => return ()
      Some(msg) => {
        match msg {
          HubMsg.Join(tenant, out, ack) => {
            const id = next_id
            next_id = next_id + 1
            subs = list_push<Subscriber>(subs, Subscriber { id: id, tenant: tenant, out: out })
            send<I64>(ack, id)
          }
          HubMsg.Leave(id) => {
            var kept: List<Subscriber> = []
            for sub in subs {
              if sub.id == id { prelude.close<Text>(sub.out) }
              else { kept = list_push<Subscriber>(kept, sub) }
            }
            subs = kept
          }
          HubMsg.Broadcast(tenant, payload) => {
            for sub in subs {
              if sub.tenant == tenant { send<Text>(sub.out, payload) }
            }
          }
          HubMsg.Shutdown => {
            for sub in subs { prelude.close<Text>(sub.out) }
            return ()
          }
        }
      }
    }
  }
  return ()
}

function ws_writer(ws: web_ws.WsConn, out: Channel<Text>) -> Unit
effects { net }
{
  while true {
    match receive<Text>(out) {
      None => {
        const _ = web_ws.close(ws, 1000, "closed")
        return ()
      }
      Some(payload) => {
        match web_ws.send_text(ws, payload) {
          Ok(_) => {}
          Err(_) => return ()
        }
      }
    }
  }
  return ()
}

function authorize(req: web_http.Request, secret: Bytes) -> Result<web_auth.TenantScope, web_http.Response>
effects { clock }
{
  const token = match map_get<Text, Text>(req.headers, "authorization") {
    Some(header) => web_auth.bearer_token(header)
    None => match map_get<Text, Text>(req.cookies, "session") {
      Some(cookie) => Some(cookie)
      None => map_get<Text, Text>(req.query, "token")
    }
  }
  const credentials = match token {
    Some(v) => v
    None => { return Err(web_http.unauthorized("session required")) }
  }
  const session = match web_auth.verify_session(secret, credentials, now_ms()) {
    Ok(s) => s
    Err(_) => { return Err(web_http.unauthorized("invalid session")) }
  }
  const tenant = map_get_or<Text, Text>(req.params, "tenant", "")
  return match web_auth.scope_for(session, tenant) {
    Ok(scope) => Ok(scope)
    Err(_) => Err(web_http.forbidden("tenant mismatch"))
  }
}

function handle_http(req: web_http.Request, db_lock: Channel<web_sqlite.SqliteConn>, hub: Channel<HubMsg>, secret: Bytes) -> web_http.Response
effects { ffi, clock }
{
  if req.method == "GET" && req.path == "/health" {
    return web_http.json_response(200, Json.Object(map_set<Text, Json>(map_empty<Text, Json>(), "ok", Json.Bool(true))))
  }
  match web_http.match_route(req, "GET", "/tenants/:tenant/items") {
    Some(route) => {
      const scope = match authorize(route, secret) { Ok(s) => s Err(r) => { return r } }
      const conn = match receive<web_sqlite.SqliteConn>(db_lock) { Some(c) => c None => { return web_http.internal_error("db unavailable") } }
      const res = web_sqlite.query(conn, "SELECT id, title FROM items WHERE tenant = $1 ORDER BY id DESC LIMIT 100", [web_db.SqlValue.Text(scope.tenant_id)])
      send<web_sqlite.SqliteConn>(db_lock, conn)
      const rows = match res { Ok(r) => r.rows Err(_) => { return web_http.internal_error("database error") } }
      var out: List<Json> = []
      for row in rows {
        match web_db.row_int(row, "id") {
          Ok(id) => match web_db.row_text(row, "title") {
            Ok(title) => { out = list_push<Json>(out, item_json(Item { id: id, title: title })) }
            Err(_) => { return web_http.internal_error("database error") }
          }
          Err(_) => { return web_http.internal_error("database error") }
        }
      }
      return web_http.json_response(200, Json.Array(out))
    }
    None => {}
  }
  match web_http.match_route(req, "POST", "/tenants/:tenant/items") {
    Some(route) => {
      const scope = match authorize(route, secret) { Ok(s) => s Err(r) => { return r } }
      const fields = match web_http.body_json(route) {
        Ok(Json.Object(m)) => m
        _ => { return web_http.bad_request("expected JSON object") }
      }
      const title = match map_get<Text, Json>(fields, "title") {
        Some(Json.Text(s)) => s
        _ => { return web_http.bad_request("expected text field title") }
      }
      const trimmed = match validate.validate_item(title) {
        Ok(v) => v
        Err(reason) => { return web_http.bad_request(reason) }
      }
      const conn = match receive<web_sqlite.SqliteConn>(db_lock) { Some(c) => c None => { return web_http.internal_error("db unavailable") } }
      const res = web_sqlite.query_one(
        conn,
        "INSERT INTO items(tenant, title) VALUES($1, $2) RETURNING id, title",
        [web_db.SqlValue.Text(scope.tenant_id), web_db.SqlValue.Text(trimmed)]
      )
      send<web_sqlite.SqliteConn>(db_lock, conn)
      const row = match res { Ok(Some(r)) => r _ => { return web_http.internal_error("database error") } }
      const id = match web_db.row_int(row, "id") { Ok(v) => v Err(_) => { return web_http.internal_error("database error") } }
      const saved_title = match web_db.row_text(row, "title") { Ok(v) => v Err(_) => { return web_http.internal_error("database error") } }
      const item = Item { id: id, title: saved_title }
      send<HubMsg>(hub, HubMsg.Broadcast(scope.tenant_id, created_event_json(item)))
      return web_http.json_response(201, item_json(item))
    }
    None => {}
  }
  return web_http.not_found("route not found")
}

function handle_conn(client: Conn, cfg: web_http.ServeConfig, db_lock: Channel<web_sqlite.SqliteConn>, hub: Channel<HubMsg>, secret: Bytes) -> Unit
effects { ffi, net, clock }
{
  var input = web_http.Input { data: b"", pos: 0 }
  const req = match web_http.read_buffered(client, cfg, inout input, 4096) {
    Ok(r) => r
    Err(status) => {
      const resp = web_http.text_response(status, web_http.reason(status))
      const _ = net_write_within(client, web_http.serialize_response(resp, false), cfg.read_timeout_ms)
      net_close(client)
      return ()
    }
  }
  match web_http.match_route(req, "GET", "/ws/:tenant") {
    Some(route) => {
      if web_ws.is_upgrade(route) {
        const scope = match authorize(route, secret) {
          Ok(s) => s
          Err(resp) => {
            const _ = net_write_within(client, web_http.serialize_response(resp, false), cfg.read_timeout_ms)
            net_close(client)
            return ()
          }
        }
        const out = channel<Text>(32)
        const ack = channel<I64>(1)
        send<HubMsg>(hub, HubMsg.Join(scope.tenant_id, out, ack))
        const sub_id = match receive<I64>(ack) { Some(id) => id None => { net_close(client) return () } }
        const trailing = bytes_slice(input.data, input.pos, bytes_length(input.data))
        const ws = match web_ws.accept(client, route, trailing) {
          Ok(w) => w
          Err(_) => {
            send<HubMsg>(hub, HubMsg.Leave(sub_id))
            net_close(client)
            return ()
          }
        }
        const writer = spawn ws_writer(ws, out)
        while true {
          match web_ws.recv(ws, 30000) {
            Ok(web_ws.WsMessage.Close(_, _)) => break
            Ok(_) => {}
            Err(_) => break
          }
        }
        send<HubMsg>(hub, HubMsg.Leave(sub_id))
        const _ = wait<Unit>(writer)
        return ()
      }
    }
    None => {}
  }
  const resp = handle_http(req, db_lock, hub, secret)
  const _ = net_write_within(client, web_http.serialize_response(resp, false), cfg.read_timeout_ms)
  net_close(client)
  return ()
}

function main() -> Result<Unit, Text>
effects { env, ffi, net, clock, io }
{
  const secret = setting("APP_SECRET", "")
  if secret == "" { return Err("set APP_SECRET") }
  const port = match int_of_text(setting("APP_PORT", "8080")) {
    Some(n) => if n >= 0 && n <= 65535 { n } else { return Err("invalid APP_PORT") }
    None => { return Err("invalid APP_PORT") }
  }
  const conn = match web_sqlite.open(setting("APP_SQLITE_PATH", "app.db")) {
    Ok(c) => c
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  match web_migrate.migrate_sqlite(conn, migrations()) {
    Ok(_) => {}
    Err(e) => {
      const _ = web_sqlite.close(conn)
      return Err(web_db.format_error(e))
    }
  }
  const db_lock = channel<web_sqlite.SqliteConn>(1)
  send<web_sqlite.SqliteConn>(db_lock, conn)
  const hub = channel<HubMsg>(64)
  const hub_task = spawn run_hub(hub)
  const cfg = web_http.ServeConfig {
    host: "127.0.0.1",
    port: port,
    read_timeout_ms: 5000,
    max_body_bytes: 65536,
    max_keep_alive: 1
  }
  const listener = net_listen(cfg.host + ":" + text_of_int(port))?
  print(net_listener_address(listener))
  var workers: List<Task<Unit>> = []
  var accept_err: Option<Text> = None
  while true {
    match net_accept(listener) {
      Ok(client) => {
        workers = list_push<Task<Unit>>(workers, spawn handle_conn(client, cfg, db_lock, hub, bytes_of_text(secret)))
      }
      Err(e) => {
        accept_err = Some(e)
        break
      }
    }
  }
  net_close_listener(listener)
  for worker in workers {
    const _ = wait<Unit>(worker)
  }
  send<HubMsg>(hub, HubMsg.Shutdown)
  const _ = wait<Unit>(hub_task)
  match receive<web_sqlite.SqliteConn>(db_lock) {
    Some(c) => { const _ = web_sqlite.close(c) }
    None => {}
  }
  return match accept_err {
    Some(e) => Err(e)
    None => Ok(())
  }
}
"#;

fn fullstack_package_json(pkg_name: &str) -> String {
    let mut name_json = String::new();
    json::string(&mut name_json, pkg_name);
    format!(
        r#"{{
  "name": {name_json},
  "version": "0.1.0",
  "private": true,
  "type": "module",
  "scripts": {{
    "typecheck": "tsc --noEmit"
  }},
  "dependencies": {{
    "@rift/react": "0.1.0",
    "react": "^19.0.0",
    "react-dom": "^19.0.0"
  }},
  "devDependencies": {{
    "@types/react": "^19.0.0",
    "@types/react-dom": "^19.0.0",
    "typescript": "^5.3.0"
  }}
}}
"#
    )
}

const FULLSTACK_TSCONFIG_JSON: &str = r#"{
  "compilerOptions": {
    "target": "ES2022",
    "module": "NodeNext",
    "moduleResolution": "NodeNext",
    "jsx": "react-jsx",
    "strict": true,
    "noEmit": true,
    "skipLibCheck": true
  },
  "include": ["src"]
}
"#;

const FULLSTACK_APP_TSX: &str = r#"import { useEffect, useState } from "react";
import {
  RiftProvider,
  createRiftClient,
  invalidateQuery,
  useRiftAction,
  useRiftClient,
  useRiftQuery,
  useRiftSocket,
  useRiftWasm,
} from "@rift/react";
import type { Item, ItemEvent } from "./types.js";
import { instantiate } from "./validate.mjs";

export function ItemsView({ tenant, token, wsBase }: { tenant: string; token: string; wsBase: string }) {
  const client = useRiftClient();
  const path = `/tenants/${encodeURIComponent(tenant)}/items`;
  const items = useRiftQuery(path, signal => client.get<Item[]>(path, { signal }));
  const create = useRiftAction<{ title: string }, Item>(
    input => client.post<Item>(path, input),
    { invalidateKeys: [path] },
  );
  const wasm = useRiftWasm(instantiate);
  const wsUrl = `${wsBase}/ws/${encodeURIComponent(tenant)}?token=${encodeURIComponent(token)}`;
  const socket = useRiftSocket<ItemEvent>(wsUrl, { reconnect: true });
  const [title, setTitle] = useState("");
  const validation = wasm.exports?.validate_item(title);

  useEffect(() => {
    if (socket.lastMessage) invalidateQuery(path, client);
  }, [socket.lastMessage, path, client]);

  return (
    <main>
      <h1>{tenant} items ({socket.status})</h1>
      <form
        onSubmit={async event => {
          event.preventDefault();
          if (!validation?.ok || create.isPending) return;
          const res = await create.run({ title });
          if (res.ok) setTitle("");
        }}
      >
        <input value={title} onChange={e => setTitle(e.target.value)} placeholder="New item" />
        <button disabled={!validation?.ok || create.isPending}>Add</button>
      </form>
      {validation && !validation.ok && <p role="alert">{validation.error}</p>}
      <ul>
        {items.data?.map(item => (
          <li key={item.id}>{item.title}</li>
        ))}
      </ul>
    </main>
  );
}

export function App({ baseUrl, wsBase, tenant, token }: { baseUrl: string; wsBase: string; tenant: string; token: string }) {
  const client = createRiftClient({ baseUrl, getToken: () => token });
  return (
    <RiftProvider client={client}>
      <ItemsView tenant={tenant} token={token} wsBase={wsBase} />
    </RiftProvider>
  );
}
"#;

fn fullstack_readme(pkg_name: &str) -> String {
    format!(
        r#"# {pkg_name}

A full-stack Rift + React starter combining `rift-web` (HTTP, WebSocket, SQLite migrations, auth), shared proved validation compiled to WASM, `rift ts-types`, and `@rift/react`.

## Setup

1. Install `rift-web` in `server/`:

```sh
cd server
rift pkg add rift-web /path/to/rift/packages/rift-web
rift check .
rift stops --open validate.rift
```

2. Generate TypeScript types and the browser WASM validator into `web/src/`:

```sh
rift ts-types server --json -o web/src/types.d.ts
rift build --wasm --js server/validate.rift -o web/src/validate.wasm
```

3. Run the Rift server:

```sh
APP_SECRET=dev-secret APP_PORT=8080 rift run server
```
"#
    )
}

const WORKER_MAIN_RIFT: &str = r#"module main

type Job = record {
  id: I64
  payload: I64
}

type JobResult = union {
  Done(I64)
  Failed(Text)
}

function backoff_ms(attempt: I64, base_ms: I64, cap_ms: I64) -> I64
requires base_ms >= 1 && base_ms <= 60000
requires cap_ms >= base_ms && cap_ms <= 3600000
ensures result >= base_ms
ensures result <= cap_ms
example backoff_ms(0, 100, 5000) == 100
example backoff_ms(2, 100, 5000) == 400
example backoff_ms(10, 100, 5000) == 5000
{
  const step = if attempt <= 0 {
    0
  } else if attempt >= 6 {
    6
  } else {
    attempt
  }
  const factor = if step == 0 {
    1
  } else if step == 1 {
    2
  } else if step == 2 {
    4
  } else if step == 3 {
    8
  } else if step == 4 {
    16
  } else if step == 5 {
    32
  } else {
    64
  }
  const scaled = base_ms * factor
  if scaled < base_ms {
    return base_ms
  }
  if scaled > cap_ms {
    return cap_ms
  }
  return scaled
}

law backoff_bounded(attempt: I64) {
  const ms = backoff_ms(attempt, 100, 5000)
  return ms >= 100 && ms <= 5000
}

function process_job(job: Job) -> JobResult
example process_job(Job { id: 1, payload: 7 }) == JobResult.Done(14)
example process_job(Job { id: 2, payload: -1 }) == JobResult.Failed("negative payload")
{
  const payload = job.payload
  if payload < 0 {
    return JobResult.Failed("negative payload")
  }
  if payload > 1000000000 {
    return JobResult.Failed("payload too large")
  }
  return JobResult.Done(payload * 2)
}

function worker(jobs: Channel<Job>, out: Channel<JobResult>) -> Unit {
  while true {
    match receive<Job>(jobs) {
      Some(job) => send<JobResult>(out, process_job(job))
      None => { return }
    }
  }
}

function main() -> Result<Unit, Text>
effects { io }
{
  const jobs = channel<Job>(8)
  const out = channel<JobResult>(8)
  const w1 = spawn worker(jobs, out)
  const w2 = spawn worker(jobs, out)
  send<Job>(jobs, Job { id: 1, payload: 5 })
  send<Job>(jobs, Job { id: 2, payload: 10 })
  close<Job>(jobs)
  var completed = 0
  for _ in list_range(0, 2) {
    match receive<JobResult>(out) {
      Some(JobResult.Done(_)) => {
        if completed < 2 {
          completed = completed + 1
        }
      }
      Some(JobResult.Failed(_)) => {}
      None => {}
    }
  }
  wait<Unit>(w1)
  wait<Unit>(w2)
  print("completed: " + text_of_int(completed))
  return Ok(())
}
"#;

const UI_MAIN_RIFT: &str = r#"module main

type Model = record {
  title: Text
  count: I64
  max_count: I64
}

type Action = union {
  Increment
  Decrement
  Reset
  SetTitle(Text)
}

function clamp_count(value: I64, max_count: I64) -> I64
ensures result >= 0
ensures max_count < 0 || result <= max_count
example clamp_count(3, 5) == 3
example clamp_count(9, 5) == 5
example clamp_count(-1, 5) == 0
{
  if value < 0 || max_count < 0 {
    return 0
  }
  if value > max_count {
    return max_count
  }
  return value
}

function step_count(count: I64, max_count: I64, delta: I64) -> I64
ensures result >= 0
ensures max_count < 0 || result <= max_count
example step_count(0, 2, 1) == 1
example step_count(2, 2, 1) == 2
example step_count(0, 2, -1) == 0
{
  if max_count < 0 {
    return 0
  }
  const cur = clamp_count(count, max_count)
  if delta > 0 {
    if cur < max_count {
      return cur + 1
    }
    return cur
  }
  if delta < 0 {
    if cur > 0 {
      return cur - 1
    }
    return 0
  }
  return cur
}

law step_count_within_bounds(count: I64, max_count: I64)
requires max_count >= 0
{
  const inc = step_count(count, max_count, 1)
  const dec = step_count(count, max_count, -1)
  return inc >= 0 && inc <= max_count && dec >= 0 && dec <= max_count
}

function init_model(title: Text, max_count: I64) -> Model
example init_model("Tasks", 10).count == 0
{
  return Model {
    title: title,
    count: 0,
    max_count: if max_count < 0 { 0 } else { max_count }
  }
}

function update(m: Model, action: Action) -> Model
example update(init_model("Tasks", 2), Action.Increment).count == 1
example update(init_model("Tasks", 0), Action.Increment).count == 0
example update(init_model("Tasks", 2), Action.Decrement).count == 0
{
  return match action {
    Action.Increment => Model { ..m, count: step_count(m.count, m.max_count, 1) }
    Action.Decrement => Model { ..m, count: step_count(m.count, m.max_count, -1) }
    Action.Reset => Model { ..m, count: 0 }
    Action.SetTitle(t) => Model { ..m, title: t }
  }
}

function escape_html(s: Text) -> Text
example escape_html("<b>hi</b>") == "&lt;b&gt;hi&lt;/b&gt;"
{
  var out = text_replace(s, "&", "&amp;")
  out = text_replace(out, "<", "&lt;")
  out = text_replace(out, ">", "&gt;")
  return out
}

function render_html(m: Model) -> Text
example render_html(init_model("Tasks", 5)) == "<section><h1>Tasks</h1><p>0 / 5</p></section>"
{
  return "<section><h1>" + escape_html(m.title) + "</h1><p>" + text_of_int(m.count) + " / " + text_of_int(m.max_count) + "</p></section>"
}

function main() -> Result<Unit, Text>
effects { io }
{
  var m = init_model("Counter", 5)
  m = update(m, Action.Increment)
  m = update(m, Action.Increment)
  print(render_html(m))
  return Ok(())
}
"#;
