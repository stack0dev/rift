mod common;

use common::TestDir;
use std::process::Command;

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-engine");

#[test]
fn rift_engine_checks_cleanly_and_proves_level_beatability() {
    let output = common::bounded("rift check rift-engine", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["check", PACKAGE])
            .output()
            .unwrap()
    });
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains("example(s) failed"), "{report}");
    assert!(report.contains(", 0 fail"), "{report}");
}

#[test]
fn rift_engine_renders_3d_playtest_filmstrip_png() {
    let dir = TestDir::new("rift-engine-filmstrip");
    let png_path = dir.join("filmstrip.png");

    let run = common::bounded("rift run rift-engine demo_game.main", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                PACKAGE,
                "--entry",
                "demo_game.main",
                "--",
                png_path.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    let stdout = String::from_utf8(run.stdout).unwrap();
    assert!(
        run.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        stdout.contains("status=won, score=800, gems=3/3, invariants=0"),
        "{stdout}"
    );
    assert!(stdout.contains("3D Playtest Filmstrip PNG"), "{stdout}");

    let bytes = std::fs::read(&png_path).expect("filmstrip.png should be written");
    assert!(
        bytes.len() > 500_000,
        "expected >500 KB PNG filmstrip, got {} bytes",
        bytes.len()
    );
    assert_eq!(
        &bytes[..8],
        &[137, 80, 78, 71, 13, 10, 26, 10],
        "output should start with the PNG signature"
    );
}
