//! UDP (`udp_*`) and TLS (`tls_*`) networking tests across `typed`, `tir`, and `off`,
//! including deadlines, certificate/hostname verification, and deterministic record/replay.

mod common;

use common::TestDir;
use rift::host::{LiveHost, ReplayHost, read_trace, write_trace};
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};
use std::process::Command;
use std::sync::RwLock;

/// Live socket tests hold a read lock; replay tests checking process-wide `net::opened()`
/// hold a write lock so concurrent tests don't skew the counter.
static SOCKET_COUNTER_LOCK: RwLock<()> = RwLock::new(());

fn run_rift(src: &str, native: Native, record: bool) -> (String, Option<String>) {
    let _guard = SOCKET_COUNTER_LOCK.read().unwrap();
    let (ws, _) = Workspace::build(vec![("main.rift".into(), src.into())], 2);
    let diags: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && rift::diag::is_error(d.code))
        .collect();
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:#?}");
    let entry = vm::find_entry(&ws, None).unwrap();
    let limits = Limits {
        max_steps: None,
        native,
        tasks: 4,
    };
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, record);
    let res = vm::run(&ws, entry, Vec::new(), &mut host, limits);
    let stop = host.stop.take();
    let recorded = host.recorded.take().map(|entries| {
        let trace = rift::host::Trace {
            stopped: rift::report::stopped(&ws, res.as_ref().err(), stop, &entries),
            entry: ws.qualified_name(entry),
            program: rift::store::hash_program([("main.rift", src)]),
            entries,
            returned: res.as_ref().ok().map(rift::host::Returned::of_value),
            waiting: false,
        };
        write_trace(&trace)
    });
    let val = res.unwrap_or_else(|t| panic!("trap in {native:?}: {}", t.message));
    assert!(
        !matches!(val, rift::value::Value::Variant(1, _)),
        "entry returned Err in {native:?}: {val:?}\nstdout: {}",
        String::from_utf8_lossy(&out)
    );
    (String::from_utf8(out).unwrap(), recorded)
}

fn replay_rift(src: &str, trace_text: &str, native: Native) -> String {
    let (ws, _) = Workspace::build(vec![("main.rift".into(), src.into())], 2);
    let entry = vm::find_entry(&ws, None).unwrap();
    let trace = read_trace(trace_text).unwrap();
    let limits = Limits {
        max_steps: None,
        native,
        tasks: 1,
    };
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, trace);
    let res = vm::run(&ws, entry, Vec::new(), &mut host, limits);
    res.unwrap_or_else(|t| panic!("replay trap in {native:?}: {}", t.message));
    String::from_utf8(out).unwrap()
}

const UDP_ECHO_PROGRAM: &str = r#"module app

function server(addr_ch: Channel<Text>) -> Result<Unit, Text>
effects { net, clock }
{
  const sock = udp_bind("127.0.0.1:0")?
  const local = udp_address(sock)
  send<Text>(addr_ch, local)
  var i = 0
  while i < 3 {
    const pkt = udp_recv(sock, 1024)?
    const payload = text_of_bytes_lossy(pkt.data)
    const reply = bytes_of_text("echo:" + payload)
    const _ = udp_send(sock, pkt.from, reply)?
    i = i + 1
  }
  match udp_recv_within(sock, 1024, 20) {
    Ok(_) => return Err("expected timeout")
    Err(e) => {
      if e != timed_out() {
        return Err("unexpected error: " + e)
      }
    }
  }
  udp_close(sock)
  if udp_address(sock) != "" {
    return Err("expected empty address after close")
  }
  match udp_recv(sock, 64) {
    Ok(_) => return Err("expected closed error")
    Err(_) => {}
  }
  return Ok(())
}

function main() -> Result<Unit, Text>
effects { net, clock, io }
{
  const ch = channel<Text>(1)
  const srv = spawn server(ch)
  var addr = ""
  match receive<Text>(ch) {
    Some(a) => addr = a
    None => return Err("addr channel closed")
  }
  const cli = udp_bind("127.0.0.1:0")?
  const msgs = ["alpha", "beta", "gamma"]
  for msg in msgs {
    const sent = udp_send(cli, addr, bytes_of_text(msg))?
    if sent != text_length(msg) {
      return Err("short udp send")
    }
    const resp = udp_recv_within(cli, 1024, 2000)?
    const text = text_of_bytes_lossy(resp.data)
    print(text)
  }
  udp_close(cli)
  const res = wait<Result<Unit, Text>>(srv)
  return res
}
"#;

#[test]
fn udp_echo_timeout_and_close_across_all_modes() {
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let (out, _) = run_rift(UDP_ECHO_PROGRAM, mode, false);
        assert_eq!(out, "echo:alpha\necho:beta\necho:gamma\n", "mode={mode:?}");
    }
}

#[test]
fn udp_record_and_replay_opens_no_sockets() {
    let (live_out, trace) = run_rift(UDP_ECHO_PROGRAM, Native::Typed, true);
    let trace = trace.expect("recorded trace");
    assert_eq!(live_out, "echo:alpha\necho:beta\necho:gamma\n");

    let _exclusive = SOCKET_COUNTER_LOCK.write().unwrap();
    let before = rift::net::opened();
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let replay_out = replay_rift(UDP_ECHO_PROGRAM, &trace, mode);
        assert_eq!(replay_out, live_out, "replay mode={mode:?}");
    }
    assert_eq!(
        rift::net::opened(),
        before,
        "replaying UDP trace must not open OS sockets"
    );
}

#[test]
fn udp_recv_rejects_non_positive_max() {
    let _guard = SOCKET_COUNTER_LOCK.read().unwrap();
    let src = r#"module app

function main() -> Result<Unit, Text>
effects { net }
{
  const s = udp_bind("127.0.0.1:0")?
  const _ = udp_recv(s, 0)?
  return Ok(())
}
"#;
    let (ws, _) = Workspace::build(vec![("main.rift".into(), src.into())], 2);
    let entry = vm::find_entry(&ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let trap = vm::run(
        &ws,
        entry,
        Vec::new(),
        &mut host,
        Limits {
            max_steps: None,
            native: Native::Typed,
            tasks: 1,
        },
    )
    .unwrap_err();
    assert!(
        trap.message
            .contains("`udp_recv` needs a `max` of at least 1, but got 0"),
        "unexpected trap: {}",
        trap.message
    );
}

fn generate_test_cert(dir: &TestDir) -> Option<(String, String)> {
    let cert = dir.join("cert.pem");
    let key = dir.join("key.pem");
    let status = common::bounded("openssl cert generation", || {
        Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-keyout",
                key.to_str().unwrap(),
                "-out",
                cert.to_str().unwrap(),
                "-days",
                "1",
                "-nodes",
                "-subj",
                "/CN=localhost",
                "-addext",
                "subjectAltName=DNS:localhost,IP:127.0.0.1",
            ])
            .output()
    });
    match status {
        Ok(out) if out.status.success() => Some((
            cert.to_string_lossy().into_owned(),
            key.to_string_lossy().into_owned(),
        )),
        Ok(out) => {
            eprintln!(
                "skipping TLS test: openssl req failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            None
        }
        Err(e) => {
            eprintln!("skipping TLS test: openssl CLI not available: {e}");
            None
        }
    }
}

fn escape_rift_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn tls_program(cert: &str, key: &str) -> String {
    let cert = escape_rift_str(cert);
    let key = escape_rift_str(key);
    format!(
        r#"module app

function read_all(c: Conn) -> Result<Bytes, Text>
effects {{ net }}
{{
  var acc = bytes_empty()
  var going = true
  while going {{
    const chunk = net_read(c, 16384)?
    if bytes_length(chunk) == 0 {{
      going = false
    }} else {{
      acc = bytes_concat(acc, chunk)
    }}
  }}
  return Ok(acc)
}}

function serve_one(l: Listener, cert: Text, key: Text) -> Result<Unit, Text>
effects {{ net, fs }}
{{
  const c = tls_accept(l, cert, key)?
  const data = read_all(c)?
  net_write(c, bytes_of_text("TLS:"))?
  net_write(c, data)?
  net_close_write(c)
  net_close(c)
  return Ok(())
}}

function server_task(addr_ch: Channel<Text>, cert: Text, key: Text) -> Result<Unit, Text>
effects {{ net, fs, clock }}
{{
  const l = net_listen("127.0.0.1:0")?
  send<Text>(addr_ch, net_listener_address(l))
  // 1. DNS SAN ("localhost") large multi-chunk round-trip
  serve_one(l, cert, key)?
  // 2. IP SAN ("127.0.0.1") round-trip
  serve_one(l, cert, key)?
  // 3. Rejected client (wrong hostname) - server handshake fails cleanly
  match tls_accept_within(l, cert, key, 2000) {{
    Ok(c) => net_close(c)
    Err(_) => {{}}
  }}
  // 4. Timeout when no client connects
  match tls_accept_within(l, cert, key, 20) {{
    Ok(c) => {{
      net_close(c)
      return Err("expected tls_accept_within timeout")
    }}
    Err(e) => {{
      if e != timed_out() {{
        return Err("unexpected accept error: " + e)
      }}
    }}
  }}
  net_close_listener(l)
  return Ok(())
}}

function repeat_chunk(unit_text: Text, n: I64) -> Text {{
  var out = ""
  var i = 0
  while i < n {{
    out = out + unit_text
    i = i + 1
  }}
  return out
}}

function main() -> Result<Unit, Text>
effects {{ net, fs, clock, io }}
{{
  const cert = "{cert}"
  const key = "{key}"
  const ch = channel<Text>(1)
  const srv = spawn server_task(ch, cert, key)
  var addr = ""
  match receive<Text>(ch) {{
    Some(a) => addr = a
    None => return Err("addr channel closed")
  }}

  // 1. Connect via DNS hostname "localhost" and send > 80 KB payload.
  const payload = repeat_chunk("0123456789abcdef", 5120)
  const c1 = tls_connect_with_ca(addr, "localhost", cert)?
  if net_peer_address(c1) == "" {{
    return Err("expected peer address on TLS conn")
  }}
  net_write(c1, bytes_of_text(payload))?
  net_close_write(c1)
  const echo1 = text_of_bytes_lossy(read_all(c1)?)
  net_close(c1)
  if echo1 != "TLS:" + payload {{
    return Err("large TLS echo mismatch: len=" + text_of_int(text_length(echo1)))
  }}
  print("large:" + text_of_int(text_length(echo1)))

  // 2. Connect via IP SAN "127.0.0.1".
  const c2 = tls_connect_with_ca(addr, "127.0.0.1", cert)?
  net_write(c2, bytes_of_text("ping-ip"))?
  net_close_write(c2)
  const echo2 = text_of_bytes_lossy(read_all(c2)?)
  net_close(c2)
  print("ip:" + echo2)

  // 3. Hostname mismatch must be rejected by certificate verification.
  match tls_connect_with_ca(addr, "wrong.example", cert) {{
    Ok(bad) => {{
      net_close(bad)
      return Err("expected hostname mismatch to fail")
    }}
    Err(_) => print("mismatch:rejected")
  }}

  const res = wait<Result<Unit, Text>>(srv)
  return res
}}
"#
    )
}

#[test]
fn tls_loopback_echo_large_transfer_and_hostname_verification() {
    let dir = TestDir::new("tls-loopback");
    let Some((cert, key)) = generate_test_cert(&dir) else {
        return;
    };
    let src = tls_program(&cert, &key);
    let expected = "large:81924\nip:TLS:ping-ip\nmismatch:rejected\n";
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let (out, _) = run_rift(&src, mode, false);
        assert_eq!(out, expected, "mode={mode:?}");
    }
}

#[test]
fn tls_record_and_replay_opens_no_sockets() {
    let dir = TestDir::new("tls-replay");
    let Some((cert, key)) = generate_test_cert(&dir) else {
        return;
    };
    let src = tls_program(&cert, &key);
    let expected = "large:81924\nip:TLS:ping-ip\nmismatch:rejected\n";
    let (live_out, trace) = common::bounded("tls protocol and group live run", || {
        run_rift(&src, Native::Typed, true)
    });
    let trace = trace.expect("recorded trace");
    assert_eq!(live_out, expected);

    let _exclusive = SOCKET_COUNTER_LOCK.write().unwrap();
    let before = rift::net::opened();
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let replay_out = replay_rift(&src, &trace, mode);
        assert_eq!(replay_out, expected, "replay mode={mode:?}");
    }
    assert_eq!(
        rift::net::opened(),
        before,
        "replaying TLS trace must not open OS sockets"
    );
}

#[cfg(unix)]
struct TempSock(std::path::PathBuf);

#[cfg(unix)]
impl TempSock {
    fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ru-{}-{tag}-{id}.s", std::process::id()));
        let _ = std::fs::remove_file(&path);
        TempSock(path)
    }

    fn as_str(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

#[cfg(unix)]
impl Drop for TempSock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
fn unix_echo_program(sock_path: &str) -> String {
    let escaped = sock_path.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"module app

function read_all(c: Conn) -> Result<Bytes, Text>
effects {{ net }}
{{
  var out = bytes_empty()
  var going = true
  while going {{
    const chunk = net_read(c, 4096)?
    if bytes_length(chunk) == 0 {{
      going = false
    }} else {{
      out = bytes_concat(out, chunk)
    }}
  }}
  return Ok(out)
}}

function server(path: Text, ready: Channel<Text>) -> Result<Unit, Text>
effects {{ net, fs, clock }}
{{
  const l = unix_listen(path)?
  const bound = net_listener_address(l)
  if bound != path {{
    net_close_listener(l)
    return Err("bound path mismatch: " + bound)
  }}
  send<Text>(ready, bound)

  // First connection: echo after client half-closes.
  const c1 = net_accept(l)?
  const got1 = read_all(c1)?
  const _ = net_write(c1, bytes_concat(bytes_of_text("u1:"), got1))?
  net_close(c1)

  // Second connection: echo with deadline accept.
  const c2 = net_accept_within(l, 2000)?
  const got2 = read_all(c2)?
  const _ = net_write(c2, bytes_concat(bytes_of_text("u2:"), got2))?
  net_close(c2)

  // Third accept times out cleanly.
  match net_accept_within(l, 20) {{
    Ok(_) => return Err("expected unix accept timeout")
    Err(e) => {{
      if e != timed_out() {{
        return Err("unexpected accept error: " + e)
      }}
    }}
  }}

  net_close_listener(l)
  if net_listener_address(l) != "" {{
    return Err("expected empty address after close")
  }}
  return Ok(())
}}

function main() -> Result<Unit, Text>
effects {{ net, fs, clock, io }}
{{
  const path = "{escaped}"

  // Path validation & missing path return Err cleanly.
  match unix_listen("") {{
    Ok(_) => return Err("expected empty path error")
    Err(_) => {{}}
  }}
  match unix_connect(path + ".missing") {{
    Ok(_) => return Err("expected missing socket error")
    Err(_) => {{}}
  }}

  const ready = channel<Text>(1)
  const srv = spawn server(path, ready)
  var addr = ""
  match receive<Text>(ready) {{
    Some(a) => addr = a
    None => return Err("ready channel closed")
  }}

  const c1 = unix_connect(addr)?
  const peer1 = net_peer_address(c1)
  if peer1 != addr {{
    net_close(c1)
    return Err("peer path mismatch: " + peer1)
  }}
  const _ = net_write(c1, bytes_of_text("hello-unix"))?
  net_close_write(c1)
  const r1 = read_all(c1)?
  net_close(c1)
  print(text_of_bytes_lossy(r1))

  const c2 = unix_connect_within(addr, 2000)?
  const _ = net_write_within(c2, bytes_of_text("second-msg"), 2000)?
  net_close_write(c2)
  const r2 = read_all(c2)?
  net_close(c2)
  print(text_of_bytes_lossy(r2))

  const res = wait<Result<Unit, Text>>(srv)
  return res
}}
"#
    )
}

#[cfg(unix)]
#[test]
fn unix_socket_echo_half_close_deadlines_and_addresses_across_all_modes() {
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let sock = TempSock::new("echo");
        let src = unix_echo_program(sock.as_str());
        let (out, _) = run_rift(&src, mode, false);
        assert_eq!(out, "u1:hello-unix\nu2:second-msg\n", "mode={mode:?}");
    }
}

#[cfg(unix)]
#[test]
fn unix_socket_record_and_replay_opens_no_sockets() {
    let sock = TempSock::new("replay");
    let src = unix_echo_program(sock.as_str());
    let (live_out, trace) = common::bounded("tls protocol and group live run", || {
        run_rift(&src, Native::Typed, true)
    });
    let trace = trace.expect("recorded trace");
    assert_eq!(live_out, "u1:hello-unix\nu2:second-msg\n");

    let _exclusive = SOCKET_COUNTER_LOCK.write().unwrap();
    let before = rift::net::opened();
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let replay_out = replay_rift(&src, &trace, mode);
        assert_eq!(replay_out, live_out, "replay mode={mode:?}");
    }
    assert_eq!(
        rift::net::opened(),
        before,
        "replaying Unix socket trace must not open OS sockets"
    );
}

#[cfg(unix)]
#[test]
fn unix_socket_cancel_wakes_blocked_accept_and_read() {
    let sock = TempSock::new("cancel");
    let escaped = sock.as_str().replace('\\', "\\\\").replace('"', "\\\"");
    let src = format!(
        r#"module app

function wait_accept(l: Listener) -> Result<Unit, Text>
effects {{ net }}
{{
  const c = net_accept(l)?
  net_close(c)
  return Ok(())
}}

function wait_read(c: Conn) -> Result<Unit, Text>
effects {{ net }}
{{
  const _ = net_read(c, 64)?
  return Ok(())
}}

function main() -> Result<Unit, Text>
effects {{ net, fs, clock, io }}
{{
  const path = "{escaped}"
  const l = unix_listen(path)?

  const t1 = spawn wait_accept(l)
  sleep_ms(15)
  match cancel<Result<Unit, Text>>(t1) {{
    None => print("accept-cancelled")
    Some(_) => return Err("expected accept task to be cancelled")
  }}

  const cli = unix_connect(path)?
  const srv = net_accept(l)?
  const t2 = spawn wait_read(srv)
  sleep_ms(15)
  match cancel<Result<Unit, Text>>(t2) {{
    None => print("read-cancelled")
    Some(_) => return Err("expected read task to be cancelled")
  }}

  net_close(srv)
  net_close(cli)
  net_close_listener(l)
  return Ok(())
}}
"#
    );

    let (live_out, trace) = common::bounded("tls protocol and group live run", || {
        run_rift(&src, Native::Typed, true)
    });
    let trace = trace.expect("recorded trace");
    assert_eq!(live_out, "accept-cancelled\nread-cancelled\n");

    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let replay_out = replay_rift(&src, &trace, mode);
        assert_eq!(replay_out, live_out, "cancel replay mode={mode:?}");
    }
}

#[test]
fn tls_protocol_and_group_report_negotiated_parameters_and_replay() {
    let dir = TestDir::new("tls-pq-info");
    let Some((cert, key)) = generate_test_cert(&dir) else {
        return;
    };
    let cert_esc = escape_rift_str(&cert);
    let key_esc = escape_rift_str(&key);
    let src = format!(
        r#"module app

function srv_tls(l: Listener, cert: Text, key: Text) -> Result<Text, Text>
effects {{ net, fs }}
{{
  const c = tls_accept(l, cert, key)?
  const info = tls_protocol(c) + "|" + tls_group(c)
  const _ = net_write(c, bytes_of_text("ok"))?
  net_close(c)
  if tls_protocol(c) != "" || tls_group(c) != "" {{
    return Err("closed TLS socket should return empty protocol/group")
  }}
  return Ok(info)
}}

function srv_plain(l: Listener) -> Result<Unit, Text>
effects {{ net }}
{{
  const c = net_accept(l)?
  if tls_protocol(c) != "" || tls_group(c) != "" {{
    net_close(c)
    return Err("plain TCP socket should return empty protocol/group")
  }}
  net_close(c)
  return Ok(())
}}

function main() -> Result<Unit, Text>
effects {{ net, fs, io }}
{{
  // 1. Plain TCP connection reports empty protocol and group.
  const pl = net_listen("127.0.0.1:0")?
  const paddr = net_listener_address(pl)
  const pt = spawn srv_plain(pl)
  const pc = net_connect(paddr)?
  if tls_protocol(pc) != "" || tls_group(pc) != "" {{
    return Err("plain client should return empty protocol/group")
  }}
  net_close(pc)
  const _ = wait<Result<Unit, Text>>(pt)?
  net_close_listener(pl)

  // 2. TLS connection reports protocol >= TLSv1.2 and negotiated key-exchange group.
  const tl = net_listen("127.0.0.1:0")?
  const taddr = net_listener_address(tl)
  const tt = spawn srv_tls(tl, "{cert_esc}", "{key_esc}")
  const tc = tls_connect_with_ca(taddr, "localhost", "{cert_esc}")?
  const cproto = tls_protocol(tc)
  const cgroup = tls_group(tc)
  const _ = net_read(tc, 64)?
  net_close(tc)
  const sinfo = wait<Result<Text, Text>>(tt)?
  net_close_listener(tl)

  print("client:" + cproto + "|" + cgroup)
  print("server:" + sinfo)
  return Ok(())
}}
"#
    );

    let (live_out, trace) = common::bounded("tls protocol and group live run", || {
        run_rift(&src, Native::Typed, true)
    });
    let trace = trace.expect("recorded trace");
    let lines: Vec<&str> = live_out.lines().collect();
    assert_eq!(lines.len(), 2, "output={live_out:?}");
    assert!(
        lines[0].starts_with("client:TLSv1.3|") || lines[0].starts_with("client:TLSv1.2|"),
        "expected TLSv1.2 or TLSv1.3, got {:?}",
        lines[0]
    );
    assert_eq!(
        lines[0].trim_start_matches("client:"),
        lines[1].trim_start_matches("server:"),
        "client and server should agree on negotiated TLS protocol and group"
    );
    if lines[0].starts_with("client:TLSv1.3|") {
        let group = lines[0].trim_start_matches("client:TLSv1.3|");
        assert!(
            !group.is_empty(),
            "expected non-empty TLS 1.3 negotiated group, got {:?}",
            lines[0]
        );
    }

    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let replay_out = replay_rift(&src, &trace, mode);
        assert_eq!(replay_out, live_out, "replay mode={mode:?}");
    }
}
