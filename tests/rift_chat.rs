mod common;

use std::process::Command;

/// Runs `rift` with `args` on the files of the chat app, and gives what it printed. The checks need
/// no window, no GPU, and no key, so they run on every platform.
fn rift(args: &[&str]) -> String {
    let files = [
        "rift-ui",
        "rift-native",
        "rift-ui-native",
        "rift-web/web_client.rift",
        "rift-web/web_sse.rift",
        "rift-chat",
    ]
    .map(|name| format!("{}/packages/{name}", env!("CARGO_MANIFEST_DIR")));
    let output = common::bounded("rift on the chat app", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(args)
            .args(&files)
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

/// The examples of the package include sessions of a user.
#[test]
fn the_chat_app_checks_cleanly() {
    let report = rift(&["check"]);
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains(", 0 fail"), "{report}");
}

/// Asks the server of `fake_claude.rift` for replies that end well, are refused, end too early, and
/// are stopped.
#[test]
fn the_chat_app_reads_the_replies_of_a_server_for_tests() {
    let report = rift(&["run", "--entry", "check_chat.main"]);
    assert_eq!(report.matches("ok: ").count(), 14, "{report}");
    assert!(
        report.contains("ok: a stopped reply closes its connection"),
        "{report}"
    );
}
