mod common;

use std::process::Command;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn rift(what: &str, args: &[&str]) -> String {
    let output = common::bounded(what, || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(args)
            .current_dir(ROOT)
            .output()
            .unwrap()
    });
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    report
}

#[test]
fn rift_gpu_and_rift_realm_check_cleanly() {
    let report = rift(
        "rift check rift-realm",
        &["check", "packages/rift-realm", "packages/rift-gpu"],
    );
    assert!(report.contains("0 error(s), 0 lint(s)"), "{report}");
}

#[test]
fn the_meshes_and_the_shaders_of_rift_realm_pass_their_checks() {
    let report = rift(
        "check_realm",
        &[
            "run",
            "--entry",
            "check_realm.main",
            "packages/rift-realm",
            "packages/rift-gpu",
            "--",
            "packages/rift-realm/shaders",
        ],
    );
    assert_eq!(report.matches("true ").count(), 15, "{report}");
}
