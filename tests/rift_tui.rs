mod common;

use common::TestDir;
use rift::json::{self, Json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-tui");

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn wait(mut self) -> std::process::ExitStatus {
        self.0.take().unwrap().wait().unwrap()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn tool_text(resp: &Json) -> (String, bool) {
    let result = resp
        .get("result")
        .unwrap_or_else(|| panic!("expected result in MCP response: {resp}"));
    let is_error = match result.get("isError") {
        Some(Json::Bool(b)) => *b,
        other => panic!("expected boolean isError, got {other:?} in {resp}"),
    };
    let content = match result.get("content") {
        Some(Json::Array(items)) if !items.is_empty() => &items[0],
        other => panic!("expected non-empty content array, got {other:?} in {resp}"),
    };
    let text = match content.get("text") {
        Some(Json::Str(s)) => s.clone(),
        other => panic!("expected text content item, got {other:?} in {resp}"),
    };
    (text, is_error)
}

fn send_and_read<W: Write, R: BufRead>(stdin: &mut W, reader: &mut R, line: &str) -> Json {
    writeln!(stdin, "{line}").unwrap();
    stdin.flush().unwrap();
    let mut reply = String::new();
    let n = reader.read_line(&mut reply).unwrap();
    assert!(n > 0, "unexpected EOF waiting for reply to: {line}");
    json::parse(reply.trim()).unwrap_or_else(|e| panic!("invalid JSON reply `{reply}`: {e}"))
}

#[test]
fn rift_tui_checks_cleanly_and_installs_as_package() {
    let output = common::bounded("rift check rift-tui", || {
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

    // Verify rift.json installs cleanly via `rift pkg add` and compiles in a consumer app.
    let project = TestDir::new("rift-tui-pkg");
    let store = TestDir::new("rift-tui-store");
    let init = common::bounded("rift pkg init", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["pkg", "init"])
            .env("RIFT_STORE_DIR", &store)
            .current_dir(&project)
            .output()
            .unwrap()
    });
    assert!(
        init.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&init.stdout),
        String::from_utf8_lossy(&init.stderr)
    );
    let add = common::bounded("rift pkg add rift-tui", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["pkg", "add", "rift-tui", PACKAGE])
            .env("RIFT_STORE_DIR", &store)
            .current_dir(&project)
            .output()
            .unwrap()
    });
    assert!(
        add.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&add.stdout),
        String::from_utf8_lossy(&add.stderr)
    );

    std::fs::write(
        project.join("main.rift"),
        r#"module main

import headless
import style
import ui

function view(n: I64) -> ui.Node {
  return ui.card("root", "Consumer", style.Border.Rounded, style.Tone.Primary, 1, [
    ui.text("Count: " + text_of_int(n), style.Tone.Success),
    ui.button("btn_ok", "ok", style.Tone.Primary, "Ready", true, false),
  ])
}

function main() -> Unit
effects { io }
{
  const drv = headless.start<I64>(42, 36, 6, view)
  print(headless.screen_text<I64>(drv))
}
"#,
    )
    .unwrap();

    let run = common::bounded("rift run consumer rift-tui", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", "."])
            .env("RIFT_STORE_DIR", &store)
            .current_dir(&project)
            .output()
            .unwrap()
    });
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let screen = String::from_utf8(run.stdout).unwrap();
    assert!(screen.contains("Consumer"), "{screen}");
    assert!(screen.contains("Count: 42"), "{screen}");
    assert!(screen.contains("[ Ready ]"), "{screen}");
}

#[test]
fn rift_tui_demo_headless_snapshot_renders_dashboard() {
    let output = common::bounded("rift run rift-tui demo --headless", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--entry", "demo.run", "--", "--headless"])
            .output()
            .unwrap()
    });
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let screen = String::from_utf8(output.stdout).unwrap();
    assert_eq!(screen.lines().count(), 24, "{screen}");
    assert!(screen.contains("RIFT OPS DASHBOARD"), "{screen}");
    assert!(screen.contains("LIVE"), "{screen}");
    assert!(screen.contains("Navigation"), "{screen}");
    assert!(screen.contains("Services (4)"), "{screen}");
    assert!(screen.contains("roof-solver"), "{screen}");
    assert!(screen.contains("Fleet"), "{screen}");
    assert!(screen.contains("[ Deploy ]"), "{screen}");
    assert!(screen.contains("( Quit )"), "{screen}");
}

#[test]
fn rift_tui_mcp_server_drives_live_app_over_stdio() {
    common::bounded("rift-tui live MCP session", || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--entry", "demo.run", "--", "--mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let guard = ChildGuard(Some(child));
        let mut reader = BufReader::new(stdout);

        // 1. initialize
        let init = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        );
        let init_res = init.get("result").unwrap();
        assert_eq!(
            init_res.get("protocolVersion"),
            Some(&Json::Str("2024-11-05".into()))
        );
        assert_eq!(
            init_res.get("serverInfo").and_then(|s| s.get("name")),
            Some(&Json::Str("rift-tui-demo".into()))
        );

        // 2. notification (no reply expected) + ping (confirms notification didn't emit a line)
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        let ping = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        );
        assert_eq!(ping.get("id"), Some(&Json::Num("2".into())));
        assert!(ping.get("result").is_some(), "{ping}");

        // 3. tools/list
        let tools_resp = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
        );
        let tool_names: Vec<String> = match tools_resp.get("result").and_then(|r| r.get("tools")) {
            Some(Json::Array(arr)) => arr
                .iter()
                .filter_map(|t| match t.get("name") {
                    Some(Json::Str(s)) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
            other => panic!("expected tools array, got {other:?}"),
        };
        for expected in [
            "screen_text",
            "widget_tree",
            "send_key",
            "type_text",
            "click",
            "click_id",
        ] {
            assert!(
                tool_names.iter().any(|t| t == expected),
                "missing tool `{expected}` in {tool_names:?}"
            );
        }

        // 4. screen_text
        let screen_resp = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"screen_text","arguments":{}}}"#,
        );
        let (screen, is_err) = tool_text(&screen_resp);
        assert!(!is_err);
        assert!(screen.contains("RIFT OPS DASHBOARD"), "{screen}");
        assert!(screen.contains("Services (4)"), "{screen}");

        // 5. widget_tree -> locate btn_deploy coordinates for coordinate-based `click`
        let tree_resp = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"widget_tree","arguments":{}}}"#,
        );
        let (tree_json, is_err) = tool_text(&tree_resp);
        assert!(!is_err);
        let widgets = json::parse(&tree_json).unwrap();
        let (deploy_x, deploy_y) = match &widgets {
            Json::Array(items) => {
                let btn = items
                    .iter()
                    .find(|w| w.get("id") == Some(&Json::Str("btn_deploy".into())))
                    .unwrap_or_else(|| panic!("missing btn_deploy in {tree_json}"));
                assert_eq!(btn.get("action_id"), Some(&Json::Str("open_deploy".into())));
                let rect = btn.get("rect").unwrap();
                let x: i64 = match rect.get("x") {
                    Some(Json::Num(n)) => n.parse().unwrap(),
                    other => panic!("expected rect.x, got {other:?}"),
                };
                let y: i64 = match rect.get("y") {
                    Some(Json::Num(n)) => n.parse().unwrap(),
                    other => panic!("expected rect.y, got {other:?}"),
                };
                (x + 1, y)
            }
            other => panic!("expected widget array, got {other:?}"),
        };

        // 6. Focus filter with `/` and type `roof`
        let slash_resp = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"send_key","arguments":{"key":"/"}}}"#,
        );
        assert!(!tool_text(&slash_resp).1);
        let type_resp = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"type_text","arguments":{"text":"roof"}}}"#,
        );
        let (filtered, is_err) = tool_text(&type_resp);
        assert!(!is_err);
        assert!(filtered.contains("Services (1)"), "{filtered}");
        assert!(filtered.contains("roof-solver"), "{filtered}");

        // 7. Click `btn_deploy` by exact cell coordinates -> opens confirmation modal
        let click_req = format!(
            r#"{{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{{"name":"click","arguments":{{"x":{deploy_x},"y":{deploy_y}}}}}}}"#
        );
        let modal_resp = send_and_read(&mut stdin, &mut reader, &click_req);
        let (modal_screen, is_err) = tool_text(&modal_resp);
        assert!(!is_err);
        assert!(
            modal_screen.contains("Confirm Deployment"),
            "{modal_screen}"
        );
        assert!(
            modal_screen.contains("Deploy `roof-solver` to production?"),
            "{modal_screen}"
        );

        // 8. Confirm deployment by semantic `click_id`
        let confirm_resp = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"click_id","arguments":{"id":"btn_confirm"}}}"#,
        );
        let (after_deploy, is_err) = tool_text(&confirm_resp);
        assert!(!is_err);
        assert!(after_deploy.contains("DEPLOYED"), "{after_deploy}");
        assert!(after_deploy.contains("Deploys: 1"), "{after_deploy}");

        // 9. Clear filter via `click_id`, then verify disabled `btn_clear` reports an error
        let clear_resp = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"click_id","arguments":{"id":"btn_clear"}}}"#,
        );
        let (cleared, is_err) = tool_text(&clear_resp);
        assert!(!is_err);
        assert!(cleared.contains("Services (4)"), "{cleared}");

        let disabled_resp = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"click_id","arguments":{"id":"btn_clear"}}}"#,
        );
        let (disabled_msg, is_err) = tool_text(&disabled_resp);
        assert!(is_err, "expected disabled click_id error: {disabled_resp}");
        assert!(disabled_msg.contains("disabled"), "{disabled_msg}");

        // 10. Quit cleanly via `click_id`
        let quit_resp = send_and_read(
            &mut stdin,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"click_id","arguments":{"id":"btn_quit"}}}"#,
        );
        assert!(!tool_text(&quit_resp).1);

        drop(stdin);
        let status = guard.wait();
        assert!(status.success(), "MCP process exited with {status}");
    });
}
