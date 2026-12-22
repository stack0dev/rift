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

/// The examples of these packages need no window and no GPU, so they run on every platform.
#[test]
fn the_engine_and_the_packages_that_show_it_in_a_window_check_cleanly() {
    let packages = ["rift-engine", "rift-native", "rift-engine-native"]
        .map(|name| format!("{}/packages/{name}", env!("CARGO_MANIFEST_DIR")));
    let output = common::bounded("rift check rift-engine-native", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .arg("check")
            .args(&packages)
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

#[test]
fn rift_engine_m2_verifies_levels_solves_2d_astar_and_exports_png_and_wav() {
    let dir = TestDir::new("rift-engine-m2");
    let png_path = dir.join("showcase_m2.png");
    let wav_path = dir.join("victory.wav");

    let run = common::bounded("rift run rift-engine verify.demo_m2_main", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                PACKAGE,
                "--entry",
                "verify.demo_m2_main",
                "--",
                png_path.to_str().unwrap(),
                wav_path.to_str().unwrap(),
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
        stdout.contains("3D Level Certificate: beatable=true, gems=true, replay=true, idle_safe=true, findings=0"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Broken Chasm Caught: beatable=false"),
        "{stdout}"
    );
    assert!(stdout.contains("2D Dungeon A*: solved in "), "{stdout}");

    let png = std::fs::read(&png_path).expect("showcase_m2.png should exist");
    assert!(png.len() > 500_000, "unexpectedly small PNG: {}", png.len());
    assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);

    let wav = std::fs::read(&wav_path).expect("victory.wav should exist");
    assert!(wav.len() > 10_000, "unexpectedly small WAV: {}", wav.len());
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
}

/// Builds the web page and plays the game in Node.js, with a limit on the memory that it
/// keeps.
#[test]
fn the_web_page_of_the_game_runs_in_constant_memory() {
    let dir = common::TestDir::new("runner-web");
    common::check_web_page("rift-engine-native", &dir.join("web"));
}
