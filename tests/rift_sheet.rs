mod common;

use std::process::Command;

/// The examples of the packages include sessions of a user in the spreadsheet app. They need no
/// window and no GPU, so they run on every platform.
#[test]
fn the_spreadsheet_and_the_window_packages_check_cleanly() {
    let packages = ["rift-ui", "rift-native", "rift-ui-native", "rift-sheet"]
        .map(|name| format!("{}/packages/{name}", env!("CARGO_MANIFEST_DIR")));
    let output = common::bounded("rift check rift-sheet", || {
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

/// Builds the web page and uses its functions in Node.js, with a limit on the memory that
/// they keep.
#[test]
fn the_web_page_of_the_spreadsheet_runs_in_constant_memory() {
    let dir = common::TestDir::new("sheets-web");
    common::check_web_page("rift-sheet", &dir.join("web"));
}
