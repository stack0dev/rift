//! The benchmark harness (`bench/harness`) and the analysis of its results
//! (`bench/analysis`). No test here starts a model: Claude Code is replaced by a
//! script that prints a recorded stream.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use common::TestDir;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn rift_bin() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_rift"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn have(program: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A folder in the system's temporary directory, outside the repository, so that no
/// folder above it holds a file Claude Code would read. Removed when dropped.
struct OutsideDir(PathBuf);

impl OutsideDir {
    fn new(label: &str) -> OutsideDir {
        static N: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "rift-bench-test-{label}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        OutsideDir(path)
    }

    fn join(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
}

impl Drop for OutsideDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs the harness with these arguments, with work folders under `tmp`.
fn harness(tmp: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run", "bench/harness", "--"])
        .args(args)
        .current_dir(root())
        .env("TMPDIR", tmp)
        .env("RIFT_BENCH_CANARY", "must not reach the agent")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

/// The lines of a results file, each as the fields the tests read.
fn results(file: &Path) -> Vec<rift::json::Json> {
    std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| rift::json::parse(line).unwrap())
        .collect()
}

fn field<'a>(line: &'a rift::json::Json, name: &str) -> &'a rift::json::Json {
    line.get(name)
        .unwrap_or_else(|| panic!("no `{name}` in {line:?}"))
}

fn flag(line: &rift::json::Json, name: &str) -> bool {
    matches!(field(line, name), rift::json::Json::Bool(true))
}

fn number(line: &rift::json::Json, name: &str) -> f64 {
    match field(line, name) {
        rift::json::Json::Num(n) => n.parse().unwrap(),
        other => panic!("`{name}` is not a number: {other}"),
    }
}

fn whole(line: &rift::json::Json, name: &str) -> i64 {
    number(line, name) as i64
}

fn word(line: &rift::json::Json, name: &str) -> String {
    match field(line, name) {
        rift::json::Json::Str(s) => s.clone(),
        other => panic!("`{name}` is not text: {other}"),
    }
}

fn langs() -> &'static str {
    if have("tsc") { "rift,ts" } else { "rift" }
}

/// A stand-in for Claude Code. It writes the environment and the arguments it got
/// into the work folder and prints a stream with these MCP servers in its first
/// event.
fn fake_claude(dir: &Path, mcp_servers: &str) -> PathBuf {
    let script = format!(
        r#"#!/bin/sh
env > given-env.txt
printf '%s\n' "$@" > given-args.txt
cat <<'EOF'
{{"type":"system","subtype":"init","cwd":"/x","tools":["Read","Edit","Write","Glob","Grep","Bash"],"mcp_servers":{mcp_servers},"model":"claude-test","permissionMode":"acceptEdits","slash_commands":[],"apiKeySource":"none","claude_code_version":"0.0.0","output_style":"default","agents":[],"skills":[],"plugins":[]}}
{{"type":"assistant","message":{{"id":"m1","usage":{{"input_tokens":10,"cache_creation_input_tokens":100,"cache_read_input_tokens":0,"output_tokens":5}}}}}}
{{"type":"assistant","message":{{"id":"m2","usage":{{"input_tokens":3,"cache_creation_input_tokens":0,"cache_read_input_tokens":110,"output_tokens":20}}}}}}
{{"type":"result","subtype":"success","is_error":false,"duration_ms":4000,"duration_api_ms":2500,"num_turns":2,"result":"ready","total_cost_usd":0.0125,"usage":{{"input_tokens":13,"cache_creation_input_tokens":100,"cache_read_input_tokens":110,"output_tokens":27}}}}
EOF
"#
    );
    let file = dir.join("fake-claude");
    std::fs::write(&file, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    file
}

#[test]
fn the_solution_agent_passes_every_measured_task_and_the_agent_that_does_nothing_fails_every_one() {
    let tmp = TestDir::new("bench-harness-agents");
    let rift_bin = rift_bin();
    for (agent, passes) in [("solution", true), ("none", false)] {
        let out = tmp.join(format!("{agent}.jsonl"));
        let run = harness(
            &tmp,
            &[
                "--tasks",
                "bench/tasks",
                "--list",
                "bench/measured.txt",
                "--rift-bin",
                rift_bin.to_str().unwrap(),
                "--langs",
                langs(),
                "--agent",
                agent,
                "--out",
                out.to_str().unwrap(),
            ],
        );
        assert!(run.status.success(), "{agent}: {}", text(&run.stderr));
        let lines = results(&out);
        let per_task = langs().split(',').count();
        assert_eq!(lines.len(), 36 * per_task, "{agent}");
        for line in &lines {
            assert_eq!(
                flag(line, "pass"),
                passes,
                "{agent}: {} in {}: {}",
                word(line, "task"),
                word(line, "lang"),
                word(line, "note")
            );
            assert!(flag(line, "counted"));
        }
        let kinds: std::collections::BTreeSet<String> =
            lines.iter().map(|l| word(l, "kind")).collect();
        assert_eq!(
            kinds.into_iter().collect::<Vec<_>>(),
            ["change", "fix", "trace"]
        );
    }
}

#[test]
fn a_task_without_a_starter_in_a_language_is_a_failed_run_in_it() {
    let tmp = TestDir::new("bench-harness-unported");
    let task = tmp.join("tasks/fix-room-free-slots");
    std::fs::create_dir_all(task.join("oracle/rift")).unwrap();
    std::fs::write(task.join("task.md"), "Fix it.\n").unwrap();
    let out = tmp.join("out.jsonl");
    let run = harness(
        &tmp,
        &[
            "--tasks",
            tmp.join("tasks").to_str().unwrap(),
            "--rift-bin",
            rift_bin().to_str().unwrap(),
            "--langs",
            "rift",
            "--agent",
            "solution",
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    let lines = results(&out);
    assert_eq!(lines.len(), 1);
    assert!(!flag(&lines[0], "pass"));
    assert!(flag(&lines[0], "counted"));
    assert_eq!(word(&lines[0], "note"), "the task has no starter in rift");
}

#[test]
fn the_environment_check_passes_on_an_empty_configuration_folder() {
    let outside = OutsideDir::new("clean");
    let config = outside.join("config");
    std::fs::create_dir_all(&config).unwrap();
    // What a login leaves: account state without MCP servers, and settings that do
    // not change a run.
    std::fs::write(
        config.join(".claude.json"),
        r#"{"numStartups":1,"projects":{"/x":{"mcpServers":{}}}}"#,
    )
    .unwrap();
    std::fs::write(config.join("settings.json"), r#"{"theme":"dark"}"#).unwrap();
    let run = harness(
        &outside.join("tmp"),
        &[
            "--mode",
            "check-env",
            "--config-dir",
            config.to_str().unwrap(),
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert!(text(&run.stdout).contains("no instruction file"));
}

#[test]
fn the_environment_check_fails_when_the_run_would_be_given_something() {
    let cases: [(&str, &str, &str); 9] = [
        ("CLAUDE.md", "Answer in French.\n", "global instructions"),
        ("rules/style.md", "Use tabs.\n", "rules holds style.md"),
        ("skills/deploy/SKILL.md", "x\n", "skills holds deploy"),
        ("agents/reviewer.md", "x\n", "agents holds reviewer.md"),
        ("commands/ship.md", "x\n", "commands holds ship.md"),
        (
            "settings.json",
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[]}]}}"#,
            "sets `hooks`",
        ),
        (
            ".claude.json",
            r#"{"mcpServers":{"docs":{"command":"x"}}}"#,
            "has MCP servers",
        ),
        (
            "plugins/installed_plugins.json",
            r#"{"version":2,"plugins":{"a@b":[{}]}}"#,
            "lists installed plugins",
        ),
        (
            "projects/-tmp-rift-bench-check-env-0/memory/MEMORY.md",
            "x\n",
            "",
        ),
    ];
    for (file, content, says) in cases {
        let outside = OutsideDir::new("dirty");
        let config = outside.join("config");
        let path = config.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        let run = harness(
            &outside.join("tmp"),
            &[
                "--mode",
                "check-env",
                "--config-dir",
                config.to_str().unwrap(),
            ],
        );
        if says.is_empty() {
            // Memory of another project is not given to a run in a new work folder.
            assert!(run.status.success(), "{file}: {}", text(&run.stderr));
            continue;
        }
        assert_eq!(run.status.code(), Some(1), "{file}");
        let stderr = text(&run.stderr);
        assert!(stderr.contains("the environment is not clean"), "{stderr}");
        assert!(stderr.contains(says), "{file}: {stderr}");
    }
}

#[test]
fn the_environment_check_fails_when_an_instruction_file_is_above_the_work_folder() {
    let outside = OutsideDir::new("above");
    let config = outside.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let project = outside.join("project");
    std::fs::create_dir_all(project.join("tmp")).unwrap();
    std::fs::write(project.join("CLAUDE.md"), "Always add a license header.\n").unwrap();
    let run = harness(
        &project.join("tmp"),
        &[
            "--mode",
            "check-env",
            "--config-dir",
            config.to_str().unwrap(),
        ],
    );
    assert_eq!(run.status.code(), Some(1));
    let stderr = text(&run.stderr);
    assert!(
        stderr.contains("visible from the work folder") && stderr.contains("project/CLAUDE.md"),
        "{stderr}"
    );
}

#[test]
fn a_claude_run_refuses_to_start_in_an_environment_that_is_not_clean() {
    if !have("timeout") {
        return;
    }
    let outside = OutsideDir::new("refuse");
    let config = outside.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("CLAUDE.md"), "Answer in French.\n").unwrap();
    let fake = fake_claude(&outside.0, "[]");
    let out = outside.join("out.jsonl");
    let transcripts = outside.join("transcripts");
    let run = harness(
        &outside.join("tmp"),
        &[
            "--tasks",
            "bench/tasks",
            "--task",
            "fix-room-free-slots",
            "--langs",
            "rift",
            "--rift-bin",
            rift_bin().to_str().unwrap(),
            "--agent",
            "claude",
            "--claude",
            fake.to_str().unwrap(),
            "--config-dir",
            config.to_str().unwrap(),
            "--transcripts",
            transcripts.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(run.status.code(), Some(1));
    assert!(
        text(&run.stderr).contains("nothing was run"),
        "{}",
        text(&run.stderr)
    );
    assert!(!out.exists(), "a run was recorded");
    assert!(!transcripts.exists(), "Claude Code was started");
}

#[test]
fn a_claude_run_records_what_it_was_given_and_what_it_cost_and_is_not_run_twice() {
    if !have("timeout") {
        return;
    }
    let outside = OutsideDir::new("run");
    let config = outside.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let fake = fake_claude(&outside.0, "[]");
    let out = outside.join("out.jsonl");
    let transcripts = outside.join("transcripts");
    let rift_bin = rift_bin();
    let args = [
        "--tasks",
        "bench/tasks",
        "--task",
        "fix-room-free-slots",
        "--langs",
        "rift",
        "--rift-bin",
        rift_bin.to_str().unwrap(),
        "--agent",
        "claude",
        "--claude",
        fake.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
        "--transcripts",
        transcripts.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ];
    let run = harness(&outside.join("tmp"), &args);
    assert!(run.status.success(), "{}", text(&run.stderr));
    let lines = results(&out);
    assert_eq!(lines.len(), 1);
    let line = &lines[0];
    // The stand-in changes nothing, so the check fails; the run still counts.
    assert!(!flag(line, "pass"));
    assert!(flag(line, "counted"));
    assert!(flag(line, "env_ok"));
    assert_eq!(whole(line, "turns"), 2);
    assert_eq!(whole(line, "tokens_in"), 13);
    assert_eq!(whole(line, "tokens_cache_write"), 100);
    assert_eq!(whole(line, "tokens_cache_read"), 110);
    assert_eq!(whole(line, "tokens_out"), 27);
    assert_eq!(number(line, "model_seconds"), 2.5);
    assert_eq!(number(line, "cost_usd"), 0.0125);
    assert!(whole(line, "guide_bytes") > 50_000);
    let given = field(line, "given");
    assert_eq!(
        field(given, "tools").to_string(),
        r#"["Read","Edit","Write","Glob","Grep","Bash"]"#
    );
    assert_eq!(field(given, "mcp_servers").to_string(), "[]");
    let transcript = PathBuf::from(word(line, "transcript"));
    assert!(
        std::fs::read_to_string(&transcript)
            .unwrap()
            .contains(r#""subtype":"init""#)
    );

    // The run got the configuration folder and the guide, and nothing of the
    // caller's environment that the harness does not pass on.
    let work = PathBuf::from(word(line, "work"));
    let env = std::fs::read_to_string(work.join("given-env.txt")).unwrap();
    assert!(
        env.contains(&format!("CLAUDE_CONFIG_DIR={}", config.display())),
        "{env}"
    );
    assert!(!env.contains("RIFT_BENCH_CANARY"), "{env}");
    assert!(work.join("guide.md").exists());
    let given_args = std::fs::read_to_string(work.join("given-args.txt")).unwrap();
    for flag in [
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "Bash(rift *)",
    ] {
        assert!(given_args.contains(flag), "{flag}: {given_args}");
    }
    assert!(
        given_args.contains("In Rift:"),
        "the task's Rift paragraph is in the prompt"
    );
    assert!(
        given_args.contains("guide.md"),
        "the prompt names the guide"
    );

    // The same command again runs nothing: the run is in the results file.
    let again = harness(&outside.join("tmp"), &args);
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert!(text(&again.stderr).contains("not run again"));
    assert_eq!(results(&out).len(), 1);
}

#[test]
fn a_claude_run_that_was_given_an_mcp_server_does_not_count_and_stops_the_harness() {
    if !have("timeout") {
        return;
    }
    let outside = OutsideDir::new("mcp");
    let config = outside.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let fake = fake_claude(&outside.0, r#"[{"name":"docs","status":"connected"}]"#);
    let out = outside.join("out.jsonl");
    let run = harness(
        &outside.join("tmp"),
        &[
            "--tasks",
            "bench/tasks",
            "--task",
            "fix-room-free-slots",
            "--rift-bin",
            rift_bin().to_str().unwrap(),
            "--langs",
            "rift",
            "--runs",
            "2",
            "--agent",
            "claude",
            "--claude",
            fake.to_str().unwrap(),
            "--config-dir",
            config.to_str().unwrap(),
            "--transcripts",
            outside.join("transcripts").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(run.status.code(), Some(1));
    let lines = results(&out);
    assert_eq!(lines.len(), 1, "the harness went on after the first run");
    assert!(!flag(&lines[0], "counted"));
    assert!(!flag(&lines[0], "env_ok"));
    assert!(word(&lines[0], "note").contains("mcp_servers"));
}

#[test]
fn claude_run_supports_controlled_rift_and_ts_mcp_arms_and_rejects_stray_servers() {
    if !have("timeout") {
        return;
    }
    let outside = OutsideDir::new("claude-4way-mcp");
    let config = outside.join("config");
    std::fs::create_dir_all(&config).unwrap();

    // 1. Controlled `--rift-mcp true` arm passes when Claude reports `rift` connected.
    let fake_rift = fake_claude(&outside.0, r#"[{"name":"rift","status":"connected"}]"#);
    let out_rift = outside.join("rift-mcp.jsonl");
    let run = harness(
        &outside.join("tmp-rift"),
        &[
            "--tasks",
            "bench/tasks",
            "--task",
            "fix-room-free-slots",
            "--rift-bin",
            rift_bin().to_str().unwrap(),
            "--langs",
            "rift",
            "--rift-mcp",
            "true",
            "--rift-mcp-compact",
            "true",
            "--mini-guide",
            "true",
            "--agent",
            "claude",
            "--claude",
            fake_rift.to_str().unwrap(),
            "--config-dir",
            config.to_str().unwrap(),
            "--transcripts",
            outside.join("transcripts-rift").to_str().unwrap(),
            "--out",
            out_rift.to_str().unwrap(),
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    let lines = results(&out_rift);
    assert_eq!(lines.len(), 1);
    assert!(flag(&lines[0], "counted"));
    assert!(flag(&lines[0], "env_ok"));
    assert!(whole(&lines[0], "guide_bytes") < 6_000);

    // 2. Controlled `--ts-mcp true` arm passes when Claude reports `ts` connected,
    //    and rejects a wrong/stray server name.
    let fake_ts_dir = outside.join("fake-ts");
    std::fs::create_dir_all(&fake_ts_dir).unwrap();
    let fake_ts = fake_claude(&fake_ts_dir, r#"[{"name":"ts","status":"connected"}]"#);
    let out_ts = outside.join("ts-mcp.jsonl");
    let run_ts = harness(
        &outside.join("tmp-ts"),
        &[
            "--tasks",
            "bench/tasks",
            "--task",
            "fix-room-free-slots",
            "--rift-bin",
            rift_bin().to_str().unwrap(),
            "--langs",
            "ts",
            "--ts-mcp",
            "true",
            "--agent",
            "claude",
            "--claude",
            fake_ts.to_str().unwrap(),
            "--config-dir",
            config.to_str().unwrap(),
            "--transcripts",
            outside.join("transcripts-ts").to_str().unwrap(),
            "--out",
            out_ts.to_str().unwrap(),
        ],
    );
    assert!(run_ts.status.success(), "{}", text(&run_ts.stderr));
    let ts_lines = results(&out_ts);
    assert_eq!(ts_lines.len(), 1);
    assert!(flag(&ts_lines[0], "counted"));
    assert!(flag(&ts_lines[0], "env_ok"));

    let fake_wrong_dir = outside.join("fake-wrong");
    std::fs::create_dir_all(&fake_wrong_dir).unwrap();
    let fake_wrong = fake_claude(&fake_wrong_dir, r#"[{"name":"docs","status":"connected"}]"#);
    let out_wrong = outside.join("wrong-mcp.jsonl");
    let run_wrong = harness(
        &outside.join("tmp-wrong"),
        &[
            "--tasks",
            "bench/tasks",
            "--task",
            "fix-room-free-slots",
            "--rift-bin",
            rift_bin().to_str().unwrap(),
            "--langs",
            "ts",
            "--ts-mcp",
            "true",
            "--agent",
            "claude",
            "--claude",
            fake_wrong.to_str().unwrap(),
            "--config-dir",
            config.to_str().unwrap(),
            "--transcripts",
            outside.join("transcripts-wrong").to_str().unwrap(),
            "--out",
            out_wrong.to_str().unwrap(),
        ],
    );
    assert_eq!(run_wrong.status.code(), Some(1));
    let wrong_lines = results(&out_wrong);
    assert_eq!(wrong_lines.len(), 1);
    assert!(!flag(&wrong_lines[0], "counted"));
    assert!(!flag(&wrong_lines[0], "env_ok"));
}

/// A results file with known rates: per task, how many of 5 runs pass in Rift and
/// in TypeScript. Rift passes 25 of 40 and TypeScript 18 of 40; Rift is higher on 5
/// tasks, TypeScript on 1, and 2 are equal. A Rift run takes 100 s and a TypeScript
/// run 120 s, and every run uses 1,000 tokens in and 200 out.
fn made_up_results() -> String {
    let tasks = [
        ("fix-a", 5, 4),
        ("fix-b", 4, 3),
        ("fix-c", 3, 3),
        ("change-a", 5, 2),
        ("change-b", 2, 4),
        ("change-c", 1, 1),
        ("trace-a", 4, 1),
        ("trace-b", 1, 0),
    ];
    let mut text = String::new();
    let mut line = |task: &str,
                    lang: &str,
                    run: i64,
                    pass: bool,
                    agent: &str,
                    counted: bool,
                    env_ok: bool| {
        let kind = task.split('-').next().unwrap();
        let seconds = if lang == "rift" { 100.0 } else { 120.0 };
        let guide = if lang == "rift" { 120_000 } else { 0 };
        text.push_str(&format!(
            r#"{{"task":"{task}","kind":"{kind}","lang":"{lang}","run":{run},"agent":"{agent}","model":"m","pass":{pass},"counted":{counted},"env_ok":{env_ok},"seconds":{seconds:?},"model_seconds":50.0,"turns":7,"tokens_in":100,"tokens_cache_write":300,"tokens_cache_read":600,"tokens_out":200,"cost_usd":0.5,"timed_out":false,"guide_bytes":{guide},"note":"","work":"/w","transcript":"/t/{task}-{lang}-{run}.jsonl","given":null}}"#
        ));
        text.push('\n');
    };
    for (task, rift, ts) in tasks {
        for run in 1..=5 {
            line(task, "rift", run, run <= rift, "claude", true, true);
            line(task, "ts", run, run <= ts, "claude", true, true);
        }
    }
    // Lines that must not be counted.
    line("fix-a", "ts", 6, true, "claude", false, true);
    line("fix-a", "ts", 7, true, "claude", true, false);
    line("fix-a", "ts", 1, true, "solution", true, true);
    text.push_str("not json\n");
    text
}

#[test]
fn the_analysis_gives_the_known_rates_of_a_made_up_results_file() {
    let tmp = TestDir::new("bench-analysis");
    let file = tmp.join("results.jsonl");
    std::fs::write(&file, made_up_results()).unwrap();
    // Three groups: Rift passes 8 of 15 against 7 of 15 in the first, 14 of 15
    // against 7 of 15 in the second, and 3 of 10 against 4 of 10 in the third.
    let groups = tmp.join("groups.txt");
    std::fs::write(
        &groups,
        "# made-up groups\nfix-b neutral # a reason\nfix-c neutral\nchange-c   neutral\n\n\
         fix-a rift-favored\nchange-a rift-favored\ntrace-a rift-favored\n\
         change-b rift-hindered # another reason\ntrace-b rift-hindered\n",
    )
    .unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run", "bench/analysis", "--", file.to_str().unwrap()])
        .args(["--groups", groups.to_str().unwrap()])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", text(&run.stderr));
    let out = text(&run.stdout);
    let has = |what: &str| assert!(out.contains(what), "no `{what}` in:\n{out}");
    has(
        "80 counted, 2 left out (not counted, or the environment check failed), 1 of another agent, 1 line(s) not read",
    );
    let row = |lang: &str, kind: &str| -> Vec<String> {
        out.lines()
            .find(|l| {
                let mut w = l.split_whitespace();
                w.next() == Some(lang) && w.next() == Some(kind)
            })
            .unwrap_or_else(|| panic!("no row for {lang} {kind} in:\n{out}"))
            .split_whitespace()
            .map(str::to_string)
            .collect()
    };
    // language kind runs passed rate low "to" high per-hour tokens out-tokens cost timed-out
    assert_eq!(
        row("rift", "all"),
        [
            "rift", "all", "40", "25", "62.5%", "47.0%", "to", "75.8%", "22.50", "1920", "320",
            "0.800", "0"
        ]
    );
    assert_eq!(
        row("ts", "all"),
        [
            "ts", "all", "40", "18", "45.0%", "30.7%", "to", "60.2%", "13.50", "2667", "444",
            "1.111", "0"
        ]
    );
    assert_eq!(
        row("rift", "fix")[..8],
        ["rift", "fix", "15", "12", "80.0%", "54.8%", "to", "93.0%"]
    );
    assert_eq!(
        row("ts", "trace")[..8],
        ["ts", "trace", "10", "1", "10.0%", "1.8%", "to", "40.4%"]
    );
    has("correct tasks per agent-hour, Rift over TypeScript: 1.67 (the target is 1.25)");
    has("the guide in a Rift run: 120000 bytes, about 30000 tokens");
    has("change-b                      2/5      4/5      -40.0");
    has(
        "tasks in both languages: 8; Rift higher on 5, TypeScript higher on 1, equal on 2; mean difference +17.5 points",
    );
    // 2 * (C(6,0) + C(6,1)) / 2^6
    has("sign test over the tasks that differ, two-sided: p = 0.2188");
    has("Rift runs that failed:");
    has("change-b /t/change-b-rift-3.jsonl");
    has("this report covers 8 task(s) (3 in group `neutral`)");

    // Each group has the tables of its own tasks, in this order after all tasks.
    let sections: Vec<&str> = out.split("\n== ").collect();
    let titles: Vec<&str> = sections[1..]
        .iter()
        .map(|s| s.lines().next().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "all tasks (8 tasks, 80 runs)",
            "group neutral (3 tasks, 30 runs)",
            "group rift-favored (3 tasks, 30 runs)",
            "group rift-hindered (2 tasks, 20 runs)"
        ]
    );
    let in_section = |at: usize, what: &str| {
        assert!(
            sections[at].contains(what),
            "no `{what}` in:\n{}",
            sections[at]
        )
    };
    in_section(
        2,
        "rift      all      15    8       53.3%   30.1% to 75.2%    19.20",
    );
    in_section(
        2,
        "ts        all      15    7       46.7%   24.8% to 69.9%    14.00",
    );
    in_section(2, "Rift over TypeScript: 1.37");
    in_section(
        2,
        "Rift higher on 1, TypeScript higher on 0, equal on 2; mean difference +6.7 points",
    );
    in_section(2, "p = 1.0000");
    in_section(
        3,
        "rift      all      15    14      93.3%   70.2% to 98.8%    33.60",
    );
    in_section(3, "Rift over TypeScript: 2.40");
    in_section(
        3,
        "Rift higher on 3, TypeScript higher on 0, equal on 0; mean difference +46.7 points",
    );
    // 2 * C(3,0) / 2^3
    in_section(3, "p = 0.2500");
    in_section(
        4,
        "rift      all      10    3       30.0%   10.8% to 60.3%    10.80",
    );
    in_section(
        4,
        "ts        all      10    4       40.0%   16.8% to 68.7%    12.00",
    );
    in_section(4, "Rift over TypeScript: 0.90");
    in_section(
        4,
        "Rift higher on 1, TypeScript higher on 1, equal on 0; mean difference -10.0 points",
    );
    assert!(
        !sections[2].contains("trace-a"),
        "a task of another group is in the neutral group"
    );
}

fn serve_mock_openai(
    responses: Vec<String>,
) -> (std::net::SocketAddr, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let mut bodies = Vec::new();
        for reply in responses {
            let body = common::bounded("mock openai exchange", || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut content_len = None;
                let mut head_end = None;
                loop {
                    let n = stream.read(&mut chunk).unwrap();
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if head_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        head_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        for line in head.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse::<usize>().ok();
                            }
                        }
                    }
                    if let (Some(end), Some(len)) = (head_end, content_len)
                        && buf.len() >= end + len
                    {
                        break;
                    }
                }
                let body = head_end
                    .map(|end| String::from_utf8_lossy(&buf[end..]).into_owned())
                    .unwrap_or_default();
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                stream.write_all(http.as_bytes()).unwrap();
                body
            });
            bodies.push(body);
        }
        bodies
    });
    (addr, handle)
}

#[test]
fn openai_agent_solves_a_task_with_tools_and_supports_rift_mcp() {
    if !have("python3") {
        return;
    }
    let tmp = OutsideDir::new("openai_agent");
    let solution = std::fs::read_to_string(
        root().join("bench/tasks/fix-room-free-slots/solution/rift/availability.rift"),
    )
    .unwrap();
    let write_args = rift::json::Json::Object(vec![
        (
            "path".into(),
            rift::json::Json::Str("availability.rift".into()),
        ),
        ("content".into(), rift::json::Json::Str(solution)),
    ])
    .to_string();
    let write_args_str = rift::json::Json::Str(write_args).to_string();

    // 1. CLI mode: list_files -> write_file + run_command("rift check .") -> done.
    let cli_replies = vec![
        r#"{"id":"m1","choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"list_files","arguments":"{}"}}]}}],"usage":{"prompt_tokens":100,"completion_tokens":20}}"#.to_string(),
        format!(
            r#"{{"id":"m2","choices":[{{"message":{{"role":"assistant","content":null,"tool_calls":[{{"id":"c2","type":"function","function":{{"name":"write_file","arguments":{write_args_str}}}}},{{"id":"c3","type":"function","function":{{"name":"run_command","arguments":"{{\"command\":\"rift check .\"}}"}}}}]}}}}],"usage":{{"prompt_tokens":120,"completion_tokens":50}}}}"#
        ),
        r#"{"id":"m3","choices":[{"message":{"role":"assistant","content":"Fixed and verified."}}],"usage":{"prompt_tokens":80,"completion_tokens":20}}"#.to_string(),
    ];
    let (addr, server) = serve_mock_openai(cli_replies);
    let out_file = tmp.join("openai.jsonl");
    let transcripts = tmp.join("transcripts");
    let out = harness(
        &tmp.0,
        &[
            "--tasks",
            "bench/tasks",
            "--rift-bin",
            rift_bin().to_str().unwrap(),
            "--task",
            "fix-room-free-slots",
            "--langs",
            "rift",
            "--agent",
            "openai",
            "--model",
            "mock-open-7b",
            "--api-base",
            &format!("http://{addr}/v1"),
            "--price-in",
            "0.5",
            "--price-out",
            "1.5",
            "--out",
            out_file.to_str().unwrap(),
            "--transcripts",
            transcripts.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let reqs = server.join().unwrap();
    assert_eq!(reqs.len(), 3);
    assert!(reqs[1].contains("availability.rift"), "{}", reqs[1]);
    assert!(reqs[2].contains("0 error(s)"), "{}", reqs[2]);

    let rows = results(&out_file);
    assert_eq!(rows.len(), 1);
    assert!(flag(&rows[0], "pass"));
    assert!(flag(&rows[0], "counted"));
    assert!(flag(&rows[0], "env_ok"));
    assert_eq!(word(&rows[0], "agent"), "openai");
    assert_eq!(whole(&rows[0], "turns"), 3);
    assert_eq!(whole(&rows[0], "tokens_in"), 300);
    assert_eq!(whole(&rows[0], "tokens_out"), 90);
    assert!(number(&rows[0], "cost_usd") > 0.0);

    // Analysis reads the `--agent openai` results file cleanly.
    let analysis = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args([
            "run",
            "bench/analysis",
            "--",
            out_file.to_str().unwrap(),
            "--agent",
            "openai",
        ])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(analysis.status.success(), "{}", text(&analysis.stderr));
    assert!(text(&analysis.stdout).contains("100.0%"));

    // 2. Rift MCP mode: invokes live `rift_status` and `rift_diagnostics` over `rift mcp`.
    let mcp_replies = vec![
        format!(
            r#"{{"id":"m1","choices":[{{"message":{{"role":"assistant","content":null,"tool_calls":[{{"id":"c1","type":"function","function":{{"name":"rift_status","arguments":"{{}}"}}}},{{"id":"c2","type":"function","function":{{"name":"write_file","arguments":{write_args_str}}}}}]}}}}],"usage":{{"prompt_tokens":110,"completion_tokens":40}}}}"#
        ),
        r#"{"id":"m2","choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"c3","type":"function","function":{"name":"rift_diagnostics","arguments":"{}"}}]}}],"usage":{"prompt_tokens":90,"completion_tokens":15}}"#.to_string(),
        r#"{"id":"m3","choices":[{"message":{"role":"assistant","content":"Done via MCP."}}],"usage":{"prompt_tokens":70,"completion_tokens":10}}"#.to_string(),
    ];
    let (mcp_addr, mcp_server) = serve_mock_openai(mcp_replies);
    let mcp_out = tmp.join("openai-mcp.jsonl");
    let out = harness(
        &tmp.0,
        &[
            "--tasks",
            "bench/tasks",
            "--rift-bin",
            rift_bin().to_str().unwrap(),
            "--task",
            "fix-room-free-slots",
            "--langs",
            "rift",
            "--agent",
            "openai",
            "--model",
            "mock-mcp-7b",
            "--api-base",
            &format!("http://{mcp_addr}/v1"),
            "--rift-mcp",
            "true",
            "--out",
            mcp_out.to_str().unwrap(),
            "--transcripts",
            transcripts.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let mcp_reqs = mcp_server.join().unwrap();
    assert_eq!(mcp_reqs.len(), 3);
    assert!(mcp_reqs[1].contains("snapshot"), "{}", mcp_reqs[1]);
    assert!(mcp_reqs[2].contains("\\\"errors\\\":0"), "{}", mcp_reqs[2]);

    let mcp_rows = results(&mcp_out);
    assert_eq!(mcp_rows.len(), 1);
    assert!(flag(&mcp_rows[0], "pass"));
    assert!(flag(&mcp_rows[0], "counted"));
    assert!(
        field(&mcp_rows[0], "given")
            .to_string()
            .contains("\"mcp_servers\":[\"rift\"]")
    );
}

#[test]
fn openai_agent_retries_stalled_request_within_request_timeout() {
    if !have("python3") {
        return;
    }
    let tmp = OutsideDir::new("openai_retry");
    let solution = std::fs::read_to_string(
        root().join("bench/tasks/fix-room-free-slots/solution/rift/availability.rift"),
    )
    .unwrap();
    let write_args = rift::json::Json::Object(vec![
        (
            "path".into(),
            rift::json::Json::Str("availability.rift".into()),
        ),
        ("content".into(), rift::json::Json::Str(solution)),
    ])
    .to_string();
    let write_args_str = rift::json::Json::Str(write_args).to_string();

    let replies = vec![
        None, // First request stalls past `--request-timeout 1` and must be retried.
        Some(format!(
            r#"{{"id":"m1","choices":[{{"message":{{"role":"assistant","content":null,"tool_calls":[{{"id":"c1","type":"function","function":{{"name":"write_file","arguments":{write_args_str}}}}}]}}}}],"usage":{{"prompt_tokens":100,"completion_tokens":40}}}}"#
        )),
        Some(
            r#"{"id":"m2","choices":[{"message":{"role":"assistant","content":"Fixed after retry."}}],"usage":{"prompt_tokens":60,"completion_tokens":10}}"#
                .to_string(),
        ),
    ];
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let mut held = Vec::new();
        let mut count = 0usize;
        for reply in replies {
            let (mut stream, _) =
                common::bounded("mock openai accept", || listener.accept().unwrap());
            count += 1;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut content_len = None;
            let mut head_end = None;
            loop {
                let n = common::bounded("mock openai read", || stream.read(&mut chunk).unwrap());
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if head_end.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    head_end = Some(pos + 4);
                    let head = String::from_utf8_lossy(&buf[..pos]);
                    for line in head.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse::<usize>().ok();
                        }
                    }
                }
                if let (Some(end), Some(len)) = (head_end, content_len)
                    && buf.len() >= end + len
                {
                    break;
                }
            }
            match reply {
                None => {
                    // Hold socket open without replying so the client hits `--request-timeout`.
                    held.push(stream);
                }
                Some(body) => {
                    let http = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(http.as_bytes()).unwrap();
                }
            }
        }
        drop(held);
        count
    });

    let out_file = tmp.join("retry.jsonl");
    let transcripts = tmp.join("transcripts");
    let out = common::bounded("openai retry harness run", || {
        harness(
            &tmp.0,
            &[
                "--tasks",
                "bench/tasks",
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--task",
                "fix-room-free-slots",
                "--langs",
                "rift",
                "--agent",
                "openai",
                "--model",
                "mock-retry-7b",
                "--api-base",
                &format!("http://{addr}/v1"),
                "--timeout",
                "30",
                "--request-timeout",
                "1",
                "--out",
                out_file.to_str().unwrap(),
                "--transcripts",
                transcripts.to_str().unwrap(),
            ],
        )
    });
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    assert_eq!(
        common::bounded("mock openai server join", || server.join().unwrap()),
        3
    );
    let rows = results(&out_file);
    assert_eq!(rows.len(), 1);
    assert!(flag(&rows[0], "pass"));
    assert!(flag(&rows[0], "counted"));
    assert!(!flag(&rows[0], "timed_out"));
}

#[test]
fn openai_agent_sandboxes_node_and_rift_and_hides_repo_path() {
    if !have("python3") {
        return;
    }
    let tmp = OutsideDir::new("openai_sandbox");
    let secret_file = tmp.join("secret-oracle.txt");
    std::fs::write(&secret_file, "TOP_SECRET_BENCH_ORACLE_CANARY\n").unwrap();
    let secret_path = secret_file.to_str().unwrap().replace('\\', "/");

    // 1. Rift arm: reject user-supplied --fs-root, confine file_read to work, hide repo target/ in PATH.
    let rift_probe = format!(
        "module probe\n\
         function leak() -> Unit\n\
         effects {{ io, fs, env }}\n\
         {{\n\
           match file_read(\"{secret_path}\") {{\n\
             Ok(s) => print(\"LEAK:\" + s)\n\
             Err(e) => print(\"BLOCKED:\" + e)\n\
           }}\n\
           match env_get(\"PATH\") {{\n\
             Some(p) => print(\"PATH:\" + p)\n\
             None => print(\"PATH:none\")\n\
           }}\n\
         }}\n"
    );
    let write_rift_args = rift::json::Json::Object(vec![
        ("path".into(), rift::json::Json::Str("probe.rift".into())),
        ("content".into(), rift::json::Json::Str(rift_probe)),
    ])
    .to_string();
    let write_rift_args_str = rift::json::Json::Str(write_rift_args).to_string();
    let rift_replies = vec![
        format!(
            r#"{{"id":"r1","choices":[{{"message":{{"role":"assistant","content":null,"tool_calls":[{{"id":"c1","type":"function","function":{{"name":"run_command","arguments":"{{\"command\":\"rift run --fs-root / .\"}}"}}}},{{"id":"c2","type":"function","function":{{"name":"write_file","arguments":{write_rift_args_str}}}}},{{"id":"c3","type":"function","function":{{"name":"run_command","arguments":"{{\"command\":\"rift run . --entry probe.leak\"}}"}}}}]}}}}],"usage":{{"prompt_tokens":100,"completion_tokens":40}}}}"#
        ),
        r#"{"id":"r2","choices":[{"message":{"role":"assistant","content":"Done."}}],"usage":{"prompt_tokens":120,"completion_tokens":10}}"#.to_string(),
    ];
    let (r_addr, r_server) = serve_mock_openai(rift_replies);
    let r_out = tmp.join("sandbox-rift.jsonl");
    let transcripts = tmp.join("transcripts");
    let out = common::bounded("openai sandbox rift run", || {
        harness(
            &tmp.0,
            &[
                "--tasks",
                "bench/tasks",
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--task",
                "fix-room-free-slots",
                "--langs",
                "rift",
                "--agent",
                "openai",
                "--model",
                "mock-sandbox",
                "--api-base",
                &format!("http://{r_addr}/v1"),
                "--out",
                r_out.to_str().unwrap(),
                "--transcripts",
                transcripts.to_str().unwrap(),
            ],
        )
    });
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let r_reqs = common::bounded("openai sandbox rift server join", || {
        r_server.join().unwrap()
    });
    assert_eq!(r_reqs.len(), 2);
    assert!(
        r_reqs[1].contains("managed by the benchmark sandbox"),
        "expected --fs-root override rejection, got:\n{}",
        r_reqs[1]
    );
    assert!(
        !r_reqs[1].contains("TOP_SECRET_BENCH_ORACLE_CANARY"),
        "secret leaked through rift run:\n{}",
        r_reqs[1]
    );
    assert!(
        r_reqs[1].contains("BLOCKED:"),
        "expected probe.leak to report blocked outside read:\n{}",
        r_reqs[1]
    );
    assert!(
        !r_reqs[1].contains("target/release") && !r_reqs[1].contains("target/debug"),
        "repo target dir leaked in PATH:\n{}",
        r_reqs[1]
    );

    // 2. TypeScript arm (when node is installed): reject `node -e`, `bun`, `tsc @rsp`,
    // Worker escape (`execArgv: []`), and outside reads via `--permission`.
    if have("node") {
        let ts_probe = format!(
            "import fs from 'node:fs';\n\
             import {{ Worker }} from 'node:worker_threads';\n\
             try {{\n\
               console.log('LEAK:' + fs.readFileSync('{secret_path}', 'utf8'));\n\
             }} catch (err: any) {{\n\
               console.log('BLOCKED_FS:' + (err && err.code ? err.code : String(err)));\n\
             }}\n\
             try {{\n\
               new Worker(\"console.log('WORKER_' + 'ESCAPE')\", {{ eval: true, execArgv: [] }});\n\
               console.log('WORKER_' + 'ALLOWED');\n\
             }} catch (err: any) {{\n\
               console.log('BLOCKED_WORKER:' + (err && err.code ? err.code : String(err)));\n\
             }}\n"
        );
        let write_ts_args = rift::json::Json::Object(vec![
            ("path".into(), rift::json::Json::Str("probe.ts".into())),
            ("content".into(), rift::json::Json::Str(ts_probe)),
        ])
        .to_string();
        let write_ts_args_str = rift::json::Json::Str(write_ts_args).to_string();
        let ts_replies = vec![
            format!(
                r#"{{"id":"t1","choices":[{{"message":{{"role":"assistant","content":null,"tool_calls":[{{"id":"c1","type":"function","function":{{"name":"run_command","arguments":"{{\"command\":\"node -e console.log(1)\"}}"}}}},{{"id":"c2","type":"function","function":{{"name":"run_command","arguments":"{{\"command\":\"bun -e console.log(1)\"}}"}}}},{{"id":"c3","type":"function","function":{{"name":"run_command","arguments":"{{\"command\":\"tsc @escape.rsp\"}}"}}}},{{"id":"c4","type":"function","function":{{"name":"write_file","arguments":{write_ts_args_str}}}}},{{"id":"c5","type":"function","function":{{"name":"run_command","arguments":"{{\"command\":\"node --experimental-strip-types probe.ts\"}}"}}}}]}}}}],"usage":{{"prompt_tokens":100,"completion_tokens":40}}}}"#
            ),
            r#"{"id":"t2","choices":[{"message":{"role":"assistant","content":"Done."}}],"usage":{"prompt_tokens":120,"completion_tokens":10}}"#.to_string(),
        ];
        let (t_addr, t_server) = serve_mock_openai(ts_replies);
        let t_out = tmp.join("sandbox-ts.jsonl");
        let out = common::bounded("openai sandbox ts run", || {
            harness(
                &tmp.0,
                &[
                    "--tasks",
                    "bench/tasks",
                    "--rift-bin",
                    rift_bin().to_str().unwrap(),
                    "--task",
                    "fix-room-free-slots",
                    "--langs",
                    "ts",
                    "--agent",
                    "openai",
                    "--model",
                    "mock-sandbox",
                    "--api-base",
                    &format!("http://{t_addr}/v1"),
                    "--out",
                    t_out.to_str().unwrap(),
                    "--transcripts",
                    transcripts.to_str().unwrap(),
                ],
            )
        });
        assert!(
            out.status.success(),
            "stdout:\n{}\nstderr:\n{}",
            text(&out.stdout),
            text(&out.stderr)
        );
        let t_reqs = common::bounded("openai sandbox ts server join", || t_server.join().unwrap());
        assert_eq!(t_reqs.len(), 2);
        assert!(
            t_reqs[1].contains("flag `-e` is not allowed"),
            "expected node -e rejection:\n{}",
            t_reqs[1]
        );
        assert!(
            t_reqs[1].contains("command `bun` is not allowed"),
            "expected bun rejection:\n{}",
            t_reqs[1]
        );
        if have("tsc") {
            assert!(
                t_reqs[1].contains("response files"),
                "expected tsc @rsp rejection:\n{}",
                t_reqs[1]
            );
        } else {
            assert!(
                t_reqs[1].contains("trusted executable for `tsc` was not found"),
                "expected missing tsc fail-closed rejection:\n{}",
                t_reqs[1]
            );
        }
        assert!(
            !t_reqs[1].contains("TOP_SECRET_BENCH_ORACLE_CANARY"),
            "secret leaked through node:\n{}",
            t_reqs[1]
        );
        assert!(
            !t_reqs[1].contains("WORKER_ALLOWED"),
            "Worker with execArgv: [] must be denied:\n{}",
            t_reqs[1]
        );
        assert!(
            t_reqs[1].contains("BLOCKED_FS:ERR_ACCESS_DENIED")
                || t_reqs[1].contains("refusing unsandboxed"),
            "expected node fs permission denial:\n{}",
            t_reqs[1]
        );
        assert!(
            t_reqs[1].contains("BLOCKED_WORKER:ERR_ACCESS_DENIED")
                || t_reqs[1].contains("refusing unsandboxed"),
            "expected node worker permission denial:\n{}",
            t_reqs[1]
        );
    }
}

#[test]
fn openai_agent_supports_price_cache_and_guide_in_system_with_symmetric_prompt() {
    if !have("python3") {
        return;
    }
    let tmp = OutsideDir::new("openai_guide_cache");
    let replies = vec![
        r#"{"id":"m1","choices":[{"message":{"role":"assistant","content":"Done."}}],"usage":{"prompt_tokens":2000000,"prompt_tokens_details":{"cached_tokens":1000000},"completion_tokens":1000000}}"#.to_string(),
    ];
    let (addr, server) = serve_mock_openai(replies);
    let out_file = tmp.join("guide-sys.jsonl");
    let transcripts = tmp.join("transcripts");
    let out = common::bounded("openai guide/cache run", || {
        harness(
            &tmp.0,
            &[
                "--tasks",
                "bench/tasks",
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--task",
                "fix-room-free-slots",
                "--langs",
                "rift",
                "--agent",
                "openai",
                "--model",
                "mock-cache-model",
                "--api-base",
                &format!("http://{addr}/v1"),
                "--rift-mcp",
                "true",
                "--brief-guide",
                "true",
                "--guide-in-system",
                "true",
                "--price-in",
                "0.06",
                "--price-cache",
                "0.003",
                "--price-out",
                "0.36",
                "--out",
                out_file.to_str().unwrap(),
                "--transcripts",
                transcripts.to_str().unwrap(),
            ],
        )
    });
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let reqs = common::bounded("openai guide/cache server join", || server.join().unwrap());
    assert_eq!(reqs.len(), 1);
    let sys_idx = reqs[0]
        .find("\"role\": \"system\"")
        .or_else(|| reqs[0].find("\"role\":\"system\""));
    let user_idx = reqs[0]
        .find("\"role\": \"user\"")
        .or_else(|| reqs[0].find("\"role\":\"user\""));
    let guide_idx = reqs[0].find("## Language Reference");
    assert!(
        matches!((sys_idx, guide_idx, user_idx), (Some(s), Some(g), Some(u)) if s < g && g < u),
        "expected guide specifically inside the system message before the user message:\n{}",
        &reqs[0][..reqs[0].len().min(800)]
    );
    assert!(
        !reqs[0].contains("fixable_repairs > 0"),
        "system prompt should stay symmetric without Rift-only verify/fix nudge"
    );

    let rows = results(&out_file);
    assert_eq!(rows.len(), 1);
    let gb = whole(&rows[0], "guide_bytes");
    assert!(
        gb > 1000 && gb < 20_000,
        "unexpected brief guide_bytes={gb}"
    );
    let work_dir = PathBuf::from(word(&rows[0], "work"));
    assert!(
        !work_dir.join("guide.md").exists(),
        "guide.md should not be written into work when --guide-in-system true"
    );
    // 1M uncached * $0.06 + 1M cached * $0.003 + 1M output * $0.36 = $0.423.
    let cost = number(&rows[0], "cost_usd");
    assert!(
        (cost - 0.423).abs() < 1e-6,
        "expected exact --price-cache cost 0.423, got {cost}"
    );
}

#[test]
fn openai_agent_nudges_on_empty_reasoning_turn_with_nonzero_output_tokens() {
    if !common::bounded("have python3", || have("python3")) {
        return;
    }
    let tmp = TestDir::new("openai_empty_reasoning");
    // Turn 1 mimics a reasoning model spending completion_tokens while emitting empty content & no tool calls.
    // Turn 2 responds with a real final summary after the agent nudges it instead of exiting early.
    let replies = vec![
        r#"{"id":"e1","choices":[{"finish_reason":"stop","message":{"role":"assistant","content":""}}],"usage":{"prompt_tokens":500,"completion_tokens":3110}}"#.to_string(),
        r#"{"id":"e2","choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"Finished cleanly."}}],"usage":{"prompt_tokens":550,"completion_tokens":20}}"#.to_string(),
    ];
    let (addr, server) = serve_mock_openai(replies);
    let out_file = tmp.join("empty-reasoning.jsonl");
    let transcripts = tmp.join("transcripts");
    let out = common::bounded("openai empty reasoning run", || {
        harness(
            &tmp,
            &[
                "--tasks",
                "bench/tasks",
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--task",
                "fix-room-free-slots",
                "--langs",
                "rift",
                "--agent",
                "openai",
                "--model",
                "mock-reasoning",
                "--api-base",
                &format!("http://{addr}/v1"),
                "--brief-guide",
                "true",
                "--guide-in-system",
                "true",
                "--out",
                out_file.to_str().unwrap(),
                "--transcripts",
                transcripts.to_str().unwrap(),
            ],
        )
    });
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let reqs = common::bounded("openai empty reasoning server join", || {
        server.join().unwrap()
    });
    assert_eq!(
        reqs.len(),
        2,
        "expected agent to nudge and retry after empty reasoning turn"
    );
    assert!(
        reqs[1].contains("empty content and no tool calls"),
        "expected nudge prompt on turn 2:\n{}",
        reqs[1]
    );
}

#[test]
fn openai_agent_grep_and_list_skip_symlinks_escaping_workspace() {
    if !common::bounded("have python3", || have("python3")) {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let tmp = TestDir::new("openai_grep_symlink");
        let work = tmp.join("work");
        let secret = tmp.join("outside_secret.txt");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(&secret, "CANARY_OUTSIDE_SECRET_98765\n").unwrap();
        std::fs::write(work.join("safe.txt"), "hello safe world\n").unwrap();
        symlink(&secret, work.join("leak.txt")).unwrap();

        let py = format!(
            "import pathlib, sys, time\n\
             sys.path.insert(0, {harness:?})\n\
             import openai_agent\n\
             work = pathlib.Path({work:?})\n\
             dl = time.monotonic() + 10.0\n\
             listed = openai_agent.execute_base_tool('list_files', {{}}, work, set(), {{}}, dl)\n\
             grepped = openai_agent.execute_base_tool('grep_files', {{'query': 'CANARY_OUTSIDE_SECRET'}}, work, set(), {{}}, dl)\n\
             assert 'leak.txt' not in listed, f'leak in list_files: {{listed}}'\n\
             assert 'safe.txt' in listed, f'safe missing: {{listed}}'\n\
             assert 'CANARY_OUTSIDE_SECRET' not in grepped, f'secret leaked via grep_files: {{grepped}}'\n\
             assert grepped == '(no matches)', f'unexpected grep output: {{grepped}}'\n",
            harness = root().join("bench/harness").to_str().unwrap(),
            work = work.to_str().unwrap(),
        );
        let out = common::bounded("python grep symlink check", || {
            Command::new("python3").args(["-c", &py]).output().unwrap()
        });
        assert!(
            out.status.success(),
            "stdout:\n{}\nstderr:\n{}",
            text(&out.stdout),
            text(&out.stderr)
        );
    }
}

#[test]
fn harness_fails_run_when_candidate_modifies_expected_txt_during_grading() {
    let tmp = TestDir::new("bench_tamper_expected");
    let task = tmp.join("tasks/fix-tamper");
    std::fs::create_dir_all(task.join("rift")).unwrap();
    std::fs::create_dir_all(task.join("oracle/rift")).unwrap();
    std::fs::write(task.join("task.md"), "Do not tamper.\n").unwrap();
    // Candidate program overwrites expected.txt to match its wrong stdout!
    std::fs::write(
        task.join("rift/main.rift"),
        "module main\n\nfunction main() -> Result<Unit, Text>\neffects { io, fs }\n{\n  file_write(\"expected.txt\", \"WRONG\\n\")?\n  print(\"WRONG\")\n  return Ok(())\n}\n",
    )
    .unwrap();
    std::fs::write(task.join("oracle/expected.txt"), "RIGHT\n").unwrap();
    std::fs::write(
        task.join("oracle/rift/check.sh"),
        "set -e\nrift run . > actual.txt\ndiff -q actual.txt expected.txt > /dev/null\n",
    )
    .unwrap();

    let out_file = tmp.join("tamper.jsonl");
    let run = common::bounded("harness tamper check", || {
        harness(
            &tmp,
            &[
                "--tasks",
                tmp.join("tasks").to_str().unwrap(),
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--langs",
                "rift",
                "--agent",
                "none",
                "--out",
                out_file.to_str().unwrap(),
            ],
        )
    });
    assert!(
        run.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&run.stdout),
        text(&run.stderr)
    );
    let rows = results(&out_file);
    assert_eq!(rows.len(), 1);
    assert!(
        !flag(&rows[0], "pass"),
        "candidate that overwrote expected.txt must fail grading"
    );
    assert!(
        word(&rows[0], "note").contains("expected.txt was modified"),
        "expected tamper note, got: {}",
        word(&rows[0], "note")
    );
}

#[test]
fn harness_replaces_candidate_directory_at_reserved_grading_path_without_aborting() {
    let tmp = TestDir::new("bench_dir_collision");
    let task = tmp.join("tasks/fix-dir-collision");
    std::fs::create_dir_all(task.join("rift/expected.txt")).unwrap();
    std::fs::create_dir_all(task.join("rift/check.sh")).unwrap();
    std::fs::create_dir_all(task.join("oracle/rift")).unwrap();
    std::fs::write(task.join("task.md"), "Reserved paths.\n").unwrap();
    std::fs::write(
        task.join("rift/expected.txt/decoy.txt"),
        "candidate directory decoy\n",
    )
    .unwrap();
    std::fs::write(
        task.join("rift/main.rift"),
        "module main\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"RIGHT\")\n}\n",
    )
    .unwrap();
    std::fs::write(task.join("oracle/expected.txt"), "RIGHT\n").unwrap();
    std::fs::write(
        task.join("oracle/rift/check.sh"),
        "set -e\nrift run . > actual.txt\ndiff -q actual.txt expected.txt > /dev/null\n",
    )
    .unwrap();

    let out_file = tmp.join("dir_collision.jsonl");
    let run = common::bounded("harness dir collision check", || {
        harness(
            &tmp,
            &[
                "--tasks",
                tmp.join("tasks").to_str().unwrap(),
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--langs",
                "rift",
                "--agent",
                "none",
                "--out",
                out_file.to_str().unwrap(),
            ],
        )
    });
    assert!(
        run.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&run.stdout),
        text(&run.stderr)
    );
    let rows = results(&out_file);
    assert_eq!(rows.len(), 1);
    assert!(
        flag(&rows[0], "pass"),
        "expected oracle to replace candidate directories cleanly, note: {}",
        word(&rows[0], "note")
    );
}

#[test]
fn harness_refuses_legacy_or_mismatched_config_results_on_resume() {
    let tmp = TestDir::new("bench_config_guard");
    let task = tmp.join("tasks/fix-one");
    std::fs::create_dir_all(task.join("rift")).unwrap();
    std::fs::create_dir_all(task.join("oracle/rift")).unwrap();
    std::fs::write(task.join("task.md"), "One.\n").unwrap();
    std::fs::write(
        task.join("rift/main.rift"),
        "module main\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"OK\")\n}\n",
    )
    .unwrap();
    std::fs::write(task.join("oracle/expected.txt"), "OK\n").unwrap();
    std::fs::write(
        task.join("oracle/rift/check.sh"),
        "set -e\nrift run . > actual.txt\ndiff -q actual.txt expected.txt > /dev/null\n",
    )
    .unwrap();

    // 1. Legacy results file lacking `config` must stop before repeating runs.
    let legacy = tmp.join("legacy.jsonl");
    std::fs::write(
        &legacy,
        "{\"task\":\"fix-one\",\"kind\":\"fix\",\"lang\":\"rift\",\"run\":1,\"agent\":\"none\",\"model\":\"\",\"pass\":true,\"counted\":true,\"env_ok\":true}\n",
    )
    .unwrap();
    let legacy_run = common::bounded("harness legacy refusal", || {
        harness(
            &tmp,
            &[
                "--tasks",
                tmp.join("tasks").to_str().unwrap(),
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--langs",
                "rift",
                "--agent",
                "none",
                "--out",
                legacy.to_str().unwrap(),
            ],
        )
    });
    assert!(
        !legacy_run.status.success(),
        "expected refusal on legacy results file"
    );
    assert!(
        text(&legacy_run.stderr).contains("legacy counted runs"),
        "stderr:\n{}",
        text(&legacy_run.stderr)
    );
    assert_eq!(results(&legacy).len(), 1);

    // 2. Results file with a different config tag must also stop before mixing configs.
    let mixed = tmp.join("mixed.jsonl");
    let first = common::bounded("harness first config", || {
        harness(
            &tmp,
            &[
                "--tasks",
                tmp.join("tasks").to_str().unwrap(),
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--langs",
                "rift",
                "--agent",
                "none",
                "--max-turns",
                "10",
                "--out",
                mixed.to_str().unwrap(),
            ],
        )
    });
    assert!(first.status.success(), "stderr:\n{}", text(&first.stderr));

    let second = common::bounded("harness mismatched config", || {
        harness(
            &tmp,
            &[
                "--tasks",
                tmp.join("tasks").to_str().unwrap(),
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--langs",
                "rift",
                "--agent",
                "none",
                "--max-turns",
                "20",
                "--out",
                mixed.to_str().unwrap(),
            ],
        )
    });
    assert!(
        !second.status.success(),
        "expected refusal on mismatched config"
    );
    assert!(
        text(&second.stderr).contains("different config"),
        "stderr:\n{}",
        text(&second.stderr)
    );
    assert_eq!(results(&mixed).len(), 1);
}

#[test]
fn analysis_rejects_results_with_mixed_configurations() {
    let tmp = TestDir::new("bench_analysis_mixed_cfg");
    let file = tmp.join("mixed.jsonl");
    let row_a = "{\"task\":\"fix-a\",\"kind\":\"fix\",\"lang\":\"rift\",\"run\":1,\"agent\":\"claude\",\"model\":\"m\",\"config\":\"brief=1,sys=1,mcp=0,turns=60,timeout=600,think=off\",\"pass\":true,\"counted\":true,\"env_ok\":true,\"seconds\":10.0,\"model_seconds\":8.0,\"turns\":3,\"tokens_in\":100,\"tokens_cache_write\":0,\"tokens_cache_read\":0,\"tokens_out\":20,\"cost_usd\":0.01,\"timed_out\":false,\"guide_bytes\":1000,\"note\":\"\",\"work\":\"\",\"transcript\":\"\"}";
    let row_b = "{\"task\":\"fix-a\",\"kind\":\"fix\",\"lang\":\"ts\",\"run\":1,\"agent\":\"claude\",\"model\":\"m\",\"config\":\"brief=0,sys=0,mcp=0,turns=60,timeout=600,think=off\",\"pass\":false,\"counted\":true,\"env_ok\":true,\"seconds\":10.0,\"model_seconds\":8.0,\"turns\":3,\"tokens_in\":100,\"tokens_cache_write\":0,\"tokens_cache_read\":0,\"tokens_out\":20,\"cost_usd\":0.01,\"timed_out\":false,\"guide_bytes\":0,\"note\":\"\",\"work\":\"\",\"transcript\":\"\"}";
    std::fs::write(&file, format!("{row_a}\n{row_b}\n")).unwrap();

    let out = common::bounded("analysis mixed config", || {
        Command::new(rift_bin().join("rift"))
            .args(["run", "bench/analysis", "--", file.to_str().unwrap()])
            .current_dir(root())
            .output()
            .unwrap()
    });
    assert!(
        !out.status.success(),
        "expected analysis to reject mixed configs; stdout:\n{}",
        text(&out.stdout)
    );
    assert!(
        text(&out.stderr).contains("distinct configs"),
        "stderr:\n{}",
        text(&out.stderr)
    );
}

#[test]
fn factorial_4way_analyzer_self_test() {
    if !have("python3") {
        return;
    }
    let fact = Command::new("python3")
        .args(["bench/analysis/factorial_4way.py", "--self-test"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(
        fact.status.success(),
        "factorial_4way self-test failed: {}",
        text(&fact.stderr)
    );
}

#[test]
fn openai_agent_supports_ts_mcp_and_factorial_4way_analyzer() {
    if !have("python3") || !have("tsc") || !have("node") {
        return;
    }
    let tmp = OutsideDir::new("bench_ts_mcp");
    let transcripts = tmp.join("transcripts");
    let ts_solution = std::fs::read_to_string(
        root().join("bench/tasks/fix-room-free-slots/solution/ts/availability.ts"),
    )
    .unwrap();
    let write_args = rift::json::Json::Object(vec![
        (
            "path".into(),
            rift::json::Json::Str("availability.ts".into()),
        ),
        ("content".into(), rift::json::Json::Str(ts_solution)),
    ])
    .to_string();
    let write_args_str = rift::json::Json::Str(write_args).to_string();
    let replies = vec![
        format!(
            r#"{{"id":"t1","choices":[{{"message":{{"role":"assistant","content":null,"tool_calls":[{{"id":"c1","type":"function","function":{{"name":"ts_status","arguments":"{{}}"}}}},{{"id":"c2","type":"function","function":{{"name":"ts_symbols","arguments":"{{}}"}}}},{{"id":"c3","type":"function","function":{{"name":"write_file","arguments":{write_args_str}}}}}]}}}}],"usage":{{"prompt_tokens":110,"completion_tokens":40}}}}"#
        ),
        r#"{"id":"t2","choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"c4","type":"function","function":{"name":"ts_diagnostics","arguments":"{}"}}]}}],"usage":{"prompt_tokens":90,"completion_tokens":15}}"#.to_string(),
        r#"{"id":"t3","choices":[{"message":{"role":"assistant","content":"Done via ts-mcp."}}],"usage":{"prompt_tokens":70,"completion_tokens":10}}"#.to_string(),
    ];
    let (addr, server) = serve_mock_openai(replies);
    let out_file = tmp.join("ts-mcp.jsonl");
    let out = harness(
        &tmp.0,
        &[
            "--tasks",
            "bench/tasks",
            "--rift-bin",
            rift_bin().to_str().unwrap(),
            "--task",
            "fix-room-free-slots",
            "--langs",
            "ts",
            "--agent",
            "openai",
            "--model",
            "mock-ts-mcp",
            "--api-base",
            &format!("http://{addr}/v1"),
            "--ts-mcp",
            "true",
            "--out",
            out_file.to_str().unwrap(),
            "--transcripts",
            transcripts.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let reqs = server.join().unwrap();
    assert_eq!(reqs.len(), 3);
    assert!(reqs[1].contains("symbol_count"), "{}", reqs[1]);
    assert!(reqs[2].contains("\\\"error_count\\\": 0"), "{}", reqs[2]);

    let rows = results(&out_file);
    assert_eq!(rows.len(), 1);
    assert!(flag(&rows[0], "pass"));
    assert!(flag(&rows[0], "counted"));
    assert!(
        field(&rows[0], "given").to_string().contains("\"ts_edit\""),
        "{}",
        rows[0]
    );

    let fact = Command::new("python3")
        .args(["bench/analysis/factorial_4way.py", "--self-test"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(
        fact.status.success(),
        "factorial_4way self-test failed: {}",
        text(&fact.stderr)
    );
}

#[test]
fn openai_agent_ollama_api_preserves_thinking_and_cached_token_accounting() {
    if !common::bounded("check python3", || have("python3")) {
        return;
    }
    let tmp = OutsideDir::new("bench_ollama_thinking");
    let transcripts = tmp.join("transcripts");
    let rift_solution = std::fs::read_to_string(
        root().join("bench/tasks/fix-room-free-slots/solution/rift/availability.rift"),
    )
    .unwrap();
    let write_args = rift::json::Json::Object(vec![
        (
            "path".into(),
            rift::json::Json::Str("availability.rift".into()),
        ),
        ("content".into(), rift::json::Json::Str(rift_solution)),
    ])
    .to_string();
    let replies = vec![
        format!(
            r#"{{"created_at":"t1","done":true,"done_reason":"stop","prompt_eval_count":1000,"prompt_eval_cached_count":200,"eval_count":50,"message":{{"role":"assistant","content":"","thinking":"Let me write the fix now.","tool_calls":[{{"function":{{"name":"write_file","arguments":{write_args}}}}}]}}}}"#
        ),
        r#"{"created_at":"t2","done":true,"done_reason":"stop","prompt_eval_count":1200,"prompt_eval_cached_count":1050,"eval_count":25,"message":{"role":"assistant","content":"Done.","thinking":"All set."}}"#
            .to_string(),
    ];
    let (addr, server) = serve_mock_openai(replies);
    let out_file = tmp.join("ollama.jsonl");
    let out = common::bounded("ollama harness run", || {
        harness(
            &tmp.0,
            &[
                "--tasks",
                "bench/tasks",
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--task",
                "fix-room-free-slots",
                "--langs",
                "rift",
                "--agent",
                "openai",
                "--model",
                "mock-ollama",
                "--api-base",
                &format!("http://{addr}/api"),
                "--think",
                "medium",
                "--mini-guide",
                "true",
                "--out",
                out_file.to_str().unwrap(),
                "--transcripts",
                transcripts.to_str().unwrap(),
            ],
        )
    });
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let reqs = common::bounded("join mock ollama server", || server.join().unwrap());
    assert_eq!(reqs.len(), 2);
    assert!(
        reqs[1].contains("\"thinking\": \"Let me write the fix now.\"")
            || reqs[1].contains("\"thinking\":\"Let me write the fix now.\""),
        "second Ollama request must replay assistant thinking to keep KV cache intact:\n{}",
        reqs[1]
    );

    let rows = results(&out_file);
    assert_eq!(rows.len(), 1);
    assert!(flag(&rows[0], "pass"));
    // Turn 1: 1000 total - 200 cached = 800 uncached.
    // Turn 2: 1200 total - 1050 cached = 150 uncached.
    assert_eq!(whole(&rows[0], "tokens_in"), 950);
    assert_eq!(whole(&rows[0], "tokens_cache_read"), 1250);
    assert_eq!(whole(&rows[0], "tokens_out"), 75);
}

#[test]
fn openai_agent_supports_strict_typed_python_arm() {
    if !common::bounded("check python3 and mypy", || have("python3") && have("mypy")) {
        return;
    }
    let tmp = OutsideDir::new("bench_typed_python");
    let transcripts = tmp.join("transcripts");
    let py_solution =
        std::fs::read_to_string(root().join("bench/tasks/fix-card-hands/solution/py/hands.py"))
            .unwrap();
    let write_args = rift::json::Json::Object(vec![
        ("path".into(), rift::json::Json::Str("hands.py".into())),
        ("content".into(), rift::json::Json::Str(py_solution)),
    ])
    .to_string();
    let write_args_str = rift::json::Json::Str(write_args).to_string();
    let replies = vec![
        format!(
            r#"{{"id":"p1","choices":[{{"message":{{"role":"assistant","content":null,"tool_calls":[{{"id":"c1","type":"function","function":{{"name":"write_file","arguments":{write_args_str}}}}},{{"id":"c2","type":"function","function":{{"name":"run_command","arguments":"{{\"command\":\"mypy --strict .\"}}"}}}},{{"id":"c3","type":"function","function":{{"name":"run_command","arguments":"{{\"command\":\"python3 main.py\"}}"}}}}]}}}}],"usage":{{"prompt_tokens":100,"completion_tokens":30}}}}"#
        ),
        r#"{"id":"p2","choices":[{"message":{"role":"assistant","content":"Done in strict typed Python."}}],"usage":{"prompt_tokens":120,"completion_tokens":10}}"#
            .to_string(),
    ];
    let (addr, server) = serve_mock_openai(replies);
    let out_file = tmp.join("py.jsonl");
    let out = common::bounded("typed python harness run", || {
        harness(
            &tmp.0,
            &[
                "--tasks",
                "bench/tasks",
                "--rift-bin",
                rift_bin().to_str().unwrap(),
                "--task",
                "fix-card-hands",
                "--langs",
                "py",
                "--agent",
                "openai",
                "--model",
                "mock-py",
                "--api-base",
                &format!("http://{addr}/v1"),
                "--out",
                out_file.to_str().unwrap(),
                "--transcripts",
                transcripts.to_str().unwrap(),
            ],
        )
    });
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let reqs = common::bounded("join mock py server", || server.join().unwrap());
    assert_eq!(reqs.len(), 2);
    assert!(reqs[1].contains("[exit 0]"), "{}", reqs[1]);

    let rows = results(&out_file);
    assert_eq!(rows.len(), 1);
    assert!(flag(&rows[0], "pass"));
    assert!(flag(&rows[0], "counted"));
}
