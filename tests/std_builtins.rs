//! Integration tests for base64/base64url codecs, SHA-256, HMAC-SHA256,
//! constant-time byte equality, OS CSPRNG `random_bytes`, and scalar F64 helpers
//! across all execution modes (`off`, `tir`, `typed`), static prover (`rift stops`),
//! deterministic record/replay, `--aot-c`, and `--wasm`.

mod common;

use common::TestDir;
use common::modes::{run_entry, workspace};
use rift::host::{LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::stops::{self, Verdict};
use rift::vm::{self, Limits, Native};
use std::path::PathBuf;
use std::process::Command;

fn rift_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rift"))
}

/// Runs `t.main` across `Off`, `Tir`, and `Typed`, asserting identical outputs and results.
fn run_all_modes(src: &str) -> Result<String, String> {
    let ws = workspace(&[("t.rift", src)]);
    let entry = ws.lookup("t", "main").expect("t.main exists");
    let (off, _) = run_entry(&ws, entry, Vec::new(), Native::Off, None);
    for mode in [Native::Tir, Native::Typed] {
        let (other, stats) = run_entry(&ws, entry, Vec::new(), mode, None);
        assert_eq!(off, other, "{mode:?} disagreed with Off");
        assert!(stats.entry_typed, "{mode:?} did not run typed");
    }
    match off.result {
        Ok(_) => Ok(off.output),
        Err(f) => Err(f.message),
    }
}

const PURE_SUITE_SRC: &str = r#"module t

function show_opt_bytes(v: Option<Bytes>) -> Text {
  match v {
    Some(b) => return "Some(" + hex_of_bytes(b) + ")"
    None => return "None"
  }
}

function show_bool(b: Bool) -> Text {
  return if b { "true" } else { "false" }
}

function approx(a: F64, b: F64) -> Bool {
  return f64_abs(a - b) < 0.000000000001
}

function repeat_byte(byte: U8, n: I64) -> Bytes {
  var b = bytes_empty()
  var i = 0
  while i < n {
    b = bytes_push(b, byte)
    i = i + 1
  }
  return b
}

function main() -> Unit
effects { io }
{
  // --- RFC 4648 Section 10: Base64 standard ---
  print("b64_0=" + base64_encode(b""))
  print("b64_1=" + base64_encode(b"f"))
  print("b64_2=" + base64_encode(b"fo"))
  print("b64_3=" + base64_encode(b"foo"))
  print("b64_4=" + base64_encode(b"foob"))
  print("b64_5=" + base64_encode(b"fooba"))
  print("b64_6=" + base64_encode(b"foobar"))
  print("b64_bin=" + base64_encode(b"\xfb\xff\xfe"))

  print("b64d_0=" + show_opt_bytes(base64_decode("")))
  print("b64d_1=" + show_opt_bytes(base64_decode("Zg==")))
  print("b64d_2=" + show_opt_bytes(base64_decode("Zm8=")))
  print("b64d_3=" + show_opt_bytes(base64_decode("Zm9v")))
  print("b64d_4=" + show_opt_bytes(base64_decode("Zm9vYg==")))
  print("b64d_5=" + show_opt_bytes(base64_decode("Zm9vYmE=")))
  print("b64d_6=" + show_opt_bytes(base64_decode("Zm9vYmFy")))
  print("b64d_bin=" + show_opt_bytes(base64_decode("+//+")))

  // Malformed standard base64 inputs
  const bad_std = [
    "Z", "Zg", "Zm8", "Zm9vY",
    "=", "==", "===", "====", "A===",
    "Zg=a", "Zg==Zg==", "=m9v",
    "Zm9!", "Zm9-", "Zm9_", "Zm 9", "Zm9\n",
    "Zh==", "Zm9="
  ]
  var bad_std_ok = true
  for s in bad_std {
    match base64_decode(s) {
      Some(_) => { bad_std_ok = false }
      None => {}
    }
  }
  print("b64_bad=" + show_bool(bad_std_ok))

  // --- RFC 4648 Section 5: Base64URL ---
  print("b64u_0=" + base64url_encode(b""))
  print("b64u_1=" + base64url_encode(b"f"))
  print("b64u_2=" + base64url_encode(b"fo"))
  print("b64u_3=" + base64url_encode(b"foo"))
  print("b64u_4=" + base64url_encode(b"foob"))
  print("b64u_5=" + base64url_encode(b"fooba"))
  print("b64u_6=" + base64url_encode(b"foobar"))
  print("b64u_bin=" + base64url_encode(b"\xfb\xff\xfe"))

  print("b64ud_0=" + show_opt_bytes(base64url_decode("")))
  print("b64ud_1=" + show_opt_bytes(base64url_decode("Zg")))
  print("b64ud_1p=" + show_opt_bytes(base64url_decode("Zg==")))
  print("b64ud_2=" + show_opt_bytes(base64url_decode("Zm8")))
  print("b64ud_2p=" + show_opt_bytes(base64url_decode("Zm8=")))
  print("b64ud_3=" + show_opt_bytes(base64url_decode("Zm9v")))
  print("b64ud_bin=" + show_opt_bytes(base64url_decode("-__-")))
  print("b64ud_fb=" + show_opt_bytes(base64url_decode("-w")))
  print("b64ud_fbp=" + show_opt_bytes(base64url_decode("-w==")))

  // Malformed base64url inputs
  const bad_url = [
    "A", "Zm9vA",
    "=", "==", "===", "====", "A===",
    "Zg=", "Zm8==", "Zg=a", "Zg==Zg==",
    "+//+", "ab+c", "ab/c",
    "Zh", "Zh==", "Zm9", "Zm9=",
    "Zm 9", "Zm9!"
  ]
  var bad_url_ok = true
  for s in bad_url {
    match base64url_decode(s) {
      Some(_) => { bad_url_ok = false }
      None => {}
    }
  }
  print("b64u_bad=" + show_bool(bad_url_ok))

  // All 256 byte values round-trip in both encodings
  var all256 = bytes_empty()
  var bi = 0
  while bi < 256 {
    all256 = bytes_push(all256, u8_wrap(bi))
    bi = bi + 1
  }
  const rt_std = match base64_decode(base64_encode(all256)) {
    Some(b) => b == all256
    None => false
  }
  const rt_url = match base64url_decode(base64url_encode(all256)) {
    Some(b) => b == all256
    None => false
  }
  print("b64_rt256=" + show_bool(rt_std) + "," + show_bool(rt_url))

  // --- NIST FIPS 180-4: SHA-256 ---
  print("sha256_empty=" + hex_of_bytes(sha256(b"")))
  print("sha256_abc=" + hex_of_bytes(sha256(b"abc")))
  print("sha256_56=" + hex_of_bytes(sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")))
  print("sha256_112=" + hex_of_bytes(sha256(b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu")))

  // --- RFC 4231: HMAC-SHA256 ---
  // TC1
  const k1 = repeat_byte(b'\x0b', 20)
  print("hmac_1=" + hex_of_bytes(hmac_sha256(k1, b"Hi There")))
  // TC2
  print("hmac_2=" + hex_of_bytes(hmac_sha256(b"Jefe", b"what do ya want for nothing?")))
  // TC3
  const k3 = repeat_byte(b'\xaa', 20)
  const d3 = repeat_byte(b'\xdd', 50)
  print("hmac_3=" + hex_of_bytes(hmac_sha256(k3, d3)))
  // TC4
  var k4 = bytes_empty()
  var j = 1
  while j <= 25 {
    k4 = bytes_push(k4, u8_wrap(j))
    j = j + 1
  }
  const d4 = repeat_byte(b'\xcd', 50)
  print("hmac_4=" + hex_of_bytes(hmac_sha256(k4, d4)))
  // TC6 (key > 64 bytes)
  const k6 = repeat_byte(b'\xaa', 131)
  print("hmac_6=" + hex_of_bytes(hmac_sha256(k6, b"Test Using Larger Than Block-Size Key - Hash Key First")))
  // TC7 (key > 64 bytes and data > 64 bytes)
  print("hmac_7=" + hex_of_bytes(hmac_sha256(k6, b"This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm.")))

  // --- bytes_eq_const ---
  print("ct_eq=" +
    show_bool(bytes_eq_const(b"", b"")) + "," +
    show_bool(bytes_eq_const(b"secret", b"secret")) + "," +
    show_bool(bytes_eq_const(b"secret", b"Secret")) + "," +
    show_bool(bytes_eq_const(b"secret", b"secreT")) + "," +
    show_bool(bytes_eq_const(b"secret", b"sec")) + "," +
    show_bool(bytes_eq_const(b"", b"a")))

  // --- F64 helpers ---
  const nan = 0.0 / 0.0
  const pinf = 1.0 / 0.0
  const ninf = -1.0 / 0.0
  const nzero = -0.0
  const pzero = 0.0
  print("is_nan=" +
    show_bool(f64_is_nan(nan)) + "," +
    show_bool(f64_is_nan(0.0)) + "," +
    show_bool(f64_is_nan(pinf)) + "," +
    show_bool(f64_is_nan(ninf)))
  print("is_finite=" +
    show_bool(f64_is_finite(0.0)) + "," +
    show_bool(f64_is_finite(-42.5)) + "," +
    show_bool(f64_is_finite(nan)) + "," +
    show_bool(f64_is_finite(pinf)) + "," +
    show_bool(f64_is_finite(ninf)))
  print("min_basic=" +
    text_of_f64(f64_min(2.0, 5.0)) + "," +
    text_of_f64(f64_min(5.0, -3.0)) + "," +
    show_bool(f64_is_nan(f64_min(nan, 1.0))) + "," +
    show_bool(f64_is_nan(f64_min(1.0, nan))) + "," +
    show_bool(1.0 / f64_min(nzero, pzero) < 0.0) + "," +
    show_bool(1.0 / f64_min(pzero, nzero) < 0.0))
  print("max_basic=" +
    text_of_f64(f64_max(2.0, 5.0)) + "," +
    text_of_f64(f64_max(5.0, -3.0)) + "," +
    show_bool(f64_is_nan(f64_max(nan, 1.0))) + "," +
    show_bool(f64_is_nan(f64_max(1.0, nan))) + "," +
    show_bool(1.0 / f64_max(nzero, pzero) > 0.0) + "," +
    show_bool(1.0 / f64_max(pzero, nzero) > 0.0))

  const pi = 3.141592653589793
  print("atan2=" +
    show_bool(approx(f64_atan2(0.0, 1.0), 0.0)) + "," +
    show_bool(approx(f64_atan2(1.0, 1.0), pi / 4.0)) + "," +
    show_bool(approx(f64_atan2(1.0, 0.0), pi / 2.0)) + "," +
    show_bool(approx(f64_atan2(1.0, -1.0), 3.0 * pi / 4.0)) + "," +
    show_bool(approx(f64_atan2(0.0, -1.0), pi)) + "," +
    show_bool(approx(f64_atan2(-1.0, -1.0), -3.0 * pi / 4.0)) + "," +
    show_bool(approx(f64_atan2(-1.0, 0.0), -pi / 2.0)) + "," +
    show_bool(approx(f64_atan2(-1.0, 1.0), -pi / 4.0)))
}
"#;

const EXPECTED_PURE_OUTPUT: &str = "\
b64_0=
b64_1=Zg==
b64_2=Zm8=
b64_3=Zm9v
b64_4=Zm9vYg==
b64_5=Zm9vYmE=
b64_6=Zm9vYmFy
b64_bin=+//+
b64d_0=Some()
b64d_1=Some(66)
b64d_2=Some(666f)
b64d_3=Some(666f6f)
b64d_4=Some(666f6f62)
b64d_5=Some(666f6f6261)
b64d_6=Some(666f6f626172)
b64d_bin=Some(fbfffe)
b64_bad=true
b64u_0=
b64u_1=Zg
b64u_2=Zm8
b64u_3=Zm9v
b64u_4=Zm9vYg
b64u_5=Zm9vYmE
b64u_6=Zm9vYmFy
b64u_bin=-__-
b64ud_0=Some()
b64ud_1=Some(66)
b64ud_1p=Some(66)
b64ud_2=Some(666f)
b64ud_2p=Some(666f)
b64ud_3=Some(666f6f)
b64ud_bin=Some(fbfffe)
b64ud_fb=Some(fb)
b64ud_fbp=Some(fb)
b64u_bad=true
b64_rt256=true,true
sha256_empty=e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
sha256_abc=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
sha256_56=248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1
sha256_112=cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1
hmac_1=b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7
hmac_2=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843
hmac_3=773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe
hmac_4=82558a389a443c0ea4cc819899f2083a85f0faa3e578f8077a2e3ff46729665b
hmac_6=60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54
hmac_7=9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2
ct_eq=true,true,false,false,false,false
is_nan=true,false,false,false
is_finite=true,true,false,false,false
min_basic=2.0,-3.0,true,true,true,true
max_basic=5.0,5.0,true,true,true,true
atan2=true,true,true,true,true,true,true,true
";

#[test]
fn pure_builtins_match_vectors_across_all_modes() {
    let out = run_all_modes(PURE_SUITE_SRC).expect("pure builtins suite succeeded");
    assert_eq!(out, EXPECTED_PURE_OUTPUT);
}

#[test]
fn pure_builtins_match_in_aot_c() {
    let dir = TestDir::new("std-builtins-aot-c");
    let src = dir.join("pure.rift");
    std::fs::write(&src, PURE_SUITE_SRC).unwrap();

    let bin = dir.join(format!("pure_bin{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run = Command::new(&bin).output().unwrap();
    assert!(
        run.status.success(),
        "aot-c binary failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
        EXPECTED_PURE_OUTPUT
    );
}

#[test]
fn random_bytes_live_bounds_and_record_replay() {
    let src = r#"module t

function main() -> Unit
effects { io, random }
{
  const z = random_bytes(0)
  const a = random_bytes(32)
  const b = random_bytes(32)
  print("len=" + text_of_int(bytes_length(z)) + "," + text_of_int(bytes_length(a)) + "," + text_of_int(bytes_length(b)))
  print("diff=" + (if bytes_eq_const(a, b) { "same" } else { "diff" }))
  print("hex=" + hex_of_bytes(a))
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    let entry = ws.lookup("t", "main").unwrap();

    // Live run in every mode + record/replay parity
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut live_out = Vec::new();
        let mut host = LiveHost::new(&mut live_out, true);
        let limits = Limits {
            max_steps: Some(1_000_000),
            native,
            tasks: 1,
        };
        vm::run(&ws, entry, Vec::new(), &mut host, limits)
            .unwrap_or_else(|e| panic!("live run failed in {native:?}: {}", e.message));
        let trace = Trace {
            waiting: false,
            stopped: None,
            returned: None,
            entry: "t.main".into(),
            program: ws.program_hash(),
            entries: host.recorded.take().expect("recorded trace entries"),
        };
        drop(host);
        let live_text = String::from_utf8(live_out).unwrap();
        let lines: Vec<&str> = live_text.lines().collect();
        assert_eq!(lines[0], "len=0,32,32", "{native:?}");
        assert_eq!(lines[1], "diff=diff", "{native:?}");
        assert_eq!(lines[2].len(), "hex=".len() + 64, "{native:?}");

        let serialized = write_trace(&trace);
        assert!(
            serialized.contains("\"effect\":\"random_bytes\",\"args\":[32],\"result\":{\"bytes\":"),
            "trace missing expected random_bytes entry: {serialized}"
        );
        let parsed = read_trace(&serialized).unwrap();
        for replay_native in [Native::Off, Native::Tir, Native::Typed] {
            let mut replay_out = Vec::new();
            let mut replay = ReplayHost::new(&mut replay_out, parsed.clone());
            vm::run(
                &ws,
                entry,
                Vec::new(),
                &mut replay,
                Limits {
                    max_steps: Some(1_000_000),
                    native: replay_native,
                    tasks: 1,
                },
            )
            .unwrap_or_else(|e| panic!("replay failed in {replay_native:?}: {}", e.message));
            assert_eq!(
                String::from_utf8(replay_out).unwrap(),
                live_text,
                "replay output mismatch ({native:?} -> {replay_native:?})"
            );
        }
    }

    // Stops on negative and > 1 MiB counts across all modes
    for (bad, expected) in [
        (
            -1,
            "`random_bytes` needs a count from 0 to 1048576, but got -1",
        ),
        (
            1_048_577,
            "`random_bytes` needs a count from 0 to 1048576, but got 1048577",
        ),
    ] {
        let stop_src = format!(
            "module t\nfunction main() -> Unit\neffects {{ random }}\n{{\n  const _ = random_bytes({bad})\n}}\n"
        );
        let err = run_all_modes(&stop_src).expect_err("expected random_bytes stop");
        assert_eq!(err, expected);
    }
}

#[test]
fn random_bytes_in_aot_c() {
    let dir = TestDir::new("random-bytes-aot-c");
    let src = dir.join("rand.rift");
    std::fs::write(
        &src,
        r#"module t

function main() -> Unit
effects { io, random }
{
  const z = random_bytes(0)
  const a = random_bytes(32)
  const b = random_bytes(32)
  const ok = bytes_length(z) == 0 && bytes_length(a) == 32 && bytes_length(b) == 32 && !bytes_eq_const(a, b)
  print(if ok { "ok" } else { "fail" })
}
"#,
    )
    .unwrap();
    let bin = dir.join(format!("rand_bin{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&bin).output().unwrap();
    assert!(run.status.success());
    assert_eq!(
        String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
        "ok\n"
    );

    // Out-of-range count must trap in AOT-C too
    let bad_src = dir.join("rand_bad.rift");
    std::fs::write(
        &bad_src,
        "module t\nfunction main() -> Unit\neffects { random }\n{\n  const _ = random_bytes(1048577)\n}\n",
    )
    .unwrap();
    let bad_bin = dir.join(format!("rand_bad_bin{}", std::env::consts::EXE_SUFFIX));
    let build_bad = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            bad_src.to_str().unwrap(),
            "-o",
            bad_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(build_bad.status.success());
    let run_bad = Command::new(&bad_bin).output().unwrap();
    assert!(!run_bad.status.success());
    let stderr = String::from_utf8_lossy(&run_bad.stderr);
    assert!(
        stderr.contains("random_bytes") && stderr.contains("1048577"),
        "unexpected stderr: {stderr}"
    );
}

#[test]
fn static_prover_knows_all_new_builtins() {
    let src = r#"module t

function all_pure(b: Bytes, s: Text, x: F64, y: F64) -> Bool {
  const e1 = base64_encode(b)
  const d1 = base64_decode(s)
  const e2 = base64url_encode(b)
  const d2 = base64url_decode(s)
  const h = sha256(b)
  const m = hmac_sha256(b, h)
  const eq = bytes_eq_const(h, m)
  const n1 = f64_is_nan(x)
  const n2 = f64_is_finite(y)
  const lo = f64_min(x, y)
  const hi = f64_max(x, y)
  const ang = f64_atan2(lo, hi)
  const _ = e1 + e2
  const _ = d1
  const _ = d2
  return eq && !n1 && n2 && f64_is_finite(ang)
}

function rand_proved() -> Bytes
effects { random }
{
  const _ = random_bytes(0)
  const _ = random_bytes(1048576)
  return random_bytes(32)
}

function rand_open(n: I64) -> Bytes
effects { random }
{
  return random_bytes(n)
}

function rand_fails() -> Bytes
effects { random }
{
  return random_bytes(-1)
}
"#;
    let ws = workspace(&[("t.rift", src)]);

    let pure_id = ws.lookup("t", "all_pure").unwrap();
    let pure_sites = stops::analyse(&ws, pure_id).expect("all_pure analysed");
    assert!(
        pure_sites.is_empty(),
        "pure builtins should produce zero stop sites, got: {pure_sites:#?}"
    );

    let proved_id = ws.lookup("t", "rand_proved").unwrap();
    let proved_sites = stops::analyse(&ws, proved_id).expect("rand_proved analysed");
    assert_eq!(proved_sites.len(), 3);
    assert!(
        proved_sites.iter().all(|s| s.verdict == Verdict::Proved),
        "expected all three random_bytes calls proved, got: {proved_sites:#?}"
    );

    let open_id = ws.lookup("t", "rand_open").unwrap();
    let open_sites = stops::analyse(&ws, open_id).expect("rand_open analysed");
    assert_eq!(open_sites.len(), 1);
    assert!(
        matches!(open_sites[0].verdict, Verdict::Open(_)),
        "expected Open verdict, got: {:?}",
        open_sites[0].verdict
    );

    let fails_id = ws.lookup("t", "rand_fails").unwrap();
    let fails_sites = stops::analyse(&ws, fails_id).expect("rand_fails analysed");
    let rb_fail = fails_sites
        .iter()
        .find(|s| s.what == "random_bytes")
        .expect("random_bytes site in rand_fails");
    assert_eq!(rb_fail.verdict, Verdict::Fails);
}

#[test]
fn wasm_emits_f64_helpers_and_bytes_eq_const() {
    let dir = TestDir::new("std-builtins-wasm");
    let src = dir.join("w.rift");
    std::fs::write(
        &src,
        r#"module t

function check_f64(a: F64, b: F64) -> F64 {
  if f64_is_nan(a) || !f64_is_finite(b) {
    return f64_min(a, b)
  }
  return f64_max(a, b)
}

function main() -> Unit
effects { io }
{
  const r = check_f64(2.0, 5.0)
  const a = bytes_push(bytes_empty(), 97)
  const b = bytes_push(bytes_empty(), 97)
  const eq = bytes_eq_const(a, b)
  print(text_of_f64(r) + "," + (if eq { "true" } else { "false" }))
}
"#,
    )
    .unwrap();
    let out_wasm = dir.join("w.wasm");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            src.to_str().unwrap(),
            "-o",
            out_wasm.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "wasm build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let wasm_bytes = std::fs::read(&out_wasm).unwrap();
    assert!(wasm_bytes.starts_with(b"\0asm"));
}

#[test]
fn wasm_emits_and_runs_atan2_and_bytes_conversions() {
    let dir = TestDir::new("std-builtins-wasm-geom");
    let src = dir.join("geom.rift");
    std::fs::write(
        &src,
        r#"module geom

function atan2_check(y: F64, x: F64) -> F64 {
  return f64_atan2(y, x)
}

function text_roundtrip_len(s: Text) -> I64 {
  const b = bytes_of_text(s)
  const xs = list_of_bytes(b)
  const b2 = bytes_of_list(xs)
  return if bytes_eq_const(b, b2) { bytes_length(b2) } else { -1 }
}

function main() -> I64 {
  const _a = atan2_check(1.0, 1.0)
  return text_roundtrip_len("rift-3d")
}
"#,
    )
    .unwrap();
    let out_wasm = dir.join("geom.wasm");
    let build = common::bounded("rift build --wasm geom", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--wasm",
                "--js",
                src.to_str().unwrap(),
                "-o",
                out_wasm.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "wasm build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let wasm_bytes = std::fs::read(&out_wasm).unwrap();
    assert!(wasm_bytes.starts_with(b"\0asm"));
    let out_mjs = dir.join("geom.mjs");
    assert!(out_mjs.exists());

    // Execute the compiled WASM module in node (when available) to verify IEEE-754 parity.
    if let Ok(node_ok) = common::bounded("node --version", || {
        Command::new("node").arg("--version").output()
    }) && node_ok.status.success()
    {
        let runner = dir.join("run.mjs");
        std::fs::write(
            &runner,
            r#"import { readFile } from "node:fs/promises";
import { instantiate } from "./geom.mjs";
const w = await instantiate(await readFile("./geom.wasm"));
const cases = [
  [0, 1], [-0.0, 1], [1, 1], [1, 0], [1, -1], [0, -1], [-1, -1], [-1, 0], [-1, 1],
  [0.3, -0.4], [-3.7, 2.1], [1e-9, -1.0], [Infinity, 1], [Infinity, Infinity],
  [-Infinity, -Infinity], [1, -Infinity], [-0.0, -0.0],
];
for (const [y, x] of cases) {
  const got = w.atan2_check(y, x);
  const exp = Math.atan2(y, x);
  if (!Number.isFinite(got) || Math.abs(got - exp) > 1e-12) {
    throw new Error(`atan2(${y}, ${x}): got ${got}, expected ${exp}`);
  }
  if (exp === 0 && !Object.is(got, exp)) {
    throw new Error(`atan2(${y}, ${x}): sign of zero mismatch, got ${got}`);
  }
}
if (!Number.isNaN(w.atan2_check(NaN, 1))) throw new Error("expected NaN");
if (w.text_roundtrip_len("hello, rift!") !== 12n) throw new Error("roundtrip failed");
if (w.text_roundtrip_len("") !== 0n) throw new Error("empty roundtrip failed");
console.log("WASM_GEOM_OK");
"#,
        )
        .unwrap();
        let run = common::bounded("node wasm geom execution", || {
            Command::new("node")
                .arg(&runner)
                .current_dir(&dir)
                .output()
                .unwrap()
        });
        assert!(
            run.status.success(),
            "node wasm execution failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "WASM_GEOM_OK");
    }
}

#[test]
fn cli_respects_env_mode_and_audit_proofs() {
    let dir = TestDir::new("std-builtins-cli");
    let src = dir.join("pure.rift");
    std::fs::write(&src, PURE_SUITE_SRC).unwrap();

    let run = Command::new(rift_bin())
        .args(["run", src.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "rift run failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
        EXPECTED_PURE_OUTPUT
    );
}

fn check_wasm_exports(name: &str, source: &str, assertions: &str) {
    let dir = TestDir::new(name);
    let src = dir.join("test.rift");
    std::fs::write(&src, source).unwrap();
    let build = common::bounded("build wasm exports", || {
        Command::new(rift_bin())
            .args(["build", "--wasm", "--js"])
            .arg(&src)
            .arg("-o")
            .arg(dir.join("test.wasm"))
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    if !Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return;
    }
    let runner = dir.join("run.mjs");
    let setup = r#"import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { instantiate } from "./test.mjs";
const w = await instantiate(await readFile("./test.wasm"));
"#;
    std::fs::write(&runner, format!("{setup}{assertions}")).unwrap();
    let output = common::bounded("check wasm exports", || {
        Command::new("node")
            .arg(&runner)
            .current_dir(&dir)
            .output()
            .unwrap()
    });
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn wasm_checked_integers_match_exact_arithmetic_and_parse_toml() {
    check_wasm_exports(
        "wasm-checked-integers",
        r#"module integers
import std_toml

function add(a: I64, b: I64) -> Option<I64> { return int_add_checked(a, b) }
function sub(a: I64, b: I64) -> Option<I64> { return int_sub_checked(a, b) }
function mul(a: I64, b: I64) -> Option<I64> { return int_mul_checked(a, b) }
function div(a: I64, b: I64) -> Option<I64> { return int_div_checked(a, b) }
function rem(a: I64, b: I64) -> Option<I64> { return int_rem_checked(a, b) }
function decimal(s: Text) -> Option<I64> { return int_of_text(s) }
function raw(b: Bytes) -> Option<I64> { return int_of_bytes(b) }
function product(a: I64, b: I64) -> I64 { return a * b }
function read_config(s: Text) -> Option<I64> {
  return match std_toml.parse(s) {
    Ok(root) => std_toml.get_int(root, "value")
    Err(_) => None
  }
}
"#,
        r#"const min = -(1n << 63n);
const max = ~min;
const checked = n => n < min || n > max ? null : n;
const values = [min, min + 1n, -3037000500n, -7n, -2n, -1n, 0n, 1n, 2n, 7n,
                3037000499n, 3037000500n, max - 1n, max];
for (const a of values) {
  for (const b of values) {
    assert.equal(w.add(a, b), checked(a + b));
    assert.equal(w.sub(a, b), checked(a - b));
    assert.equal(w.mul(a, b), checked(a * b));
    const invalid = b === 0n || (a === min && b === -1n);
    assert.equal(w.div(a, b), invalid ? null : a / b);
    assert.equal(w.rem(a, b), invalid ? null : a % b);
    if (checked(a * b) === null) assert.throws(() => w.product(a, b), WebAssembly.RuntimeError);
    else assert.equal(w.product(a, b), a * b);
  }
}
const bytes = new TextEncoder();
for (const s of ["", "-", "+", " 1", "1 ", "-0", "+0002", "-010", "1_2", "+-1",
                 "1.0", "９", "1\x00", "0".repeat(1000) + "7", String(min), String(max),
                 String(min - 1n), String(max + 1n), "9".repeat(200)]) {
  const n = /^[+-]?[0-9]+$/.test(s) ? checked(BigInt(s)) : null;
  assert.equal(w.decimal(s), n);
  assert.equal(w.raw(bytes.encode(s)), s.startsWith("+") ? null : n);
}
assert.equal(w.raw(new Uint8Array([0xff])), null);
assert.equal(w.read_config("value = 0x7fff_ffff_ffff_ffff"), max);
assert.equal(w.read_config("value = 0x8000_0000_0000_0000"), null);
assert.equal(w.read_config("value = -9223372036854775808"), min);
assert.equal(w.read_config('# note\r\nvalue = +9_223_372_036_854_775_807 # max'), max);
assert.equal(w.read_config("value = -9_223_372_036_854_775_809"), null);
assert.equal(w.read_config("value = 9223372036854775808"), null);
assert.equal(w.read_config("value = 1 # invalid\x00"), null);
assert.equal(w.read_config("a = [1,\r2]\nvalue = 3"), null);
"#,
    );
}

#[test]
fn wasm_list_edits_keep_aliases_and_run_regex_replacements() {
    use std::fmt::Write;
    let mut src = String::from("module edits\nimport std_regex\n");
    for ty in ["I64", "U64", "I32", "U32", "U8", "Bool", "F64", "Text"] {
        let suffix = ty.to_ascii_lowercase();
        writeln!(
            src,
            r#"
function insert_{suffix}(xs: List<{ty}>, i: I64, v: {ty}) -> List<{ty}> {{
  return list_insert<{ty}>(xs, i, v)
}}
function remove_{suffix}(xs: List<{ty}>, i: I64) -> List<{ty}> {{
  return list_remove<{ty}>(xs, i)
}}"#
        )
        .unwrap();
    }
    src.push_str(
        r#"
function aliases(items: List<Text>) -> List<List<Text>> {
  const inserted = list_insert<Text>(items, 1, "middle")
  const removed = list_remove<Text>(inserted, 0)
  return [items, inserted, removed]
}

function replace(input: Text) -> Result<Text, Text> {
  const re = std_regex.compile("([a-z]+)=([0-9]+)")?
  return Ok(std_regex.replace_all(re, input, "$2:$1"))
}
"#,
    );
    check_wasm_exports(
        "wasm-list-edits",
        &src,
        r#"
const cases = {
  i64: [1n, -3n, 4294967296n], u64: [2n, 3n, 1n << 63n],
  i32: [1, 2, -10], u32: [10, 4294967295, 3], u8: [0, 255, 128],
  bool: [false, true], f64: [0.1, -0.25, 5], text: ["ab", "δ", "🤖", ""]
};
for (const [type, values] of Object.entries(cases)) {
  const insert = w["insert_" + type];
  const remove = w["remove_" + type];
  for (const n of [0, 1, 2, 7, 8, 9, 31]) {
    const xs = Array.from({length: n}, (_, i) => values[i % values.length]);
    for (let i = 0; i <= n; i++) {
      const expected = xs.slice();
      expected.splice(i, 0, values[1]);
      assert.deepEqual(insert(xs, BigInt(i), values[1]), expected);
      if (i < n) {
        expected.splice(i, 2);
        assert.deepEqual(remove(xs, BigInt(i)), expected);
      }
    }
    assert.throws(() => remove(xs, BigInt(n)), WebAssembly.RuntimeError);
  }
  for (const i of [-1n, 42n, 1n << 40n]) {
    assert.throws(() => insert(values, i, values[0]), WebAssembly.RuntimeError);
    assert.throws(() => remove(values, i), WebAssembly.RuntimeError);
  }
}
assert.deepEqual(w.aliases(["left", "right"]),
                 [["left", "right"], ["left", "middle", "right"], ["middle", "right"]]);
assert.deepEqual(w.replace("a=1 b=28 c=441"), {ok: true, value: "1:a 28:b 441:c"});
"#,
    );
}
