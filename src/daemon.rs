//! One daemon per project. It holds the checked workspace in memory and serves tool
//! calls over a Unix socket. Every agent session connects to the same daemon, which
//! runs requests one at a time, so each transaction is atomic.
//!
//! Protocol: one JSON object per line. A request is
//! `{"id":1,"tool":"rift_status","args":{},"client":"claude-code"}`; the answer is
//! `{"id":1,"ok":true,"result":{...}}` or `{"id":1,"ok":false,"error":"..."}`.

use std::fs;
use std::hash::Hasher;
#[cfg(unix)]
use std::io;
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(windows)]
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[cfg(unix)]
type Stream = UnixStream;
#[cfg(windows)]
type Stream = TcpStream;

use crate::fsafe::Dir;
use crate::json::{self, Json};
use crate::lexer::Fnv;
use crate::project::Project;
use crate::tools;

/// The request that stops the daemon.
pub const SHUTDOWN: &str = "$shutdown";

/// The exit status of `rift daemon` when another daemon serves the project or opened it
/// while this one waited. A client that started this daemon waits for that one.
pub const ANOTHER_DAEMON: u8 = 3;

/// How long a new daemon waits for `.rift/lock`.
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// Why `serve` returned.
#[derive(Debug)]
pub enum ServeError {
    /// Another daemon serves the project, or opened it while this one waited.
    Another(String),
    Failed(String),
}

impl From<String> for ServeError {
    fn from(e: String) -> ServeError {
        ServeError::Failed(e)
    }
}

/// The longest socket path Rift uses. Unix socket paths are limited to 104 bytes on
/// macOS and 108 on Linux, including the final zero byte.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 100;

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

/// The directory that holds the sockets of the current user: `rift-<uid>` in
/// `$XDG_RUNTIME_DIR` or in the temporary directory. It is created with mode 0700 when
/// missing. An existing directory must be a real directory that belongs to the user and
/// is closed to group and others. Its owner and mode are never changed, and no other
/// place is tried.
#[cfg(unix)]
pub fn socket_dir() -> Result<PathBuf, String> {
    let uid = current_uid();
    let base = match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        Some(p) if p.is_absolute() && p.is_dir() => p,
        _ => std::env::temp_dir(),
    };
    let dir = base.join(format!("rift-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => {
            return Err(format!(
                "cannot create the socket directory {}: {e}; set XDG_RUNTIME_DIR or TMPDIR to a directory you own",
                dir.display()
            ));
        }
    }
    let meta = fs::symlink_metadata(&dir)
        .map_err(|e| format!("cannot inspect the socket directory {}: {e}", dir.display()))?;
    let refuse = |why: &str| Err(format!("the socket directory {} {why}", dir.display()));
    if !meta.file_type().is_dir() {
        return refuse("is not a directory (a symbolic link is not accepted)");
    }
    if meta.uid() != uid {
        return refuse("belongs to another user");
    }
    if meta.mode() & 0o077 != 0 {
        return refuse("is open to other users; its mode must be 0700");
    }
    Ok(dir)
}

#[cfg(windows)]
pub fn socket_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("rift-daemon");
    fs::create_dir_all(&dir)
        .map_err(|e| format!("cannot create the socket directory {}: {e}", dir.display()))?;
    Ok(dir)
}

/// The socket (or Windows endpoint file) for a project, in the user's socket directory.
pub fn socket_path(root: &Path) -> Result<PathBuf, String> {
    let mut h = Fnv::new();
    h.write(root.to_string_lossy().as_bytes());
    #[cfg(unix)]
    {
        let path = socket_dir()?.join(format!("{:016x}.sock", h.finish()));
        if path.as_os_str().len() > MAX_SOCKET_PATH {
            return Err(format!(
                "the socket path {} is longer than {MAX_SOCKET_PATH} bytes; set XDG_RUNTIME_DIR or TMPDIR to a shorter directory",
                path.display()
            ));
        }
        Ok(path)
    }
    #[cfg(windows)]
    {
        Ok(socket_dir()?.join(format!("{:016x}.addr", h.finish())))
    }
}

/// The user id of the process on the other end of a connected Unix socket.
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "openbsd",
    target_os = "netbsd"
))]
fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: the descriptor is open for the whole call, and `uid` and `gid` are valid
    // places for the two results.
    let ret = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    if ret < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}

/// The user id of the process on the other end of a connected Unix socket.
#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the descriptor is open for the whole call. `cred` is a `ucred` and `len`
    // holds its size, so the kernel writes at most that many bytes into it.
    let ret = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
            &mut len,
        )
    };
    if ret < 0 {
        return Err(io::Error::last_os_error());
    }
    if len as usize != std::mem::size_of::<libc::ucred>() {
        return Err(io::Error::other(
            "the peer credentials have an unexpected size",
        ));
    }
    Ok(cred.uid)
}

#[cfg(all(
    unix,
    not(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "linux"
    ))
))]
compile_error!(
    "the daemon must check the user of each connection; add `peer_uid` for this platform"
);

/// Whether the process on the other end of `stream` runs as the current user.
#[cfg(unix)]
fn peer_is_current_user(stream: &UnixStream) -> io::Result<bool> {
    Ok(peer_uid(stream)? == current_uid())
}

/// Whether `path` is a socket that belongs to the current user. `Ok(false)` means
/// nothing is there. Anything else at the path is an error. Links are not followed.
#[cfg(unix)]
fn own_socket(path: &Path) -> Result<bool, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("cannot inspect {}: {e}", path.display())),
    };
    if !meta.file_type().is_socket() {
        return Err(format!("{} is not a socket", path.display()));
    }
    if meta.uid() != current_uid() {
        return Err(format!("{} belongs to another user", path.display()));
    }
    Ok(true)
}

#[cfg(windows)]
fn random_auth_token() -> String {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    let mut bytes = [0u8; 16];
    // SAFETY: `BCryptGenRandom` writes `bytes.len()` random bytes using the system RNG.
    let _ = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            0x0000_0002,
        )
    };
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(windows)]
fn read_win_endpoint(path: &Path) -> Option<(String, String)> {
    let text = fs::read_to_string(path).ok()?;
    let mut parts = text.split_whitespace();
    let addr = parts.next()?.to_string();
    let token = parts.next()?.to_string();
    Some((addr, token))
}

#[cfg(windows)]
fn connect_win_endpoint(path: &Path) -> Option<TcpStream> {
    let (addr, token) = read_win_endpoint(path)?;
    let mut stream = TcpStream::connect(addr).ok()?;
    writeln!(stream, "{token}").ok()?;
    stream.flush().ok()?;
    Some(stream)
}

/// The socket named in `.rift/daemon.json`, read through directory handles that do not
/// follow links. A missing or unreadable file gives `None`.
fn recorded_socket(root: &Path) -> Option<PathBuf> {
    let text = Dir::open(root)
        .and_then(|d| d.child(".rift", false))
        .and_then(|d| d.read_text("daemon.json"))
        .ok()?;
    match json::parse(&text).ok()?.get("socket") {
        Some(Json::Str(s)) if Path::new(s).is_absolute() => Some(PathBuf::from(s)),
        _ => None,
    }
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

/// Whether a daemon answers at `path`.
fn answers(path: &Path) -> bool {
    #[cfg(unix)]
    {
        path.exists() && UnixStream::connect(path).is_ok()
    }
    #[cfg(windows)]
    {
        read_win_endpoint(path).is_some_and(|(addr, _)| TcpStream::connect(addr).is_ok())
    }
}

/// Runs the daemon until it is stopped or has had no client for `idle`.
///
/// A daemon that stops removes its socket before it lets `.rift/lock` go (`stop_daemon`),
/// so a client can find no socket while the lock is still held. A daemon started then
/// waits for the lock, up to `LOCK_WAIT`. It gives up when a daemon answers on the
/// socket, or when the lock passed to another process while it waited: that process
/// is a daemon that started at the same time, and the clients connect to it.
pub fn serve(root: &Path, threads: usize, idle: Duration) -> Result<(), ServeError> {
    let root = canonical(root)?;
    let path = socket_path(&root)?;
    let running = || {
        ServeError::Another(format!(
            "a daemon is already running for {}",
            root.display()
        ))
    };
    if answers(&path) {
        return Err(running());
    }
    let deadline = Instant::now() + LOCK_WAIT;
    let mut answered = false;
    let mut said = false;
    let loaded = Project::load_waiting(&root, threads, || {
        if !said {
            said = true;
            // Standard error may be closed; the wait goes on either way.
            let _ = writeln!(
                std::io::stderr(),
                "rift: waiting for `.rift/lock`, which another Rift process holds"
            );
        }
        std::thread::sleep(Duration::from_millis(10));
        answered = answers(&path);
        !answered && Instant::now() < deadline
    });
    if answered {
        return Err(running());
    }
    let Some(project) = loaded? else {
        return Err(ServeError::Another(format!(
            "another daemon opened {} while this one waited for `.rift/lock`",
            root.display()
        )));
    };
    // The project lock proves no other daemon serves this project, so a socket file
    // here is left over from a daemon that died.
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("cannot remove the old socket: {e}"))?;
    }
    #[cfg(unix)]
    let listener = {
        let l = UnixListener::bind(&path)
            .map_err(|e| format!("cannot listen on {}: {e}", path.display()))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot protect the socket: {e}"))?;
        l
    };
    #[cfg(windows)]
    let (listener, auth_token) = {
        let l = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("cannot bind daemon loopback port: {e}"))?;
        let addr = l
            .local_addr()
            .map_err(|e| format!("cannot read daemon address: {e}"))?;
        let token = random_auth_token();
        fs::write(&path, format!("{addr} {token}\n"))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        (l, Arc::new(token))
    };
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
                    stop_daemon(&shared, &path, || {});
                }
            }
        });
    }
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        #[cfg(unix)]
        // A connection from another user is closed without a read.
        if !peer_is_current_user(&stream).unwrap_or(false) {
            continue;
        }
        let shared = shared.clone();
        let clients = clients.clone();
        let last_seen = last_seen.clone();
        let path = path.clone();
        #[cfg(windows)]
        let auth_token = auth_token.clone();
        let started = std::thread::Builder::new()
            .stack_size(crate::par::STACK_BYTES)
            .spawn(move || {
                #[cfg(windows)]
                let stream = {
                    let mut reader = BufReader::new(stream);
                    let mut tok = String::new();
                    if reader.read_line(&mut tok).is_err() || tok.trim() != auth_token.as_str() {
                        return;
                    }
                    reader.into_inner()
                };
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

/// Stops this process, every process in its group, and every process that descends from
/// it after `limit`, first printing `last_words()` as one line on standard output. Used
/// by `rift run-snapshot`. The others are killed only when this process leads it, which is how the daemon starts
/// the command. Otherwise only this process ends, with status 124.
pub fn stop_group_after(limit: Duration, last_words: impl FnOnce() -> String + Send + 'static) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{}", last_words());
        let _ = out.flush();
        #[cfg(unix)]
        {
            // SAFETY: `getpgrp` and `getpid` take no arguments and cannot fail.
            let leads_group = unsafe { libc::getpgrp() == libc::getpid() };
            if leads_group {
                // Those that left the group first: the signal to it ends this process too.
                crate::proc_tree::kill_descendants(std::process::id());
                // SAFETY: `kill` takes two integers and reads no memory. Process id 0 means
                // the caller's own process group, and this process leads it, so no other
                // program's processes are in it.
                unsafe {
                    libc::kill(0, libc::SIGKILL);
                }
            }
        }
        std::process::exit(124);
    });
}

/// Stops the daemon. It removes the socket, so no new client connects; waits for the
/// request that runs to end; saves; lets `.rift/lock` go; runs `last` (the answer to
/// `$shutdown`); and exits. The socket goes before the lock: a new daemon takes the lock
/// before it removes a socket and binds its own, so the other order could remove the
/// new daemon's socket. A new daemon that finds the lock held waits for it (`serve`).
/// The project stays under its mutex until the process exits, so nothing in this
/// process writes it after the lock is gone.
fn stop_daemon(shared: &Mutex<Project>, path: &Path, last: impl FnOnce()) -> ! {
    let _ = fs::remove_file(path);
    let mut project = lock(shared);
    let _ = project.close();
    last();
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
                stop_daemon(shared, path, || {});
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
    let result = run_child(&root, &req.to_json(), req.timeout_ms)?;
    locked(shared, path, "rift_run", |p| tools::finish_run(p, result))
}

/// Runs `rift_trace_events` as `run_tool` runs `rift_run`: the lock is held to check the
/// project and take a snapshot, and the replay runs in a child process without it.
fn trace_tool(shared: &Mutex<Project>, path: &Path, args: &Json) -> Result<Json, String> {
    if !matches!(args, Json::Object(_)) {
        return Err("the arguments must be a JSON object".into());
    }
    let (req, root) = locked(shared, path, "rift_trace_events", |p| {
        p.sync()?;
        Ok((tools::trace_request(p, args)?, p.root.clone()))
    })?;
    run_child(&root, &req.to_json(), req.run.timeout_ms)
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
            let answer = run_child(&root, &req.to_json(), req.timeout_ms)?;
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

/// Runs `rift_verify` with `behavior`. The lock is held to compute static/policy/fmt/dep
/// checks and pick traces, then released while the child replays them.
fn behavior_verify_tool(shared: &Mutex<Project>, path: &Path, args: &Json) -> Result<Json, String> {
    if !matches!(args, Json::Object(_) | Json::Null) {
        return Err("the arguments must be a JSON object".into());
    }
    let (preview, root) = locked(shared, path, "rift_verify", |p| {
        p.sync()?;
        Ok((tools::verify_preview(p, args)?, p.root.clone()))
    })?;
    let report = match &preview.request {
        Some(req) => {
            let answer = run_child(&root, &req.to_json(), req.timeout_ms)?;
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
    Ok(tools::verify_answer(preview, report))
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
fn run_child(root: &Path, request: &Json, timeout_ms: u64) -> Result<Json, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.arg("run-snapshot")
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x0000_0200);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start the program's process: {e}"))?;
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("cannot connect to the program's process".into());
    };
    let request = format!("{request}\n");
    // A write error means the process already ended; the missing result is reported below.
    std::thread::spawn(move || {
        let _ = stdin.write_all(request.as_bytes());
    });
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read_capped(stdout, MAX_CHILD_OUTPUT));
    });
    let stderr_thread = std::thread::spawn(move || read_capped(stderr, MAX_CHILD_STDERR as u64));
    let grace = Duration::from_millis(timeout_ms) + Duration::from_secs(2);
    let mut out = rx.recv_timeout(grace);
    if out.is_err() {
        crate::proc_tree::kill_descendants(child.id());
        #[cfg(unix)]
        // The process did not stop itself. It leads a group, so `-pid` is the group.
        // SAFETY: `kill` takes two integers and reads no memory. The child is not
        // waited for yet, so its pid still names its group.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let _ = child.kill();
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

fn handle(stream: Stream, shared: &Mutex<Project>, last_seen: &Mutex<Instant>, path: &Path) {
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
                } else if tool == "rift_trace_events" {
                    (id, trace_tool(shared, path, &args), false)
                } else if tool == "rift_edit" && tools::wants_behavior(&args) == Ok(true) {
                    (id, behavior_edit_tool(shared, path, &args, &client), false)
                } else if tool == "rift_verify" && tools::wants_behavior(&args) == Ok(true) {
                    (id, behavior_verify_tool(shared, path, &args), false)
                } else {
                    let result = locked(shared, path, &tool, |p| {
                        tools::call(p, &tool, &args, &client)
                    });
                    (id, result, false)
                }
            }
        };
        let reply = answer(&id, result);
        if stop {
            // `rift daemon --stop` returns after the lock is let go.
            stop_daemon(shared, path, || {
                let _ = writeln!(writer, "{reply}");
            });
        }
        let _ = writeln!(writer, "{reply}");
    }
}

/// The most bytes from the end of `.rift/daemon.log` that an error shows.
const LOG_TAIL: usize = 4096;

/// The error for a daemon that did not start, with the end of `.rift/daemon.log`.
fn not_started(root: &Path, why: &str) -> String {
    let shown = root.join(".rift/daemon.log");
    let tail = match Dir::open(root)
        .and_then(|d| d.child(".rift", false))
        .and_then(|d| d.read("daemon.log"))
    {
        Ok(bytes) => {
            let from = bytes.len().saturating_sub(LOG_TAIL);
            String::from_utf8_lossy(&bytes[from..]).trim().to_string()
        }
        Err(e) => format!("cannot read it: {e}"),
    };
    format!(
        "the daemon did not start: {why}. The end of {}:\n{tail}",
        shown.display()
    )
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
    reader: BufReader<Stream>,
    writer: Stream,
    next_id: u64,
}

impl Client {
    /// Connects to the daemon for `root`, starting one when `start` is true.
    pub fn connect(root: &Path, start: bool) -> Result<Client, String> {
        let root = canonical(root)?;
        if let Some(client) = Client::connect_existing(&root)? {
            return Ok(client);
        }
        if !start {
            return Err(format!("no daemon is running for {}", root.display()));
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let log = Dir::open(&root)
            .and_then(|d| d.child(".rift", true))
            .and_then(|d| d.open_append("daemon.log"))
            .map_err(|e| format!("cannot open `.rift/daemon.log`: {e}"))?;
        let mut cmd = Command::new(exe);
        cmd.arg("daemon")
            .arg(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log);
        // Its own process group, so the daemon outlives the session that started it.
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(0x0000_0200 | 0x0000_0008);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot start the daemon: {e}"))?;
        let start = Instant::now();
        let mut ended = false;
        // Longer than the daemon waits for the lock, so the daemon gives up first.
        while start.elapsed() < LOCK_WAIT + Duration::from_secs(30) {
            if let Some(client) = Client::connect_existing(&root)? {
                return Ok(client);
            }
            if !ended && let Ok(Some(status)) = child.try_wait() {
                ended = true;
                // A daemon that found another one exits with `ANOTHER_DAEMON`; this
                // client waits for that one.
                if status.code() != Some(i32::from(ANOTHER_DAEMON)) {
                    return match Client::connect_existing(&root)? {
                        Some(client) => Ok(client),
                        None => Err(not_started(&root, &format!("it exited ({status})"))),
                    };
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(not_started(&root, "no daemon answered"))
    }

    /// Connects to a running daemon, or returns `None` when none answers.
    #[cfg(unix)]
    fn connect_existing(root: &Path) -> Result<Option<Client>, String> {
        if let Some(recorded) = recorded_socket(root)
            && matches!(own_socket(&recorded), Ok(true))
            && let Ok(stream) = UnixStream::connect(&recorded)
        {
            return Client::from_peer(stream, &recorded).map(Some);
        }
        let path = socket_path(root)?;
        if !own_socket(&path)? {
            return Ok(None);
        }
        match UnixStream::connect(&path) {
            Ok(stream) => Client::from_peer(stream, &path).map(Some),
            Err(_) => Ok(None),
        }
    }

    #[cfg(windows)]
    fn connect_existing(root: &Path) -> Result<Option<Client>, String> {
        if let Some(recorded) = recorded_socket(root)
            && let Some(stream) = connect_win_endpoint(&recorded)
        {
            return Client::from_stream(stream).map(Some);
        }
        let path = socket_path(root)?;
        match connect_win_endpoint(&path) {
            Some(stream) => Client::from_stream(stream).map(Some),
            None => Ok(None),
        }
    }

    /// Takes a connected stream after checking that the daemon runs as the current user.
    /// Nothing is written before this check.
    #[cfg(unix)]
    fn from_peer(stream: UnixStream, path: &Path) -> Result<Client, String> {
        match peer_is_current_user(&stream) {
            Ok(true) => Client::from_stream(stream),
            Ok(false) => Err(format!(
                "the daemon at {} runs as another user; Rift does not connect to it",
                path.display()
            )),
            Err(e) => Err(format!(
                "cannot check who runs the daemon at {}: {e}",
                path.display()
            )),
        }
    }

    fn from_stream(s: Stream) -> Result<Client, String> {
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
