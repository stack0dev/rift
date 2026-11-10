//! One daemon per project. It holds the checked workspace in memory and serves tool
//! calls over a Unix socket. Every agent session connects to the same daemon, which
//! runs requests one at a time, so each transaction is atomic.
//!
//! Protocol: one JSON object per line. A request is
//! `{"id":1,"tool":"rift_status","args":{},"client":"claude-code"}`; the answer is
//! `{"id":1,"ok":true,"result":{...}}` or `{"id":1,"ok":false,"error":"..."}`.

use std::fs;
use std::hash::Hasher;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::fsafe::Dir;
use crate::json::{self, Json};
use crate::lexer::Fnv;
use crate::project::Project;
use crate::tools;

/// The request that stops the daemon.
pub const SHUTDOWN: &str = "$shutdown";

/// The socket for a project. It lives in the user's temporary directory because Unix
/// socket paths are limited to about 100 bytes.
pub fn socket_path(root: &Path) -> PathBuf {
    let mut h = Fnv::new();
    h.write(root.to_string_lossy().as_bytes());
    std::env::temp_dir().join(format!("rift-{:016x}.sock", h.finish()))
}

fn canonical(root: &Path) -> Result<PathBuf, String> {
    root.canonicalize()
        .map_err(|e| format!("cannot open {}: {e}", root.display()))
}

fn lock(p: &Mutex<Project>) -> std::sync::MutexGuard<'_, Project> {
    // A panic inside a request reloads the project from disk (see `handle`), so the
    // value behind a poisoned lock is usable.
    p.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs the daemon until it is stopped or has had no client for `idle`.
pub fn serve(root: &Path, threads: usize, idle: Duration) -> Result<(), String> {
    let root = canonical(root)?;
    let path = socket_path(&root);
    if path.exists() && UnixStream::connect(&path).is_ok() {
        return Err(format!(
            "a daemon is already running for {}",
            root.display()
        ));
    }
    let project = Project::load(&root, threads)?;
    // The project lock proves no other daemon serves this project, so a socket file
    // here is left over from a daemon that died.
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("cannot remove the old socket: {e}"))?;
    }
    let listener = UnixListener::bind(&path)
        .map_err(|e| format!("cannot listen on {}: {e}", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("cannot protect the socket: {e}"))?;
    let info = Json::Object(vec![
        ("pid".into(), Json::Num(std::process::id().to_string())),
        ("socket".into(), Json::Str(path.display().to_string())),
    ]);
    project.write_rift_file("daemon.json", format!("{info}\n").as_bytes())?;

    let shared = Arc::new(Mutex::new(project));
    let clients = Arc::new(AtomicUsize::new(0));
    let last_seen = Arc::new(Mutex::new(Instant::now()));
    {
        let clients = clients.clone();
        let last_seen = last_seen.clone();
        let path = path.clone();
        let shared = shared.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(5).min(idle));
                // Flush commits and save revisions now and then.
                let _ = lock(&shared).save();
                let quiet = last_seen.lock().map_or(Duration::ZERO, |t| t.elapsed());
                if clients.load(Ordering::SeqCst) == 0 && quiet >= idle {
                    stop_daemon(&shared, &path);
                }
            }
        });
    }
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        let shared = shared.clone();
        let clients = clients.clone();
        let last_seen = last_seen.clone();
        let path = path.clone();
        let started = std::thread::Builder::new()
            .stack_size(crate::par::STACK_BYTES)
            .spawn(move || {
                clients.fetch_add(1, Ordering::SeqCst);
                handle(stream, &shared, &last_seen, &path);
                clients.fetch_sub(1, Ordering::SeqCst);
                if let Ok(mut t) = last_seen.lock() {
                    *t = Instant::now();
                }
            });
        if started.is_err() {
            continue;
        }
    }
    Ok(())
}

/// Stops this process and every process in its group after `limit`, first printing
/// `last_words()` as one line on standard output. Used by `rift run-snapshot`. The
/// group is killed only when this process leads it, which is how the daemon starts
/// the command. Otherwise only this process ends, with status 124.
pub fn stop_group_after(limit: Duration, last_words: impl FnOnce() -> String + Send + 'static) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{}", last_words());
        let _ = out.flush();
        // SAFETY: `getpgrp` and `getpid` take no arguments and cannot fail.
        let leads_group = unsafe { libc::getpgrp() == libc::getpid() };
        if leads_group {
            // SAFETY: `kill` takes two integers and reads no memory. Process id 0 means
            // the caller's own process group, and this process leads it, so no other
            // program's processes are in it.
            unsafe {
                libc::kill(0, libc::SIGKILL);
            }
        }
        std::process::exit(124);
    });
}

/// Saves revisions, removes the socket, and exits.
fn stop_daemon(shared: &Mutex<Project>, path: &Path) -> ! {
    let _ = lock(shared).save();
    let _ = fs::remove_file(path);
    std::process::exit(0);
}

fn answer(id: &Json, result: Result<Json, String>) -> Json {
    match result {
        Ok(r) => Json::Object(vec![
            ("id".into(), id.clone()),
            ("ok".into(), Json::Bool(true)),
            ("result".into(), r),
        ]),
        Err(e) => Json::Object(vec![
            ("id".into(), id.clone()),
            ("ok".into(), Json::Bool(false)),
            ("error".into(), Json::Str(e)),
        ]),
    }
}

/// Runs `f` on the project under the lock. A panic reloads the project from disk, as
/// an internal error in any tool does.
fn locked<T>(
    shared: &Mutex<Project>,
    path: &Path,
    tool: &str,
    f: impl FnOnce(&mut Project) -> Result<T, String>,
) -> Result<T, String> {
    let mut project = lock(shared);
    match catch_unwind(AssertUnwindSafe(|| f(&mut project))) {
        Ok(r) => r,
        Err(_) => {
            // The workspace may be half-updated. Files on disk are the
            // source of truth, so start over from them.
            // Nothing from the old workspace is written; it may be wrong.
            if let Err(e) = project.reopen() {
                // Standard error may be closed; the daemon stops either way.
                let _ = writeln!(std::io::stderr(), "rift: cannot reopen the project: {e}");
                drop(project);
                stop_daemon(shared, path);
            }
            Err(format!(
                "internal error in `{tool}`; the project was reloaded from disk"
            ))
        }
    }
}

/// Runs `rift_run`. The lock is held to check the project and take a snapshot, and
/// again to write a trace. It is not held while the program runs.
fn run_tool(shared: &Mutex<Project>, path: &Path, args: &Json) -> Result<Json, String> {
    if !matches!(args, Json::Object(_) | Json::Null) {
        return Err("the arguments must be a JSON object".into());
    }
    let (req, root) = locked(shared, path, "rift_run", |p| {
        p.sync()?;
        Ok((tools::run_request(p, args)?, p.root.clone()))
    })?;
    let result = run_child(&root, &req)?;
    locked(shared, path, "rift_run", |p| tools::finish_run(p, result))
}

/// Runs `rift_edit` with `behavior`. The lock is held to dry-run the changes and pick
/// the traces. It is not held while the child replays them.
fn behavior_edit_tool(
    shared: &Mutex<Project>,
    path: &Path,
    args: &Json,
    client: &str,
) -> Result<Json, String> {
    if !matches!(args, Json::Object(_) | Json::Null) {
        return Err("the arguments must be a JSON object".into());
    }
    let (preview, root) = locked(shared, path, "rift_edit", |p| {
        p.sync()?;
        Ok((tools::behavior_preview(p, args, client)?, p.root.clone()))
    })?;
    let report = match &preview.request {
        Some(req) => {
            let answer = run_child(&root, req)?;
            if answer.get("ok") == Some(&Json::Bool(false)) {
                return Err(match answer.get("error") {
                    Some(Json::Str(e)) => e.clone(),
                    _ => "the replay process failed".into(),
                });
            }
            Some(answer)
        }
        None => None,
    };
    Ok(tools::behavior_answer(preview, report))
}

/// The most bytes read from a program's process on standard output.
const MAX_CHILD_OUTPUT: u64 = 64 * 1024 * 1024;
/// The most bytes kept from a program's process on standard error.
const MAX_CHILD_STDERR: usize = 64 * 1024;

/// Reads `reader` to the end and keeps the first `keep` bytes. The rest is read and
/// dropped, so the writer never blocks on a full pipe.
fn read_capped(mut reader: impl Read, keep: u64) -> Vec<u8> {
    let mut kept = Vec::new();
    let _ = (&mut reader).take(keep).read_to_end(&mut kept);
    let _ = std::io::copy(&mut reader, &mut std::io::sink());
    kept
}

/// Runs a request in a `rift run-snapshot` process with the project root as its
/// working directory. The process leads its own group, so the group can be stopped.
fn run_child(root: &Path, req: &tools::RunRequest) -> Result<Json, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .arg("run-snapshot")
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot start the program's process: {e}"))?;
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("cannot connect to the program's process".into());
    };
    let request = format!("{}\n", req.to_json());
    // A write error means the process already ended; the missing result is reported below.
    std::thread::spawn(move || {
        let _ = stdin.write_all(request.as_bytes());
    });
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read_capped(stdout, MAX_CHILD_OUTPUT));
    });
    let stderr_thread = std::thread::spawn(move || read_capped(stderr, MAX_CHILD_STDERR as u64));
    let grace = Duration::from_millis(req.timeout_ms) + Duration::from_secs(2);
    let mut out = rx.recv_timeout(grace);
    if out.is_err() {
        // The process did not stop itself. It leads a group, so `-pid` is the group.
        // SAFETY: `kill` takes two integers and reads no memory. The child is not
        // waited for yet, so its pid still names its group.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        out = rx.recv_timeout(Duration::from_secs(2));
    }
    let status = child
        .wait()
        .map_err(|e| format!("cannot wait for the program's process: {e}"))?;
    let stdout = out.unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    let stdout = String::from_utf8_lossy(&stdout);
    let last = stdout.lines().rev().find(|l| !l.trim().is_empty());
    match last.map(json::parse) {
        Some(Ok(Json::Object(mut fields))) => {
            if !stderr.is_empty() {
                fields.push(("stderr".into(), Json::Str(stderr)));
            }
            Ok(Json::Object(fields))
        }
        _ => Err(format!(
            "the program's process ended without a result ({status}); {}",
            stderr.trim()
        )),
    }
}

fn handle(stream: UnixStream, shared: &Mutex<Project>, last_seen: &Mutex<Instant>, path: &Path) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else { return };
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(mut t) = last_seen.lock() {
            *t = Instant::now();
        }
        let (id, result, stop) = match json::parse(&line) {
            Err(e) => (
                Json::Null,
                Err(format!("the request is not JSON: {e}")),
                false,
            ),
            Ok(req) => {
                let id = req.get("id").cloned().unwrap_or(Json::Null);
                let tool = match req.get("tool") {
                    Some(Json::Str(t)) => t.clone(),
                    _ => String::new(),
                };
                let client = match req.get("client") {
                    Some(Json::Str(c)) => c.clone(),
                    _ => "unknown".into(),
                };
                let args = req.get("args").cloned().unwrap_or(Json::Object(Vec::new()));
                if tool == SHUTDOWN {
                    (id, Ok(Json::Str("stopped".into())), true)
                } else if tool == "rift_run" {
                    (id, run_tool(shared, path, &args), false)
                } else if tool == "rift_edit" && tools::wants_behavior(&args) == Ok(true) {
                    (id, behavior_edit_tool(shared, path, &args, &client), false)
                } else {
                    let result = locked(shared, path, &tool, |p| {
                        tools::call(p, &tool, &args, &client)
                    });
                    (id, result, false)
                }
            }
        };
        let _ = writeln!(writer, "{}", answer(&id, result));
        if stop {
            stop_daemon(shared, path);
        }
    }
}

/// Why a call got no answer from the daemon.
#[derive(Debug)]
pub enum CallError {
    /// The request was not sent, so the daemon did not run it.
    NotSent(String),
    /// The request was sent and the connection failed before the answer came. The
    /// daemon may or may not have run it.
    NoAnswer(String),
}

impl CallError {
    pub fn message(&self) -> &str {
        match self {
            CallError::NotSent(m) | CallError::NoAnswer(m) => m,
        }
    }
}

/// A connection to a project's daemon.
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
}

impl Client {
    /// Connects to the daemon for `root`, starting one when `start` is true.
    pub fn connect(root: &Path, start: bool) -> Result<Client, String> {
        let root = canonical(root)?;
        let path = socket_path(&root);
        if let Ok(s) = UnixStream::connect(&path) {
            return Client::from_stream(s);
        }
        if !start {
            return Err(format!("no daemon is running for {}", root.display()));
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let log = Dir::open(&root)
            .and_then(|d| d.child(".rift", true))
            .and_then(|d| d.open_append("daemon.log"))
            .map_err(|e| format!("cannot open `.rift/daemon.log`: {e}"))?;
        Command::new(exe)
            .arg("daemon")
            .arg(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            // Its own process group, so the daemon outlives the session that started it.
            .process_group(0)
            .spawn()
            .map_err(|e| format!("cannot start the daemon: {e}"))?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            if let Ok(s) = UnixStream::connect(&path) {
                return Client::from_stream(s);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(format!(
            "the daemon did not start; see {}",
            root.join(".rift/daemon.log").display()
        ))
    }

    fn from_stream(s: UnixStream) -> Result<Client, String> {
        let writer = s.try_clone().map_err(|e| e.to_string())?;
        Ok(Client {
            reader: BufReader::new(s),
            writer,
            next_id: 1,
        })
    }

    /// Sends one tool call and waits for its answer.
    pub fn call(
        &mut self,
        tool: &str,
        args: &Json,
        client: &str,
    ) -> Result<Result<Json, String>, CallError> {
        let id = self.next_id;
        self.next_id += 1;
        let req = Json::Object(vec![
            ("id".into(), Json::Num(id.to_string())),
            ("tool".into(), Json::Str(tool.into())),
            ("args".into(), args.clone()),
            ("client".into(), Json::Str(client.into())),
        ]);
        let failed = |e: std::io::Error| format!("the daemon connection failed: {e}");
        writeln!(self.writer, "{req}")
            .and_then(|()| self.writer.flush())
            .map_err(|e| CallError::NotSent(failed(e)))?;
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .map_err(|e| CallError::NoAnswer(failed(e)))?;
        if n == 0 {
            return Err(CallError::NoAnswer(
                "the daemon closed the connection".into(),
            ));
        }
        let resp = json::parse(&line)
            .map_err(|e| CallError::NoAnswer(format!("the daemon sent bad JSON: {e}")))?;
        Ok(
            match (resp.get("ok"), resp.get("result"), resp.get("error")) {
                (Some(Json::Bool(true)), Some(r), _) => Ok(r.clone()),
                (_, _, Some(Json::Str(e))) => Err(e.clone()),
                _ => Err("the daemon sent an answer without a result".into()),
            },
        )
    }
}
