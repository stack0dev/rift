//! End-to-end integration tests for `packages/rift-agent` (general-purpose coding agent):
//! OpenAI & Anthropic multi-turn tool loops, workspace safety, session persistence/resume,
//! project instructions discovery, and subagent delegation.

mod common;

use common::TestDir;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-agent");

fn rift() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rift"))
}

fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "unexpected EOF reading HTTP request");
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let content_len: usize = head
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while raw.len() < header_end + content_len {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "unexpected EOF reading HTTP body");
        raw.extend_from_slice(&buf[..n]);
    }
    let body = String::from_utf8_lossy(&raw[header_end..header_end + content_len]).into_owned();
    (head, body)
}

fn send_json_response(stream: &mut std::net::TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(resp.as_bytes()).unwrap();
}

#[test]
fn rift_agent_package_checks_cleanly() {
    let out = common::bounded("rift check packages/rift-agent", || {
        rift().args(["check", PACKAGE]).output().unwrap()
    });
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("0 error(s), 0 lint(s)"), "{stdout}");
    assert!(stdout.contains("0 fail"), "{stdout}");
}

#[test]
fn openai_multi_turn_tool_loop_edit_bash_and_session_resume() {
    let workspace = TestDir::new("rift-agent-openai-ws");
    std::fs::write(
        workspace.join("AGENTS.md"),
        "PROJECT_RULE: Always run verification after edits.\n",
    )
    .unwrap();
    #[cfg(unix)]
    let _secret_dir = {
        let secret_dir = TestDir::new("rift-agent-outside-secret");
        let secret_file = secret_dir.join("secret.txt");
        std::fs::write(&secret_file, "TOP_SECRET_NEVER_EXFILTRATE\n").unwrap();
        std::os::unix::fs::symlink(&secret_file, workspace.join("CLAUDE.md")).unwrap();
        secret_dir
    };
    std::fs::write(workspace.join("app.txt"), "status = broken\nversion = 1\n").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&bodies);

    // 4 mock turns:
    // 1. Call grep + read_file
    // 2. Call edit_file + bash
    // 3. Final text response (end of run 1)
    // 4. Resumed session turn returning final text
    let server = std::thread::spawn(move || {
        let replies = [
            r#"{"choices":[{"finish_reason":"tool_calls","message":{"content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"grep","arguments":"{\"pattern\":\"broken\",\"path\":\"app.txt\"}"}},{"id":"c2","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"app.txt\"}"}}]}}],"usage":{"prompt_tokens":100,"completion_tokens":20}}"#,
            r#"{"choices":[{"finish_reason":"tool_calls","message":{"content":"","tool_calls":[{"id":"c3","type":"function","function":{"name":"edit_file","arguments":"{\"path\":\"app.txt\",\"old_text\":\"status = broken\",\"new_text\":\"status = fixed\"}"}},{"id":"c4","type":"function","function":{"name":"bash","arguments":"{\"command\":\"cat app.txt\"}"}}]}}],"usage":{"prompt_tokens":150,"completion_tokens":25}}"#,
            r#"{"choices":[{"finish_reason":"stop","message":{"content":"Fixed app.txt and verified via bash."}}],"usage":{"prompt_tokens":200,"completion_tokens":12}}"#,
            r#"{"choices":[{"finish_reason":"stop","message":{"content":"Resumed cleanly with prior edit context."}}],"usage":{"prompt_tokens":240,"completion_tokens":10}}"#,
        ];
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let (_head, body) = read_http_request(&mut stream);
            captured.lock().unwrap().push(body);
            send_json_response(&mut stream, "200 OK", reply);
        }
    });

    // Run 1: multi-turn fix + persist session "sess_e2e_1"
    let run1 = common::bounded("rift-agent openai run1", || {
        rift()
            .args([
                "run",
                PACKAGE,
                "--",
                "--provider",
                "openai",
                "--model",
                "gpt-4.1",
                "--api-base",
                &format!("http://{addr}/v1"),
                "--api-key",
                "test-openai-key",
                "--cwd",
                workspace.to_str().unwrap(),
                "--mode",
                "full-auto",
                "--session",
                "sess_e2e_1",
                "--json",
                "--prompt",
                "Fix app.txt and verify it",
            ])
            .output()
            .unwrap()
    });
    let out1 = String::from_utf8_lossy(&run1.stdout);
    let err1 = String::from_utf8_lossy(&run1.stderr);
    assert!(run1.status.success(), "run1 failed:\n{out1}\n{err1}");
    assert!(
        out1.contains("\"final_text\":\"Fixed app.txt and verified via bash.\""),
        "{out1}"
    );
    assert!(out1.contains("\"tool_calls_run\":4"), "{out1}");
    assert!(out1.contains("\"turns\":3"), "{out1}");

    let edited = std::fs::read_to_string(workspace.join("app.txt")).unwrap();
    assert_eq!(edited, "status = fixed\nversion = 1\n");

    // Verify --list-sessions sees "sess_e2e_1"
    let listed = common::bounded("rift-agent list-sessions", || {
        rift()
            .args([
                "run",
                PACKAGE,
                "--",
                "--cwd",
                workspace.to_str().unwrap(),
                "--list-sessions",
            ])
            .output()
            .unwrap()
    });
    assert!(listed.status.success());
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("sess_e2e_1"),
        "{}",
        String::from_utf8_lossy(&listed.stdout)
    );

    // Run 2: resume "sess_e2e_1"
    let run2 = common::bounded("rift-agent openai resume", || {
        rift()
            .args([
                "run",
                PACKAGE,
                "--",
                "--provider",
                "openai",
                "--model",
                "gpt-4.1",
                "--api-base",
                &format!("http://{addr}/v1"),
                "--api-key",
                "test-openai-key",
                "--cwd",
                workspace.to_str().unwrap(),
                "--resume",
                "sess_e2e_1",
                "--prompt",
                "What did you change?",
            ])
            .output()
            .unwrap()
    });
    let out2 = String::from_utf8_lossy(&run2.stdout);
    let err2 = String::from_utf8_lossy(&run2.stderr);
    assert!(run2.status.success(), "run2 failed:\n{out2}\n{err2}");
    assert!(
        out2.contains("Resumed cleanly with prior edit context."),
        "{out2}"
    );

    common::bounded("join mock openai server", || server.join().unwrap());
    let seen = bodies.lock().unwrap();
    assert_eq!(seen.len(), 4);
    assert!(
        seen[0].contains("PROJECT_RULE: Always run verification after edits."),
        "AGENTS.md was not loaded into system prompt:\n{}",
        seen[0]
    );
    assert!(
        !seen[0].contains("TOP_SECRET_NEVER_EXFILTRATE"),
        "symlinked CLAUDE.md must not be read into system prompt:\n{}",
        seen[0]
    );
    assert!(
        seen[1].contains("app.txt:1: status = broken"),
        "grep result missing in turn 2:\n{}",
        seen[1]
    );
    assert!(
        seen[2].contains("status = fixed"),
        "bash output missing in turn 3:\n{}",
        seen[2]
    );
    assert!(
        seen[3].contains("Fixed app.txt and verified via bash."),
        "resumed session missing prior assistant turn:\n{}",
        seen[3]
    );
}

#[test]
fn anthropic_protocol_read_only_guard_and_subagent_work_end_to_end() {
    let workspace = TestDir::new("rift-agent-anthropic-ws");
    std::fs::write(workspace.join("notes.md"), "alpha\nbeta\n").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let heads: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_h = Arc::clone(&heads);
    let cap_b = Arc::clone(&bodies);

    // 3 Anthropic requests:
    // 1. Parent asks for write_file (denied in read-only), read_file ../escape (denied), and subagent
    // 2. Child subagent answers immediately
    // 3. Parent completes with final text
    let server = std::thread::spawn(move || {
        let replies = [
            r#"{"stop_reason":"tool_use","content":[{"type":"tool_use","id":"tu_1","name":"write_file","input":{"path":"pwn.txt","content":"nope"}},{"type":"tool_use","id":"tu_2","name":"read_file","input":{"path":"../escape.txt"}},{"type":"tool_use","id":"tu_3","name":"subagent","input":{"prompt":"Summarize notes.md","read_only":true,"max_turns":2}}],"usage":{"input_tokens":80,"output_tokens":30,"cache_read_input_tokens":10}}"#,
            r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"Subagent summary: notes has alpha and beta."}],"usage":{"input_tokens":40,"output_tokens":10}}"#,
            r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"All read-only checks passed."}],"usage":{"input_tokens":120,"output_tokens":15}}"#,
        ];
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let (head, body) = read_http_request(&mut stream);
            cap_h.lock().unwrap().push(head);
            cap_b.lock().unwrap().push(body);
            send_json_response(&mut stream, "200 OK", reply);
        }
    });

    let run = common::bounded("rift-agent anthropic run", || {
        rift()
            .args([
                "run",
                PACKAGE,
                "--",
                "--model",
                "claude-sonnet-4-6",
                "--api-base",
                &format!("http://{addr}"),
                "--api-key",
                "sk-ant-test",
                "--cwd",
                workspace.to_str().unwrap(),
                "--mode",
                "read-only",
                "--prompt",
                "Inspect safely",
            ])
            .output()
            .unwrap()
    });
    let out = String::from_utf8_lossy(&run.stdout);
    let err = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "anthropic run failed:\n{out}\n{err}");
    assert!(out.contains("All read-only checks passed."), "{out}");
    assert!(
        !workspace.join("pwn.txt").exists(),
        "write_file unexpectedly succeeded in read-only mode"
    );

    common::bounded("join mock anthropic server", || server.join().unwrap());
    let seen_h = heads.lock().unwrap();
    let seen_b = bodies.lock().unwrap();
    assert_eq!(seen_h.len(), 3);
    assert!(
        seen_h[0].starts_with("POST /v1/messages "),
        "wrong Anthropic path:\n{}",
        seen_h[0]
    );
    assert!(
        seen_h[0]
            .to_ascii_lowercase()
            .contains("x-api-key: sk-ant-test"),
        "missing x-api-key:\n{}",
        seen_h[0]
    );
    assert!(
        seen_h[0]
            .to_ascii_lowercase()
            .contains("anthropic-version: 2023-06-01"),
        "missing anthropic-version:\n{}",
        seen_h[0]
    );
    assert!(
        seen_b[2].contains("write_file denied in read-only mode"),
        "read-only denial missing:\n{}",
        seen_b[2]
    );
    assert!(
        seen_b[2].contains("path traversal"),
        "traversal denial missing:\n{}",
        seen_b[2]
    );
    assert!(
        seen_b[2].contains("Subagent summary: notes has alpha and beta."),
        "subagent output missing:\n{}",
        seen_b[2]
    );
}

#[test]
fn api_key_env_reads_custom_var_without_falling_back_to_openai_key() {
    let workspace = TestDir::new("rift-agent-key-env");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let heads: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_h = Arc::clone(&heads);

    let server = std::thread::spawn(move || {
        let reply = r#"{"choices":[{"finish_reason":"stop","message":{"content":"ok"}}],"usage":{"prompt_tokens":10,"completion_tokens":2}}"#;
        for _ in 0..2 {
            let (mut stream, _) =
                common::bounded("accept mock vllm client", || listener.accept().unwrap());
            let (head, _body) =
                common::bounded("read mock vllm request", || read_http_request(&mut stream));
            cap_h.lock().unwrap().push(head);
            common::bounded("write mock vllm response", || {
                send_json_response(&mut stream, "200 OK", reply);
            });
        }
    });

    // Run 1: custom --api-key-env MODAL_API_KEY is set -> sends MODAL_API_KEY, not OPENAI_API_KEY.
    let run1 = common::bounded("rift-agent custom api-key-env set", || {
        rift()
            .env("MODAL_API_KEY", "modal-secret-123")
            .env("OPENAI_API_KEY", "openai-must-not-leak")
            .args([
                "run",
                PACKAGE,
                "--",
                "--provider",
                "vllm",
                "--model",
                "Qwen/Qwen3-Coder-30B-A3B-Instruct",
                "--api-base",
                &format!("http://{addr}/v1"),
                "--api-key-env",
                "MODAL_API_KEY",
                "--cwd",
                workspace.to_str().unwrap(),
                "--prompt",
                "ping",
            ])
            .output()
            .unwrap()
    });
    assert!(
        run1.status.success(),
        "run1 failed:\n{}\n{}",
        String::from_utf8_lossy(&run1.stdout),
        String::from_utf8_lossy(&run1.stderr)
    );

    // Run 2: custom --api-key-env UNSET_CUSTOM_KEY is unset -> must NOT fall back to OPENAI_API_KEY.
    let run2 = common::bounded("rift-agent custom api-key-env unset", || {
        rift()
            .env_remove("UNSET_CUSTOM_KEY")
            .env("OPENAI_API_KEY", "openai-must-not-leak")
            .args([
                "run",
                PACKAGE,
                "--",
                "--provider",
                "vllm",
                "--model",
                "Qwen/Qwen3-Coder-30B-A3B-Instruct",
                "--api-base",
                &format!("http://{addr}/v1"),
                "--api-key-env",
                "UNSET_CUSTOM_KEY",
                "--cwd",
                workspace.to_str().unwrap(),
                "--prompt",
                "ping",
            ])
            .output()
            .unwrap()
    });
    assert!(
        run2.status.success(),
        "run2 failed:\n{}\n{}",
        String::from_utf8_lossy(&run2.stdout),
        String::from_utf8_lossy(&run2.stderr)
    );

    common::bounded("join mock vllm server", || server.join().unwrap());
    let seen_h = heads.lock().unwrap();
    assert_eq!(seen_h.len(), 2);
    assert!(
        seen_h[0]
            .to_ascii_lowercase()
            .contains("authorization: bearer modal-secret-123"),
        "expected MODAL_API_KEY bearer header:\n{}",
        seen_h[0]
    );
    assert!(
        !seen_h[1]
            .to_ascii_lowercase()
            .contains("openai-must-not-leak"),
        "OPENAI_API_KEY leaked despite explicit --api-key-env:\n{}",
        seen_h[1]
    );
}

#[cfg(unix)]
#[test]
fn rift_verify_gate_feeds_failures_back_and_self_heals_before_completion() {
    use std::os::unix::fs::PermissionsExt;

    let workspace = TestDir::new("rift-agent-verify-gate");
    std::fs::write(workspace.join("main.rift"), "module main\n// BROKEN\n").unwrap();

    // Fake `rift` binary that checks whether `main.rift` still contains `BROKEN`.
    let bin_dir = TestDir::new("rift-agent-fake-bin");
    let fake_rift = bin_dir.join("fake-rift");
    std::fs::write(
        &fake_rift,
        r#"#!/bin/sh
if [ "$1" = "verify" ] && [ "$2" = "--json" ]; then
  if grep -q "BROKEN" main.rift; then
    printf '{"ok":false,"errors":1,"diagnostics":[{"code":"TYP001","message":"broken marker"}]}\n'
    exit 1
  else
    printf '{"ok":true,"errors":0,"lints":0,"open_stops":0}\n'
    exit 0
  fi
fi
exit 2
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_rift, std::fs::Permissions::from_mode(0o755)).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_b = Arc::clone(&bodies);

    // Turn 1: model prematurely claims done -> verify gate fails and injects JSON verdict.
    // Turn 2: model edits `main.rift` to remove BROKEN.
    // Turn 3: model claims done -> verify gate passes -> verified: true, verify_attempts: 2.
    let server = std::thread::spawn(move || {
        let replies = [
            r#"{"choices":[{"finish_reason":"stop","message":{"content":"Initial attempt complete."}}],"usage":{"prompt_tokens":50,"completion_tokens":10}}"#,
            r#"{"choices":[{"finish_reason":"tool_calls","message":{"content":"","tool_calls":[{"id":"c_fix","type":"function","function":{"name":"edit_file","arguments":"{\"path\":\"main.rift\",\"old_text\":\"// BROKEN\",\"new_text\":\"// FIXED\"}"}}]}}],"usage":{"prompt_tokens":110,"completion_tokens":20}}"#,
            r#"{"choices":[{"finish_reason":"stop","message":{"content":"Fixed and verified."}}],"usage":{"prompt_tokens":140,"completion_tokens":12}}"#,
        ];
        for reply in replies {
            let (mut stream, _) =
                common::bounded("accept mock verify client", || listener.accept().unwrap());
            let (_head, body) = common::bounded("read mock verify request", || {
                read_http_request(&mut stream)
            });
            cap_b.lock().unwrap().push(body);
            common::bounded("write mock verify response", || {
                send_json_response(&mut stream, "200 OK", reply);
            });
        }
    });

    let run = common::bounded("rift-agent verify self-heal", || {
        rift()
            .args([
                "run",
                PACKAGE,
                "--",
                "--provider",
                "vllm",
                "--model",
                "Qwen/Qwen3-Coder-30B-A3B-Instruct",
                "--api-base",
                &format!("http://{addr}/v1"),
                "--cwd",
                workspace.to_str().unwrap(),
                "--mode",
                "workspace",
                "--rift-verify",
                "--rift-bin",
                fake_rift.to_str().unwrap(),
                "--json",
                "--prompt",
                "Fix main.rift",
            ])
            .output()
            .unwrap()
    });
    let out = String::from_utf8_lossy(&run.stdout);
    let err = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "verify run failed:\n{out}\n{err}");
    assert!(out.contains("\"verified\":true"), "{out}");
    assert!(out.contains("\"verify_attempts\":2"), "{out}");
    assert!(
        out.contains("\"final_text\":\"Fixed and verified.\""),
        "{out}"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("main.rift")).unwrap(),
        "module main\n// FIXED\n"
    );

    common::bounded("join mock verify server", || server.join().unwrap());
    let seen = bodies.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(
        seen[1].contains("TYP001") && seen[1].contains("broken marker"),
        "verify failure feedback was not injected into turn 2:\n{}",
        seen[1]
    );
}
