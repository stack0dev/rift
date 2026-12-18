mod common;

use common::TestDir;
use std::process::Command;

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-browser");

#[test]
fn rift_browser_checks_cleanly() {
    let output = common::bounded("rift check rift-browser", || {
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
fn rift_browser_cli_snapshot_query_and_audit_on_local_html() {
    let dir = TestDir::new("rift-browser-cli");
    let broken_html = dir.join("broken.html");
    let clean_html = dir.join("clean.html");

    std::fs::write(
        &broken_html,
        r#"<!doctype html>
<html>
<head><title>Audit Fixture</title></head>
<body>
  <main>
    <a class="nav" href="/docs">Docs</a>
    <a class="nav" href="/pricing">Pricing</a>
    <form action="/submit">
      <label for="email">Email</label>
      <input id="email" type="email" value="ada@example.com">
      <button type="submit">Save</button>
    </form>
    <div id="dup">First</div>
    <div id="dup">Second</div>
    <img src="hero.png">
  </main>
</body>
</html>
"#,
    )
    .unwrap();

    std::fs::write(
        &clean_html,
        r#"<!doctype html>
<html>
<head><title>Clean Fixture</title></head>
<body>
  <main>
    <h1>Ready</h1>
    <img src="logo.png" alt="Rift logo">
    <a href="/next">Continue</a>
  </main>
</body>
</html>
"#,
    )
    .unwrap();

    let broken_str = broken_html.to_str().unwrap();
    let clean_str = clean_html.to_str().unwrap();

    // 1. snapshot --json
    let snap = common::bounded("rift-browser snapshot", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--", "snapshot", broken_str, "--json"])
            .output()
            .unwrap()
    });
    assert!(
        snap.status.success(),
        "snapshot failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&snap.stdout),
        String::from_utf8_lossy(&snap.stderr)
    );
    let snap_out = String::from_utf8(snap.stdout).unwrap();
    assert!(
        snap_out.contains("\"title\":\"Audit Fixture\""),
        "{snap_out}"
    );
    assert!(snap_out.contains("\"@e1\""), "{snap_out}");
    assert!(snap_out.contains("\"name\":\"Save\""), "{snap_out}");

    // 2. query --json
    let query = common::bounded("rift-browser query", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                PACKAGE,
                "--",
                "query",
                broken_str,
                "main a.nav",
                "--json",
            ])
            .output()
            .unwrap()
    });
    assert!(
        query.status.success(),
        "query failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&query.stdout),
        String::from_utf8_lossy(&query.stderr)
    );
    let query_out = String::from_utf8(query.stdout).unwrap();
    assert!(query_out.contains("\"count\":2"), "{query_out}");
    assert!(query_out.contains("\"text\":\"Docs\""), "{query_out}");
    assert!(query_out.contains("\"text\":\"Pricing\""), "{query_out}");

    // 3. audit --json on broken page must exit 1 and flag duplicate_id + missing_alt
    let audit_bad = common::bounded("rift-browser audit broken", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--", "audit", broken_str, "--json"])
            .output()
            .unwrap()
    });
    assert_eq!(
        audit_bad.status.code(),
        Some(1),
        "expected exit 1 on broken HTML: stdout={}\nstderr={}",
        String::from_utf8_lossy(&audit_bad.stdout),
        String::from_utf8_lossy(&audit_bad.stderr)
    );
    let audit_bad_out = String::from_utf8(audit_bad.stdout).unwrap();
    assert!(audit_bad_out.contains("\"errors\":2"), "{audit_bad_out}");
    assert!(
        audit_bad_out.contains("\"code\":\"duplicate_id\""),
        "{audit_bad_out}"
    );
    assert!(
        audit_bad_out.contains("\"code\":\"missing_alt\""),
        "{audit_bad_out}"
    );

    // 4. audit --json on clean page must exit 0 with 0 errors and 0 warnings
    let audit_ok = common::bounded("rift-browser audit clean", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--", "audit", clean_str, "--json"])
            .output()
            .unwrap()
    });
    assert!(
        audit_ok.status.success(),
        "expected exit 0 on clean HTML: stdout={}\nstderr={}",
        String::from_utf8_lossy(&audit_ok.stdout),
        String::from_utf8_lossy(&audit_ok.stderr)
    );
    let audit_ok_out = String::from_utf8(audit_ok.stdout).unwrap();
    assert!(audit_ok_out.contains("\"errors\":0"), "{audit_ok_out}");
    assert!(audit_ok_out.contains("\"warnings\":0"), "{audit_ok_out}");
}
