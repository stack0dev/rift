//! Check the browser bridge against the WASM wrapper and the Notes SQLite server.
mod common;

use common::TestDir;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

const RIFT: &str = env!("CARGO_BIN_EXE_rift");

fn checked(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{cmd:?}\n{log}");
    log
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn notes_bridge() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ui = root.join("packages/rift-react-examples/notes-ui");
    let validator = ui.join("validate.rift");
    checked(Command::new(RIFT).arg("check").arg(&ui));
    let proof = checked(Command::new(RIFT).arg("stops").arg(&validator));
    assert!(
        proof
            .lines()
            .any(|line| line.starts_with("stops: ") && line.ends_with("0 open, 0 fail")),
        "{proof}"
    );

    let dir = TestDir::new("rift-react");
    checked(
        Command::new(RIFT)
            .args(["build", "--wasm", "--js"])
            .arg(&validator)
            .arg("-o")
            .arg(dir.join("validate.wasm")),
    );
    for file in ["main.rift", "scripts.rift", "db.rift"] {
        fs::copy(
            root.join("packages/rift-web-examples/notes").join(file),
            dir.join(file),
        )
        .unwrap();
    }
    fs::copy(validator, dir.join("validate.rift")).unwrap();
    checked(
        Command::new("patch")
            .current_dir(&dir)
            .args(["-i"])
            .arg(ui.join("notes.patch")),
    );
    checked(Command::new(RIFT).current_dir(&dir).args(["pkg", "init"]));
    checked(
        Command::new(RIFT)
            .current_dir(&dir)
            .args(["pkg", "add", "rift-web"])
            .arg(root.join("packages/rift-web")),
    );

    let log = dir.join("address");
    let mut server = Server(
        Command::new(RIFT)
            .current_dir(&dir)
            .args(["run", "."])
            .env("NOTES_DB", "sqlite")
            .env("NOTES_SQLITE_PATH", dir.join("notes.db"))
            .env("NOTES_PORT", "0")
            .env("NOTES_SECRET", "local-test-key")
            .env("NOTES_MAX_REQUESTS", "0")
            .stdout(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    let addr = loop {
        if let Ok(addr) = fs::read_to_string(&log)
            .unwrap()
            .trim()
            .parse::<SocketAddr>()
        {
            break addr;
        }
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "Notes exited at startup"
        );
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "Notes startup timed out"
        );
        thread::sleep(Duration::from_millis(20));
    };
    checked(
        Command::new("bun")
            .arg("--no-install")
            .arg(root.join("packages/rift-react/test/integration.ts"))
            .arg(format!("http://{addr}"))
            .arg(dir.join("validate")),
    );
}
