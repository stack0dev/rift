//! Every benchmark task's oracle fails on the starter code and passes on the reference
//! solution, in each language. TypeScript tasks are skipped when `tsc` is not
//! installed.

use std::path::{Path, PathBuf};
use std::process::Command;

fn tasks_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/tasks")
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn have(program: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Runs the task's oracle on the starter, with the solution laid over it when
/// `solved`, and returns whether the check passed.
fn check(task: &Path, lang: &str, solved: bool) -> bool {
    let work = std::env::temp_dir().join(format!(
        "rift-bench-task-{}-{}-{lang}-{solved}",
        std::process::id(),
        task.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&work);
    copy_dir(&task.join(lang), &work);
    if solved {
        copy_dir(&task.join("solution").join(lang), &work);
    }
    copy_dir(&task.join("oracle").join(lang), &work);
    std::fs::copy(task.join("oracle/expected.txt"), work.join("expected.txt")).unwrap();
    let rift_bin = Path::new(env!("CARGO_BIN_EXE_rift")).parent().unwrap();
    let path = format!(
        "{}:{}",
        rift_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let status = Command::new("sh")
        .arg("check.sh")
        .current_dir(&work)
        .env("PATH", path)
        .output()
        .unwrap()
        .status;
    std::fs::remove_dir_all(&work).unwrap();
    status.success()
}

#[test]
fn oracles_fail_on_starters_and_pass_on_solutions() {
    let mut checked = 0;
    for entry in std::fs::read_dir(tasks_dir()).unwrap() {
        let task = entry.unwrap().path();
        for lang in ["rift", "ts"] {
            if !task.join(lang).is_dir() || (lang == "ts" && !have("tsc")) {
                continue;
            }
            let name = task.file_name().unwrap().to_string_lossy().to_string();
            assert!(
                !check(&task, lang, false),
                "{name}/{lang}: the starter passes"
            );
            assert!(
                check(&task, lang, true),
                "{name}/{lang}: the solution fails"
            );
            checked += 1;
        }
    }
    assert!(checked >= 2, "only {checked} task languages checked");
}
