//! Adversarial security and behavior tests for the runtime capability sandbox (`rift::sandbox`).

mod common;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::time::Instant;

use common::TestDir;
use rift::host::{LiveHost, ReplayHost};
use rift::sandbox::{NetRule, Sandbox, is_private_or_reserved_ip};
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

fn run_rift_with_sandbox(src: &str, sandbox: Sandbox, native: Native) -> Result<String, String> {
    let (ws, _) = Workspace::build(vec![("app.rift".into(), src.to_string())], 1);
    let errs: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| rift::diag::is_error(d.code) && d.at.file == "app.rift")
        .collect();
    assert!(errs.is_empty(), "compile errors: {errs:#?}");
    let entry = vm::find_entry(&ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false).with_sandbox(sandbox);
    let limits = Limits {
        max_steps: None,
        native,
        tasks: 1,
    };
    let res = common::bounded("sandbox vm run", || {
        vm::run(&ws, entry, Vec::new(), &mut host, limits)
    });
    drop(host);
    match res {
        Ok(_) => Ok(String::from_utf8(out).unwrap()),
        Err(trap) => Err(trap.message),
    }
}

#[test]
fn private_and_ssrf_ip_classification_blocks_all_reserved_and_mapped_ranges() {
    let blocked = [
        "0.0.0.0",
        "10.0.0.1",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.254",
        "192.168.1.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fe80::1",
        "fc00::1",
        "fd12:3456::1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
        "::ffff:10.0.0.5",
        "64:ff9b::169.254.169.254",
        "64:ff9b::127.0.0.1",
    ];
    for s in blocked {
        let ip: IpAddr = s.parse().unwrap();
        assert!(
            is_private_or_reserved_ip(ip),
            "expected `{s}` to be blocked"
        );
    }

    let public = [
        "1.1.1.1",
        "8.8.8.8",
        "93.184.216.34",
        "172.32.0.1",
        "2606:4700:4700::1111",
        "2001:4860:4860::8888",
    ];
    for s in public {
        let ip: IpAddr = s.parse().unwrap();
        assert!(
            !is_private_or_reserved_ip(ip),
            "expected public IP `{s}` to be allowed"
        );
    }
}

#[test]
fn net_rule_parsing_and_matching() {
    let wildcard = NetRule::parse("*.example.com:443").unwrap();
    assert!(wildcard.matches_host("api.example.com", 443));
    assert!(wildcard.matches_host("a.b.example.com", 443));
    assert!(!wildcard.matches_host("example.com", 443));
    assert!(!wildcard.matches_host("evil-example.com", 443));
    assert!(!wildcard.matches_host("api.example.com", 80));

    let cidr = NetRule::parse("203.0.113.0/24:443").unwrap();
    assert!(cidr.matches_addr(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42)),
        443
    )));
    assert!(!cidr.matches_addr(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42)),
        80
    )));
    assert!(!cidr.matches_addr(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(203, 0, 114, 1)),
        443
    )));

    let v6 = NetRule::parse("[2001:db8::/32]:8443").unwrap();
    assert!(v6.matches_addr(SocketAddr::new(
        IpAddr::V6("2001:db8::1".parse::<Ipv6Addr>().unwrap()),
        8443
    )));
    assert!(!v6.matches_addr(SocketAddr::new(
        IpAddr::V6("2001:db9::1".parse::<Ipv6Addr>().unwrap()),
        8443
    )));
    let mapped_v6 = NetRule::parse("[::ffff:127.0.0.0/104]:443").unwrap();
    assert!(mapped_v6.matches_addr(SocketAddr::new(
        IpAddr::V6("::ffff:127.0.0.1".parse::<Ipv6Addr>().unwrap()),
        443
    )));
}

#[test]
fn fs_root_confines_reads_writes_traversal_and_symlinks() {
    let base = TestDir::new("fs-root");
    let jail = base.join("jail");
    let secret = base.join("secret.txt");
    std::fs::create_dir_all(&jail).unwrap();
    std::fs::write(&secret, "TOP_SECRET").unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, jail.join("escape_link")).unwrap();
        std::os::unix::fs::symlink(base.join("missing_outside"), jail.join("dangling")).unwrap();
    }

    let mut sb = Sandbox::default();
    sb.set_fs_root(&jail).unwrap();

    // 1. Writing and reading a relative file inside `jail` succeeds.
    let ok_src = r#"module app
function main() -> Result<Unit, Text>
effects { fs, io }
{
  file_write("hello.txt", "safe")?
  const got = file_read("hello.txt")?
  print(got)
  return Ok(())
}
"#;
    let out = run_rift_with_sandbox(ok_src, sb.clone(), Native::Typed).unwrap();
    assert_eq!(out, "safe\n");
    assert_eq!(
        std::fs::read_to_string(jail.join("hello.txt")).unwrap(),
        "safe"
    );

    // 2. Parent traversal `../secret.txt` is denied.
    let trav_src = r#"module app
function main() -> Result<Unit, Text>
effects { fs }
{
  const _ = file_read("../secret.txt")?
  return Ok(())
}
"#;
    let err = run_rift_with_sandbox(trav_src, sb.clone(), Native::Typed).unwrap_err();
    assert!(err.contains("sandbox denied"), "{err}");

    // 3. Absolute path outside `jail` is denied.
    let abs_src = format!(
        "module app\nfunction main() -> Result<Unit, Text>\neffects {{ fs }}\n{{\n  const _ = file_read(\"{}\")?\n  return Ok(())\n}}\n",
        secret.display().to_string().replace('\\', "\\\\")
    );
    let err2 = run_rift_with_sandbox(&abs_src, sb.clone(), Native::Typed).unwrap_err();
    assert!(err2.contains("sandbox denied"), "{err2}");

    // 4. Symlink inside `jail` pointing outside `jail` is denied.
    #[cfg(unix)]
    {
        let link_src = r#"module app
function main() -> Result<Unit, Text>
effects { fs }
{
  const _ = file_read("escape_link")?
  return Ok(())
}
"#;
        let err3 = run_rift_with_sandbox(link_src, sb.clone(), Native::Typed).unwrap_err();
        assert!(err3.contains("sandbox denied"), "{err3}");

        let dang_src = r#"module app
function main() -> Result<Unit, Text>
effects { fs }
{
  file_write("dangling", "pwned")?
  return Ok(())
}
"#;
        let err4 = run_rift_with_sandbox(dang_src, sb.clone(), Native::Typed).unwrap_err();
        assert!(err4.contains("sandbox denied"), "{err4}");
        assert!(!base.join("missing_outside").exists());
    }
}

#[test]
fn network_ssrf_allowlist_and_deny_listen_are_enforced_at_runtime() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let addr = format!("127.0.0.1:{port}");

    // 1. `net_deny_private` blocks loopback and cloud metadata IMDS IPs.
    let sb_private = Sandbox {
        net_deny_private: true,
        ..Sandbox::default()
    };
    let conn_src = format!(
        "module app\nfunction main() -> Result<Unit, Text>\neffects {{ net }}\n{{\n  const c = net_connect(\"{addr}\")?\n  net_close(c)\n  return Ok(())\n}}\n"
    );
    let err = run_rift_with_sandbox(&conn_src, sb_private.clone(), Native::Typed).unwrap_err();
    assert!(err.contains("private/reserved IP"), "{err}");

    let imds_src = r#"module app
function main() -> Result<Unit, Text>
effects { net }
{
  const c = net_connect("169.254.169.254:80")?
  net_close(c)
  return Ok(())
}
"#;
    let err_imds = run_rift_with_sandbox(imds_src, sb_private, Native::Typed).unwrap_err();
    assert!(err_imds.contains("private/reserved IP"), "{err_imds}");

    // 2. Explicit `net_allow` permits matching loopback port and denies other ports.
    let sb_allow = Sandbox {
        net_allow: Some(vec![NetRule::parse(&addr).unwrap()]),
        net_deny_private: false,
        ..Sandbox::default()
    };
    let ok = run_rift_with_sandbox(&conn_src, sb_allow.clone(), Native::Typed);
    assert!(ok.is_ok(), "allowed port should connect: {ok:?}");

    let wrong_port_src = r#"module app
function main() -> Result<Unit, Text>
effects { net }
{
  const c = net_connect("127.0.0.1:1")?
  net_close(c)
  return Ok(())
}
"#;
    let err_port = run_rift_with_sandbox(wrong_port_src, sb_allow, Native::Typed).unwrap_err();
    assert!(err_port.contains("not in `net_allow`"), "{err_port}");

    // 3. `deny_listen` blocks `net_listen`.
    let sb_nolisten = Sandbox {
        deny_listen: true,
        ..Sandbox::default()
    };
    let listen_src = r#"module app
function main() -> Result<Unit, Text>
effects { net }
{
  const l = net_listen("127.0.0.1:0")?
  net_close_listener(l)
  return Ok(())
}
"#;
    let err_listen = run_rift_with_sandbox(listen_src, sb_nolisten, Native::Typed).unwrap_err();
    assert!(
        err_listen.contains("sandbox denied listening"),
        "{err_listen}"
    );
    drop(listener);
}

#[test]
fn env_allowlist_and_deny_effects_are_enforced() {
    let sb_env = Sandbox {
        env_allow: Some(vec!["PATH".into()]),
        ..Sandbox::default()
    };
    let env_src = r#"module app
function main() -> Result<Unit, Text>
effects { env, io }
{
  const allowed = match env_get("PATH") { Some(_) => "yes" None => "no" }
  const hidden = match env_get("HOME") { Some(_) => "yes" None => "no" }
  print(allowed + ":" + hidden)
  return Ok(())
}
"#;
    let out = run_rift_with_sandbox(env_src, sb_env, Native::Typed).unwrap();
    assert_eq!(out, "yes:no\n");

    // Denying `process` blocks `process_run`.
    let mut sb_noproc = Sandbox::default();
    sb_noproc.deny_effect_name("process").unwrap();
    let proc_src = r#"module app
function main() -> Result<Unit, Text>
effects { process }
{
  const _ = process_run("echo", ["hi"])?
  return Ok(())
}
"#;
    let err = run_rift_with_sandbox(proc_src, sb_noproc, Native::Typed).unwrap_err();
    assert!(err.contains("sandbox denied `process`"), "{err}");

    // Denying `ffi` blocks `c_alloc`.
    let mut sb_noffi = Sandbox::default();
    sb_noffi.deny_effect_name("ffi").unwrap();
    let ffi_src = r#"module app
function main() -> Result<Unit, Text>
effects { ffi }
{
  const p = c_alloc(8)
  c_free(p)
  return Ok(())
}
"#;
    let err_ffi = run_rift_with_sandbox(ffi_src, sb_noffi, Native::Typed).unwrap_err();
    assert!(err_ffi.contains("sandbox denied `ffi`"), "{err_ffi}");

    // Denying `clock` also blocks `select` with an `after` arm.
    let mut sb_noclock = Sandbox::default();
    sb_noclock.deny_effect_name("clock").unwrap();
    let select_after_src = r#"module app
function main() -> Result<Unit, Text>
effects { clock }
{
  const ch = channel<I64>(1)
  select {
    receive<I64>(ch) => return Ok(())
    after 10 => return Ok(())
  }
}
"#;
    let err_sel = run_rift_with_sandbox(select_after_src, sb_noclock, Native::Typed).unwrap_err();
    assert!(err_sel.contains("sandbox denied `clock`"), "{err_sel}");
}

#[test]
fn wall_clock_timeout_stops_cpu_loops_and_blocking_sleeps() {
    let spin_src = r#"module app
function main() -> Unit {
  var i = 0
  while true {
    i = i + 1
    if i > 1000000 { i = 0 }
  }
}
"#;
    for native in [Native::Typed, Native::Tir, Native::Off] {
        let sb = Sandbox {
            timeout_ms: Some(120),
            ..Sandbox::default()
        };
        let t0 = Instant::now();
        let err = run_rift_with_sandbox(spin_src, sb, native).unwrap_err();
        let dt = t0.elapsed();
        assert!(
            err.contains("timed out after 120 ms"),
            "{native:?}: unexpected error `{err}`"
        );
        assert!(
            dt.as_millis() < 5000,
            "{native:?}: timeout took too long: {dt:?}"
        );
    }

    let sleep_src = r#"module app
function main() -> Unit
effects { clock }
{
  sleep_ms(30000)
}
"#;
    let sb_sleep = Sandbox {
        timeout_ms: Some(120),
        ..Sandbox::default()
    };
    let t0 = Instant::now();
    let err = run_rift_with_sandbox(sleep_src, sb_sleep, Native::Typed).unwrap_err();
    let dt = t0.elapsed();
    assert!(err.contains("timed out after 120 ms"), "{err}");
    assert!(dt.as_millis() < 5000, "sleep timeout took too long: {dt:?}");

    // `ReplayHost::with_timeout` stops a looping replay independently of live capability checks.
    let (ws, _) = Workspace::build(vec![("app.rift".into(), spin_src.to_string())], 1);
    let entry = vm::find_entry(&ws, None).unwrap();
    let empty_trace = rift::host::Trace {
        entry: "app.main".into(),
        program: String::new(),
        entries: Vec::new(),
        returned: Some(rift::host::Returned::Ok),
        waiting: false,
        stopped: None,
    };
    let mut out = Vec::new();
    let mut rhost = ReplayHost::new(&mut out, empty_trace).with_timeout(Some(100));
    let rres = common::bounded("replay timeout run", || {
        vm::run(
            &ws,
            entry,
            Vec::new(),
            &mut rhost,
            Limits {
                max_steps: None,
                native: Native::Typed,
                tasks: 1,
            },
        )
    });
    let rerr = rres.unwrap_err().message;
    assert!(rerr.contains("timed out after 100 ms"), "{rerr}");

    // On Unix, `--timeout-ms` terminates an active child process and its background
    // descendant tree cleanly rather than waiting on inherited pipes.
    #[cfg(unix)]
    {
        let dir = TestDir::new("timeout-descendant");
        let pid_file = dir.join("child.pid");
        let proc_src = format!(
            "module app\nfunction main() -> Result<Unit, Text>\neffects {{ process }}\n{{\n  const _ = process_run(\"/bin/sh\", [\"-c\", \"sleep 30 & echo $! > '{}'; wait\"])?\n  return Ok(())\n}}\n",
            pid_file.display()
        );
        let sb_proc = Sandbox {
            timeout_ms: Some(250),
            ..Sandbox::default()
        };
        let t0 = Instant::now();
        let perr = run_rift_with_sandbox(&proc_src, sb_proc, Native::Typed).unwrap_err();
        let dt = t0.elapsed();
        assert!(perr.contains("timed out after 250 ms"), "{perr}");
        assert!(
            dt.as_millis() < 5000,
            "subprocess descendant timeout took too long: {dt:?}"
        );
        if let Ok(pid_txt) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = pid_txt.trim().parse::<libc::pid_t>()
        {
            // Give the kernel a brief moment to finish tearing down SIGKILLed descendants.
            let mut alive = true;
            for _ in 0..20 {
                // SAFETY: `kill(pid, 0)` only probes process existence without sending a signal.
                if unsafe { libc::kill(pid, 0) } != 0 {
                    alive = false;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            assert!(!alive, "background descendant pid {pid} survived timeout");
        }
    }
}

#[test]
fn cli_and_mcp_run_enforce_sandbox_flags_and_json_config() {
    let dir = TestDir::new("cli-sandbox");
    let jail = dir.join("jail");
    std::fs::create_dir_all(&jail).unwrap();
    let secret = dir.join("outside.txt");
    std::fs::write(&secret, "NOPE").unwrap();

    let app = r#"module app
function main() -> Result<Unit, Text>
effects { fs, io }
{
  const s = file_read("../outside.txt")?
  print(s)
  return Ok(())
}
"#;
    std::fs::write(dir.join("app.rift"), app).unwrap();

    let bin = env!("CARGO_BIN_EXE_rift");
    let out = common::bounded("cli rift run --fs-root", || {
        std::process::Command::new(bin)
            .arg("run")
            .arg("--fs-root")
            .arg(&jail)
            .arg("--deny-effect")
            .arg("process,ffi")
            .arg(dir.join("app.rift"))
            .output()
            .unwrap()
    });
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("sandbox denied"), "stderr={stderr}");

    // Test `--timeout-ms` via CLI on a tight loop.
    let spin = "module app\nfunction main() -> Unit {\n  while true {}\n}\n";
    let spin_path = dir.join("spin.rift");
    std::fs::write(&spin_path, spin).unwrap();
    let tout = common::bounded("cli rift run --timeout-ms", || {
        std::process::Command::new(bin)
            .args(["run", "--timeout-ms", "120"])
            .arg(&spin_path)
            .output()
            .unwrap()
    });
    assert!(!tout.status.success());
    let tstderr = String::from_utf8_lossy(&tout.stderr);
    assert!(
        tstderr.contains("timed out after 120 ms"),
        "tstderr={tstderr}"
    );

    // Test MCP `rift_run` with `sandbox` object (`net_deny_private: true`).
    let proj_dir = TestDir::new("mcp-sandbox");
    let net_app = r#"module app
function main() -> Result<Unit, Text>
effects { net }
{
  const c = net_connect("169.254.169.254:80")?
  net_close(c)
  return Ok(())
}
"#;
    std::fs::write(proj_dir.join("app.rift"), net_app).unwrap();
    let mut project = rift::project::Project::load(&proj_dir, 1).unwrap();
    let args =
        rift::json::parse(r#"{"sandbox":{"net_deny_private":true,"deny_listen":true}}"#).unwrap();
    let res = common::bounded("mcp rift_run sandbox", || {
        rift::tools::call(&mut project, "rift_run", &args, "test").unwrap()
    });
    assert_eq!(res.get("ok"), Some(&rift::json::Json::Bool(false)));
    let err_str = res.to_string();
    assert!(err_str.contains("private/reserved IP"), "{err_str}");
}
