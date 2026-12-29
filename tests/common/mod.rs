//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rift::store::{Located, LocatedRepair, PRELUDE_PATH, Workspace};

/// A connection to `address`, tried again while the system refuses it for want of a
/// port or a descriptor (`EADDRNOTAVAIL`, `EMFILE`), for up to 120 seconds.
///
/// Plan 093: the machine's 16,384 ephemeral ports are each held 30 seconds after a close,
/// and the network tests of this and of other processes make thousands of connections,
/// so a connection can be refused for a while; a port is free again within the 30
/// seconds of `TIME_WAIT`.
pub fn connect_patiently(address: &str) -> std::io::Result<std::net::TcpStream> {
    let start = std::time::Instant::now();
    loop {
        let e = match std::net::TcpStream::connect(address) {
            Ok(c) => return Ok(c),
            Err(e) => e,
        };
        #[cfg(unix)]
        let refused = matches!(e.raw_os_error(), Some(libc::EADDRNOTAVAIL | libc::EMFILE));
        #[cfg(windows)]
        let refused = matches!(e.raw_os_error(), Some(10049 | 10024));
        if !refused || start.elapsed() > std::time::Duration::from_secs(120) {
            return Err(e);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// `connect_patiently` for the test's side of a Rift program that waits for it in
/// `net_accept` inside a `thread::scope`. A client that gave up left the program there for
/// good, and the scope waited for it for hours (plan 093). On an error the process exits
/// with it: a panic here would leave the scope waiting.
pub fn connect(address: &str) -> std::net::TcpStream {
    match connect_patiently(address) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cannot connect to {address}: {e}; the program waits in net_accept");
            std::process::exit(101);
        }
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// This task's port.
    static mach_task_self_: libc::mach_port_t;
    /// Gives up a right to a Mach port: here, to a thread `task_threads` named.
    fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> libc::c_int;
}

/// How many threads the process has, and how many of them are named `name` (all of them
/// for `None`).
#[cfg(target_os = "macos")]
pub fn threads(name: Option<&str>) -> i32 {
    // SAFETY: the system sets this task's port before `main` and never changes it.
    let task = unsafe { mach_task_self_ };
    let mut list: libc::thread_act_array_t = std::ptr::null_mut();
    let mut count: libc::mach_msg_type_number_t = 0;
    // SAFETY: `task_threads` fills `list` with `count` thread ports of this task, in
    // memory it allocated, which is given back below.
    let kr = unsafe { libc::task_threads(task, &mut list, &mut count) };
    assert_eq!(kr, libc::KERN_SUCCESS, "task_threads failed");
    let mut named = 0;
    for i in 0..count as usize {
        // SAFETY: `list` holds `count` ports.
        let thread = unsafe { *list.add(i) };
        // SAFETY: `thread_extended_info` is a C struct of integers and bytes, for which all
        // zeros is a value; `thread_info` fills at most `n` of its words.
        let mut info: libc::thread_extended_info = unsafe { std::mem::zeroed() };
        let mut n = libc::THREAD_EXTENDED_INFO_COUNT;
        let kr = unsafe {
            libc::thread_info(
                thread,
                libc::THREAD_EXTENDED_INFO as libc::thread_flavor_t,
                (&mut info as *mut libc::thread_extended_info).cast(),
                &mut n,
            )
        };
        // SAFETY: the name is a C string within its array, which `zeroed` ends with 0.
        let shown = unsafe { std::ffi::CStr::from_ptr(info.pth_name.as_ptr()) };
        let matches = name.is_none_or(|n| shown.to_bytes() == n.as_bytes());
        if kr == libc::KERN_SUCCESS && matches {
            named += 1;
        }
        // SAFETY: the port is one `task_threads` gave this task a right to.
        unsafe { mach_port_deallocate(task, thread) };
    }
    let bytes = count as usize * std::mem::size_of::<libc::thread_act_t>();
    // SAFETY: `list` is the memory `task_threads` allocated, of `bytes` bytes.
    unsafe { libc::vm_deallocate(task, list as libc::vm_address_t, bytes) };
    named
}

/// How many threads the process has, and how many of them are named `name` (all of them
/// for `None`).
#[cfg(target_os = "linux")]
pub fn threads(name: Option<&str>) -> i32 {
    let Ok(entries) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    let mut named = 0;
    for entry in entries.flatten() {
        let matches = match name {
            None => true,
            Some(want) => std::fs::read_to_string(entry.path().join("comm"))
                .is_ok_and(|comm| comm.trim_end_matches('\n') == want),
        };
        if matches {
            named += 1;
        }
    }
    named
}

/// Fallback for platforms without Mach or `/proc/self/task`.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn threads(_name: Option<&str>) -> i32 {
    0
}

/// How long a wait of a test for a helper thread, a child process, or the other side of
/// a connection may last: a guard against a hang, far above what a loaded machine needs.
pub const WAIT_BOUND: std::time::Duration = std::time::Duration::from_secs(300);

/// Ends the process when it lives longer than its bound: a wait of a test that would
/// never end. Plan 094: a connection that the system refused left a helper thread in
/// `accept` and the test in `join` on it for 19 hours, with the file's lock held. The
/// process exits, with what was waited for, because a panic would leave the scope of
/// the test's threads waiting for the one that hangs.
pub struct Bound {
    done: Option<std::sync::mpsc::Sender<()>>,
    watch: Option<std::thread::JoinHandle<()>>,
}

impl Bound {
    /// A bound of `limit` on what the caller does until it drops this: `what` names it.
    pub fn new(what: &str, limit: std::time::Duration) -> Bound {
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let test = std::thread::current().name().unwrap_or("?").to_string();
        let what = what.to_string();
        let watch = std::thread::spawn(move || {
            if wait.recv_timeout(limit) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                eprintln!(
                    "{test}: waited more than {} s for {what}; the test would wait for ever",
                    limit.as_secs()
                );
                std::process::exit(101);
            }
        });
        Bound {
            done: Some(done),
            watch: Some(watch),
        }
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        drop(self.done.take());
        // The tests that count live allocations count this thread's too, so it must have
        // ended when the bound is over.
        if let Some(watch) = self.watch.take() {
            let _ = watch.join();
        }
    }
}

/// Runs `wait`, a call that waits for something outside the test's thread (`what`), for
/// at most `WAIT_BOUND` (`Bound`).
pub fn bounded<T>(what: &str, wait: impl FnOnce() -> T) -> T {
    let _bound = Bound::new(what, WAIT_BOUND);
    wait()
}

/// The bound on a whole test of a file whose tests take turns (`serial`): no test of
/// the suite comes near it, also under ThreadSanitizer.
pub const TEST_BOUND: std::time::Duration = std::time::Duration::from_secs(1800);

/// A directory for one test, under Cargo's test directory. It is removed when the value
/// is dropped, also when the test fails. If the project has a daemon record, the daemon
/// is stopped first.
pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    /// A new empty directory named `<label>-<process id>-<counter>`. Anything already at
    /// that path is removed first.
    pub fn new(label: &str) -> TestDir {
        static N: AtomicUsize = AtomicUsize::new(0);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "{label}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TestDir { path }
    }

    /// Like `new`, with these files written. Parent directories are created.
    pub fn with_files(label: &str, files: &[(&str, &str)]) -> TestDir {
        let dir = TestDir::new(label);
        for (rel, text) in files {
            let file = dir.path.join(rel);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(file, text).unwrap();
        }
        dir
    }

    /// Returns the path and leaves the directory in place.
    pub fn keep(self) -> PathBuf {
        let path = self.path.clone();
        std::mem::forget(self);
        path
    }
}

impl Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<std::ffi::OsStr> for TestDir {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.path.as_os_str()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if self.path.join(".rift/daemon.json").exists() {
            let _ = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
                .args(["daemon", "--stop"])
                .arg(&self.path)
                .output();
        }
        // A daemon that was stopped can still be writing its state files. Try again until
        // the directory is gone.
        for _ in 0..100 {
            let _ = std::fs::remove_dir_all(&self.path);
            if !self.path.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Whether the compiler audits proofs. It then keeps every check, so a compiled program has
/// no copy of a loop without checks, and only what the program does can be compared.
pub fn audits_proofs() -> bool {
    std::env::var_os("RIFT_AUDIT_PROOFS").is_some_and(|v| v == "1")
}

pub fn build(files: &[(&str, &str)]) -> Workspace {
    let inputs = files
        .iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    Workspace::build(inputs, 1).0
}

// Tests of speed measure work, not time: a count the code keeps (steps, the
// exhaustiveness budget), the bytes a run allocates (`tests/common/counting.rs`), or,
// where the work has no unit to count, the CPU time of the test's own thread. A busy
// machine changes none of these by much.

/// How many statements the analysis of last reads (`rift::liveness`) visits in the body
/// of `module.name`.
pub fn statements_visited(ws: &Workspace, module: &str, name: &str) -> u64 {
    let id = ws.lookup(module, name).expect("the function exists");
    let entry = ws.defs[id as usize].as_ref().expect("the function exists");
    let def = entry.parsed.as_ref().expect("the function parses");
    let rift::ast::DefKind::Function(f) = &def.kind else {
        panic!("{module}.{name} is not a function");
    };
    let ann = entry.ann.as_ref().expect("the body was checked");
    rift::liveness::statements_visited(f, ann)
}

/// Asserts that `work` at size `4 * n` is under five times `work` at size `n`, so the
/// work grows in proportion to the size and not with its square, which would make it 16
/// times.
pub fn assert_linear(what: &str, n: u64, mut work: impl FnMut(u64) -> u64) {
    let small = work(n);
    let large = work(4 * n);
    eprintln!("{what}: {small} at {n}, {large} at {}", 4 * n);
    assert!(
        large < 5 * small,
        "{what}: {small} at {n} and {large} at {}, more than five times",
        4 * n
    );
}

/// The CPU time this thread has used. Time the thread waits for a CPU does not count,
/// so other programs that keep the machine busy change it little.
#[cfg(unix)]
pub fn thread_cpu_time() -> std::time::Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid `timespec` to write, and `CLOCK_THREAD_CPUTIME_ID` is a
    // clock every supported platform has.
    let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(r, 0, "clock_gettime failed");
    std::time::Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// Fallback elapsed time for non-Unix platforms without `clock_gettime`.
#[cfg(not(unix))]
pub fn thread_cpu_time() -> std::time::Duration {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}

/// The least CPU time of this thread that `f` takes over three runs.
pub fn least_cpu_time(mut f: impl FnMut()) -> std::time::Duration {
    (0..3)
        .map(|_| {
            let start = thread_cpu_time();
            f();
            thread_cpu_time() - start
        })
        .min()
        .unwrap()
}

/// Asserts that `f` at size `4 * n` takes under `bound` times the CPU time of this
/// thread that it takes at size `n`. For work with no unit to count, such as time
/// inside the standard library. Linear work gives about 4 and quadratic work 16.
pub fn assert_cpu_linear(what: &str, n: u64, bound: u32, f: impl Fn(u64)) {
    // Retry interleaved rounds to absorb transient VM frequency-scaling or P/E-core
    // migration spikes; genuinely quadratic (16x) regressions fail every round.
    let mut last = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    for _ in 0..3 {
        let small = least_cpu_time(|| f(n));
        let large = least_cpu_time(|| f(4 * n));
        eprintln!("{what}: {small:?} at {n}, {large:?} at {}", 4 * n);
        if large < small * bound {
            return;
        }
        last = (small, large);
    }
    let (small, large) = last;
    panic!(
        "{what}: {small:?} at {n} and {large:?} at {}, more than {bound} times",
        4 * n
    );
}

pub fn diags_of(ws: &Workspace) -> Vec<Located> {
    ws.diagnostics()
        .into_iter()
        .filter(|d| d.at.file != PRELUDE_PATH)
        .collect()
}

pub fn diags(src: &str) -> Vec<Located> {
    diags_of(&build(&[("test.rift", src)]))
}

pub fn codes(src: &str) -> Vec<&'static str> {
    diags(src).iter().map(|d| d.code).collect()
}

/// The stack of a main thread on macOS and Linux, 8 MB: the smallest stack the checker
/// runs on outside the tests. `rift check` and `rift run` check on the main thread when
/// a program has fewer than 256 definitions (`par::par_map`), and the daemon's and the
/// checker's own threads have 16 MB (`par::STACK_BYTES`).
pub const MAIN_STACK_BYTES: usize = 8 << 20;

/// Runs `f` on a thread with the stack of a main thread. A test thread has 2 MB, less
/// than any thread the checker runs on in the product. Measured with `ulimit -s` on
/// `rift check` on 2026-11-11 at 4cb10d7: the sources of the tests that nest to the
/// parser's limits (198 nested `(1 + `, 20,000 `(`, two function values over 200-term
/// sums) check in at most 512 KB in a release build and need up to 2.8 MB in a debug
/// build.
pub fn on_main_stack<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(MAIN_STACK_BYTES)
            .spawn_scoped(s, f)
            .unwrap()
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e))
    })
}

/// `codes` on a thread with the stack of a main thread (`on_main_stack`), for a source
/// that nests as deeply as the parser allows.
pub fn deep_codes(src: &str) -> Vec<&'static str> {
    on_main_stack(|| codes(src))
}

/// Converts a 1-based line and character column to a byte offset.
pub fn offset(text: &str, line: u32, col: u32) -> usize {
    let mut line_start = 0;
    for _ in 1..line {
        line_start += text[line_start..].find('\n').expect("line exists") + 1;
    }
    text[line_start..]
        .char_indices()
        .nth(col as usize - 1)
        .map_or(text.len(), |(i, _)| line_start + i)
}

/// Applies one repair to the files it edits.
pub fn apply(files: &mut [(String, String)], repair: &LocatedRepair) {
    let mut edits = repair.edits.clone();
    edits.sort_by_key(|e| std::cmp::Reverse((e.at.line, e.at.col)));
    for e in edits {
        let (_, text) = files
            .iter_mut()
            .find(|(p, _)| *p == e.at.file)
            .expect("edited file exists");
        let start = offset(text, e.at.line, e.at.col);
        let end = offset(text, e.at.end_line, e.at.end_col);
        text.replace_range(start..end, &e.text);
    }
}

/// Checks `files`, expects exactly one diagnostic with `code` (lints with other codes
/// aside), applies its first repair, and expects the result to have no errors.
pub fn repair_fixes(files: &[(&str, &str)], code: &str) -> Vec<(String, String)> {
    let found: Vec<_> = diags_of(&build(files))
        .into_iter()
        .filter(|d| d.code == code || !rift::diag::is_lint(d.code))
        .collect();
    assert_eq!(found.len(), 1, "expected one diagnostic, got {found:#?}");
    assert_eq!(found[0].code, code);
    let repair = found[0]
        .repairs
        .first()
        .unwrap_or_else(|| panic!("{code} has no repair"));
    let mut owned: Vec<(String, String)> = files
        .iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    apply(&mut owned, repair);
    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    // Lints may remain; errors may not.
    let after: Vec<_> = diags_of(&build(&refs))
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(
        after.is_empty(),
        "after applying `{}`:\n{}\n{after:#?}",
        repair.title,
        owned[0].1
    );
    owned
}

pub fn normalized(ws: &Workspace) -> Vec<String> {
    let mut out: Vec<String> = diags_of(ws)
        .iter()
        .map(|d| {
            format!(
                "{}:{}:{} {} {}",
                d.at.file, d.at.line, d.at.col, d.code, d.message
            )
        })
        .collect();
    out.sort();
    out
}

/// Like `normalized`, with each diagnostic's repair titles and notes.
pub fn normalized_with_repairs(ws: &Workspace) -> Vec<String> {
    let mut out: Vec<String> = diags_of(ws)
        .iter()
        .map(|d| {
            let repairs: Vec<&str> = d.repairs.iter().map(|r| r.title.as_str()).collect();
            format!(
                "{}:{}:{} {} {} | repairs: {} | notes: {}",
                d.at.file,
                d.at.line,
                d.at.col,
                d.code,
                d.message,
                repairs.join("; "),
                d.notes.join("; ")
            )
        })
        .collect();
    out.sort();
    out
}

pub fn cold_rebuild(ws: &Workspace) -> Workspace {
    let files = (0..ws.files.len() as u32)
        .filter(|&f| ws.files[f as usize].path != PRELUDE_PATH)
        .map(|f| (ws.files[f as usize].path.clone(), ws.file_text(f)))
        .collect();
    Workspace::build(files, 1).0
}

/// Checks that function or law `id`, which has a body, has a typed form that numbers its
/// function values as its bytecode does, and that the typed forms of its `example` or
/// `requires` lines (`Workspace::tests`) number theirs after those as its bytecode does.
/// Lowering numbers them from the source alone (`lambda_indexes` and
/// `line_lambda_indexes` in `src/tir/lower.rs`). For each index, the bytecode is of the
/// innermost function value around every position its instructions report; it takes that
/// value's parameters, and the typed form takes them and the value's captures. When the
/// typed form has instructions, they are of the same function value.
pub fn assert_lambdas_numbered_as_bytecode(ws: &Workspace, id: rift::check::SymbolId) {
    use rift::ast::{DefKind, ExprKind};
    use rift::span::Span;
    let name = ws.qualified_name(id);
    let entry = ws.defs[id as usize].as_ref().expect("a definition");
    let (Some(DefKind::Function(f)) | Some(DefKind::Law(f))) =
        entry.parsed.as_ref().map(|d| &d.kind)
    else {
        panic!("`{name}` is not a function or a law");
    };
    let ann = entry.ann.as_ref().expect("a checked body");
    let typed = ws
        .typed(id)
        .unwrap_or_else(|e| panic!("`{name}` has no typed form: {e}"));
    let chunk = ws.chunk(id).expect("a function with a body has bytecode");
    // Each function value: its span, its parameters, and its captures.
    let values: Vec<(Span, usize, usize)> = (f.exprs.iter().enumerate())
        .filter_map(|(i, e)| match &e.kind {
            ExprKind::Lambda(l) => {
                let captures = ann.captures.get(&(i as u32)).map_or(0, Vec::len);
                Some((e.span, l.params.len(), captures))
            }
            _ => None,
        })
        .collect();
    let innermost = |spans: Vec<Span>| {
        (values.iter().enumerate())
            .filter(|(_, (v, _, _))| spans.iter().all(|s| v.start <= s.start && s.end <= v.end))
            .min_by_key(|(_, (v, _, _))| v.end - v.start)
            .map(|(i, _)| i)
    };
    // The bytecode numbers the function values of the lines after the others: the typed
    // form of the definition has the others, and the forms of its lines all of them.
    let tests = ws
        .tests(id)
        .unwrap_or_else(|e| panic!("`{name}` has no typed forms of its lines: {e}"));
    assert_eq!(tests.first_line_lambda, typed.lambdas.len(), "`{name}`");
    assert_eq!(
        tests.owner.lambdas[..typed.lambdas.len()],
        typed.lambdas,
        "`{name}`"
    );
    assert_eq!(tests.owner.lambdas.len(), chunk.lambdas.len(), "`{name}`");
    for (i, form) in tests.owner.lambdas.iter().enumerate() {
        let code = &chunk.lambdas[i];
        let at = innermost(code.spans.clone())
            .unwrap_or_else(|| panic!("`{name}`: function value {i} is not in the source"));
        let (_, params, captures) = values[at];
        assert_eq!(
            code.nparams as usize, params,
            "`{name}`: function value {i}"
        );
        assert_eq!(
            form.params.len(),
            params + captures,
            "`{name}`: function value {i}"
        );
        let spans: Vec<Span> = (form.blocks.iter())
            .flat_map(|b| b.insts.iter().map(|inst| inst.span))
            .collect();
        if !spans.is_empty() {
            assert_eq!(innermost(spans), Some(at), "`{name}`: function value {i}");
        }
    }
}

/// Checks every function with a body in module `t` of `ws`: it runs in the typed form
/// (`tir::qualifies`), and its function values are numbered as in its bytecode.
pub fn assert_every_function_of_t_lowers(ws: &Workspace, what: &str) {
    for id in 0..ws.headers.len() as rift::check::SymbolId {
        let has_body = matches!(
            ws.defs[id as usize].as_ref().and_then(|d| d.parsed.as_ref()).map(|d| &d.kind),
            Some(rift::ast::DefKind::Function(f)) if !f.is_extern
        );
        if has_body && ws.qualified_name(id).starts_with("t.") {
            if let Err(reason) = rift::tir::qualifies(ws, id) {
                panic!(
                    "{what}: `{}` has no typed form: {reason}",
                    ws.qualified_name(id)
                );
            }
            assert_lambdas_numbered_as_bytecode(ws, id);
        }
    }
}

/// Number programs that `tests/review_tir.rs` and `tests/review_typed_code.rs` run in two
/// modes. Each check runs a program in `Modes::base` and in `Modes::new`; the two runs
/// must print the same output, end the same way with the same error message and frames,
/// and count the same steps.
pub mod parts;

pub mod modes {
    use std::collections::BTreeMap;

    use super::{build, diags_of, numbers};
    use rift::check::SymbolId;
    use rift::host::LiveHost;
    use rift::store::Workspace;
    use rift::value::Value;
    use rift::vm::{self, Limits, Native, Stats, Trap};

    /// Where a run stopped: the message and each frame's function, line, and column.
    #[derive(Debug, PartialEq)]
    pub struct Failure {
        pub message: String,
        pub frames: Vec<(String, Option<(u32, u32)>)>,
        pub omitted: usize,
    }

    /// What a program printed, how it ended, how many steps it counted, and the effects of
    /// each task, by its id (`""` for the entry), in the order the task made them.
    #[derive(Debug, PartialEq)]
    pub struct Outcome {
        pub output: String,
        pub result: Result<String, Failure>,
        pub steps: u64,
        pub tasks: BTreeMap<String, Vec<String>>,
    }

    /// The two modes a check compares. `new` is the mode under test.
    #[derive(Clone, Copy, Debug)]
    pub struct Modes {
        pub base: Native,
        pub new: Native,
    }

    pub fn program(body: &str) -> String {
        format!("module t\n\n{body}")
    }

    pub fn workspace(files: &[(&str, &str)]) -> Workspace {
        let ws = build(files);
        let found: Vec<_> = diags_of(&ws)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(found.is_empty(), "the program has errors: {found:#?}");
        ws
    }

    pub fn failure(ws: &Workspace, trap: Trap) -> Failure {
        Failure {
            message: trap.message,
            frames: trap
                .frames
                .iter()
                .map(|&(id, span)| {
                    let at = ws.locate_span(id, span).map(|at| (at.line, at.col));
                    (ws.qualified_name(id), at)
                })
                .collect(),
            omitted: trap.omitted,
        }
    }

    /// Runs `entry` with `args` once with printed output collected. Also returns what the
    /// run counted.
    pub fn run_entry(
        ws: &Workspace,
        entry: SymbolId,
        args: Vec<Value>,
        native: Native,
        max_steps: Option<u64>,
    ) -> (Outcome, Stats) {
        run_entry_tasks(ws, entry, args, native, max_steps, 1)
    }

    /// `run_entry` on up to `tasks` threads.
    pub fn run_entry_tasks(
        ws: &Workspace,
        entry: SymbolId,
        args: Vec<Value>,
        native: Native,
        max_steps: Option<u64>,
        tasks: usize,
    ) -> (Outcome, Stats) {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, true);
        let limits = Limits {
            max_steps,
            native,
            tasks,
        };
        let (result, stats) = vm::run_with_stats(ws, entry, args, &mut host, limits);
        let mut by_task: BTreeMap<String, Vec<String>> = BTreeMap::new();
        // The effects: a channel operation is a line of the trace too, whose number depends
        // on timing on more than one thread, and so does the arm a `select` took.
        for e in host.recorded.take().unwrap_or_default() {
            if e.channel.is_some() || e.effect == rift::host::SELECT {
                continue;
            }
            let shown = format!("{}({:?}) -> {:?}", e.effect, e.args, e.result);
            by_task.entry(e.task.to_string()).or_default().push(shown);
        }
        drop(host);
        let result = match result {
            Ok(v) => Ok(format!("{v:?}")),
            Err(trap) => Err(failure(ws, trap)),
        };
        let outcome = Outcome {
            output: String::from_utf8(out).unwrap(),
            result,
            steps: stats.steps,
            tasks: by_task,
        };
        (outcome, stats)
    }

    /// Whether a run stopped with the step limit.
    pub fn by_step_limit(o: &Outcome) -> bool {
        matches!(&o.result, Err(f) if f.message.starts_with("the program ran more than"))
    }

    /// Checks that `many`, a run on more than one thread, agrees with `one`, the same run
    /// on one thread: both stop with the step limit, or both end with the same result,
    /// count the same steps, print the same lines, in any order, and make the same effects
    /// in each task, in the same order with the same results. A run-time error, also the
    /// entry's, does not stop the tasks spawned before it, on any thread count.
    pub fn assert_parallel_agrees(one: &Outcome, many: &Outcome, what: &str) {
        if by_step_limit(one) {
            assert!(
                by_step_limit(many),
                "one thread stopped at the step limit, more did not: {:?}: {what}",
                many.result
            );
            return;
        }
        assert_eq!(one.result, many.result, "the results differ: {what}");
        assert_eq!(one.steps, many.steps, "the steps differ: {what}");
        let mut a: Vec<&str> = one.output.lines().collect();
        let mut b: Vec<&str> = many.output.lines().collect();
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b, "the lines printed differ: {what}");
        assert_eq!(
            one.tasks, many.tasks,
            "the effects of a task differ: {what}"
        );
    }

    /// Runs `entry` with `args` in `native` mode on 2 and on 8 threads and checks that
    /// each run agrees with `one`, the run on one thread (`assert_parallel_agrees`).
    pub fn agree_on_threads(
        ws: &Workspace,
        entry: SymbolId,
        native: Native,
        max_steps: Option<u64>,
        one: &Outcome,
        what: &str,
    ) {
        for tasks in [2, 8] {
            let (many, _) = run_entry_tasks(ws, entry, Vec::new(), native, max_steps, tasks);
            let what = format!("{native:?} on {tasks} threads at {max_steps:?}: {what}");
            assert_parallel_agrees(one, &many, &what);
        }
    }

    /// Runs `entry` with `args` in both modes and checks that the runs agree. Returns the
    /// outcome and what the run in the new mode counted.
    pub fn agree_counted(
        m: Modes,
        ws: &Workspace,
        entry: SymbolId,
        args: &[Value],
        max_steps: Option<u64>,
        what: &str,
    ) -> (Outcome, Stats) {
        let (base, base_stats) = run_entry(ws, entry, args.to_vec(), m.base, max_steps);
        if m.base == Native::Off {
            assert_eq!(
                base_stats.typed_entries, 0,
                "the bytecode run entered the typed interpreter"
            );
        }
        let (new, stats) = run_entry(ws, entry, args.to_vec(), m.new, max_steps);
        assert_eq!(base, new, "the runs differ: {what}");
        (base, stats)
    }

    /// Asserts that the new run was in the typed form and that calls went to its number
    /// functions. In `typed` mode the body of a small function can be in place in its
    /// caller (`tir::inline`), and then no call enters it, so the assertion there is
    /// that code of the run was machine code.
    fn assert_ran_typed(m: Modes, stats: &Stats, what: &str) {
        assert!(
            stats.entry_typed,
            "the run was not in the typed form: {what}"
        );
        if m.new == Native::Typed {
            assert!(
                stats.machine_entries + stats.owned_machine_entries > 0,
                "no function ran as machine code: {what}"
            );
        } else {
            assert!(
                stats.typed_entries > 0,
                "no call went to a number function: {what}"
            );
        }
    }

    /// Runs `t.name` with `args` in both modes, checks that the runs agree and that a
    /// number function ran, and returns the outcome and what the new run counted.
    pub fn agree_entry_counted(
        m: Modes,
        ws: &Workspace,
        name: &str,
        args: &[Value],
        max_steps: Option<u64>,
    ) -> (Outcome, Stats) {
        let entry = ws.lookup("t", name).expect("the program defines the entry");
        let what = format!("t.{name}({args:?})");
        let (o, stats) = agree_counted(m, ws, entry, args, max_steps, &what);
        assert_ran_typed(m, &stats, &what);
        (o, stats)
    }

    /// Like `agree_entry_counted`, without the counts.
    pub fn agree_entry(
        m: Modes,
        ws: &Workspace,
        name: &str,
        args: &[Value],
        max_steps: Option<u64>,
    ) -> Outcome {
        agree_entry_counted(m, ws, name, args, max_steps).0
    }

    /// Runs the program's `main` in both modes and checks that the runs agree.
    pub fn agree_ws(m: Modes, ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
        agree_main(m, ws, max_steps, what).0
    }

    /// Like `agree_ws`, and also returns what the new run counted.
    pub fn agree_main(
        m: Modes,
        ws: &Workspace,
        max_steps: Option<u64>,
        what: &str,
    ) -> (Outcome, Stats) {
        let entry = vm::find_entry(ws, None).expect("the program has a main");
        agree_counted(m, ws, entry, &[], max_steps, what)
    }

    /// Runs `src` in both modes and checks that the runs agree and that a number
    /// function ran. Also returns what the new run counted.
    pub fn agree_counted_src(m: Modes, src: &str, max_steps: Option<u64>) -> (Outcome, Stats) {
        let (o, stats) = agree_main(m, &workspace(&[("t.rift", src)]), max_steps, src);
        assert_ran_typed(m, &stats, src);
        (o, stats)
    }

    /// Like `agree_counted_src`, without the counts.
    pub fn agree(m: Modes, src: &str, max_steps: Option<u64>) -> Outcome {
        agree_counted_src(m, src, max_steps).0
    }

    pub fn message(o: &Outcome) -> &str {
        &o.result
            .as_ref()
            .expect_err("the run stops with an error")
            .message
    }

    pub fn frame_names(o: &Outcome) -> Vec<&str> {
        o.result
            .as_ref()
            .expect_err("the run stops with an error")
            .frames
            .iter()
            .map(|f| f.0.as_str())
            .collect()
    }

    pub fn manifest(rel: &str) -> String {
        format!("{}/{rel}", env!("CARGO_MANIFEST_DIR"))
    }

    pub const FIB: &str = "function fib(n: I64) -> I64 {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
";

    pub fn fib_agrees(m: Modes) {
        let src = program(&format!(
            "{FIB}
function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(fib(20)))
}}
"
        ));
        let o = agree(m, &src, None);
        assert_eq!(o.output, "6765\n");
    }

    pub fn mutual_recursion_agrees(m: Modes) {
        let src = program(
            "function is_even(n: I64) -> Bool {
  if n == 0 {
    return true
  }
  return is_odd(n - 1)
}

function is_odd(n: I64) -> Bool {
  if n == 0 {
    return false
  }
  return is_even(n - 1)
}

function main() -> Unit
effects { io }
{
  var i = 0
  while i < 12 {
    if is_even(i) {
      print(\"even\")
    } else {
      print(\"odd\")
    }
    i = i + 1
  }
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output.lines().count(), 12);
        assert!(o.output.starts_with("even\nodd\n"));
    }

    pub fn a_loop_with_break_and_continue_and_nested_loops_agrees(m: Modes) {
        let src = program(
            "function walk(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    i = i + 1
    if i % 3 == 0 {
      continue
    }
    if total > 1000 {
      break
    }
    var j = 0
    var inner = 0.5
    while j < i {
      j = j + 1
      if j == 4 {
        continue
      }
      if j > 6 {
        break
      }
      inner = inner * 1.5
      total = total + j
    }
    if inner > 2.0 {
      total = total + 1
    }
  }
  return total * 10 + i
}

function main() -> Unit
effects { io }
{
  print(text_of_int(walk(0)))
  print(text_of_int(walk(5)))
  print(text_of_int(walk(40)))
  print(text_of_int(walk(1000)))
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output.lines().count(), 4);
    }

    pub fn if_expressions_agree(m: Modes) {
        let src = program(
            "function pick(a: I64, b: I64, f: F64) -> I64 {
  const m = if a < b { a } else { b }
  const g = if f > 0.5 { f * 2.0 } else { 0.0 - f }
  const nested = if a > 0 { if b > 0 { 1 } else { 2 } } else { 3 }
  if g > 1.0 {
    return m + nested
  }
  return m - nested
}

function main() -> Unit
effects { io }
{
  print(text_of_int(pick(1, 2, 0.75)))
  print(text_of_int(pick(5, -2, 0.25)))
  print(text_of_int(pick(-5, 2, 3.0)))
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output, "2\n-4\n-2\n");
    }

    pub fn and_and_or_skip_a_right_side_that_would_stop_the_program(m: Modes) {
        let src = program(
            "function safe(a: I64, b: I64) -> Bool {
  return b != 0 && a / b > 1
}

function either(a: I64, b: I64) -> Bool {
  return b == 0 || a / b > 1
}

function both(a: I64, b: I64) -> I64 {
  if (b != 0 && a % b == 0) || a == 7 {
    return 1
  }
  return 0
}

function main() -> Unit
effects { io }
{
  if safe(6, 0) {
    print(\"a\")
  }
  if safe(6, 2) {
    print(\"b\")
  }
  if either(6, 0) {
    print(\"c\")
  }
  if either(6, 6) {
    print(\"d\")
  }
  print(text_of_int(both(7, 0) + both(8, 4) + both(9, 0)))
  if either(6, 1) && safe(1, 0) {
    print(\"e\")
  }
  if safe(5, 0) || either(5, 0) {
    print(\"f\")
  }
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output, "b\nc\n2\nf\n");
    }

    /// The integer kinds, how a test passes a value of each, and interesting values.
    pub fn int_kinds() -> Vec<(&'static str, Vec<i64>)> {
        vec![
            (
                "I32",
                vec![
                    0,
                    1,
                    -1,
                    2,
                    7,
                    i32::MAX as i64,
                    i32::MAX as i64 - 1,
                    i32::MIN as i64,
                    i32::MIN as i64 + 1,
                    46341,
                ],
            ),
            (
                "I64",
                vec![
                    0,
                    1,
                    -1,
                    2,
                    7,
                    i64::MAX,
                    i64::MAX - 1,
                    i64::MIN,
                    i64::MIN + 1,
                    3_037_000_500,
                ],
            ),
            ("U8", vec![0, 1, 2, 7, 15, 16, 127, 128, 254, 255]),
            (
                "U32",
                vec![
                    0,
                    1,
                    2,
                    7,
                    65_535,
                    65_536,
                    u32::MAX as i64,
                    u32::MAX as i64 - 1,
                ],
            ),
            // A `U64` is passed as its bit pattern.
            (
                "U64",
                vec![
                    0,
                    1,
                    2,
                    7,
                    1 << 32,
                    i64::MAX,
                    i64::MIN,
                    -1,
                    -2,
                    4_294_967_296,
                ],
            ),
        ]
    }

    /// A program with one function per operator for each integer kind, and an entry for
    /// each that calls it, so the entry runs as bytecode and the operator in a number
    /// function.
    pub fn int_program() -> String {
        let mut src = String::new();
        for (k, _) in int_kinds() {
            let n = k.to_lowercase();
            for (name, op) in [
                ("add", "+"),
                ("sub", "-"),
                ("mul", "*"),
                ("div", "/"),
                ("rem", "%"),
            ] {
                src.push_str(&format!(
                    "function {name}_{n}(a: {k}, b: {k}) -> {k} {{\n  return a {op} b\n}}\n\n\
                     function probe_{name}_{n}(a: {k}, b: {k}) -> {k} {{\n  return {name}_{n}(a, b)\n}}\n\n"
                ));
            }
            for (name, op) in [
                ("lt", "<"),
                ("le", "<="),
                ("gt", ">"),
                ("ge", ">="),
                ("eq", "=="),
                ("ne", "!="),
            ] {
                src.push_str(&format!(
                    "function {name}_{n}(a: {k}, b: {k}) -> Bool {{\n  return a {op} b\n}}\n\n\
                     function probe_{name}_{n}(a: {k}, b: {k}) -> Bool {{\n  return {name}_{n}(a, b)\n}}\n\n"
                ));
            }
            // Unary `-` applies to the signed kinds only.
            if k.starts_with('I') {
                src.push_str(&format!(
                    "function neg_{n}(a: {k}) -> {k} {{\n  return -a\n}}\n\n\
                     function probe_neg_{n}(a: {k}) -> {k} {{\n  return neg_{n}(a)\n}}\n\n"
                ));
            }
        }
        program(&src)
    }

    /// Runs every operator of every integer kind on each pair of `int_kinds` values.
    /// Returns what the runs in the new mode counted, added up.
    pub fn every_integer_kind_agrees_on_every_operator_at_its_limits(m: Modes) -> Stats {
        let ws = workspace(&[("t.rift", &int_program())]);
        let mut errors = std::collections::BTreeSet::new();
        let mut total = Stats::default();
        let mut add = |stats: Stats| {
            total.typed_entries += stats.typed_entries;
            total.machine_entries += stats.machine_entries;
        };
        for (k, values) in int_kinds() {
            for &a in &values {
                for name in [
                    "add", "sub", "mul", "div", "rem", "lt", "le", "gt", "ge", "eq", "ne",
                ] {
                    for &b in &values {
                        let args = [Value::Int(a), Value::Int(b)];
                        let (o, stats) = agree_entry_counted(
                            m,
                            &ws,
                            &format!("probe_{name}_{}", k.to_lowercase()),
                            &args,
                            None,
                        );
                        add(stats);
                        if let Err(f) = &o.result {
                            assert_eq!(f.frames.len(), 2, "{name} {k} ({a}, {b})");
                            errors.insert(f.message.clone());
                        }
                    }
                }
                if k.starts_with('I') {
                    let (o, stats) = agree_entry_counted(
                        m,
                        &ws,
                        &format!("probe_neg_{}", k.to_lowercase()),
                        &[Value::Int(a)],
                        None,
                    );
                    add(stats);
                    if let Err(f) = &o.result {
                        errors.insert(f.message.clone());
                    }
                }
            }
        }
        // Each kind overflows on each operator, and every kind divides by zero.
        assert!(errors.contains("division by zero"), "{errors:#?}");
        for k in ["I32", "I64", "U8", "U32", "U64"] {
            for sym in ["+", "-", "*"] {
                let msg = format!("integer overflow: the result of `{sym}` does not fit in {k}");
                assert!(errors.contains(&msg), "{msg}: {errors:#?}");
            }
        }
        for k in ["I32", "I64"] {
            for sym in ["/", "%"] {
                let msg = format!("integer overflow: the result of `{sym}` does not fit in {k}");
                assert!(errors.contains(&msg), "{msg}: {errors:#?}");
            }
        }
        total
    }

    pub const F64_PROGRAM: &str = "function add(a: F64, b: F64) -> F64 {
  return a + b
}

function sub(a: F64, b: F64) -> F64 {
  return a - b
}

function mul(a: F64, b: F64) -> F64 {
  return a * b
}

function div(a: F64, b: F64) -> F64 {
  return a / b
}

function rem(a: F64, b: F64) -> F64 {
  return a % b
}

function neg(a: F64) -> F64 {
  return -a
}

function relations(x: F64, y: F64) -> I64 {
  var n = 0
  if x < y {
    n = n + 1
  }
  if x <= y {
    n = n + 2
  }
  if x > y {
    n = n + 4
  }
  if x >= y {
    n = n + 8
  }
  if x == y {
    n = n + 16
  }
  if x != y {
    n = n + 32
  }
  const lt = x < y
  const eq = x == y
  const ne = x != y
  if lt == eq {
    n = n + 64
  }
  if !ne {
    n = n + 128
  }
  return n
}

function builtins(x: F64) -> F64 {
  return f64_round(x) + f64_floor(x) * 2.0 + f64_ceil(x) * 4.0 + f64_abs(x) * 8.0 + f64_sqrt(x) * 16.0
}

function to_int(x: F64) -> I64 {
  return int_of_f64(x)
}

function of_int(n: I64) -> F64 {
  return f64_of_int(n)
}

function probe2(which: I64, a: F64, b: F64) -> F64 {
  if which == 0 {
    return add(a, b)
  }
  if which == 1 {
    return sub(a, b)
  }
  if which == 2 {
    return mul(a, b)
  }
  if which == 3 {
    return div(a, b)
  }
  return rem(a, b)
}

function probe_neg(a: F64) -> F64 {
  return neg(a)
}

function probe_relations(a: F64, b: F64) -> I64 {
  return relations(a, b)
}

function probe_builtins(a: F64) -> F64 {
  return builtins(a)
}

function probe_to_int(a: F64) -> I64 {
  return to_int(a)
}

function probe_of_int(n: I64) -> F64 {
  return of_int(n)
}
";

    /// `F64` values at the edges: NaN, both infinities, both zeros, halves, and the
    /// largest values.
    pub const F64_EDGES: [f64; 13] = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -0.0,
        1.0,
        -1.5,
        2.5,
        9.223_372_036_854_775e18,
        i64::MIN as f64,
        i64::MAX as f64,
        f64::MAX,
        f64::MIN_POSITIVE,
    ];

    pub fn f64_agrees_on_nan_infinities_and_negative_zero(m: Modes) {
        let ws = workspace(&[("t.rift", &program(F64_PROGRAM))]);
        let mut relations = Vec::new();
        for &a in &F64_EDGES {
            for &b in &F64_EDGES {
                for which in 0..5 {
                    let args = [Value::Int(which), Value::F64(a), Value::F64(b)];
                    agree_entry(m, &ws, "probe2", &args, None);
                }
                let o = agree_entry(
                    m,
                    &ws,
                    "probe_relations",
                    &[Value::F64(a), Value::F64(b)],
                    None,
                );
                relations.push(o.result.unwrap());
            }
            agree_entry(m, &ws, "probe_neg", &[Value::F64(a)], None);
            agree_entry(m, &ws, "probe_builtins", &[Value::F64(a)], None);
            agree_entry(m, &ws, "probe_to_int", &[Value::F64(a)], None);
        }
        // NaN against anything: every relation is false except `!=`.
        assert_eq!(relations[0], "Int(96)");
        for n in [0, 1, -1, i64::MAX, i64::MIN, 1 << 53] {
            agree_entry(m, &ws, "probe_of_int", &[Value::Int(n)], None);
        }
        let o = agree_entry(m, &ws, "probe_to_int", &[Value::F64(f64::NAN)], None);
        assert_eq!(message(&o), "int_of_f64: NaN does not fit in I64");
        assert_eq!(frame_names(&o), ["t.to_int", "t.probe_to_int"]);
    }

    pub fn bool_and_unit_values_agree(m: Modes) {
        let src = program(
            "function same(a: Bool, b: Bool) -> Bool {
  return a == b && !(a != b)
}

function units(u: Unit) -> Unit {
  const v = ()
  if u == v {
    return ()
  }
  return u
}

function nothing() -> Unit {
  const x = 1
}

function main() -> Unit
effects { io }
{
  if same(true, true) && !same(true, false) {
    print(\"same\")
  }
  units(())
  nothing()
  print(\"done\")
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output, "same\ndone\n");
    }

    pub const CONTRACTS: &str = "function root(n: I64) -> I64
requires n >= 0
requires n < 1000000
{
  var r = 0
  while (r + 1) * (r + 1) <= n {
    r = r + 1
  }
  return r
}

function sign(n: I64) -> I64
ensures result >= 0 - 1 && result <= 1
ensures n != 13
{
  if n > 0 {
    if n == 7 {
      return 2
    }
    return 1
  }
  if n == 0 - 7 {
    return 0 - 2
  }
  if n == 0 {
    return 0
  }
  return 0 - 1
}

function step(x: F64) -> F64
ensures result > x
{
  return x + 1.0
}

function probe_root(n: I64) -> I64 {
  return root(n)
}

function probe_sign(n: I64) -> I64 {
  return sign(n)
}

function probe_step(x: F64) -> F64 {
  return step(x)
}
";

    pub fn requires_and_ensures_agree(m: Modes) {
        let ws = workspace(&[("t.rift", &program(CONTRACTS))]);
        let o = agree_entry(m, &ws, "probe_root", &[Value::Int(17)], None);
        assert_eq!(o.result, Ok("Int(4)".into()));
        let o = agree_entry(m, &ws, "probe_root", &[Value::Int(-1)], None);
        assert_eq!(message(&o), "`requires n >= 0` failed");
        assert_eq!(frame_names(&o), ["t.root", "t.probe_root"]);
        let o = agree_entry(m, &ws, "probe_root", &[Value::Int(1_000_000)], None);
        assert_eq!(message(&o), "`requires n < 1000000` failed");
        // `ensures` fails at each of several returns.
        for n in [7, -7] {
            let o = agree_entry(m, &ws, "probe_sign", &[Value::Int(n)], None);
            assert_eq!(
                message(&o),
                "`ensures result >= 0 - 1 && result <= 1` failed",
                "{n}"
            );
        }
        let o = agree_entry(m, &ws, "probe_sign", &[Value::Int(13)], None);
        assert_eq!(message(&o), "`ensures n != 13` failed");
        for n in [5, 0, -5] {
            let o = agree_entry(m, &ws, "probe_sign", &[Value::Int(n)], None);
            assert!(o.result.is_ok(), "{n}");
        }
        let o = agree_entry(m, &ws, "probe_step", &[Value::F64(1.5)], None);
        assert_eq!(o.result, Ok("F64(2.5)".into()));
        let o = agree_entry(m, &ws, "probe_step", &[Value::F64(f64::NAN)], None);
        assert_eq!(message(&o), "`ensures result > x` failed");
        let o = agree_entry(m, &ws, "probe_step", &[Value::F64(f64::INFINITY)], None);
        assert_eq!(message(&o), "`ensures result > x` failed");
    }

    /// `main`, `first`, and `second` run as bytecode (`first` uses text). `n1` to `n5` are
    /// number functions; `n5` divides by zero.
    pub const FIVE_DEEP: &str = "function n5(x: I64) -> I64 {
  return 100 / (x - 5)
}

function n4(x: I64) -> I64 {
  return n5(x + 1) + 1
}

function n3(x: I64) -> I64 {
  const y = n4(x + 1)
  return y
}

function n2(x: I64) -> I64 {
  var i = 0
  var s = 0
  while i < 2 {
    s = s + n3(x + 1)
    i = i + 1
  }
  return s
}

function n1(x: I64) -> I64 {
  return n2(x + 1) * 2
}

function second(x: I64) -> I64 {
  const label = \"second\"
  return n1(x) + text_length(label)
}

function first(x: I64) -> I64 {
  return second(x)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(first(0)))
  print(text_of_int(first(1)))
}
";

    pub fn an_error_five_number_calls_deep_under_three_bytecode_frames_has_the_whole_call_stack(
        m: Modes,
    ) {
        let o = agree(m, &program(FIVE_DEEP), None);
        assert_eq!(o.output.lines().count(), 1);
        assert_eq!(message(&o), "division by zero");
        assert_eq!(
            frame_names(&o),
            [
                "t.n5", "t.n4", "t.n3", "t.n2", "t.n1", "t.second", "t.first", "t.main"
            ]
        );
    }

    /// `down(depth)` recurses `depth` calls deep from `main`.
    pub fn recursion(depth: u32) -> String {
        program(&format!(
            "function down(n: I64) -> I64
{{
  if n == 0 {{
    return 0
  }}
  return down(n - 1) + 1
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(down({depth})))
}}
"
        ))
    }

    pub fn recursion_99_000_deep_agrees(m: Modes) {
        let o = agree(m, &recursion(99_000), None);
        assert_eq!(o.output, "99000\n");
        assert_eq!(o.steps, 99_003);
    }

    pub fn recursion_200_000_deep_stops_with_the_same_forty_frames(m: Modes) {
        let o = agree(m, &recursion(200_000), None);
        assert_eq!(message(&o), "stack overflow: more than 100000 nested calls");
        let f = o.result.as_ref().unwrap_err();
        assert_eq!(f.frames.len(), 40);
        assert_eq!(f.omitted, 100_000 - 40);
        assert_eq!(f.frames[39].0, "t.main");
    }

    /// Bytecode and number functions call each other: loops, recursion, a prelude
    /// function written in Rift, a built-in, and function values.
    pub const MIXED: &str = "function sum_to(x: I64) -> I64
{
  var s = 0
  var i = 0
  while i < x {
    s = s + i
    i = i + 1
  }
  return s
}

function tri(n: I64) -> I64 {
  if n <= 0 {
    return 0
  }
  return n + tri(n - 1)
}

function norm(x: F64, y: F64) -> F64 {
  return f64_sqrt(x * x + y * y)
}

function twice(f: fn(I64) -> I64, x: I64) -> I64
{
  return f(f(x))
}

function main() -> Unit
effects { io }
{
  var t = 0
  var j = 0
  while j < 6 {
    const k = j
    t = t + sum_to(j) + twice(fn(y: I64) -> I64 { return y + k }, j) + twice(tri, j % 3)
    t = t + int_max(int_abs(0 - j), 3)
    j = j + 1
  }
  const doubled = list_map<I64, I64>([t, j], tri)
  print(text_of_int(doubled[0] + doubled[1]))
  print(text_of_f64(norm(3.0, 4.0)))
}
";

    pub fn every_step_limit_from_1_to_300_agrees_on_mixed_code(m: Modes) {
        let ws = workspace(&[("t.rift", &program(MIXED))]);
        let o = agree_ws(m, &ws, None, "no step limit");
        assert_eq!(o.result, Ok("Unit".into()));
        let mut stopped = 0;
        for limit in 1..=300 {
            let o = agree_ws(m, &ws, Some(limit), &format!("step limit {limit}"));
            if o.result.is_err() {
                stopped += 1;
            }
        }
        assert!(o.steps > 200 && o.steps < 300, "{} steps", o.steps);
        // A limit stops the run when the run counts more steps than the limit.
        assert_eq!(stopped, o.steps - 1);
    }

    pub fn a_number_function_passed_as_a_function_value_to_list_map_agrees(m: Modes) {
        let src = program(
            "function inverse(x: I64) -> I64 {
  return 100 / x
}

function main() -> Unit
effects { io }
{
  const a = list_map<I64, I64>([1, 2, 4], inverse)
  print(text_of_int(a[0] + a[1] + a[2]))
  const b = list_map<I64, I64>([5, 0, 3], inverse)
  print(text_of_int(b[0]))
}
",
        );
        // Since plan 047 `main` and `list_map` run in the typed form, and `inverse` is
        // called through a function value there.
        let (o, stats) = agree_main(m, &workspace(&[("t.rift", &src)]), None, &src);
        assert!(stats.entry_typed);
        assert_eq!(o.output, "175\n");
        assert_eq!(message(&o), "division by zero");
        let names = frame_names(&o);
        assert_eq!(names.len(), 3, "{names:?}");
        assert_eq!(names[0], "t.inverse");
        assert!(names[1].ends_with("list_map"), "{names:?}");
        assert_eq!(names[2], "t.main");
    }

    /// Runs the 2,000 generated function programs. Returns what the runs in the new mode
    /// counted, added up.
    pub fn generated_number_functions_agree(m: Modes) -> Stats {
        let mut rng = numbers::Rng(numbers::SEED);
        let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
        let (mut functions, mut qualify, mut called) = (0, 0, 0);
        let mut total = Stats::default();
        for n in 0..2000 {
            let (src, count, next) = numbers::generated_function_program(rng);
            rng = next;
            let ws = workspace(&[("t.rift", &src)]);
            functions += count;
            for id in 0..ws.headers.len() as SymbolId {
                if ws.qualified_name(id).starts_with("t.final_")
                    && rift::tir::qualifies(&ws, id).is_ok()
                {
                    qualify += 1;
                }
            }
            let (o, stats) = agree_main(m, &ws, Some(5000), &format!("program {n}:\n{src}"));
            total.typed_entries += stats.typed_entries;
            total.machine_entries += stats.machine_entries;
            // `main` calls the functions in order and stops at the first error.
            called += match &o.result {
                Ok(_) => count,
                Err(_) => o.output.lines().count() + 1,
            } as u64;
            match &o.result {
                Ok(_) => normal += 1,
                Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
                Err(_) => by_error += 1,
            }
        }
        println!(
            "functions: {functions}, number functions: {qualify}; calls: {called}, to number functions: {}, as machine code: {}",
            total.typed_entries, total.machine_entries
        );
        println!(
            "ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}"
        );
        assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
        // Every generated function is a number function, and every call runs it typed.
        assert_eq!(qualify, functions);
        assert_eq!(total.typed_entries, called);
        total
    }

    pub fn editing_a_callee_keeps_the_next_run_right(m: Modes) {
        let src = program(
            "function helper(n: I64) -> I64 {
  return n + 1
}

function caller(n: I64) -> I64 {
  return helper(n) * 2
}

function main() -> Unit
effects { io }
{
  print(text_of_int(caller(41)))
}
",
        );
        let mut ws = workspace(&[("t.rift", &src)]);
        let (o, stats) = agree_main(m, &ws, None, "before the edit");
        assert_eq!(o.output, "84\n");
        assert_ran_typed(m, &stats, &src);
        let helper = ws.lookup("t", "helper").unwrap();
        // The signature stays, so the caller's bytecode and typed form stay.
        let body = "return n - 39";
        let text = ws.def_text(helper).replace("return n + 1", body);
        ws.replace_def(helper, text);
        let errors: Vec<_> = diags_of(&ws)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(errors.is_empty(), "{errors:#?}");
        let (o, stats) = agree_main(m, &ws, None, "after the edit");
        assert_eq!(o.output, "4\n");
        assert_ran_typed(m, &stats, &src);
        let text = ws.def_text(helper).replace(body, "return n - 1");
        ws.replace_def(helper, text);
        let (o, stats) = agree_main(m, &ws, None, "after the second edit");
        assert_eq!(o.output, "80\n");
        assert_ran_typed(m, &stats, &src);
    }

    pub fn an_overflow_in_x_equals_x_plus_a_negative_literal_reports_x(m: Modes) {
        // The bytecode runs `x = x + -k` as one instruction whose error points at `x`.
        let src = program(
            "function down(n: I64) -> I64 {
  var x = n
  x = x + -1
  x = (x + (-9223372036854775807))
  var y = x + -1
  return y
}

function main() -> Unit
effects { io }
{
  print(text_of_int(down(5)))
  print(text_of_int(down(0 - 9223372036854775807 + 10)))
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output, "-9223372036854775804\n");
        let f = o.result.as_ref().unwrap_err();
        assert_eq!(f.frames[0], ("t.down".to_string(), Some((6, 8))));
    }

    pub const BENCHMARKS: [&str; 10] = [
        "fib", "json", "loop", "nbody", "records", "sieve", "sort", "strings", "trees", "wordfreq",
    ];

    pub fn every_benchmark_program_agrees(m: Modes) {
        for name in BENCHMARKS {
            let path = manifest(&format!("bench/lang/rift/{name}.rift"));
            let text = std::fs::read_to_string(&path).unwrap();
            let ws = workspace(&[(&format!("{name}.rift"), &text)]);
            let o = agree_ws(m, &ws, None, &path);
            assert_eq!(o.result, Ok("Unit".into()), "{name}");
            assert!(!o.output.is_empty(), "{name} printed nothing");
        }
    }
}

/// Generated number programs: nested `while` loops over `I64` and `F64` locals that
/// print every local at the end. `tests/review_native.rs` and
/// `tests/review_functions.rs` run the same programs.
pub mod numbers {
    /// The seed the tests start from.
    pub const SEED: u64 = 0x2545_F491_4F6C_DD1D;

    /// A small xorshift generator, so the test needs no dependency.
    pub struct Rng(pub u64);

    impl Rng {
        pub fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        pub fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        pub fn chance(&mut self, percent: u64) -> bool {
            self.below(100) < percent
        }

        pub fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
            items[self.below(items.len() as u64) as usize]
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Int,
        Float,
    }

    /// A constant of this kind: small values, and values at the edges of the range.
    /// Negative values are mostly written as a subtraction, because the compiler does not
    /// give a negated literal the typed instructions, and a loop with other instructions
    /// stays in the interpreter.
    fn constant(rng: &mut Rng, kind: Kind) -> String {
        if rng.chance(3) {
            let negated = match kind {
                Kind::Int => &["(-1)", "(-9223372036854775808)"],
                Kind::Float => &["(-1.0)", "(-0.0)"],
            };
            return rng.pick(negated).to_string();
        }
        let (small, extreme): (&[&str], &[&str]) = match kind {
            Kind::Int => (
                &["0", "1", "2", "3", "7", "(0 - 1)", "(0 - 2)"],
                &[
                    "9223372036854775807",
                    "(0 - 9223372036854775807 - 1)",
                    "0",
                    "1",
                    "(0 - 1)",
                    "3037000500",
                ],
            ),
            Kind::Float => (
                &[
                    "0.0",
                    "1.0",
                    "2.0",
                    "0.5",
                    "(0.0 - 1.0)",
                    "(0.0 / (0.0 - 1.0))",
                    "3.0",
                ],
                &[
                    "(0.0 / 0.0)",
                    "(1.0 / 0.0)",
                    "((0.0 - 1.0) / 0.0)",
                    "0.0",
                    "100000000000000000000.0",
                ],
            ),
        };
        if rng.chance(10) {
            rng.pick(extreme).to_string()
        } else {
            rng.pick(small).to_string()
        }
    }

    /// The generator's state: the variables in scope with their kinds, and the loop depth.
    struct Gen {
        rng: Rng,
        vars: Vec<(String, Kind)>,
        counters: usize,
        /// Whether statements may use the list `xs`, its alias `ys`, and the text `s`.
        owned: bool,
    }

    impl Gen {
        fn names(&self, kind: Kind) -> Vec<String> {
            self.vars
                .iter()
                .filter(|(_, k)| *k == kind)
                .map(|(n, _)| n.clone())
                .collect()
        }

        /// A random expression of `kind`, fully parenthesized.
        fn tree(&mut self, kind: Kind, depth: u32) -> String {
            let names = self.names(kind);
            if depth == 0 || self.rng.chance(30) {
                if !names.is_empty() && self.rng.chance(60) {
                    return names[self.rng.below(names.len() as u64) as usize].clone();
                }
                return constant(&mut self.rng, kind);
            }
            if self.rng.chance(10) {
                let inner = self.tree(kind, depth - 1);
                // A negated literal stays in the interpreter, as with `constant`.
                if inner.starts_with(|c: char| c.is_ascii_digit()) && !self.rng.chance(10) {
                    let zero = match kind {
                        Kind::Int => "0",
                        Kind::Float => "0.0",
                    };
                    return format!("({zero} - {inner})");
                }
                return format!("(-({inner}))");
            }
            let op = match kind {
                Kind::Int => self.rng.pick(&["+", "+", "-", "-", "*", "*", "/", "%"]),
                // `%` on `F64` keeps a loop in the interpreter; keep it rare.
                Kind::Float => {
                    if self.rng.below(200) == 0 {
                        "%"
                    } else {
                        self.rng.pick(&["+", "-", "*", "/"])
                    }
                }
            };
            let l = self.tree(kind, depth - 1);
            let r = self.tree(kind, depth - 1);
            format!("({l} {op} {r})")
        }

        fn condition(&mut self) -> String {
            let kind = self.vars[self.rng.below(self.vars.len() as u64) as usize].1;
            let rel = self.rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
            let l = self.tree(kind, 1);
            let r = self.tree(kind, 1);
            format!("{l} {rel} {r}")
        }

        fn assign(&mut self, indent: &str) -> String {
            let (name, kind) = self.vars[self.rng.below(self.vars.len() as u64) as usize].clone();
            let depth = 1 + self.rng.below(2) as u32;
            format!("{indent}{name} = {}\n", self.tree(kind, depth))
        }

        /// A `while` loop with its counter, at nesting level `level` (1 is outermost).
        fn while_loop(&mut self, indent: &str, level: u32) -> String {
            let n = format!("n{}", self.counters);
            self.counters += 1;
            // A large bound runs into the step limit.
            let bound = self.rng.pick(&["2", "3", "4", "6", "9", "1000000"]);
            let inner = format!("{indent}  ");
            let mut out = format!("{indent}var {n} = 0\n{indent}while {n} < {bound} {{\n");
            let count = 3 + self.rng.below(10);
            for _ in 0..count {
                out.push_str(&self.statement(&inner, level));
            }
            out.push_str(&format!("{inner}{n} = {n} + 1\n{indent}}}\n"));
            out
        }

        fn statement(&mut self, indent: &str, level: u32) -> String {
            let inner = format!("{indent}  ");
            if self.owned && self.rng.chance(40) {
                return self.owned_statement(indent);
            }
            match self.rng.below(100) {
                0..=54 => self.assign(indent),
                55..=69 => {
                    let c = self.condition();
                    let mut s = format!("{indent}if {c} {{\n{}", self.assign(&inner));
                    if self.rng.chance(50) {
                        s.push_str(&format!("{indent}}} else {{\n{}", self.assign(&inner)));
                    }
                    s.push_str(&format!("{indent}}}\n"));
                    s
                }
                70..=79 => {
                    let c = self.condition();
                    format!("{indent}if {c} {{\n{inner}break\n{indent}}}\n")
                }
                80..=81 => {
                    let c = self.condition();
                    format!("{indent}if {c} {{\n{inner}continue\n{indent}}}\n")
                }
                _ if level < 3 => self.while_loop(indent, level + 1),
                _ => self.assign(indent),
            }
        }
    }

    impl Gen {
        /// A statement on the list `xs`, its alias `ys`, or the text `s`: a push, a set,
        /// an index, a concatenation, a compare, a copy of the list, or a `for` loop.
        fn owned_statement(&mut self, indent: &str) -> String {
            let inner = format!("{indent}  ");
            let ints = self.names(Kind::Int);
            let int_var = (!ints.is_empty())
                .then(|| ints[self.rng.below(ints.len() as u64) as usize].clone());
            match self.rng.below(9) {
                0 => format!(
                    "{indent}xs = list_push<I64>(xs, {})\n",
                    self.tree(Kind::Int, 1)
                ),
                1 => {
                    let k = self.rng.below(5);
                    format!(
                        "{indent}if list_length<I64>(xs) > {k} {{\n{inner}xs = list_set<I64>(xs, {k}, {})\n{indent}}}\n",
                        self.tree(Kind::Int, 1)
                    )
                }
                2 => {
                    // Index 3 is outside the list until something is pushed.
                    let k = self.rng.below(4);
                    match int_var {
                        Some(v) => format!("{indent}{v} = xs[{k}]\n"),
                        None => format!("{indent}s = s + text_of_int(xs[{k}])\n"),
                    }
                }
                3 => {
                    let piece = match self.rng.below(3) {
                        0 => format!("text_of_int({})", self.tree(Kind::Int, 1)),
                        1 => format!("text_of_f64({})", self.tree(Kind::Float, 1)),
                        _ => "\"x\"".to_string(),
                    };
                    format!("{indent}s = s + {piece}\n")
                }
                4 => {
                    let rel = self.rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
                    let other = self
                        .rng
                        .pick(&["\"s\"", "\"s1\"", "\"sx\"", "s + \"\"", "\"\""]);
                    format!(
                        "{indent}if s {rel} {other} {{\n{}{indent}}}\n",
                        self.owned_or_assign(&inner)
                    )
                }
                5 => format!("{indent}ys = xs\n"),
                6 => format!(
                    "{indent}ys = list_push<I64>(ys, {})\n",
                    self.tree(Kind::Int, 1)
                ),
                7 => {
                    let e = format!("e{}", self.counters);
                    self.counters += 1;
                    let body = match int_var {
                        Some(v) => format!("{inner}{v} = {v} + {e}\n"),
                        None => format!("{inner}s = s + text_of_int({e})\n"),
                    };
                    let stop = if self.rng.chance(30) {
                        format!("{inner}if {e} > 2 {{\n{inner}  break\n{inner}}}\n")
                    } else {
                        String::new()
                    };
                    format!("{indent}for {e} in xs {{\n{stop}{body}{indent}}}\n")
                }
                _ => match int_var {
                    Some(v) => format!("{indent}{v} = list_length<I64>(xs) + text_length(s)\n"),
                    None => format!("{indent}s = text_slice(s, 0, text_length(s) / 2)\n"),
                },
            }
        }

        fn owned_or_assign(&mut self, indent: &str) -> String {
            if self.rng.chance(50) {
                self.owned_statement(indent)
            } else {
                self.assign(indent)
            }
        }
    }

    /// A program `t.main` with one to three nested `while` loops over two to six `I64` and `F64` locals.
    pub fn generated_program(rng: Rng) -> (String, Rng) {
        let (mut body, vars, rng) = generated_body(rng);
        for (name, kind) in &vars {
            let show = match kind {
                Kind::Int => "text_of_int",
                Kind::Float => "text_of_f64",
            };
            body.push_str(&format!("  print({show}({name}))\n"));
        }
        let src = format!("module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}}}\n");
        (src, rng)
    }

    /// The program `generated_program` makes from the same generator state, with the
    /// locals and the loops in functions: one function for each local, which returns that
    /// local. `t.main` calls each function in turn and prints the result. Also returns the
    /// number of functions.
    pub fn generated_function_program(rng: Rng) -> (String, usize, Rng) {
        let (body, vars, rng) = generated_body(rng);
        let mut functions = String::new();
        let mut prints = String::new();
        for (name, kind) in &vars {
            let (ty, show) = match kind {
                Kind::Int => ("I64", "text_of_int"),
                Kind::Float => ("F64", "text_of_f64"),
            };
            functions.push_str(&format!(
                "function final_{name}() -> {ty} {{\n{body}  return {name}\n}}\n\n"
            ));
            prints.push_str(&format!("  print({show}(final_{name}()))\n"));
        }
        let src = format!(
            "module t\n\n{functions}function main() -> Unit\neffects {{ io }}\n{{\n{prints}}}\n"
        );
        (src, vars.len(), rng)
    }

    /// Like `generated_function_program`, with a list of numbers `xs`, a second name
    /// `ys` for it, and a text `s` among the locals: pushes, sets, indexes,
    /// concatenations, compares, and `for` loops on them. Each function takes the list
    /// and the text, and `t.main` uses its list after each call.
    pub fn generated_owned_program(rng: Rng) -> (String, Rng) {
        let (body, vars, rng) = generated_body_with(rng, true);
        let start = "  var xs = start\n  var ys = start\n  var s = label\n";
        let params = "start: List<I64>, label: Text";
        let mut functions = String::new();
        let mut prints = String::new();
        for (name, kind) in &vars {
            let (ty, show) = match kind {
                Kind::Int => ("I64", "text_of_int"),
                Kind::Float => ("F64", "text_of_f64"),
            };
            functions.push_str(&format!(
                "function final_{name}({params}) -> {ty} {{\n{start}{body}  return {name}\n}}\n\n"
            ));
            prints.push_str(&format!("  print({show}(final_{name}(seed, \"s\")))\n"));
        }
        functions.push_str(&format!(
            "function final_list({params}) -> List<I64> {{\n{start}{body}  return list_concat<I64>(xs, ys)\n}}\n\n"
        ));
        functions.push_str(&format!(
            "function final_text({params}) -> Text {{\n{start}{body}  return s\n}}\n\n"
        ));
        prints.push_str("  const out = final_list(seed, \"s\")\n");
        prints.push_str(
            "  print(text_of_int(list_length<I64>(out)) + \" \" + text_of_int(list_length<I64>(seed)))\n",
        );
        prints.push_str("  print(final_text(seed, \"s\"))\n");
        let src = format!(
            "module t\n\n{functions}function main() -> Unit\neffects {{ io }}\n{{\n  const seed = [1, 2, 3]\n{prints}}}\n"
        );
        (src, rng)
    }

    /// The locals and the loops of a generated program, the locals with their kinds, and
    /// the generator's next state.
    fn generated_body(rng: Rng) -> (String, Vec<(String, Kind)>, Rng) {
        generated_body_with(rng, false)
    }

    /// `generated_body`, with statements on `xs`, `ys`, and `s` when `owned`.
    fn generated_body_with(rng: Rng, owned: bool) -> (String, Vec<(String, Kind)>, Rng) {
        let mut g = Gen {
            rng,
            vars: Vec::new(),
            counters: 0,
            owned,
        };
        // A third of the programs use only `I64` locals and a third only `F64` locals, so
        // their loops have no temporary slot that holds both kinds.
        let mode = g.rng.below(3);
        let nvars = 2 + g.rng.below(5);
        let mut body = String::new();
        for v in 0..nvars {
            let kind = match mode {
                0 => Kind::Int,
                1 => Kind::Float,
                _ if g.rng.chance(50) => Kind::Int,
                _ => Kind::Float,
            };
            let value = constant(&mut g.rng, kind);
            body.push_str(&format!("  var v{v} = {value}\n"));
            g.vars.push((format!("v{v}"), kind));
        }
        body.push_str(&g.while_loop("  ", 1));
        (body, g.vars, g.rng)
    }
}

/// Programs with owned values (plan 042), and the checks that run them in two modes.
/// `tests/review_owned.rs` compares `off` with `tir`, and `tests/review_owned_code.rs`
/// compares `tir` with `typed`. A check of a program whose `main` has a typed form returns
/// what the run in the new mode counted.
pub mod owned {
    use super::modes::*;
    use super::numbers;
    use super::{TestDir, assert_linear};
    use rift::check::SymbolId;
    use rift::host::{Host, LiveHost, ReplayHost, Trace, write_trace};
    use rift::store::Workspace;
    use rift::vm::{self, Limits, Native, Stats};

    /// Runs the program's `main` in both modes and checks that the runs agree, and that
    /// the run in the new mode ran in the typed form from its start exactly when `main`
    /// has a typed form. Also returns what the new run counted.
    pub fn agree_typed(
        m: Modes,
        ws: &Workspace,
        max_steps: Option<u64>,
        what: &str,
    ) -> (Outcome, Stats) {
        let (o, stats) = agree_main(m, ws, max_steps, what);
        let main = vm::find_entry(ws, None).unwrap();
        let typed = rift::tir::qualifies(ws, main).is_ok();
        assert_eq!(stats.entry_typed, typed, "{what}");
        (o, stats)
    }

    /// Like `agree_typed`, for a program whose `main` has a typed form.
    pub fn agree_owned(m: Modes, src: &str, max_steps: Option<u64>) -> (Outcome, Stats) {
        let ws = workspace(&[("t.rift", src)]);
        if let Err(reason) = qualifies(&ws, "main") {
            panic!("`main` has no typed form: {reason}");
        }
        agree_typed(m, &ws, max_steps, src)
    }

    /// Like `agree_typed`, for a program whose `main` has no typed form.
    pub fn agree_bytecode(m: Modes, src: &str) -> Outcome {
        let ws = workspace(&[("t.rift", src)]);
        assert!(qualifies(&ws, "main").is_err());
        agree_typed(m, &ws, None, src).0
    }

    /// Whether `t.name` runs in the typed form, with every function it can call.
    pub fn qualifies(ws: &Workspace, name: &str) -> Result<(), String> {
        let id = ws
            .lookup("t", name)
            .expect("the program defines the function");
        rift::tir::qualifies(ws, id)
    }

    pub const TEXT: &str = "function shout(s: Text) -> Text {
  return text_upper(s) + \"!\"
}

function relations(a: Text, b: Text) -> Text {
  var out = \"\"
  if a < b {
    out = out + \"<\"
  }
  if a <= b {
    out = out + \"<=\"
  }
  if a > b {
    out = out + \">\"
  }
  if a >= b {
    out = out + \">=\"
  }
  if a == b {
    out = out + \"==\"
  }
  if a != b {
    out = out + \"!=\"
  }
  return out
}

function main() -> Unit
effects { io }
{
  const greeting = \"hello\" + \", \" + \"world\"
  print(greeting)
  print(shout(greeting))
  print(relations(\"abc\", \"abd\"))
  print(relations(\"abc\", \"abc\"))
  print(relations(\"b\", \"abc\"))
  print(relations(\"\", \"a\"))
  print(relations(\"z\", \"\u{e9}\"))
  print(text_of_int(text_length(\"\u{e9}t\u{e9}\")))
  print(text_slice(\"\u{e9}t\u{e9} long\", 1, 4))
  print(text_of_f64(2.5))
  print(text_of_f64_fixed(2.25, 1))
  print(text_trim(\"  padded  \") + \"|\")
  print(text_replace(\"a-b-c\", \"-\", \"+\"))
  print(text_lower(\"MiXeD\"))
  if text_contains(greeting, \"world\") && text_starts_with(greeting, \"he\") && text_ends_with(greeting, \"ld\") {
    print(\"found\")
  }
  print(text_join(text_split(\"a,b,c\", \",\"), \";\"))
  print(text_join(text_chars(\"xyz\"), \".\"))
  print(text_of_codes(text_codes(\"code\")))
  print(text_of_int(0 - 17))
}
";

    pub fn text_literals_concatenation_compares_and_built_ins_agree(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(TEXT), None);
        assert_eq!(o.result, Ok("Unit".into()));
        assert_eq!(
            o.output,
            "hello, world\nHELLO, WORLD!\n<<=!=\n<=>===\n>>=!=\n<<=!=\n<<=!=\n3\nt\u{e9} \n2.5\n2.2\npadded|\na+b+c\nmixed\nfound\na;b;c\nx.y.z\ncode\n-17\n"
        );
        stats
    }

    pub const OPTION: &str = "function position(s: Text, part: Text) -> I64 {
  match text_find(s, part) {
    Some(i) => {
      return i
    }
    None => {
      return 0 - 1
    }
  }
}

function main() -> Unit
effects { io }
{
  print(text_of_int(position(\"hello\", \"ll\")))
  print(text_of_int(position(\"hello\", \"z\")))
}
";

    /// `text_find` returns an `Option`, which the typed form holds since plan 044, so the
    /// function that calls it and matches on the result runs there too.
    pub fn a_text_built_in_that_returns_an_option_runs_with_its_caller_in_the_typed_form(m: Modes) {
        let src = program(OPTION);
        let (o, _) = agree_owned(m, &src, None);
        assert_eq!(o.output, "2\n-1\n");
        let ws = workspace(&[("t.rift", &src)]);
        assert_eq!(qualifies(&ws, "position"), Ok(()));
    }

    pub const THREE_DEEP: &str = "function cut(s: Text, n: I64) -> Text {
  return text_slice(s, 0, n)
}

function middle(s: Text, n: I64) -> Text {
  return cut(s + \"!\", n)
}

function outer(s: Text, n: I64) -> Text {
  return middle(s, n + 1)
}

function main() -> Unit
effects { io }
{
  print(outer(\"abc\", 2))
  print(outer(\"abc\", 10))
}
";

    pub fn a_bad_text_slice_three_calls_deep_reports_every_frame(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(THREE_DEEP), None);
        assert_eq!(o.output, "abc\n");
        assert_eq!(frame_names(&o), ["t.cut", "t.middle", "t.outer", "t.main"]);
        assert!(message(&o).contains("text_slice"), "{}", message(&o));
        stats
    }

    pub const LISTS: &str = "function sum(xs: List<I64>) -> I64 {
  var total = 0
  for x in xs {
    total = total + x
  }
  return total
}

function sum_odd_below(xs: List<I64>, limit: I64) -> I64 {
  var total = 0
  for x in xs {
    if x % 2 == 0 {
      continue
    }
    if x > limit {
      break
    }
    total = total + x
  }
  return total
}

function first_above(xs: List<I64>, limit: I64) -> I64 {
  for x in xs {
    if x > limit {
      return x
    }
  }
  return 0 - 1
}

function floats(xs: List<F64>) -> F64 {
  var total = 0.0
  for x in xs {
    total = total + x * 0.5
  }
  return total
}

function main() -> Unit
effects { io }
{
  var xs = [3, 1, 4, 1, 5, 9, 2, 6]
  print(text_of_int(sum(xs)))
  print(text_of_int(sum_odd_below(xs, 6)))
  print(text_of_int(first_above(xs, 4)))
  print(text_of_int(first_above(xs, 40)))
  xs = list_push<I64>(xs, 7)
  xs = list_set<I64>(xs, 0, 30)
  print(text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(xs[0]) + \" \" + text_of_int(xs[8]))
  const part = list_slice<I64>(xs, 2, 5)
  print(text_of_int(sum(part)) + \" \" + text_of_int(list_length<I64>(part)))
  const sorted = list_sort<I64>(xs)
  print(text_of_int(sorted[0]) + \" \" + text_of_int(sorted[8]))
  print(text_of_int(sum(list_reverse<I64>(list_range(0, 5)))))
  print(text_of_int(sum(list_concat<I64>([1, 2], [3]))))
  print(text_of_int(sum(list_insert<I64>(list_remove<I64>(xs, 0), 0, 100))))
  if list_contains<I64>(xs, 9) {
    print(\"has 9\")
  }
  const grid = [[1, 2], [3, 4, 5], []]
  var cells = 0
  for row in grid {
    for cell in row {
      cells = cells + cell
    }
  }
  print(text_of_int(cells) + \" \" + text_of_int(grid[1][2]) + \" \" + text_of_int(list_length<List<I64>>(list_push<List<I64>>(grid, [6]))))
  const names = [\"ada\", \"bob\", \"cy\"]
  var joined = \"\"
  for n in names {
    joined = joined + n + \"/\"
  }
  print(joined + text_join(names, \",\"))
  print(text_of_f64(floats([1.5, 2.25, 0.0 - 4.0])))
  const flags = [true, false, true]
  if flags[0] && !flags[1] {
    print(\"flags\")
  }
  print(text_of_int(xs[20]))
}
";

    pub fn list_literals_indexing_built_ins_and_for_loops_agree(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(LISTS), None);
        assert_eq!(
            o.output,
            "31\n10\n5\n-1\n9 30 7\n10 3\n1 30\n10\n6\n135\nhas 9\n15 5 4\nada/bob/cy/ada,bob,cy\n-0.125\nflags\n"
        );
        assert_eq!(message(&o), "index 20 is outside the list (length 9)");
        assert_eq!(frame_names(&o), ["t.main"]);
        stats
    }

    pub const MAPS: &str = "function count_words(words: List<Text>) -> Map<Text, I64> {
  var counts = map_empty<Text, I64>()
  var seen: List<Text> = []
  for w in words {
    if map_has<Text, I64>(counts, w) {
      seen = list_push<Text>(seen, w)
    }
    counts = map_set<Text, I64>(counts, w, text_length(w))
  }
  return counts
}

function main() -> Unit
effects { io }
{
  var counts = count_words(text_split(\"the cat and the hat and the end\", \" \"))
  print(text_of_int(map_size<Text, I64>(counts)))
  print(text_join(map_keys<Text, I64>(counts), \",\"))
  var total = 0
  for v in map_values<Text, I64>(counts) {
    total = total + v
  }
  print(text_of_int(total))
  counts = map_remove<Text, I64>(counts, \"cat\")
  counts = map_remove<Text, I64>(counts, \"dog\")
  print(text_of_int(map_size<Text, I64>(counts)))
  var squares = map_empty<I64, F64>()
  var i = 0
  while i < 5 {
    squares = map_set<I64, F64>(squares, i * i, f64_of_int(i) / 2.0)
    i = i + 1
  }
  if map_has<I64, F64>(squares, 16) && !map_has<I64, F64>(squares, 15) {
    print(\"squares\")
  }
  print(text_of_int(list_length<I64>(map_keys<I64, F64>(squares))))
}
";

    pub fn maps_through_their_built_ins_agree(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(MAPS), None);
        assert_eq!(o.result, Ok("Unit".into()));
        assert_eq!(o.output, "5\nthe,cat,and,hat,end\n15\n4\nsquares\n5\n");
        stats
    }

    pub const SHAPES: &str = "function grow(xs: List<I64>, x: I64) -> List<I64> {
  return list_push<I64>(xs, x)
}

function find_name(names: List<Text>, start: Text) -> Text {
  var i = 0
  while i < list_length<Text>(names) {
    const name = names[i]
    if text_starts_with(name, start) {
      return name
    }
    i = i + 1
  }
  return \"none\"
}

function pick(flag: Bool, n: I64) -> Text {
  const label = \"n\" + text_of_int(n)
  if flag {
    return label + \"?\"
  }
  return \"skipped\"
}

function main() -> Unit
effects { io }
{
  const a = [1, 2]
  const b = list_push<I64>(a, 3)
  print(text_of_int(list_length<I64>(a)) + \" \" + text_of_int(list_length<I64>(b)))
  const c = grow(b, 4)
  print(text_of_int(list_length<I64>(b)) + \" \" + text_of_int(list_length<I64>(c)))
  print(pick(true, 1) + \" \" + pick(false, 2))
  var s = \"\"
  var i = 0
  while i < 5 {
    s = s + text_of_int(i)
    i = i + 1
  }
  print(s)
  print(find_name([\"apple\", \"banana\", \"cherry\"], \"b\") + \" \" + find_name([\"apple\"], \"z\"))
  var xs = [1]
  xs = [2, 3]
  xs = list_push<I64>(xs, 4)
  print(text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(xs[0]))
  var doubled: List<I64> = []
  for x in xs {
    doubled = list_push<I64>(doubled, x * 2)
  }
  print(text_of_int(doubled[2]))
  var again = xs
  for x in xs {
    again = list_push<I64>(again, x)
  }
  print(text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(list_length<I64>(again)))
  const twice = s + s
  if twice == \"0123401234\" {
    print(twice)
  }
}
";

    pub fn every_ownership_shape_agrees(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(SHAPES), None);
        assert_eq!(o.result, Ok("Unit".into()));
        assert_eq!(
            o.output,
            "2 3\n3 4\nn1? skipped\n01234\nbanana none\n3 2\n8\n3 6\n0123401234\n"
        );
        stats
    }

    /// `n` pushes onto a list.
    fn pushes(n: u64) -> String {
        format!(
            "function main() -> Unit
effects {{ io }}
{{
  var items: List<I64> = []
  var i = 0
  while i < {n} {{
    items = list_push<I64>(items, i)
    i = i + 1
  }}
  print(text_of_int(list_length<I64>(items)) + \" \" + text_of_int(items[{n} - 1]))
}}
"
        )
    }

    /// Runs 250,000 and one million pushes in `native` mode alone, and checks that the
    /// bytes allocated on this thread, which `allocated` reads, grow in proportion: a
    /// copy on each push would allocate the list again. Returns what the run of one
    /// million pushes counted.
    pub fn one_million_pushes_change_the_list_in_place(
        native: Native,
        allocated: fn() -> u64,
    ) -> Stats {
        let mut last = Stats::default();
        assert_linear("bytes allocated", 250_000, |n| {
            let ws = workspace(&[("t.rift", &program(&pushes(n)))]);
            let before = allocated();
            let (o, stats) = run_entry(
                &ws,
                vm::find_entry(&ws, None).unwrap(),
                Vec::new(),
                native,
                None,
            );
            let bytes = allocated() - before;
            assert!(stats.entry_typed);
            assert_eq!(o.output, format!("{n} {}\n", n - 1));
            last = stats;
            bytes
        });
        last
    }

    pub fn sieve_at_its_real_size_counts_the_primes(m: Modes) -> Stats {
        let path = manifest("bench/lang/rift/sieve.rift");
        let text = std::fs::read_to_string(&path).unwrap();
        let ws = workspace(&[("sieve.rift", &text)]);
        let (o, stats) = agree_typed(m, &ws, None, &path);
        assert!(stats.entry_typed);
        assert_eq!(o.output, "348513\n");
        stats
    }

    /// Runs `main` of `ws` in `native` mode with `host`, and returns the result.
    pub fn run_with(ws: &Workspace, native: Native, host: &mut dyn Host) -> String {
        let entry = vm::find_entry(ws, None).unwrap();
        let limits = Limits {
            max_steps: None,
            native,
            tasks: 1,
        };
        match vm::run(ws, entry, Vec::new(), host, limits) {
            Ok(v) => format!("{v:?}"),
            Err(t) => format!("{:?}", failure(ws, t)),
        }
    }

    pub const EFFECTS: &str = "function noisy(label: Text, n: I64) -> I64
effects { io }
{
  print(label + text_of_int(n))
  return n
}

function main() -> Unit
effects { io, env, fs }
{
  print(\"start\")
  eprint(\"to stderr\")
  const args = program_args()
  for a in args {
    print(\"arg \" + a)
  }
  print(text_of_int(noisy(\"a\", 1) + noisy(\"b\", 2)))
  if !file_exists(\"/no/such/file/for/rift\") {
    print(\"missing\")
  }
  set_exit_status(3)
  print(\"end\")
}
";

    /// Records a run of `EFFECTS` in `mode`, and returns the trace text and the output.
    pub fn record(ws: &Workspace, mode: Native) -> (String, Vec<u8>, u8) {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, true).with_args(vec!["x".into(), "y z".into()]);
        let result = run_with(ws, mode, &mut host);
        assert_eq!(result, "Unit");
        let status = host.exit_status();
        let trace = Trace {
            entry: "t.main".into(),
            program: "p".into(),
            entries: host.recorded.take().unwrap(),
            waiting: false,
            stopped: None,
            returned: None,
        };
        drop(host);
        (write_trace(&trace), out, status)
    }

    /// Replays `trace` in `mode`, and returns the output.
    pub fn replay(ws: &Workspace, mode: Native, trace: &str) -> Vec<u8> {
        let trace = rift::host::read_trace(trace).unwrap();
        let n = trace.entries.len();
        let mut out = Vec::new();
        let mut host = ReplayHost::new(&mut out, trace);
        assert_eq!(run_with(ws, mode, &mut host), "Unit");
        assert_eq!(host.divergence, None);
        assert_eq!(host.matched(), n);
        drop(host);
        out
    }

    /// Records `EFFECTS` in modes `a` and `b`, checks that the two traces are the same
    /// bytes, and replays each trace in the other mode.
    pub fn effects_run_in_the_same_order_and_record_the_same_trace(a: Native, b: Native) {
        let ws = workspace(&[("t.rift", &program(EFFECTS))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()));
        let (a_trace, a_out, a_status) = record(&ws, a);
        let (b_trace, b_out, b_status) = record(&ws, b);
        assert_eq!(a_trace, b_trace);
        assert_eq!(a_out, b_out);
        assert_eq!((a_status, b_status), (3, 3));
        assert_eq!(
            String::from_utf8(a_out.clone()).unwrap(),
            "start\narg x\narg y z\na1\nb2\n3\nmissing\nend\n"
        );
        assert_eq!(replay(&ws, b, &a_trace), a_out);
        assert_eq!(replay(&ws, a, &b_trace), a_out);
    }

    pub const RANDOM: &str = "function main() -> Unit
effects { io, clock, random }
{
  const start = now_ms()
  var rolls = \"\"
  var i = 0
  while i < 20 {
    rolls = rolls + text_of_int(random_below(6))
    i = i + 1
  }
  print(rolls)
  if now_ms() >= start {
    print(\"time moves on\")
  }
  print(text_of_int(random_below(0)))
}
";

    /// Records `RANDOM` in each of `a` and `b`, and replays it in the other.
    pub fn a_recording_in_one_mode_replays_in_the_other(a: Native, b: Native) {
        let ws = workspace(&[("t.rift", &program(RANDOM))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()));
        for (from, to) in [(a, b), (b, a)] {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, true);
            let recorded = run_with(&ws, from, &mut host);
            assert!(recorded.contains("random_below"), "{recorded}");
            let trace = Trace {
                entry: "t.main".into(),
                program: "p".into(),
                entries: host.recorded.take().unwrap(),
                waiting: false,
                stopped: None,
                returned: None,
            };
            drop(host);
            let n = trace.entries.len();
            assert_eq!(n, 25);
            let mut again = Vec::new();
            let mut replay = ReplayHost::new(&mut again, trace.clone());
            let replayed = run_with(&ws, to, &mut replay);
            assert_eq!(replayed, recorded);
            assert_eq!(replay.divergence, None);
            assert_eq!(replay.matched(), n);
            drop(replay);
            assert_eq!(again, out);
            // Replaying the trace's text gives the same text back.
            let text = write_trace(&trace);
            assert_eq!(write_trace(&rift::host::read_trace(&text).unwrap()), text);
        }
    }

    pub fn file_effects_agree(m: Modes) {
        let dir = TestDir::new("rift-review-owned-files");
        let path = dir.join("note.txt");
        let src = program(&format!(
            "function save(path: Text, text: Text) -> Unit
effects {{ fs }}
{{
  match file_write(path, text) {{
    Ok(_) => {{
      return
    }}
    Err(e) => {{
      return
    }}
  }}
}}

function load(path: Text) -> Text
effects {{ fs }}
{{
  match file_read(path) {{
    Ok(t) => {{
      return t
    }}
    Err(e) => {{
      return \"error\"
    }}
  }}
}}

function main() -> Unit
effects {{ io, fs }}
{{
  const path = \"{}\"
  save(path, \"first\")
  print(load(path))
  save(path, load(path) + \" second\")
  print(load(path))
}}
",
            path.display()
        ));
        // `file_read` and `file_write` return a `Result`, which the typed form holds since
        // plan 044.
        let (o, _) = agree_owned(m, &src, None);
        assert_eq!(o.output, "first\nfirst second\n");
    }

    pub const STEPS: &str = "function label(n: I64) -> Text {
  return \"n\" + text_of_int(n)
}

function main() -> Unit
effects { io }
{
  var names: List<Text> = []
  var i = 0
  while i < 20 {
    names = list_push<Text>(names, label(i))
    i = i + 1
  }
  var long = 0
  for n in names {
    if text_length(n) > 2 {
      long = long + 1
      continue
    }
    if n == \"n5\" {
      break
    }
  }
  print(text_of_int(long))
}
";

    /// Returns what the run without a step limit counted in the new mode.
    pub fn every_step_limit_from_1_to_300_agrees_on_a_for_loop_with_text_and_calls(
        m: Modes,
    ) -> Stats {
        let ws = workspace(&[("t.rift", &program(STEPS))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()));
        let (o, stats) = agree_typed(m, &ws, None, "no step limit");
        assert_eq!(o.output, "0\n");
        let mut stopped = 0;
        for limit in 1..=300 {
            let (o, _) = agree_typed(m, &ws, Some(limit), &format!("step limit {limit}"));
            if o.result.is_err() {
                stopped += 1;
            }
        }
        assert!(o.steps > 80 && o.steps < 300, "{} steps", o.steps);
        assert_eq!(stopped, o.steps - 1);
        stats
    }

    pub const RESULT: &str = "function main() -> Result<Unit, Text>
effects { io }
{
  print(\"before\")
  return Err(\"failed\")
}
";

    /// Since plan 044 an entry that returns a `Result` runs in the typed form.
    pub fn a_main_that_returns_a_result_runs_in_the_typed_form(m: Modes) {
        let (o, _) = agree_owned(m, &program(RESULT), None);
        assert_eq!(o.output, "before\n");
        assert_eq!(
            o.result,
            Ok("Variant(1, Some(Fields([Text(\"failed\")])))".into())
        );
    }

    /// The benchmark programs whose `main` has machine code: since plan 043, `json` and
    /// `trees`, which hold records and cases, since plan 045, and `nbody`, `records`, and
    /// `wordfreq`, which call function values, since plan 048.
    pub const MACHINE_BENCHMARKS: [&str; 10] = BENCHMARKS;

    /// Checks that each benchmark program agrees, and that `main` runs in the typed form
    /// for every one of them: since plan 047 for `nbody`, `records`, and `wordfreq` too,
    /// which use function values and generic functions. Returns the
    /// programs of `MACHINE_BENCHMARKS` with what their runs in the new mode counted.
    pub fn the_benchmark_programs_agree(m: Modes) -> Vec<(&'static str, Stats)> {
        let mut typed = Vec::new();
        for name in BENCHMARKS {
            let path = manifest(&format!("bench/lang/rift/{name}.rift"));
            let text = std::fs::read_to_string(&path).unwrap();
            let ws = workspace(&[(&format!("{name}.rift"), &text)]);
            let (o, stats) = agree_typed(m, &ws, None, &path);
            assert_eq!(o.result, Ok("Unit".into()), "{name}");
            assert!(!o.output.is_empty(), "{name} printed nothing");
            if stats.entry_typed {
                typed.push((name, stats));
            }
        }
        let names: Vec<&str> = typed.iter().map(|t| t.0).collect();
        assert_eq!(names, BENCHMARKS);
        typed.retain(|t| MACHINE_BENCHMARKS.contains(&t.0));
        typed
    }

    /// Runs the 2,000 generated programs with lists and text. Returns what the runs in
    /// the new mode counted, added up.
    pub fn generated_programs_with_lists_and_text_agree(m: Modes) -> Stats {
        let mut rng = numbers::Rng(numbers::SEED ^ 0x42);
        let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
        let (mut functions, mut qualify, mut mains) = (0, 0, 0);
        let mut total = Stats::default();
        for n in 0..2000 {
            let (src, next) = numbers::generated_owned_program(rng);
            rng = next;
            let ws = workspace(&[("t.rift", &src)]);
            for id in 0..ws.headers.len() as SymbolId {
                if ws.qualified_name(id).starts_with("t.") {
                    functions += 1;
                    if rift::tir::qualifies(&ws, id).is_ok() {
                        qualify += 1;
                    }
                }
            }
            let (o, stats) = agree_typed(m, &ws, Some(5000), &format!("program {n}:\n{src}"));
            mains += stats.entry_typed as u64;
            total.owned_entries += stats.owned_entries;
            total.owned_machine_entries += stats.owned_machine_entries;
            match &o.result {
                Ok(_) => normal += 1,
                Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
                Err(_) => by_error += 1,
            }
        }
        println!("functions: {functions}, in the typed form: {qualify}, `main` in it: {mains}");
        println!(
            "ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}"
        );
        assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
        total
    }
}

/// Programs with records, unions, `match`, `Option`, `Result`, and `?` (plan 044), and a
/// generator of such programs. `tests/review_shapes.rs` runs them in `off` and `tir`.
pub mod shapes {
    use super::numbers::Rng;

    /// Records with number, text, list, and record fields; reads, nested reads, updates
    /// with and without a base, a literal whose fields are written out of order with
    /// effects, an update while a second name holds the record, and an overflow inside
    /// an update.
    pub const RECORDS: &str = r#"type Point = record {
  x: I64
  y: F64
  name: Text
  tags: List<Text>
  on: Bool
}

type Line = record {
  from: Point
  to: Point
  width: I64
}

type Holder = record {
  items: List<I64>
  count: I64
}

function make(x: I64, name: Text) -> Point {
  return Point { name: name, x: x, y: f64_of_int(x) / 2.0, tags: [name, "p"], on: x > 2 }
}

function moved(p: Point, dx: I64) -> Point {
  return Point { ..p, x: p.x + dx, tags: list_push<Text>(p.tags, "moved") }
}

function span(l: Line) -> I64 {
  return l.to.x - l.from.x + l.width
}

function fill(n: I64) -> Holder {
  var h = Holder { items: [], count: 0 }
  var i = 0
  while i < n {
    h = Holder { ..h, items: list_push<I64>(h.items, i), count: h.count + 1 }
    i = i + 1
  }
  return h
}

/// `saved` holds the same record as `h`, so the update must not change it.
function kept(n: I64) -> I64 {
  var h = Holder { items: [1, 2], count: 2 }
  const saved = h
  h = Holder { ..h, items: list_push<I64>(h.items, n) }
  return list_length<I64>(saved.items) * 10 + list_length<I64>(h.items)
}

function noisy(label: Text, n: I64) -> I64
effects { io }
{
  print(label)
  return n
}

function main() -> Unit
effects { io }
{
  const a = make(3, "a")
  const b = moved(a, 4)
  print(text_of_int(a.x) + " " + text_of_f64(a.y) + " " + a.name + " " + text_join(a.tags, ","))
  print(text_of_int(b.x) + " " + text_join(b.tags, ",") + " " + text_of_int(list_length<Text>(a.tags)))
  if a.on && !make(1, "z").on {
    print("on")
  }
  const l = Line { width: 2, to: b, from: a }
  print(text_of_int(span(l)) + " " + l.to.name + " " + text_join(l.from.tags, "+"))
  const wider = Line { ..l, width: l.width * 10 }
  print(text_of_int(span(wider)) + " " + text_of_int(span(l)))
  const ordered = Line { to: make(noisy("to", 9), "t"), from: make(noisy("from", 1), "f"), width: noisy("width", 0) }
  print(text_of_int(span(ordered)))
  const h = fill(1000)
  print(text_of_int(h.count) + " " + text_of_int(list_length<I64>(h.items)) + " " + text_of_int(h.items[999]))
  print(text_of_int(kept(7)))
  const big = Holder { ..h, count: h.count + 9223372036854775807 }
  print(text_of_int(big.count))
}
"#;

    pub const RECORDS_OUTPUT: &str =
        "3 1.5 a a,p\n7 a,p,moved 2\non\n6 a a+p\n24 6\nto\nfrom\nwidth\n8\n1000 1000 999\n23\n";

    /// Cases with zero, one, and three values, and a recursive union built 1,000 deep
    /// and folded.
    pub const UNIONS: &str = r#"type Shape = union {
  Empty
  Circle(F64)
  Box(I64, I64, Text)
}

type Tree = union {
  Leaf
  Node(Tree, I64, Tree)
}

function area(s: Shape) -> F64 {
  match s {
    Shape.Empty => return 0.0
    Shape.Circle(r) => return 3.0 * r * r
    Shape.Box(w, h, _) => return f64_of_int(w * h)
  }
}

function label(s: Shape) -> Text {
  return match s {
    Shape.Empty => "empty"
    Shape.Circle(_) => "circle"
    Shape.Box(_, _, name) => name
  }
}

function chain(n: I64) -> Tree {
  var t: Tree = Tree.Leaf
  var i = 0
  while i < n {
    t = Tree.Node(t, i, Tree.Leaf)
    i = i + 1
  }
  return t
}

function total(t: Tree) -> I64 {
  match t {
    Tree.Leaf => return 0
    Tree.Node(l, v, r) => return total(l) + v + total(r)
  }
}

function deepest(t: Tree) -> I64 {
  var at = t
  var depth = 0
  while true {
    match at {
      Tree.Leaf => {
        return depth
      }
      Tree.Node(l, _, _) => {
        at = l
        depth = depth + 1
      }
    }
  }
  return 0 - 1
}

function main() -> Unit
effects { io }
{
  const shapes = [Shape.Empty, Shape.Circle(2.0), Shape.Box(3, 4, "box")]
  var sum = 0.0
  var names = ""
  for s in shapes {
    sum = sum + area(s)
    names = names + label(s) + ","
  }
  print(text_of_f64(sum) + " " + names)
  const t = chain(1000)
  print(text_of_int(total(t)) + " " + text_of_int(deepest(t)))
  print(text_of_f64(area(Shape.Box(9223372036854775807, 2, "big"))))
}
"#;

    pub const UNIONS_OUTPUT: &str = "24.0 empty,circle,box,\n499500 1000\n";

    /// Every pattern kind: wildcards, bindings, cases nested three deep, integers, text,
    /// `Bool`, and alternatives that fail at different depths; `match` as a value inside
    /// arithmetic, and as a statement in a loop with `break` and `continue`.
    pub const MATCHES: &str = r#"type Op = union {
  Num(I64)
  Neg(Op)
  Add(Op, Op)
  Name(Text)
  Flag(Bool)
}

function worth(e: Op) -> I64 {
  match e {
    Op.Num(n) => return n
    Op.Neg(Op.Neg(Op.Num(k))) => return k * 100
    Op.Neg(Op.Neg(inner)) => return worth(inner)
    Op.Neg(x) => return 0 - worth(x)
    Op.Add(Op.Num(0), r) => return worth(r)
    Op.Add(l, Op.Num(0) | Op.Name("zero") | Op.Neg(Op.Num(0))) => return worth(l)
    Op.Add(Op.Num(1) | Op.Neg(Op.Flag(true)), r) => return 1000 + worth(r)
    Op.Add(l, r) => return worth(l) + worth(r)
    Op.Name("one") => return 1
    Op.Name(_) => return 0
    Op.Flag(true) => return 1
    Op.Flag(false) => return 0
  }
}

function size(n: I64) -> Text {
  return match n {
    0 => "none"
    1 | 2 => "few"
    -1 => "minus"
    _ => "many"
  }
}

function code(s: Text) -> I64 {
  match s {
    "a" => return 1
    "b" | "c" => return 2
    other => return text_length(other) * 10
  }
}

function flip(b: Bool) -> I64 {
  return match b {
    true => 1
    false => 0
  } * 7
}

function nested(o: Option<Option<I64>>) -> I64 {
  return match o {
    Some(Some(0)) => 0
    Some(Some(n)) => n
    Some(None) => 0 - 1
    None => 0 - 2
  }
}

function count(xs: List<I64>) -> I64 {
  var small = 0
  var big = 0
  for x in xs {
    match x {
      0 => {
        continue
      }
      1 | 2 | 3 => small = small + 1
      99 => {
        break
      }
      _ => {
        big = big + x
      }
    }
    small = small + 100
  }
  return small * 1000 + big
}

function main() -> Unit
effects { io }
{
  const ops = [
    Op.Num(5),
    Op.Neg(Op.Neg(Op.Num(3))),
    Op.Neg(Op.Neg(Op.Add(Op.Num(1), Op.Num(2)))),
    Op.Neg(Op.Num(4)),
    Op.Add(Op.Num(0), Op.Num(6)),
    Op.Add(Op.Num(7), Op.Name("zero")),
    Op.Add(Op.Num(7), Op.Neg(Op.Num(0))),
    Op.Add(Op.Num(7), Op.Neg(Op.Num(1))),
    Op.Add(Op.Neg(Op.Flag(true)), Op.Num(2)),
    Op.Add(Op.Neg(Op.Flag(false)), Op.Num(2)),
    Op.Name("one"),
    Op.Name("two"),
    Op.Flag(true),
    Op.Flag(false)
  ]
  var out = ""
  for o in ops {
    out = out + text_of_int(worth(o)) + " "
  }
  print(out)
  print(size(0) + " " + size(2) + " " + size(-1) + " " + size(50))
  print(text_of_int(code("a") + code("c") + code("hello")))
  print(text_of_int(1 + flip(true) * 2 + flip(false)))
  print(text_of_int(nested(Some(Some(0))) + nested(Some(Some(9))) + nested(Some(None)) + nested(None)))
  print(text_of_int(count([1, 0, 5, 2, 7, 99, 3])))
  print(text_of_int(worth(Op.Add(Op.Num(9223372036854775807), Op.Num(1)))))
}
"#;

    pub const MATCHES_OUTPUT: &str =
        "5 300 1002 -4 6 7 7 6 1002 2 1 0 1 0 \nnone few minus many\n53\n15\n6\n402012\n";

    /// Prelude functions that return an `Option`, `?` on `Option` and `Result`, `?` while
    /// text and a list being built are held, and `?` in a function with an `ensures`
    /// check that fails on the path of the `?`.
    pub const TRIES: &str = r#"function parse_sum(parts: List<Text>) -> Option<I64> {
  var total = 0
  for p in parts {
    total = total + int_of_text(p)?
  }
  return Some(total)
}

function lookup(m: Map<Text, I64>, k: Text) -> Result<I64, Text> {
  match map_get<Text, I64>(m, k) {
    Some(v) => return Ok(v)
    None => return Err("missing " + k)
  }
}

function both(m: Map<Text, I64>, a: Text, b: Text) -> Result<I64, Text> {
  return Ok(lookup(m, a)? * 10 + lookup(m, b)?)
}

/// The `?` runs while the text and the list being built are held.
function held(m: Map<Text, I64>, k: Text) -> Result<Text, Text> {
  const parts = [k, "=" + text_of_int(lookup(m, k)?), text_upper(k)]
  return Ok(text_join(parts, ""))
}

function checked(m: Map<Text, I64>, k: Text) -> Result<I64, Text>
ensures text_length(k) < 6
{
  const v = lookup(m, k)?
  return Ok(v + 1)
}

function where_is(s: Text, part: Text) -> Option<Text> {
  const at = text_find(s, part)?
  return Some(text_slice(s, at, text_length(s)))
}

function show(r: Result<I64, Text>) -> Text {
  return match r {
    Ok(v) => "ok " + text_of_int(v)
    Err(e) => "err " + e
  }
}

function show_text(r: Result<Text, Text>) -> Text {
  return match r {
    Ok(v) => "ok " + v
    Err(e) => "err " + e
  }
}

function main() -> Unit
effects { io }
{
  print(text_of_int(match parse_sum(["1", "2", "39"]) {
    Some(n) => n
    None => 0 - 1
  }))
  print(text_of_int(match parse_sum(["1", "x", "39"]) {
    Some(n) => n
    None => 0 - 1
  }))
  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "a", 4)
  m = map_set<Text, I64>(m, "b", 2)
  print(show(both(m, "a", "b")) + " " + show(both(m, "a", "z")) + " " + show(both(m, "y", "b")))
  print(show_text(held(m, "a")) + " " + show_text(held(m, "q")))
  print(show(checked(m, "a")) + " " + show(checked(m, "zz")))
  match where_is("hello world", "wor") {
    Some(rest) => print(rest)
    None => print("none")
  }
  match where_is("hello", "z") {
    Some(rest) => print(rest)
    None => print("none")
  }
  print(show(checked(m, "toolong")))
}
"#;

    pub const TRIES_OUTPUT: &str = "42\n-1\nok 42 err missing z err missing y\nok a=4A err missing q\nok 5 err missing zz\nworld\nnone\n";

    /// A nominal type over `I64` and one over a record; `==` and `!=` on nominal values,
    /// lists, nested lists, lists of text, and maps.
    pub const NOMINAL: &str = r#"type Meters = nominal I64

type Spot = record {
  at: Meters
  name: Text
}

type Place = nominal Spot

function add(a: Meters, b: Meters) -> Meters {
  return Meters(a.value + b.value)
}

function far(p: Place) -> Bool {
  return p.value.at.value > 10
}

function same(xs: List<I64>, ys: List<I64>) -> Text {
  var out = ""
  if xs == ys {
    out = out + "="
  }
  if xs != ys {
    out = out + "!"
  }
  return out
}

function main() -> Unit
effects { io }
{
  const d = add(Meters(4), Meters(9))
  print(text_of_int(d.value))
  if d == Meters(13) && d != Meters(12) {
    print("equal")
  }
  const p = Place(Spot { at: d, name: "home" })
  if far(p) {
    print(p.value.name)
  }
  print(same([1, 2], [1, 2]) + same([1, 2], [2, 1]) + same([], [3]))
  const grid = [[1, 2], [3]]
  if grid == [[1, 2], [3]] && grid != [[1], [2, 3]] {
    print("grid")
  }
  var m = map_empty<Text, List<I64>>()
  m = map_set<Text, List<I64>>(m, "a", [1])
  var n = map_empty<Text, List<I64>>()
  n = map_set<Text, List<I64>>(n, "a", [1])
  if m == n {
    print("maps")
  }
  n = map_set<Text, List<I64>>(n, "b", [])
  if m != n {
    print("maps differ")
  }
  const names = ["a", "b"]
  if names == ["a", "b"] && names != ["a"] {
    print("names")
  }
  print(text_of_int(add(d, Meters(9223372036854775807)).value))
}
"#;

    pub const NOMINAL_OUTPUT: &str = "13\nequal\nhome\n=!!\ngrid\nmaps\nmaps differ\nnames\n";

    /// The programs above with their output before the run-time error each ends with.
    pub const PROGRAMS: [(&str, &str, &str); 5] = [
        ("records", RECORDS, RECORDS_OUTPUT),
        ("unions", UNIONS, UNIONS_OUTPUT),
        ("matches", MATCHES, MATCHES_OUTPUT),
        ("tries", TRIES, TRIES_OUTPUT),
        ("nominal", NOMINAL, NOMINAL_OUTPUT),
    ];

    /// The field-take pattern of plan 014: a list field read, pushed to, and written
    /// back, 100,000 times.
    pub const FIELD_TAKE: &str = r#"type Holder = record {
  items: List<I64>
  count: I64
}

function main() -> Unit
effects { io }
{
  var h = Holder { items: [], count: 0 }
  var i = 0
  while i < 100000 {
    h = Holder { ..h, items: list_push<I64>(h.items, i), count: h.count + 1 }
    i = i + 1
  }
  print(text_of_int(h.count) + " " + text_of_int(h.items[99999]))
}
"#;

    /// `main` returns `Result<Unit, Text>`: `Ok` after five rolls.
    pub const MAIN_OK: &str = r#"type Roll = record {
  face: I64
  label: Text
}

function roll(n: I64) -> Result<Roll, Text> {
  const face = (n * 7 + 3) % 6 + 1
  if n > 100 {
    return Err("too many: " + text_of_int(n))
  }
  return Ok(Roll { face: face, label: "roll " + text_of_int(n) })
}

function main() -> Result<Unit, Text>
effects { io }
{
  var total = 0
  var i = 0
  while i < 5 {
    const r = roll(i)?
    total = total + r.face
    print(r.label)
    i = i + 1
  }
  print(text_of_int(total))
  return Ok(())
}
"#;

    /// `MAIN_OK` with an `Err` on the fourth roll, which `main` returns with `?`.
    pub const MAIN_ERR: &str = r#"type Roll = record {
  face: I64
  label: Text
}

function roll(n: I64) -> Result<Roll, Text> {
  const face = (n * 7 + 3) % 6 + 1
  if n > 100 {
    return Err("too many: " + text_of_int(n))
  }
  return Ok(Roll { face: face, label: "roll " + text_of_int(n) })
}

function main() -> Result<Unit, Text>
effects { io }
{
  var total = 0
  var i = 0
  while i < 5 {
    const r = roll(i * 50)?
    total = total + r.face
    print(r.label)
    i = i + 1
  }
  print(text_of_int(total))
  return Ok(())
}
"#;

    /// Random rolls kept in records and a union; `main` returns the `Err` of the first
    /// roll of 6 with `?`, or `Ok` after 30 rolls.
    pub const RANDOM_ROLLS: &str = r#"type Roll = record {
  face: I64
  at: I64
}

type Seen = union {
  Nothing
  Last(Roll, Seen)
}

function roll(at: I64) -> Result<Roll, Text>
effects { random }
{
  const face = random_below(6) + 1
  if face == 6 {
    return Err("a six at " + text_of_int(at))
  }
  return Ok(Roll { face: face, at: at })
}

function count(s: Seen) -> I64 {
  match s {
    Seen.Nothing => return 0
    Seen.Last(r, rest) => return r.face + count(rest)
  }
}

function main() -> Result<Unit, Text>
effects { io, random }
{
  var seen: Seen = Seen.Nothing
  var i = 0
  while i < 30 {
    const r = roll(i)?
    seen = Seen.Last(r, seen)
    print(text_of_int(r.face) + " " + text_of_int(count(seen)))
    i = i + 1
  }
  return Ok(())
}
"#;

    /// An `Err` made in `parse`, two calls below `run`, passed by a `?` in `load` and one
    /// in `run`; `main` handles it, then divides by zero.
    pub const DEEP_ERR: &str = r#"function parse(n: I64) -> Result<I64, Text> {
  if n > 2 {
    return Err("too big")
  }
  return Ok(n)
}

function load(n: I64) -> Result<I64, Text> {
  const v = parse(n)?
  return Ok(v)
}

function run(n: I64) -> Result<I64, Text> {
  const v = load(n)?
  return Ok(v + 1)
}

function main() -> Unit {
  match run(5) {
    Ok(v) => {
    }
    Err(m) => {
      const z = 1 / (text_length(m) - 7)
    }
  }
}
"#;

    /// `json_parse` is written in Rust, so the `Err` it returns has no `made` position.
    pub const BUILT_IN_ERR: &str = r#"function load() -> Result<I64, Text> {
  const j = json_parse("{")?
  return Ok(1)
}

function main() -> Unit {
  match load() {
    Ok(v) => {
    }
    Err(m) => {
      const z = 1 / (text_length(m) - text_length(m))
    }
  }
}
"#;

    /// An `Err` passed by 100 `?`, more than an error path keeps.
    pub const MANY_PASSES: &str = r#"function down(n: I64) -> Result<I64, Text> {
  if n == 0 {
    return Err("bottom")
  }
  const v = down(n - 1)?
  return Ok(v + 1)
}

function main() -> Result<Unit, Text> {
  const v = down(100)?
  return Ok(())
}
"#;

    /// Builds records with lists, text, and an `Option` in every frame of a recursion
    /// that links them in a union, and stops `depth` calls deep in the way `how` picks:
    /// 0 returns normally, 1 returns an `Err` through each `?`, 2 divides by zero, 3
    /// indexes outside a list, and 4 slices text outside its bounds inside a `match`.
    pub const LEAKS: &str = r#"type Crate = record {
  names: List<Text>
  depth: I64
  tag: Option<Text>
}

type Trail = union {
  End
  Step(Crate, Trail)
}

function describe(p: Trail) -> Text {
  match p {
    Trail.End => return ""
    Trail.Step(b, rest) => return text_join(b.names, ",") + match b.tag {
      Some(t) => t
      None => ""
    } + describe(rest)
  }
}

function build(level: I64, depth: I64, how: I64, trail: Trail) -> Result<Text, Text> {
  const b = Crate { names: ["level " + text_of_int(level)], depth: level, tag: Some("t" + text_of_int(level)) }
  const here = Trail.Step(b, trail)
  if level == depth {
    if how == 1 {
      return Err("stopped at " + text_of_int(level))
    }
    if how == 2 {
      return Ok(describe(here) + text_of_int(level / (level - depth)))
    }
    if how == 3 {
      return Ok(b.names[5])
    }
    if how == 4 {
      match here {
        Trail.Step(x, _) => return Ok(text_slice(x.names[0], 0, 100))
        Trail.End => return Ok("")
      }
    }
    return Ok(describe(here))
  }
  const inner = build(level + 1, depth, how, here)?
  return Ok(inner + "/" + text_of_int(b.depth))
}

function go(depth: I64, how: I64) -> Text {
  match build(0, depth, how, Trail.End) {
    Ok(t) => return t
    Err(e) => return "err " + e
  }
}
"#;

    /// The declarations and helpers every generated program starts with.
    const PRELUDE: &str = r#"module t

type Cell = record {
  n: I64
  f: F64
  items: List<I64>
  label: Text
}

type Expr = union {
  Lit(I64)
  Pair(Expr, Expr)
  Wrap(Cell)
  Nothing
}

function check(v: I64) -> Result<I64, Text> {
  if v > 40 {
    return Err("big " + text_of_int(v))
  }
  return Ok(v)
}

function half(v: I64) -> Option<I64> {
  if v % 2 == 0 {
    return Some(v / 2)
  }
  return None
}

function weight(e: Expr) -> I64 {
  match e {
    Expr.Lit(n) => return n
    Expr.Pair(a, b) => return weight(a) + weight(b)
    Expr.Wrap(c) => return c.n + list_length<I64>(c.items)
    Expr.Nothing => return 0
  }
}

"#;

    /// The generator's state.
    struct Gen {
        rng: Rng,
        counters: usize,
        /// Whether the function being written returns a `Result`; else an `Option`.
        result: bool,
    }

    impl Gen {
        /// An `I64` expression over `x`, `y`, and the fields of `c`, fully parenthesized.
        fn int(&mut self, depth: u32) -> String {
            if depth == 0 || self.rng.chance(35) {
                return self
                    .rng
                    .pick(&[
                        "x",
                        "y",
                        "c.n",
                        "list_length<I64>(c.items)",
                        "text_length(c.label)",
                        "weight(e)",
                        "0",
                        "1",
                        "2",
                        "3",
                        "7",
                    ])
                    .to_string();
            }
            if self.rng.chance(10) {
                let a = self.int(depth - 1);
                let b = self.int(depth - 1);
                return format!(
                    "(match {a} % 3 {{\n    0 => {b}\n    1 | -1 => c.n\n    _ => 1\n  }})"
                );
            }
            let op = self.rng.pick(&["+", "+", "-", "-", "*", "/", "%"]);
            let l = self.int(depth - 1);
            let r = self.int(depth - 1);
            format!("({l} {op} {r})")
        }

        fn statement(&mut self, indent: &str, level: u32) -> String {
            let inner = format!("{indent}  ");
            let deeper = format!("{inner}  ");
            match self.rng.below(17) {
                0 => format!("{indent}x = {}\n", self.int(2)),
                1 => format!("{indent}y = {}\n", self.int(2)),
                2 => format!("{indent}c = Cell {{ ..c, n: {} }}\n", self.int(2)),
                3 => format!(
                    "{indent}c = Cell {{ ..c, items: list_push<I64>(c.items, {}) }}\n",
                    self.int(1)
                ),
                4 => format!(
                    "{indent}c = Cell {{ label: c.label, items: c.items, n: {}, f: c.f + 1.0 }}\n",
                    self.int(1)
                ),
                5 => format!(
                    "{indent}e = match e {{\n{inner}Expr.Pair(a, Expr.Lit(k)) => Expr.Pair(a, Expr.Lit(k + {}))\n{inner}Expr.Pair(a, _) => Expr.Pair(a, Expr.Lit(x))\n{inner}Expr.Lit(k) => Expr.Pair(Expr.Lit(k), Expr.Wrap(c))\n{inner}other => Expr.Pair(other, Expr.Nothing)\n{indent}}}\n",
                    self.int(1)
                ),
                6 if self.result => format!("{indent}x = x + check({})?\n", self.int(1)),
                6 => format!("{indent}x = x + half({})?\n", self.int(1)),
                7 => {
                    let nested = self.simple(&deeper);
                    format!(
                        "{indent}match x % 4 {{\n{inner}0 => y = y + 1\n{inner}1 | -1 => y = y * 2\n{inner}2 => {{\n{nested}{inner}}}\n{inner}_ => x = x - 1\n{indent}}}\n"
                    )
                }
                8 => format!("{indent}y = y / (x % 5)\n"),
                9 => format!(
                    "{indent}match c.label {{\n{inner}\"3\" => c = Cell {{ ..c, label: c.label + \"x\" }}\n{inner}\"3x\" | \"3xx\" => x = x + 3\n{inner}other => x = x + text_length(other)\n{indent}}}\n"
                ),
                10 => format!(
                    "{indent}match half(x) {{\n{inner}Some(h) => x = h\n{inner}None => y = y + 1\n{indent}}}\n"
                ),
                11 => format!(
                    "{indent}match e {{\n{inner}Expr.Pair(Expr.Lit(0) | Expr.Wrap(_), Expr.Lit(k)) => x = x + k\n{inner}Expr.Pair(Expr.Pair(_, _) | Expr.Nothing, _) => y = y + 1\n{inner}Expr.Pair(Expr.Lit(k), Expr.Wrap(w)) => x = x + k + w.n\n{inner}Expr.Wrap(w) => y = y + list_length<I64>(w.items)\n{inner}_ => {{\n{inner}}}\n{indent}}}\n"
                ),
                12 => format!(
                    "{indent}if c.items == [1, 2] || c.label != \"3\" {{\n{inner}y = y + 1\n{indent}}}\n"
                ),
                13 if level > 0 => {
                    let rel = self.rng.pick(&["<", ">", "==", "!="]);
                    let word = self.rng.pick(&["break", "continue", "break"]);
                    format!(
                        "{indent}if {} {rel} {} {{\n{inner}{word}\n{indent}}}\n",
                        self.int(1),
                        self.int(1)
                    )
                }
                14 | 15 if level < 2 => self.while_loop(indent, level + 1),
                _ => self.simple(indent),
            }
        }

        /// A statement without nested statements.
        fn simple(&mut self, indent: &str) -> String {
            match self.rng.below(3) {
                0 => format!("{indent}x = {}\n", self.int(1)),
                1 => format!("{indent}y = {}\n", self.int(1)),
                _ => format!("{indent}c = Cell {{ ..c, n: {} }}\n", self.int(1)),
            }
        }

        fn while_loop(&mut self, indent: &str, level: u32) -> String {
            let n = format!("n{}", self.counters);
            self.counters += 1;
            let bound = self.rng.pick(&["2", "3", "5", "1000000"]);
            let inner = format!("{indent}  ");
            let mut out = format!("{indent}var {n} = 0\n{indent}while {n} < {bound} {{\n");
            for _ in 0..2 + self.rng.below(5) {
                out.push_str(&self.statement(&inner, level));
            }
            out.push_str(&format!("{inner}{n} = {n} + 1\n{indent}}}\n"));
            out
        }

        fn function(&mut self, k: usize) -> String {
            self.result = self.rng.chance(60);
            let ret = if self.result {
                "Result<I64, Text>"
            } else {
                "Option<I64>"
            };
            let wrap = if self.result { "Ok" } else { "Some" };
            let mut body = String::new();
            for _ in 0..3 + self.rng.below(6) {
                body.push_str(&self.statement("  ", 0));
            }
            format!(
                "function f{k}(c0: Cell, e0: Expr, x0: I64) -> {ret} {{\n  var c = c0\n  var e = e0\n  var x = x0\n  var y = 1\n{body}  return {wrap}(x + y + weight(e) + c.n)\n}}\n\n"
            )
        }
    }

    /// A program with records, unions, `match` with nested patterns, `Option` and
    /// `Result` values, and `?`: two to four functions `t.f0`, `t.f1`, and so on, each of
    /// which returns a `Result` or an `Option`, and a `main` that calls each and prints
    /// what it returned. Also returns the number of functions.
    pub fn generated_program(rng: Rng) -> (String, usize, Rng) {
        let mut g = Gen {
            rng,
            counters: 0,
            result: true,
        };
        let count = 2 + g.rng.below(3) as usize;
        let mut src = PRELUDE.to_string();
        let mut calls = String::new();
        for k in 0..count {
            src.push_str(&g.function(k));
            let x = g.rng.below(9);
            let e = g.rng.pick(&[
                "Expr.Nothing",
                "Expr.Lit(4)",
                "Expr.Pair(Expr.Lit(2), Expr.Wrap(c))",
                "Expr.Wrap(c)",
            ]);
            let (ok, err) = if g.result {
                ("Ok(v)", "Err(m) => print(m)")
            } else {
                ("Some(v)", "None => print(\"none\")")
            };
            calls.push_str(&format!(
                "  match f{k}(c, {e}, {x}) {{\n    {ok} => print(text_of_int(v))\n    {err}\n  }}\n"
            ));
        }
        src.push_str(&format!(
            "function main() -> Unit\neffects {{ io }}\n{{\n  const c = Cell {{ n: 1, f: 0.5, items: [1, 2], label: \"3\" }}\n{calls}}}\n"
        ));
        (src, count, g.rng)
    }
}

/// Programs with generic functions and function values (plan 047), and a generator of
/// such programs. `tests/review_values.rs` runs them in `off`, `tir`, and `typed` mode.
pub mod values {
    use super::numbers::Rng;

    /// Generic functions called with `I64`, `F64`, `Bool`, `Unit`, `Text`, a list, a
    /// record, an `Option`, and a `U64` above `i64::MAX`; a generic function that calls
    /// another; and an overflow on a result the caller unboxes.
    pub const GENERICS: &str = r#"type Point = record {
  x: I64
  label: Text
}

function identity<T>(value: T) -> T {
  return value
}

function pair_up<T>(a: T, b: T) -> List<T> {
  return [identity<T>(a), b]
}

function count<T>(items: List<T>) -> I64 {
  var n = 0
  for item in items {
    const kept = identity<T>(item)
    n = n + 1
  }
  return n
}

function first_or<T>(items: List<T>, default: T) -> T {
  if list_length<T>(items) == 0 {
    return default
  }
  return items[0]
}

function wrap<T>(value: T) -> Option<T> {
  return Some(value)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(identity<I64>(41) + 1))
  print(text_of_f64(identity<F64>(1.5) * 2.0))
  if identity<Bool>(true) && !identity<Bool>(false) {
    print("bools")
  }
  const u = identity<Unit>(())
  if u == () {
    print("unit")
  }
  print(identity<Text>("text"))
  print(text_of_int(list_length<I64>(identity<List<I64>>([1, 2, 3]))))
  const p = identity<Point>(Point { x: 7, label: "p" })
  print(p.label + text_of_int(p.x))
  match identity<Option<I64>>(Some(5)) {
    Some(v) => print(text_of_int(v))
    None => print("none")
  }
  const both = pair_up<I64>(3, 4)
  print(text_of_int(both[0] + both[1]))
  print(text_of_int(count<Text>(["a", "b"]) + count<F64>([0.5]) * 10))
  print(text_of_int(first_or<I64>([], 9)) + " " + first_or<Text>(["x"], "y"))
  match wrap<F64>(2.5) {
    Some(f) => print(text_of_f64(f))
    None => print("none")
  }
  const big: U64 = 18446744073709551615
  if identity<U64>(big) == big && pair_up<U64>(big, 1)[0] == big {
    print("u64")
  }
  print(text_of_int(identity<I64>(9223372036854775807) + 1))
}
"#;

    pub const GENERICS_OUTPUT: &str =
        "42\n3.0\nbools\nunit\ntext\n3\np7\n5\n7\n12\n9 x\n2.5\nu64\n";

    /// A generic function that returns its argument, called `n` times in a loop.
    pub const IDENTITY_LOOP: &str = r#"function identity<T>(value: T) -> T {
  return value
}

function go(n: I64) -> I64 {
  var x = 0
  var held = ["held"]
  var i = 0
  while i < n {
    x = identity<I64>(x) + 1
    held = identity<List<Text>>(held)
    i = i + 1
  }
  return x + list_length<Text>(held)
}
"#;

    /// `map_get_or`, the prelude's one generic function without a function value, on
    /// text keys and number values, as `wordfreq` uses it.
    pub const GET_OR: &str = r#"function main() -> Unit
effects { io }
{
  var counts = map_empty<Text, I64>()
  for w in text_split("a b a c b a", " ") {
    counts = map_set<Text, I64>(counts, w, map_get_or<Text, I64>(counts, w, 0) + 1)
  }
  var shown = ""
  for k in map_keys<Text, I64>(counts) {
    shown = shown + k + text_of_int(map_get_or<Text, I64>(counts, k, 0)) + " "
  }
  print(shown + text_of_f64(map_get_or<Text, F64>(map_empty<Text, F64>(), "z", 0.5)))
}
"#;

    pub const GET_OR_OUTPUT: &str = "a3 b2 c1 0.5\n";

    /// A named function as a value; function values with no captures and with number,
    /// text, and list captures; a capture at its last read; nested function values; one
    /// in a record and in a list, called later; one returned from a function; one that
    /// returns early; a prelude function as a value; and `fn(I64) -> I64` passed where
    /// `fn(T) -> U` is expected.
    pub const VALUES: &str = r#"type Handler = record {
  name: Text
  run: fn(I64) -> I64
}

function double(x: I64) -> I64 {
  return x * 2
}

function adder(n: I64) -> fn(I64) -> I64 {
  return fn(x: I64) -> I64 {
    return x + n
  }
}

function apply<T, U>(f: fn(T) -> U, x: T) -> U {
  return f(x)
}

function sign(x: I64) -> I64 {
  const f = fn(v: I64) -> I64 {
    if v > 0 {
      return 1
    }
    if v < 0 {
      return 0 - 1
    }
    return 0
  }
  return f(x)
}

function main() -> Unit
effects { io }
{
  const named = double
  print(text_of_int(named(21)))
  const square = fn(x: I64) -> I64 {
    return x * x
  }
  print(text_of_int(square(9)))
  const n = 3
  const s = "ab"
  const xs = [1, 2, 3, 4]
  const f = 0.25
  const show = fn(x: I64) -> Text {
    return s + text_of_int(x + n + list_length<I64>(xs)) + text_of_f64(f)
  }
  print(show(1))
  print(show(2))
  const big = list_range(0, 100)
  const last = fn() -> I64 {
    return list_length<I64>(big)
  }
  print(text_of_int(last()))
  const base = 1000
  const outer = fn(a: I64) -> fn(I64) -> I64 {
    return fn(b: I64) -> I64 {
      const inner = fn(c: I64) -> I64 {
        return base + a * 100 + b * 10 + c
      }
      return inner(7)
    }
  }
  const g = outer(1)
  print(text_of_int(g(2)))
  const handlers = [Handler { name: "double", run: double }, Handler { name: "add5", run: adder(5) }]
  for h in handlers {
    print(h.name + " " + text_of_int(h.run(10)))
  }
  const fs = [square, adder(100), named]
  var total = 0
  for each in fs {
    total = total + each(3)
  }
  print(text_of_int(total))
  const add2 = adder(2)
  print(text_of_int(add2(40)))
  print(text_of_int(sign(5) + sign(0 - 5) * 10 + sign(0) * 100))
  print(text_of_int(apply<I64, I64>(double, 4) + 1))
  print(apply<I64, Text>(text_of_int, 77))
  print(apply<Text, Text>(fn(t: Text) -> Text { return t + "!" }, "hey"))
  const out: fn(Text) -> Unit effects { io } = print
  out("printed")
}
"#;

    pub const VALUES_OUTPUT: &str = "42\n81\nab80.25\nab90.25\n100\n1127\ndouble 20\nadd5 15\n118\n42\n-9\n9\n77\nhey!\nprinted\n";

    /// Every higher-order prelude function, on numbers and on text, with `list_update`
    /// and `map_update`, then an index outside the list in `list_update`.
    pub const HIGHER: &str = r#"function main() -> Unit
effects { io }
{
  const xs = [5, 3, 8, 1, 9, 2]
  const words = ["pear", "fig", "apple", "kiwi"]
  const limit = 2
  print(text_join(list_map<I64, Text>(xs, text_of_int), ","))
  print(text_join(list_map<Text, Text>(words, fn(w: Text) -> Text { return text_upper(w) + text_of_int(limit) }), ","))
  print(text_join(list_map<I64, Text>(list_filter<I64>(xs, fn(x: I64) -> Bool { return x > limit }), text_of_int), ","))
  print(text_join(list_filter<Text>(words, fn(w: Text) -> Bool { return text_length(w) == 4 }), ","))
  print(text_of_int(list_fold<I64, I64>(xs, 0, fn(a: I64, x: I64) -> I64 { return a * 2 + x })))
  print(list_fold<Text, Text>(words, ">", fn(a: Text, w: Text) -> Text { return a + w }))
  if list_any<I64>(xs, fn(x: I64) -> Bool { return x == 9 }) && !list_all<I64>(xs, fn(x: I64) -> Bool { return x > 1 }) {
    print("any not all")
  }
  if list_all<Text>(words, fn(w: Text) -> Bool { return text_length(w) > 2 }) && !list_any<Text>(words, fn(w: Text) -> Bool { return w == "plum" }) {
    print("all not any")
  }
  match list_find<I64>(xs, fn(x: I64) -> Bool { return x > 6 }) {
    Some(v) => print("found " + text_of_int(v))
    None => print("none")
  }
  match list_find<Text>(words, fn(w: Text) -> Bool { return text_starts_with(w, "z") }) {
    Some(w) => print("found " + w)
    None => print("no z")
  }
  print(text_join(list_map<I64, Text>(list_sort_by<I64>(xs, fn(a: I64, b: I64) -> Bool { return a > b }), text_of_int), ","))
  print(text_join(list_sort_by<Text>(words, fn(a: Text, b: Text) -> Bool { return text_length(a) < text_length(b) }), ","))
  match list_index_by<I64>(xs, fn(x: I64) -> Bool { return x == 1 }) {
    Some(i) => print("at " + text_of_int(i))
    None => print("none")
  }
  match list_index_by<Text>(words, fn(w: Text) -> Bool { return w == "kiwi" }) {
    Some(i) => print("at " + text_of_int(i))
    None => print("none")
  }
  match list_min_by<I64>(xs, fn(a: I64, b: I64) -> Bool { return a < b }) {
    Some(v) => print("min " + text_of_int(v))
    None => print("empty")
  }
  match list_max_by<Text>(words, fn(a: Text, b: Text) -> Bool { return text_length(a) < text_length(b) }) {
    Some(v) => print("max " + v)
    None => print("empty")
  }
  match list_min_by<Text>([], fn(a: Text, b: Text) -> Bool { return a < b }) {
    Some(v) => print("min " + v)
    None => print("empty")
  }
  const bumped = list_update<I64>(xs, 2, fn(x: I64) -> I64 { return x * 100 + limit })
  print(text_join(list_map<I64, Text>(bumped, text_of_int), ",") + " " + text_of_int(xs[2]))
  const marked = list_update<Text>(words, 0, fn(w: Text) -> Text { return w + "!" })
  print(text_join(marked, ",") + " " + words[0])
  var counts = map_empty<Text, I64>()
  for w in ["a", "b", "a", "c", "a"] {
    counts = map_update<Text, I64>(counts, w, 0, fn(n: I64) -> I64 { return n + limit })
  }
  print(text_join(map_keys<Text, I64>(counts), ",") + " " + text_join(list_map<I64, Text>(map_values<Text, I64>(counts), text_of_int), ","))
  var names = map_empty<I64, Text>()
  for x in xs {
    names = map_update<I64, Text>(names, x % 3, "", fn(t: Text) -> Text { return t + text_of_int(x) })
  }
  print(text_join(map_values<I64, Text>(names), ","))
  print(text_of_int(list_update<I64>(xs, 10, fn(x: I64) -> I64 { return x })[0]))
}
"#;

    pub const HIGHER_OUTPUT: &str = "5,3,8,1,9,2\nPEAR2,FIG2,APPLE2,KIWI2\n5,3,8,9\npear,kiwi\n296\n>pearfigapplekiwi\nany not all\nall not any\nfound 8\nno z\n9,8,5,3,2,1\nfig,pear,kiwi,apple\nat 3\nat 3\nmin 1\nmax apple\nempty\n5,3,802,1,9,2 8\npear!,fig,apple,kiwi pear\na,b,c 6,2,2\n582,39,1\n";

    /// A function value that calls a function value, and one that makes and passes an
    /// `Err`, for `DEEP` and `ERR`.
    const PARSING: &str = r#"function apply_at(f: fn(I64) -> I64, x: I64) -> I64 {
  return f(x)
}

function middle(x: I64) -> I64 {
  const k = 10
  const label = "k"
  return apply_at(fn(v: I64) -> I64 {
    const shown = label + text_of_int(v)
    return k / v + text_length(shown)
  }, x)
}

function parse(t: Text) -> Result<I64, Text> {
  const read = fn(s: Text) -> Result<I64, Text> {
    match int_of_text(s) {
      Some(v) => return Ok(v)
      None => return Err("not a number: " + s)
    }
  }
  const v = read(t)?
  return Ok(v * 2)
}

function sum_all(items: List<Text>) -> Result<I64, Text> {
  var total = 0
  for t in items {
    total = total + parse(t)?
  }
  return Ok(total)
}

"#;

    /// A division by zero inside a function value, three calls deep: the frames are
    /// the function value (named as the function it is written in), `apply_at`,
    /// `middle`, and `main`.
    pub fn deep() -> String {
        format!(
            "{PARSING}function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(middle(5)))
  match sum_all([\"4\", \"x\", \"5\"]) {{
    Ok(v) => print(text_of_int(v))
    Err(e) => print(e)
  }}
  print(text_of_int(middle(0)))
}}
"
        )
    }

    /// An `Err` made inside a function value, passed by a `?` outside it, twice more,
    /// and returned by `main`.
    pub fn err() -> String {
        format!(
            "{PARSING}function main() -> Result<Unit, Text>
effects {{ io }}
{{
  print(text_of_int(sum_all([\"1\", \"2\", \"3\"])?))
  const late = sum_all([\"7\", \"y\"])?
  print(text_of_int(late))
  return Ok(())
}}
"
        )
    }

    /// `list_update` and `map_update`, each 100,000 times on one list or map. A copy on
    /// each pass copies five billion elements.
    pub const IN_PLACE: &str = r#"function main() -> Unit
effects { io }
{
  var items = list_range(0, 100000)
  var i = 0
  while i < 100000 {
    const step = i % 3
    items = list_update<I64>(items, i, fn(x: I64) -> I64 {
      return x + step
    })
    i = i + 1
  }
  var lists = map_empty<I64, List<I64>>()
  var j = 0
  while j < 100000 {
    const at = j
    lists = map_update<I64, List<I64>>(lists, j % 4, [], fn(xs: List<I64>) -> List<I64> {
      return list_push<I64>(xs, at)
    })
    j = j + 1
  }
  var lengths = 0
  for k in map_keys<I64, List<I64>>(lists) {
    match map_get<I64, List<I64>>(lists, k) {
      Some(xs) => lengths = lengths + list_length<I64>(xs)
      None => lengths = lengths - 1
    }
  }
  print(text_of_int(items[99999]) + " " + text_of_int(items[2]) + " " + text_of_int(lengths))
}
"#;

    pub const IN_PLACE_OUTPUT: &str = "99999 4 100000\n";

    /// Lists held by function values and by `list_update` and `map_update` while the
    /// program stops: `how` 0 ends normally, 1 divides by zero in a function value that
    /// holds a list, 2 slices text outside its bounds inside `list_update`'s function, 3
    /// divides by zero inside `map_update`'s function, and 4 recurses `n` calls deep
    /// through function values and then divides by zero.
    pub const HOLDS: &str = r#"function down(f: fn(I64) -> I64, n: I64) -> I64 {
  if n == 0 {
    return f(0)
  }
  const held = [text_of_int(n)]
  const next = fn(x: I64) -> I64 {
    return f(x) + list_length<Text>(held)
  }
  return down(next, n - 1)
}

function hold(n: I64, how: I64) -> I64 {
  const held = list_range(0, n + 3)
  const names = ["a" + text_of_int(n), "b"]
  const f = fn(x: I64) -> I64 {
    if how == 1 {
      return list_length<I64>(held) / x
    }
    if how == 4 {
      return 1 / x
    }
    return list_length<I64>(held) + x
  }
  var items = [names, names, ["c"]]
  if how == 2 {
    items = list_update<List<Text>>(items, 0, fn(t: List<Text>) -> List<Text> {
      return list_push<Text>(t, text_slice("ab", 0, 10))
    })
  }
  var m = map_set<Text, List<Text>>(map_empty<Text, List<Text>>(), "k", names)
  if how == 3 {
    m = map_update<Text, List<Text>>(m, "k", [], fn(t: List<Text>) -> List<Text> {
      return [text_of_int(10 / (n - n))]
    })
  }
  if how == 4 {
    return down(f, n)
  }
  var x = 1
  if how == 1 {
    x = 0
  }
  items = list_update<List<Text>>(items, 1, fn(t: List<Text>) -> List<Text> {
    return list_push<Text>(t, "more")
  })
  m = map_update<Text, List<Text>>(m, "new", ["d"], fn(t: List<Text>) -> List<Text> {
    return list_push<Text>(t, "e")
  })
  return f(x) + list_length<List<Text>>(items) * 100 + list_length<Text>(items[1]) * 1000 + map_size<Text, List<Text>>(m) * 10000
}
"#;

    /// A function that only makes a function value, and one whose graph calls a function
    /// value.
    const MIXED_FUNCTIONS: &str = r#"function make_adder(n: I64) -> fn(I64) -> I64 {
  return fn(x: I64) -> I64 {
    return x + n
  }
}

function sum_with(xs: List<I64>, f: fn(I64) -> I64) -> I64 {
  return list_fold<I64, I64>(xs, 0, fn(total: I64, x: I64) -> I64 {
    return total + f(x)
  })
}

"#;

    /// A `main` that calls the functions of `MIXED_FUNCTIONS`.
    pub fn mixed() -> String {
        format!(
            "{MIXED_FUNCTIONS}function main() -> Unit
effects {{ io }}
{{
  var v1 = 1
  var v8199 = 8199
  const add3 = make_adder(3)
  print(text_of_int(add3(4)))
  print(text_of_int(sum_with([1, 2, 3], add3) + v8199))
  print(text_of_int(sum_with([10], make_adder(v1))))
}}
"
        )
    }

    pub const MIXED_OUTPUT: &str = "7\n8214\n11\n";

    /// The declarations every generated program starts with.
    const PRELUDE: &str = r#"module t

function twice<T>(f: fn(T) -> T, x: T) -> T {
  return f(f(x))
}

function pick<T>(flag: Bool, a: T, b: T) -> T {
  if flag {
    return a
  }
  return b
}

function compose<A, B, C>(f: fn(A) -> B, g: fn(B) -> C) -> fn(A) -> C {
  return fn(x: A) -> C {
    return g(f(x))
  }
}

function inc(x: I64) -> I64 {
  return x + 1
}

"#;

    /// The generator's state.
    struct Gen {
        rng: Rng,
        counters: usize,
    }

    impl Gen {
        /// An `I64` expression over `x`, `v`, `a`, and the constant `c`, as the body of a
        /// function value or a statement picks them from `names`.
        fn int(&mut self, names: &[&str], depth: u32) -> String {
            if depth == 0 || self.rng.chance(35) {
                let mut leaves: Vec<&str> = names.to_vec();
                leaves.extend(["0", "1", "2", "3", "7"]);
                return self.rng.pick(&leaves).to_string();
            }
            let op = self.rng.pick(&["+", "+", "-", "*", "/", "%"]);
            let l = self.int(names, depth - 1);
            let r = self.int(names, depth - 1);
            format!("({l} {op} {r})")
        }

        /// A constant that copies `x`, which a function value can capture.
        fn constant(&mut self, indent: &str, out: &mut String) -> String {
            let c = format!("c{}", self.counters);
            self.counters += 1;
            out.push_str(&format!("{indent}const {c} = x\n"));
            c
        }

        fn statement(&mut self, indent: &str, level: u32) -> String {
            let mut out = String::new();
            let inner = format!("{indent}  ");
            let line = match self.rng.below(16) {
                0 => format!(
                    "{indent}x = {}\n",
                    self.int(&["x", "list_length<I64>(xs)"], 2)
                ),
                1 => {
                    let c = self.constant(indent, &mut out);
                    let body = self.int(&["a", "v", &c], 2);
                    format!(
                        "{indent}x = x + list_fold<I64, I64>(xs, {}, fn(a: I64, v: I64) -> I64 {{ return {body} }})\n",
                        self.rng.pick(&["0", "1", "x"])
                    )
                }
                2 => {
                    let c = self.constant(indent, &mut out);
                    let body = self.int(&["v", &c], 2);
                    format!(
                        "{indent}xs = list_map<I64, I64>(xs, fn(v: I64) -> I64 {{ return {body} }})\n"
                    )
                }
                3 => {
                    let c = self.constant(indent, &mut out);
                    format!(
                        "{indent}xs = list_filter<I64>(xs, fn(v: I64) -> Bool {{ return v % 3 != {c} % 3 }})\n"
                    )
                }
                4 => format!("{indent}x = x + twice<I64>(inc, x)\n"),
                5 => {
                    let c = self.constant(indent, &mut out);
                    let body = self.int(&["v", &c], 1);
                    format!("{indent}x = twice<I64>(fn(v: I64) -> I64 {{ return {body} }}, x)\n")
                }
                6 => format!(
                    "{indent}t = pick<Text>(x > {}, t + \"a\", t)\n",
                    self.rng.below(6)
                ),
                7 => {
                    let c = self.constant(indent, &mut out);
                    let body = self.int(&["v", &c], 1);
                    format!(
                        "{indent}xs = list_update<I64>(xs, {}, fn(v: I64) -> I64 {{ return {body} }})\n",
                        self.rng
                            .pick(&["0", "1", "x % 3", "list_length<I64>(xs) - 1"])
                    )
                }
                8 => {
                    let c = self.constant(indent, &mut out);
                    let body = self.int(&["v", &c], 1);
                    format!(
                        "{indent}const h{c} = compose<I64, I64, Text>(fn(v: I64) -> I64 {{ return {body} }}, text_of_int)\n{indent}t = t + h{c}(x)\n"
                    )
                }
                9 => {
                    let c = self.constant(indent, &mut out);
                    format!(
                        "{indent}if list_any<I64>(xs, fn(v: I64) -> Bool {{ return v > {c} }}) {{\n{inner}x = x + 1\n{indent}}}\n"
                    )
                }
                10 => format!(
                    "{indent}xs = list_sort_by<I64>(xs, fn(a: I64, b: I64) -> Bool {{ return a {} b }})\n",
                    self.rng.pick(&["<", ">"])
                ),
                11 => {
                    let c = self.constant(indent, &mut out);
                    format!(
                        "{indent}match list_find<I64>(xs, fn(v: I64) -> Bool {{ return v % 4 == {c} % 4 }}) {{\n{inner}Some(v) => x = x + v\n{inner}None => x = x - 1\n{indent}}}\n"
                    )
                }
                12 => {
                    let c = self.constant(indent, &mut out);
                    format!(
                        "{indent}m = map_update<Text, I64>(m, t, 0, fn(v: I64) -> I64 {{ return v + {c} }})\n{indent}x = x + map_get_or<Text, I64>(m, t, 0)\n"
                    )
                }
                13 => format!("{indent}x = x / (list_length<I64>(xs) % 3)\n"),
                14 | 15 if level < 2 => self.while_loop(indent, level + 1),
                _ => format!("{indent}xs = list_push<I64>(xs, x % 10)\n"),
            };
            out.push_str(&line);
            out
        }

        fn while_loop(&mut self, indent: &str, level: u32) -> String {
            let n = format!("n{}", self.counters);
            self.counters += 1;
            let bound = self.rng.pick(&["2", "3", "5", "1000000"]);
            let inner = format!("{indent}  ");
            let mut out = format!("{indent}var {n} = 0\n{indent}while {n} < {bound} {{\n");
            for _ in 0..2 + self.rng.below(4) {
                out.push_str(&self.statement(&inner, level));
            }
            out.push_str(&format!("{inner}{n} = {n} + 1\n{indent}}}\n"));
            out
        }

        fn function(&mut self, k: usize) -> String {
            let mut body = String::new();
            for _ in 0..3 + self.rng.below(5) {
                body.push_str(&self.statement("  ", 0));
            }
            format!(
                "function f{k}(xs0: List<I64>, x0: I64, t0: Text) -> I64 {{\n  var xs = xs0\n  var x = x0\n  var t = t0\n  var m = map_empty<Text, I64>()\n{body}  return x + list_length<I64>(xs) + text_length(t) + map_size<Text, I64>(m)\n}}\n\n"
            )
        }
    }

    /// A program with generic functions, function values with captures, and calls of the
    /// higher-order prelude functions: two to four functions `t.f0`, `t.f1`, and so on,
    /// and a `main` that calls each and prints the result. Also returns the number of
    /// functions.
    pub fn generated_program(rng: Rng) -> (String, usize, Rng) {
        let mut g = Gen { rng, counters: 0 };
        let count = 2 + g.rng.below(3) as usize;
        let mut src = PRELUDE.to_string();
        let mut calls = String::new();
        for k in 0..count {
            src.push_str(&g.function(k));
            let xs = g
                .rng
                .pick(&["[]", "[1, 2, 3]", "[5, 0, 9, 4]", "list_range(0, 7)"]);
            let x = g.rng.below(9);
            calls.push_str(&format!("  print(text_of_int(f{k}({xs}, {x}, \"s\")))\n"));
        }
        src.push_str(&format!(
            "function main() -> Unit\neffects {{ io }}\n{{\n{calls}}}\n"
        ));
        (src, count, g.rng)
    }
}

/// Programs over every integer kind (plan 050), and a generator of such programs.
/// Rift has no conversion between integer kinds, and `text_of_int` takes an `I64`, so
/// each program prints a number with a function of its own kind (`show_functions`).
/// `tests/review_typed_code.rs` and `tests/review_shapes.rs` run them in `tir` and
/// `typed` mode.
pub mod kinds {
    use super::numbers::Rng;

    pub const KINDS: [&str; 5] = ["I32", "I64", "U8", "U32", "U64"];

    fn signed(kind: &str) -> bool {
        kind.starts_with('I')
    }

    /// `show_i32`, `show_i64`, `show_u8`, `show_u32`, and `show_u64`: the decimal text of
    /// a number, one digit at a time with `%` and `/` of its own kind.
    pub fn show_functions() -> String {
        let mut src = String::new();
        for k in KINDS {
            let n = k.to_lowercase();
            let (abs, sign) = if signed(k) {
                (
                    "    if d < 0 {\n      d = 0 - d\n    }\n",
                    "  if x < 0 {\n    return \"-\" + s\n  }\n",
                )
            } else {
                ("", "")
            };
            src.push_str(&format!(
                "function digit_{n}(d: {k}) -> Text {{
  var i = 0
  var t = d
  while t > 0 {{
    t = t - 1
    i = i + 1
  }}
  return text_slice(\"0123456789\", i, i + 1)
}}

function show_{n}(x: {k}) -> Text {{
  if x == 0 {{
    return \"0\"
  }}
  var s = \"\"
  var m = x
  while m != 0 {{
    var d = m % 10
{abs}    s = digit_{n}(d) + s
    m = m / 10
  }}
{sign}  return s
}}

"
            ));
        }
        src
    }

    /// A constant of `kind`: small values, and the values at and next to the ends of its
    /// range.
    fn constant(rng: &mut Rng, kind: &str) -> String {
        let extreme: &[&str] = match kind {
            "I32" => &[
                "2147483647",
                "2147483646",
                "(-2147483648)",
                "(0 - 2147483647)",
                "46341",
            ],
            "I64" => &[
                "9223372036854775807",
                "9223372036854775806",
                "(-9223372036854775808)",
                "(0 - 9223372036854775807)",
                "3037000500",
            ],
            "U8" => &["255", "254", "16", "128"],
            "U32" => &["4294967295", "4294967294", "65536"],
            _ => &[
                "18446744073709551615",
                "18446744073709551614",
                "9223372036854775808",
                "4294967296",
            ],
        };
        if rng.chance(8) {
            return rng.pick(extreme).to_string();
        }
        if signed(kind) && rng.chance(20) {
            return rng.pick(&["(0 - 1)", "(-1)", "(0 - 2)"]).to_string();
        }
        rng.pick(&["0", "1", "2", "3", "7"]).to_string()
    }

    struct Gen {
        rng: Rng,
        vars: Vec<(String, &'static str)>,
        counters: usize,
    }

    impl Gen {
        /// A random expression of `kind`, fully parenthesized.
        fn tree(&mut self, kind: &str, depth: u32) -> String {
            let names: Vec<String> = self
                .vars
                .iter()
                .filter(|(_, k)| *k == kind)
                .map(|(n, _)| n.clone())
                .collect();
            if depth == 0 || self.rng.chance(30) {
                if !names.is_empty() && self.rng.chance(60) {
                    return names[self.rng.below(names.len() as u64) as usize].clone();
                }
                return constant(&mut self.rng, kind);
            }
            if self.rng.chance(5) {
                // A generic function boxes its argument and its caller unboxes the result.
                let inner = self.tree(kind, depth - 1);
                return format!("identity<{kind}>({inner})");
            }
            if self.rng.chance(4) {
                let inner = self.tree(kind, depth - 1);
                return if signed(kind) && self.rng.chance(50) {
                    format!("(-({inner}))")
                } else {
                    format!("(0 - {inner})")
                };
            }
            let op = self.rng.pick(&["+", "+", "-", "*", "/", "/", "%", "%"]);
            let l = self.tree(kind, depth - 1);
            let r = self.tree(kind, depth - 1);
            format!("({l} {op} {r})")
        }

        fn pick_var(&mut self) -> (String, &'static str) {
            self.vars[self.rng.below(self.vars.len() as u64) as usize].clone()
        }

        /// A comparison of a variable with an expression of its kind. The variable comes
        /// first, so the literals on the right take its kind.
        fn condition(&mut self) -> String {
            let (name, kind) = self.pick_var();
            let rel = self.rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
            let r = self.tree(kind, 1);
            format!("{name} {rel} {r}")
        }

        fn assign(&mut self, indent: &str) -> String {
            let (name, kind) = self.pick_var();
            let depth = 1 + self.rng.below(2) as u32;
            format!("{indent}{name} = {}\n", self.tree(kind, depth))
        }

        fn while_loop(&mut self, indent: &str, level: u32) -> String {
            let n = format!("n{}", self.counters);
            self.counters += 1;
            let bound = self
                .rng
                .pick(&["2", "3", "4", "6", "9", "1000000", "1000000"]);
            let inner = format!("{indent}  ");
            let mut out = format!("{indent}var {n} = 0\n{indent}while {n} < {bound} {{\n");
            for _ in 0..3 + self.rng.below(10) {
                out.push_str(&self.statement(&inner, level));
            }
            out.push_str(&format!("{inner}{n} = {n} + 1\n{indent}}}\n"));
            out
        }

        fn statement(&mut self, indent: &str, level: u32) -> String {
            let inner = format!("{indent}  ");
            match self.rng.below(100) {
                0..=54 => self.assign(indent),
                55..=69 => {
                    let c = self.condition();
                    let mut s = format!("{indent}if {c} {{\n{}", self.assign(&inner));
                    if self.rng.chance(50) {
                        s.push_str(&format!("{indent}}} else {{\n{}", self.assign(&inner)));
                    }
                    s.push_str(&format!("{indent}}}\n"));
                    s
                }
                70..=79 => {
                    let c = self.condition();
                    format!("{indent}if {c} {{\n{inner}break\n{indent}}}\n")
                }
                80..=81 => {
                    let c = self.condition();
                    format!("{indent}if {c} {{\n{inner}continue\n{indent}}}\n")
                }
                _ if level < 3 => self.while_loop(indent, level + 1),
                _ => self.assign(indent),
            }
        }
    }

    /// A program with two to six locals of the integer kinds, a third of them all of one
    /// kind, and one to three nested `while` loops over them. Each local has a function
    /// `t.final_vK` that runs the loops and returns it, and `t.main` prints each result.
    /// Also returns the number of those functions.
    pub fn generated_program(rng: Rng) -> (String, usize, Rng) {
        let mut g = Gen {
            rng,
            vars: Vec::new(),
            counters: 0,
        };
        let one = g.rng.chance(33).then(|| KINDS[g.rng.below(5) as usize]);
        let nvars = 2 + g.rng.below(5);
        let mut body = String::new();
        for v in 0..nvars {
            let kind = one.unwrap_or_else(|| KINDS[g.rng.below(5) as usize]);
            let value = constant(&mut g.rng, kind);
            body.push_str(&format!("  var v{v}: {kind} = {value}\n"));
            g.vars.push((format!("v{v}"), kind));
        }
        body.push_str(&g.while_loop("  ", 1));
        let mut src = format!(
            "module t\n\n{}function identity<T>(value: T) -> T {{\n  return value\n}}\n\n",
            show_functions()
        );
        let mut prints = String::new();
        for (name, kind) in &g.vars {
            let n = kind.to_lowercase();
            src.push_str(&format!(
                "function final_{name}() -> {kind} {{\n{body}  return {name}\n}}\n\n"
            ));
            prints.push_str(&format!("  print(show_{n}(final_{name}()))\n"));
        }
        src.push_str(&format!(
            "function main() -> Unit\neffects {{ io }}\n{{\n{prints}}}\n"
        ));
        (src, g.vars.len(), g.rng)
    }

    /// A record with a field of each integer kind, built, read, and updated, its fields compared;
    /// lists of `U8`, `U32`, and `U64`, indexed, sorted, compared, and summed; and a map
    /// from `U32` to `I32`. The last line overflows a `U8`.
    pub fn records_and_lists() -> String {
        format!(
            "{}{}",
            show_functions(),
            r#"type Mixed = record {
  a: I32
  b: I64
  c: U8
  d: U32
  e: U64
}

function make(a: I32, b: I64, c: U8, d: U32, e: U64) -> Mixed {
  return Mixed { a: a, b: b, c: c, d: d, e: e }
}

function grow(m: Mixed) -> Mixed {
  return Mixed { ..m, a: m.a + 1, c: m.c + 1, d: m.d + 1, e: m.e + 1 }
}

function show(m: Mixed) -> Text {
  return show_i32(m.a) + " " + show_i64(m.b) + " " + show_u8(m.c) + " " + show_u32(m.d) + " " + show_u64(m.e)
}

function largest(xs: List<U64>) -> U64 {
  var best: U64 = 0
  for x in xs {
    if x > best {
      best = x
    }
  }
  return best
}

function sum(xs: List<U8>) -> U8 {
  var s: U8 = 0
  for x in xs {
    s = s + x
  }
  return s
}

function main() -> Unit
effects { io }
{
  const low = make(-2147483648, -9223372036854775808, 0, 0, 0)
  const high = make(2147483646, 9223372036854775807, 254, 4294967294, 18446744073709551614)
  print(show(low))
  print(show(high))
  print(show(grow(high)))
  const next = grow(low)
  if next.a == -2147483647 && next.c == 1 && next.d == 1 && next.e == 1 && next.b == low.b {
    print("updates read")
  }
  if high.e > low.e && high.d > low.d && high.c > low.c && high.a > low.a {
    print("fields compare")
  }
  const big: List<U64> = [1, 18446744073709551615, 9223372036854775808, 7]
  print(show_u64(largest(big)))
  print(show_u64(big[1]) + " " + show_u64(list_sort<U64>(big)[2]))
  const small: List<U8> = [100, 100, 55]
  print(show_u8(sum(small)))
  const words: List<U32> = [4294967295, 0, 65536]
  if words == [4294967295, 0, 65536] && list_contains<U32>(words, 65536) {
    print("lists compare")
  }
  const counts = map_set<U32, I32>(map_empty<U32, I32>(), 4294967295, -2147483648)
  match map_get<U32, I32>(counts, 4294967295) {
    Some(v) => print(show_i32(v))
    None => print("none")
  }
  print(show_u8(sum([200, 55, 1])))
}
"#
        )
    }

    pub const RECORDS_AND_LISTS_OUTPUT: &str = "-2147483648 -9223372036854775808 0 0 0
2147483646 9223372036854775807 254 4294967294 18446744073709551614
2147483647 9223372036854775807 255 4294967295 18446744073709551615
updates read
fields compare
18446744073709551615
18446744073709551615 9223372036854775808
255
lists compare
-2147483648
";
}

/// Builds the web page of a package in `out` with its `build_web.sh`, and uses it with its
/// `web/check.mjs`, when Node.js is there.
pub fn check_web_page(package: &str, out: &std::path::Path) {
    use std::process::Command;
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let folder = format!("{}/packages/{package}", env!("CARGO_MANIFEST_DIR"));
    for (program, script) in [("sh", "build_web.sh"), ("node", "web/check.mjs")] {
        let output = bounded(script, || {
            Command::new(program)
                .arg(format!("{folder}/{script}"))
                .arg(out)
                .env("RIFT", env!("CARGO_BIN_EXE_rift"))
                .output()
                .unwrap()
        });
        assert!(
            output.status.success(),
            "{script}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
