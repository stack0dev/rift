//! The program hash does not depend on how a path was spelled, and `rift_run` takes
//! standard input.

use rift::json::{self, Json};
use rift::project::Project;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

const APP: &str = "module app\nimport util\n\nfunction main() -> Unit\neffects { io }\n{\n  print(util.greeting())\n}\n";
const UTIL: &str = "module util\n\nfunction greeting() -> Text\n{\n  return \"hello\"\n}\n";
const SHOUT: &str = "module t\n\nfunction main() -> Unit\neffects { io }\n{\n  var done = false\n  while !done {\n    match read_line() {\n      None => done = true\n      Some(line) => print(text_upper(line))\n    }\n  }\n}\n";

/// A scratch directory that is removed when the test ends. The project is in its
/// `project` directory; traces go in `traces`, outside the project.
struct Scratch(PathBuf);

impl Scratch {
    fn new(files: &[(&str, &str)]) -> Scratch {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "review-hash-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for (path, text) in files {
            let p = dir.join("project").join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        fs::create_dir_all(dir.join("traces")).unwrap();
        Scratch(dir)
    }

    fn project(&self) -> PathBuf {
        self.0.join("project")
    }

    fn trace(&self, name: &str) -> PathBuf {
        self.0.join("traces").join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs `rift run PATH --record TRACE` from `cwd` and returns the trace's `program` value.
fn record(cwd: &Path, path: &str, trace: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .current_dir(cwd)
        .args(["run", path, "--record"])
        .arg(trace)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    program_of(trace)
}

fn program_of(trace: &Path) -> String {
    let text = fs::read_to_string(trace).unwrap();
    let header = json::parse(text.lines().next().unwrap()).unwrap();
    match header.get("program") {
        Some(Json::Str(h)) => h.clone(),
        other => panic!("no program hash: {other:?}"),
    }
}

fn call(p: &mut Project, args: &str) -> Json {
    rift::tools::call(p, "rift_run", &json::parse(args).unwrap(), "test").unwrap()
}

/// Calls `rift_run` on a thread, so a call that waits on the real standard input
/// fails the test instead of hanging it.
fn call_with_timeout(mut p: Project, args: &'static str) -> Json {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(call(&mut p, args).to_string());
    });
    let text = rx
        .recv_timeout(Duration::from_secs(20))
        .expect("`rift_run` did not return");
    json::parse(&text).unwrap()
}

#[test]
fn the_recorded_hash_does_not_depend_on_how_the_path_was_spelled() {
    let s = Scratch::new(&[("app.rift", APP), ("lib/util.rift", UTIL)]);
    let dir = s.project();
    let abs = dir.to_str().unwrap();
    let hashes = [
        record(&dir, ".", &s.trace("dot")),
        record(&s.0, abs, &s.trace("absolute")),
        record(&s.0, &format!("{abs}/"), &s.trace("slash")),
        record(&s.0, "project", &s.trace("relative")),
    ];
    for h in &hashes {
        assert_eq!(h, &hashes[0], "{hashes:?}");
    }
}

#[test]
fn the_program_hash_covers_only_the_project_files() {
    let s = Scratch::new(&[("app.rift", SHOUT)]);
    let p = Project::load(&s.project(), 1).unwrap();
    assert_eq!(
        p.ws.program_hash(),
        rift::store::hash_program([("app.rift", SHOUT)])
    );
}

#[test]
fn a_trace_from_the_command_line_is_current_for_the_project() {
    let s = Scratch::new(&[("app.rift", APP), ("lib/util.rift", UTIL)]);
    let dir = s.project();
    let trace = s.trace("cli");
    let recorded = record(&s.0, dir.to_str().unwrap(), &trace);
    let mut p = Project::load(&dir, 1).unwrap();
    assert_eq!(recorded, p.ws.program_hash());
    p.write_rift_file(
        "traces/cli.trace",
        fs::read_to_string(&trace).unwrap().as_bytes(),
    )
    .unwrap();
    let r = call(&mut p, r#"{"replay":".rift/traces/cli.trace"}"#);
    assert_eq!(r.get("ok"), Some(&Json::Bool(true)), "{r}");
    assert_eq!(r.get("program_changed"), None, "{r}");
}

#[test]
fn the_hash_changes_when_a_file_changes_or_moves() {
    let s = Scratch::new(&[("app.rift", APP), ("lib/util.rift", UTIL)]);
    let dir = s.project();
    let path = dir.to_str().unwrap();
    let before = record(&s.0, path, &s.trace("before"));
    fs::write(dir.join("lib/util.rift"), UTIL.replace("hello", "hellp")).unwrap();
    let edited = record(&s.0, path, &s.trace("edited"));
    assert_ne!(before, edited);
    fs::write(dir.join("lib/util.rift"), UTIL).unwrap();
    fs::rename(dir.join("lib/util.rift"), dir.join("lib/other.rift")).unwrap();
    let moved = record(&s.0, path, &s.trace("moved"));
    assert_ne!(before, moved);
    assert_ne!(edited, moved);
}

#[test]
fn a_single_file_and_its_directory_hash_the_same() {
    let s = Scratch::new(&[("t.rift", SHOUT)]);
    let dir = s.project();
    let by_dir = record(&dir, ".", &s.trace("dir"));
    let by_file = record(&dir, "t.rift", &s.trace("file"));
    assert_eq!(by_dir, by_file);
}

#[test]
fn rift_run_gives_the_program_its_stdin() {
    let s = Scratch::new(&[("t.rift", SHOUT)]);
    let mut p = Project::load(&s.project(), 1).unwrap();
    let r = call(&mut p, r#"{"stdin":"a\nb\n"}"#);
    assert_eq!(r.get("output"), Some(&Json::Str("A\nB\n".into())), "{r}");
    let r = call_with_timeout(p, "{}");
    assert_eq!(r.get("output"), Some(&Json::Str(String::new())), "{r}");
}

#[test]
fn a_run_with_stdin_can_be_recorded_and_replayed() {
    let s = Scratch::new(&[("t.rift", SHOUT)]);
    let mut p = Project::load(&s.project(), 1).unwrap();
    let r = call(&mut p, r#"{"stdin":"a\nb\n","record":true}"#);
    assert_eq!(r.get("output"), Some(&Json::Str("A\nB\n".into())), "{r}");
    let Some(Json::Str(file)) = r.get("trace_file") else {
        panic!("no trace file: {r}");
    };
    let replay = Box::leak(format!(r#"{{"replay":"{file}"}}"#).into_boxed_str());
    let r = call_with_timeout(p, replay);
    assert_eq!(r.get("output"), Some(&Json::Str("A\nB\n".into())), "{r}");
    assert_eq!(r.get("program_changed"), None, "{r}");
}
