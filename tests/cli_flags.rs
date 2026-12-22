mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::TestDir;

const GOOD: &str = "module app\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"hi\")\n}\n";
const BAD_LAYOUT: &str =
    "module app\n\nfunction main() -> Unit\neffects { io }\n{\n      print(\"hi\")\n}\n";
const ARGS_PROGRAM: &str = "module app\n\nfunction main() -> Unit\neffects { io, env }\n{\n  print(text_join(program_args(), \",\"))\n}\n";

fn project(name: &str, source: &str) -> TestDir {
    TestDir::with_files(&format!("cli_flags_{name}"), &[("app.rift", source)])
}

/// Runs `rift ARGS... DIR`.
fn rift(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(args)
        .arg(dir)
        .output()
        .unwrap()
}

#[test]
fn an_unknown_flag_is_an_error() {
    let dir = project("unknown_flag", GOOD);
    let out = rift(&dir, &["check", "--jsn"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--jsn"));
    assert!(out.stdout.is_empty());
}

#[test]
fn fmt_with_an_unknown_flag_changes_nothing() {
    let dir = project("fmt_unknown", BAD_LAYOUT);
    let out = rift(&dir, &["fmt", "--chek"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        std::fs::read_to_string(dir.join("app.rift")).unwrap(),
        BAD_LAYOUT
    );
}

#[test]
fn help_after_a_command_prints_usage_and_changes_nothing() {
    let dir = project("fmt_help", BAD_LAYOUT);
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["fmt", "--help"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("Usage: rift"));
    assert_eq!(
        std::fs::read_to_string(dir.join("app.rift")).unwrap(),
        BAD_LAYOUT
    );
}

#[test]
fn known_flags_still_work() {
    let dir = project("known_flags", GOOD);
    let out = rift(&dir, &["check", "--json"]);
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("{\"version\":1,"));
    let out = rift(&dir, &["fmt", "--check"]);
    assert_eq!(out.status.code(), Some(0));
    let out = rift(&dir, &["run"]);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hi\n");
}

#[test]
fn flags_after_a_bare_dash_dash_go_to_the_program() {
    let dir = project("bare_dash_dash", ARGS_PROGRAM);
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run")
        .arg(&dir)
        .args(["--", "--jsn", "x"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "--jsn,x\n");
}

#[test]
fn a_flag_that_needs_a_value_says_so() {
    let dir = project("needs_value", GOOD);
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run")
        .arg(&dir)
        .arg("--entry")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--entry needs a value"));
}

#[test]
fn rift_skill_prints_and_installs_version_matched_skill() {
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("skill")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("---\nname: rift\n"));
    assert!(stdout.contains(&format!("rift {}", rift::VERSION)));

    let dir = TestDir::new("cli_skill_install");
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["skill", "--install"])
        .arg(&*dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let installed = std::fs::read_to_string(dir.join(".agents/skills/rift/SKILL.md")).unwrap();
    assert_eq!(installed, stdout);

    let brief = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["guide", "--brief"])
        .output()
        .unwrap();
    assert_eq!(brief.status.code(), Some(0));
    let brief_text = String::from_utf8(brief.stdout).unwrap();
    assert!(brief_text.starts_with("# Rift Brief Agent Guide"));
    assert!(
        brief_text.len() < 20_000,
        "brief guide too large: {}",
        brief_text.len()
    );

    let mini = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["guide", "--mini"])
        .output()
        .unwrap();
    assert_eq!(mini.status.code(), Some(0));
    let mini_text = String::from_utf8(mini.stdout).unwrap();
    assert!(mini_text.starts_with("# Rift Mini Agent Guide"));
    assert!(
        mini_text.len() < 5_500,
        "mini guide too large: {}",
        mini_text.len()
    );

    for topic in [
        "prelude",
        "built-in standard modules",
        "channels",
        "laws",
        "diagnostics",
        "record and replay",
        "c ffi",
    ] {
        let section = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["guide", "--section", topic])
            .output()
            .unwrap();
        assert_eq!(
            section.status.code(),
            Some(0),
            "guide --section `{topic}` failed: {}",
            String::from_utf8_lossy(&section.stderr)
        );
        let section_text = String::from_utf8(section.stdout).unwrap();
        assert!(section_text.starts_with("## "), "topic `{topic}`");
    }
    let section = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["guide", "--section", "laws"])
        .output()
        .unwrap();
    let section_text = String::from_utf8(section.stdout).unwrap();
    assert!(section_text.starts_with("## Laws"));
    assert!(section_text.len() < rift::GUIDE.len() / 5);

    for (std_mod, expected_sym) in [
        ("web_http", "function serve_on("),
        ("web_webhook", "function parse_signature_header("),
        ("std_time", "function ms_of_days("),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["guide", "--section", std_mod])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "guide --section `{std_mod}` failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            text.contains(&format!("import {std_mod}")),
            "missing import hint for {std_mod}:\n{text}"
        );
        assert!(
            text.contains(expected_sym),
            "missing `{expected_sym}` in {std_mod} API:\n{text}"
        );
        // API summary omits function bodies so it stays compact.
        assert!(
            text.len() < rift::std_module(std_mod).unwrap().len(),
            "{std_mod} API summary should be smaller than full source"
        );
    }

    for (sub, expected_heading) in [
        ("net", "### Network"),
        ("json", "### JSON"),
        ("bytes", "### Bytes"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["guide", "--section", sub])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "guide --section `{sub}` failed");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            text.starts_with(expected_heading),
            "expected `{expected_heading}` for `{sub}`, got:\n{}",
            &text[..text.len().min(120)]
        );
    }

    let conflict = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["guide", "--brief", "--mini"])
        .output()
        .unwrap();
    assert_ne!(conflict.status.code(), Some(0));
}

#[test]
fn rift_fix_applies_unambiguous_repairs_and_supports_dry_run_and_json() {
    // Missing `effects { io }` emits EFF001 with one unambiguous repair.
    let broken = "module app\n\nfunction main() -> Unit {\n  print(\"hi\")\n}\n";
    let dir = project("fix_eff", broken);

    // Dry run reports the repair without editing the file.
    let out = rift(&dir, &["fix", "--dry-run", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let dry = String::from_utf8(out.stdout).unwrap();
    assert!(dry.contains("\"dry_run\":true"), "{dry}");
    assert!(dry.contains("\"applied\":1"), "{dry}");
    assert!(dry.contains("\"code\":\"EFF001\""), "{dry}");
    assert_eq!(
        std::fs::read_to_string(dir.join("app.rift")).unwrap(),
        broken
    );

    // Applying `rift fix --json` fixes the file cleanly so `rift check` passes.
    let out = rift(&dir, &["fix", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let res = String::from_utf8(out.stdout).unwrap();
    assert!(res.contains("\"applied\":1"), "{res}");
    assert!(res.contains("\"remaining_errors\":0"), "{res}");

    let check = rift(&dir, &["check"]);
    assert_eq!(check.status.code(), Some(0));
}

fn script(dir: &Path, args: &[&str], input: &str) -> Output {
    use std::io::Write;
    use std::process::Stdio;
    common::bounded("rift script", || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
            .current_dir(dir)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    })
}

#[test]
fn inline_source_keeps_stdin_and_ignores_the_current_project() {
    let dir = project("inline", "broken project");
    let code = r#"match read_line() { Some(line) => { print(line) } None => { print("end") } }
print(text_join(program_args(), ","))"#;
    let out = script(&dir, &["run", "-e", code, "--", "--help", "x"], "input\n");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"input\n--help,x\n");
    let out = script(&dir, &["check", "--eval", code, "--json"], "");
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"lints\":0"));
    let out = script(&dir, &["stops", "-e", code], "");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 1);
}

#[test]
fn standard_input_accepts_scripts_and_full_modules() {
    let dir = TestDir::new("stdin_sources");
    let code = "// note\nimport std_path\nconst path = \"one/two\"; print(std_path.basename(path))";
    for mode in ["off", "tir", "typed"] {
        let out = script(&dir, &["run", "--native", mode, "-"], code);
        assert!(out.status.success(), "{mode}: {out:?}");
        assert_eq!(out.stdout, b"two\n");
    }
    let out = script(&dir, &["run", "-", "--entry", "app.main"], GOOD);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"hi\n");
}

#[test]
fn a_shebang_keeps_positions_and_script_arguments() {
    let dir = project(
        "shebang",
        "#!/usr/bin/env -S rift run --script\nprint(text_join(program_args(), \",\"))\n",
    );
    let out = script(
        &dir,
        &["run", "--script", "app.rift", "--help", "-e", "--"],
        "",
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"--help,-e,--\n");
    let out = script(&dir, &["run", "app.rift", "--", "abc"], "");
    assert_eq!(out.stdout, b"abc\n");
    // A directory still requires a module, even with a single source file.
    assert!(!script(&dir, &["check", "."], "").status.success());
    std::fs::write(
        dir.join("app.rift"),
        "#!/usr/bin/env -S rift run --script\nprint(1)",
    )
    .unwrap();
    let out = script(&dir, &["check", "app.rift"], "");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("app.rift:2:7: error[TYP001]"),
        "{out:?}"
    );
}

#[test]
fn script_positions_include_comments_and_imports() {
    let dir = TestDir::new("script_locations");
    let out = script(
        &dir,
        &["run", "-"],
        "// comment\r\nimport std_path\r\nprint(1)",
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("<stdin>:3:7: error[TYP001]"),
        "{out:?}"
    );
    let out = script(
        &dir,
        &["run", "-e", "const n = 0\nprint(f\"{1/n}\")", "--json"],
        "",
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(r#""file":"<eval>","line":2,"column":10"#),
        "{out:?}"
    );
}

#[test]
fn scripts_use_the_normal_limits_and_trace() {
    let dir = TestDir::new("script_limits");
    let code = "print(\"hello\")";
    let out = script(&dir, &["run", "-e", code, "--deny-effect", "io"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("sandbox denied"));
    let out = script(
        &dir,
        &["run", "-e", "while true {}", "--max-steps", "20"],
        "",
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("more than 20 steps"));
    let out = script(&dir, &["run", "-e", code, "--record", "events"], "");
    assert!(out.status.success(), "{out:?}");
    let out = script(&dir, &["run", "-e", code, "--replay", "events"], "");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"hello\n");
    let out = script(&dir, &["trace", "-e", code, "--replay", "events"], "");
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(r#""file":"<eval>","line":1,"column":1"#)
    );
    assert!(!String::from_utf8_lossy(&out.stderr).contains("program changed"));
}

#[test]
fn ambiguous_script_sources_fail_before_execution() {
    let dir = project("mixed_sources", GOOD);
    for args in [
        &["run", "-e"][..],
        &["run", "-e", GOOD, "--eval", GOOD],
        &["run", "app.rift", "-e", GOOD],
        &["run", "app.rift", "-"],
        &["run", "-e", GOOD, "--script", "app.rift"],
        &["run", "--script", "."],
        &["check", "--policy", "-e", GOOD],
    ] {
        let out = script(&dir, args, "");
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty());
    }
}

mod batch {
    use super::*;
    use rift::json::{self, Json};
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    fn responses(out: Output, status: i32) -> Vec<Json> {
        assert_eq!(out.status.code(), Some(status), "{out:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|line| json::parse(line).unwrap())
            .collect()
    }

    #[test]
    fn each_run_has_its_own_args_stdin_status_and_output() {
        let dir = TestDir::new("batch_inputs");
        let code = r#"if list_length(program_args()) > 0 { set_exit_status(19) }
print(text_join(program_args(), ","))
match read_line() { Some(line) => { print(line) } None => { print("end") } }"#;
        for mode in ["typed", "tir", "off"] {
            let rows = responses(
                script(
                    &dir,
                    &["run", "--batch", "--native", mode, "-e", code],
                    "{\"args\":[\"--help\",\"x\"],\"stdin\":\"abc\\nextra\"}\n{}\n{}",
                ),
                1,
            );
            assert_eq!(rows.len(), 3);
            assert_eq!(
                rows[0].get("output"),
                Some(&Json::Str("--help,x\nabc\n".into()))
            );
            assert_eq!(rows[0].get("exit_status"), Some(&Json::Num("19".into())));
            assert_eq!(rows[0].get("reused"), Some(&Json::Bool(false)));
            for row in &rows[1..] {
                assert_eq!(row.get("output"), Some(&Json::Str("\nend\n".into())));
                assert!(row.get("exit_status").is_none());
                assert_eq!(row.get("reused"), Some(&Json::Bool(true)));
                assert_eq!(row.get("compiled_functions"), Some(&Json::Num("0".into())));
            }
        }
    }

    #[test]
    fn edits_are_visible_before_the_next_reply_and_errors_never_run_old_code() {
        common::bounded("batch edits", || {
            let dir = project("batch_edits", GOOD);
            let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
                .current_dir(&*dir)
                .args(["run", "--batch", "."])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            let mut output = BufReader::new(child.stdout.take().unwrap());
            let mut run = |request: &str| {
                writeln!(input, "{request}").unwrap();
                let mut line = String::new();
                output.read_line(&mut line).unwrap();
                json::parse(&line).unwrap()
            };
            let recorded = run(r#"{"record":true}"#);
            assert_eq!(recorded.get("output"), Some(&Json::Str("hi\n".into())));
            let replay = format!(r#"{{"replay":{}}}"#, recorded.get("recorded").unwrap());
            let row = run(&replay);
            assert_eq!(row.get("reused"), Some(&Json::Bool(true)));
            assert_eq!(row.get("output"), recorded.get("output"));
            assert!(row.get("program_changed").is_none());
            let file = dir.join("app.rift");
            std::fs::write(&file, GOOD.replace("hi", "yo")).unwrap();
            let row = run("{}");
            assert_eq!(row.get("output"), Some(&Json::Str("yo\n".into())));
            assert_eq!(row.get("reused"), Some(&Json::Bool(false)));
            assert_eq!(run(&replay).get("program_changed"), Some(&Json::Bool(true)));
            std::fs::write(&file, GOOD.replace("\"hi\"", "1")).unwrap();
            let error = run("{}");
            assert_eq!(error.get("ok"), Some(&Json::Bool(false)));
            assert!(error.get("diagnostics").is_some());
            assert!(error.get("output").is_none());
            std::fs::remove_file(&file).unwrap();
            assert_eq!(run("{}").get("ok"), Some(&Json::Bool(false)));
            std::fs::write(&file, GOOD).unwrap();
            assert_eq!(run("{}").get("output"), recorded.get("output"));
            drop(input);
            assert_eq!(child.wait().unwrap().code(), Some(1));
        });
    }

    #[test]
    fn bad_requests_and_runtime_limits_do_not_end_the_session() {
        let dir = TestDir::new("batch_errors");
        let code = r#"if list_length(program_args()) > 0 { while true {} }
print("done")"#;
        let requests = "bad\n{\"args\":[1]}\n{\"stdin\":\"a\",\"stdin\":\"b\"}\n{\"other\":1}\n{\"record\":true,\"replay\":\"x\"}\n{\"args\":[\"loop\"]}\n{}\n";
        let rows = responses(
            script(
                &dir,
                &["run", "--batch", "-e", code, "--max-steps", "20"],
                requests,
            ),
            1,
        );
        assert_eq!(rows.len(), 7);
        for row in &rows[..6] {
            assert_eq!(row.get("ok"), Some(&Json::Bool(false)), "{row}");
        }
        assert!(rows[5].to_string().contains("more than 20 steps"));
        assert_eq!(rows[6].get("output"), Some(&Json::Str("done\n".into())));
        let rows = responses(
            script(
                &dir,
                &["run", "--batch", "-e", code, "--deny-effect", "io"],
                "{}\n{}",
            ),
            1,
        );
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| row.to_string().contains("sandbox denied"))
        );
    }

    #[test]
    fn batch_and_single_runs_exchange_traces() {
        let dir = project(
            "batch_trace",
            "#!/usr/bin/env -S rift run --script\nprint(program_args()[0])",
        );
        let out = script(
            &dir,
            &["run", "app.rift", "--record", "trace", "--", "hello"],
            "",
        );
        assert!(out.status.success(), "{out:?}");
        let trace = Json::Str(std::fs::read_to_string(dir.join("trace")).unwrap());
        let input = format!("{{\"replay\":{trace}}}\n{{\"args\":[\"bye\"],\"record\":true}}\n");
        let rows = responses(script(&dir, &["run", "--batch", "app.rift"], &input), 0);
        assert_eq!(rows[0].get("output"), Some(&Json::Str("hello\n".into())));
        assert!(rows[0].get("program_changed").is_none());
        let Some(Json::Str(recorded)) = rows[1].get("recorded") else {
            panic!("missing trace")
        };
        std::fs::write(dir.join("trace"), recorded).unwrap();
        let out = script(&dir, &["run", "app.rift", "--replay", "trace"], "");
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty());
        assert_eq!(out.stdout, b"bye\n");
    }

    #[test]
    fn batch_rejects_conflicting_inputs() {
        let dir = TestDir::new("batch_options");
        for args in [
            &["run", "--batch", "-"][..],
            &["run", "--batch", "--script", "-"],
            &["run", "--batch", "-e", GOOD, "app.rift"],
            &["run", "--batch", "-e", GOOD, "--record", "file"],
            &["run", "--batch", "-e", GOOD, "--replay", "file"],
            &["run", "--batch", "-e", GOOD, "--", "arg"],
        ] {
            let out = script(&dir, args, "");
            assert_eq!(out.status.code(), Some(2), "{out:?}");
        }
    }
}

#[test]
fn standalone_prelude_agrees_with_the_full_module_in_all_modes() {
    let body = r#"const items = list_update<I64>([1], 0, fn(n: I64) -> I64 { return n + 1 })
const m = map_update<Text, I64>(map_empty<Text, I64>(), "x", 0, fn(n: I64) -> I64 { return n + 1 })
const lines = text_lines("a\nb")
print(f"{items[0]} {map_size<Text, I64>(m)} {lines[1]} {1.5}")"#;
    let dir = project(
        "run_prelude",
        &format!("module app\nfunction main() -> Unit effects {{ io }} {{\n{body}\n}}\n"),
    );
    for mode in ["typed", "tir", "off"] {
        let run = |source: &str| script(&dir, &["run", "--native", mode, source], "");
        let full = run(".");
        assert!(full.status.success(), "{full:?}");
        assert_eq!(full.stdout, b"2 1 b 1.5\n");
        assert_eq!(run("app.rift"), full);
        let inline = script(&dir, &["run", "--native", mode, "-e", body], "");
        assert_eq!(inline, full);
    }
}

#[cfg(unix)]
mod cached_aot {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn command(home: &TestDir) -> Command {
        fs::set_permissions(home, fs::Permissions::from_mode(0o700)).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
        cmd.env("HOME", home.as_os_str())
            .env_remove("RIFT_AUDIT_PROOFS")
            .args(["run", "--cached-aot"]);
        cmd
    }

    fn success(out: Output, expected: &[u8]) {
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected);
    }

    #[test]
    fn reuses_code_with_new_arguments_and_invalidates_edits() {
        let home = project("cached_args", ARGS_PROGRAM);
        let file = home.join("app.rift");
        let run = |arg| {
            command(&home)
                .arg(&file)
                .args(["--", arg])
                .output()
                .unwrap()
        };
        success(run("one"), b"one\n");
        let cache = home.join(".rift-run-cache");
        let entries = || {
            fs::read_dir(&cache)
                .unwrap()
                .map(|f| f.unwrap().path())
                .collect::<Vec<_>>()
        };
        let first = entries();
        assert_eq!(first.len(), 1);
        // A hit needs no temporary directory for C source.
        success(
            command(&home)
                .env("TMPDIR", home.join("missing"))
                .arg(&file)
                .args(["--", "two"])
                .output()
                .unwrap(),
            b"two\n",
        );
        assert_eq!(first, entries());
        fs::write(&file, GOOD).unwrap();
        success(run("three"), b"hi\n");
        assert_eq!(entries().len(), 2);
        fs::write(&file, ARGS_PROGRAM).unwrap();
        fs::write(first[0].join("program"), "broken").unwrap();
        let out = run("four");
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("checksum"));
    }

    #[test]
    fn separate_entries_and_failed_checks_cannot_reuse_main() {
        let home = project(
            "cache_entry",
            &format!(
                "{GOOD}\nfunction another() -> Unit effects {{ io }} {{ print(\"another\") }}\n"
            ),
        );
        let path = home.join("app.rift");
        success(command(&home).arg(&path).output().unwrap(), b"hi\n");
        success(
            command(&home)
                .args(["--entry", "app.another"])
                .arg(&path)
                .output()
                .unwrap(),
            b"another\n",
        );
        fs::write(&path, "module app\nfunction main() -> Unit { unknown() }").unwrap();
        let out = command(&home).arg(&path).output().unwrap();
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert_eq!(
            fs::read_dir(home.join(".rift-run-cache")).unwrap().count(),
            2
        );
    }

    #[test]
    fn racing_compilers_publish_one_program() {
        let home = TestDir::new("cache_race");
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    success(
                        command(&home)
                            .args(["-e", "print(\"ok\")"])
                            .output()
                            .unwrap(),
                        b"ok\n",
                    )
                });
            }
        });
        assert_eq!(
            fs::read_dir(home.join(".rift-run-cache")).unwrap().count(),
            1
        );
    }

    #[test]
    fn rejects_unavailable_controls_and_nonprivate_storage() {
        let home = TestDir::new("cache_controls");
        for flag in [
            "--fs-root",
            "--max-steps",
            "--timeout-ms",
            "--record",
            "--native",
            "--batch",
            "--audit-proofs",
            "--json",
            "--deny-listen",
        ] {
            let out = command(&home).args([flag, "1"]).output().unwrap();
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains(flag));
        }
        let path = home.join(".rift-run-cache");
        let refused = || {
            let out = command(&home)
                .args(["-e", "print(\"no\")"])
                .output()
                .unwrap();
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains("unsafe cache"));
        };
        symlink(&home, &path).unwrap();
        refused();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        refused();
    }
}
