//! `Bytes` (plan 086): every function of the prelude, every run-time error, `b[i]`,
//! equality, order, map keys, `Bytes` in records, lists, channels, and tasks, in the
//! `off`, `tir`, and `typed` modes; growth in place, counted in bytes allocated; the trace
//! form of a `Bytes`, which keeps every byte; and the three file effects.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::TestDir;
use common::codes;
use common::modes::*;
use common::owned::run_with;
use rift::host::{
    LiveHost, ReplayHost, Trace, decode_value, encode_value, read_trace, write_trace,
};
use rift::json::parse;
use rift::store::Workspace;
use rift::value::{Bytes, Value};
use rift::vm::Native;

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// Runs `t.name` with `args` in every mode on one thread, checks that the runs agree, and
/// returns the outcome.
fn agree(ws: &Workspace, name: &str, args: &[Value]) -> Outcome {
    let entry = ws
        .lookup("t", name)
        .unwrap_or_else(|| panic!("no t.{name}"));
    let (off, _) = run_entry(ws, entry, args.to_vec(), Native::Off, None);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, entry, args.to_vec(), mode, None);
        assert_eq!(off, o, "{mode:?} differs from off: t.{name}");
        assert!(stats.entry_typed, "{mode:?} did not run typed: t.{name}");
    }
    off
}

/// What `t.main` prints in every mode, after checking that the modes agree and that the
/// run ended without an error.
fn prints(src: &str) -> String {
    let ws = workspace(&[("t.rift", src)]);
    let o = agree(&ws, "main", &[]);
    assert!(o.result.is_ok(), "{:?}", o.result);
    o.output
}

/// The message `t.main` stops with in every mode.
fn stops_with(src: &str) -> String {
    let ws = workspace(&[("t.rift", src)]);
    match agree(&ws, "main", &[]).result {
        Err(f) => f.message,
        Ok(v) => panic!("the program ended with {v}"),
    }
}

fn main_of(body: &str) -> String {
    format!(
        "module t\n\nfunction show(b: Bytes) -> Text {{\n  return hex_of_bytes(b)\n}}\n\nfunction yes(b: Bool) -> Text {{\n  return if b {{ \"yes\" }} else {{ \"no\" }}\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n"
    )
}

#[test]
fn float32_bytes_preserve_sign_round_ties_and_reject_partial_values() {
    assert_eq!(
        prints(include_str!("common/f32_bytes.rift")),
        "0000803f000020c00000804b\n00000080010000000000807f0000c07f\n"
    );
}

#[test]
fn every_bytes_function_gives_the_same_result_in_every_mode() {
    let body = r#"  const e = bytes_empty()
  print(text_of_int(bytes_length(e)) + " " + show(e))
  var b = bytes_of_text("GET é")
  print(show(b) + " " + text_of_int(bytes_length(b)))
  b = bytes_push(b, 0)
  b = bytes_push(b, 255)
  print(show(b))
  const c = bytes_concat(b, bytes_of_text("!"))
  print(show(c) + " " + show(b))
  print(show(bytes_slice(c, 1, 3)) + " " + show(bytes_slice(c, 3, 3)))
  print(show(bytes_set(c, 0, 71)) + " " + show(c))
  for from in [0, 1, 4, 9] {
    match bytes_find(c, bytes_of_text("E"), from) {
      Some(i) => print("found " + text_of_int(i))
      None => print("none")
    }
  }
  match bytes_find(c, bytes_empty(), 9) {
    Some(i) => print("empty at " + text_of_int(i))
    None => print("no empty")
  }
  print(yes(bytes_starts_with(c, bytes_of_text("GET"))) + yes(bytes_starts_with(c, bytes_of_text("GEX"))) + yes(bytes_starts_with(c, e)))
  match text_of_bytes(bytes_of_text("ok é")) {
    Some(t) => print(t)
    None => print("not utf-8")
  }
  match text_of_bytes(c) {
    Some(t) => print(t)
    None => print("not utf-8")
  }
  print(text_of_bytes_lossy(c))
  const l = list_of_bytes(bytes_slice(c, 5, 9))
  print(text_of_int(list_length<U8>(l)) + " " + text_of_int(int_of_u8(l[2])))
  print(show(bytes_of_list(l)) + " " + show(bytes_of_list([1, 2, 254])))
  for h in ["", "00ff7A", "0g", "abc", "ABCDEF"] {
    match bytes_of_hex(h) {
      Some(x) => print("hex " + show(x))
      None => print("not hex")
    }
  }
  const n = bytes_of_hex("0102030405060708090a")?
  print(text_of_int(bytes_u16_le(n, 0)) + " " + text_of_int(bytes_u16_be(n, 8)))
  print(text_of_int(int_of_u32(bytes_u32_le(n, 1))) + " " + text_of_int(int_of_u32(bytes_u32_be(n, 6))))
  print(text_of_int(int_bits(bytes_u64_le(n, 2))) + " " + text_of_int(int_bits(bytes_u64_be(n, 0))))
  const ff = bytes_of_hex("ffffffffffffffff")?
  print(text_of_int(int_bits(bytes_u64_be(ff, 0))) + " " + text_of_int(int_of_u32(bytes_u32_le(ff, 4))))
  var w = bytes_empty()
  w = bytes_push_u16_le(w, 258)
  w = bytes_push_u16_be(w, 65535)
  w = bytes_push_u32_le(w, 3735928559)
  w = bytes_push_u32_be(w, 1)
  w = bytes_push_u64_le(w, 18446744073709551615)
  w = bytes_push_u64_be(w, 81985529216486895)
  print(show(w))"#;
    let src = main_of(body).replace(
        "function main() -> Unit\neffects { io }",
        "function main() -> Option<Unit>\neffects { io }",
    );
    let src = src.trim_end().strip_suffix('}').unwrap().to_string() + "  return Some(())\n}\n";
    let out = prints(&src);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        [
            "0 ",
            "47455420c3a9 6",
            "47455420c3a900ff",
            "47455420c3a900ff21 47455420c3a900ff",
            "4554 ",
            "47455420c3a900ff21 47455420c3a900ff21",
            "found 1",
            "found 1",
            "none",
            "none",
            "empty at 9",
            "yesnoyes",
            "ok é",
            "not utf-8",
            "GET é\u{0}\u{fffd}!",
            "4 255",
            "a900ff21 0102fe",
            "hex ",
            "hex 00ff7a",
            "not hex",
            "not hex",
            "hex abcdef",
            "513 2314",
            "84148994 117967114",
            "723118041428460547 72623859790382856",
            "-1 4294967295",
            "0201ffffefbeadde00000001ffffffffffffffff0123456789abcdef",
        ]
    );
}

#[test]
fn bytes_compare_order_and_key_maps_by_their_contents() {
    let body = r#"  const a = bytes_of_text("ab")
  const b = bytes_push(bytes_of_text("a"), 98)
  const c = bytes_of_text("abc")
  const z = bytes_push(bytes_empty(), 255)
  print(yes(a == b) + yes(a != c) + yes(a < c) + yes(c < z) + yes(bytes_empty() < a) + yes(z > c) + yes(a <= b) + yes(c >= a))
  var m = map_empty<Bytes, I64>()
  m = map_set<Bytes, I64>(m, a, 1)
  m = map_set<Bytes, I64>(m, b, 2)
  m = map_set<Bytes, I64>(m, z, 3)
  m = map_set<Bytes, I64>(m, bytes_empty(), 4)
  print(text_of_int(map_size<Bytes, I64>(m)) + " " + text_of_int(map_get_or<Bytes, I64>(m, bytes_of_text("ab"), 0)))
  for k in map_keys<Bytes, I64>(m) {
    print(show(k))
  }
  const sorted = list_sort<Bytes>([z, c, a, bytes_empty()])
  for s in sorted {
    print("sorted " + show(s))
  }
  print(yes(list_contains<Bytes>(sorted, b)))"#;
    let out = prints(&main_of(body));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        [
            "yesyesyesyesyesyesyesyes",
            "3 2",
            "6162",
            "ff",
            "",
            "sorted ",
            "sorted 6162",
            "sorted 616263",
            "sorted ff",
            "yes",
        ]
    );
}

#[test]
fn bytes_live_in_records_lists_options_tasks_and_channels() {
    let src = r#"module t

type Packet = record {
  kind: U8
  body: Bytes
}

function checksum(b: Bytes) -> U32 {
  var s: U32 = 0
  var i = 0
  while i < bytes_length(b) {
    s = u32_add_wrapping(u32_mul_wrapping(s, 31), u32_wrap(int_of_u8(b[i])))
    i = i + 1
  }
  return s
}

function make(n: I64) -> Bytes {
  var b = bytes_empty()
  for i in list_range(0, n) {
    b = bytes_push(b, u8_wrap(i * 7))
  }
  return b
}

function feed(c: Channel<Bytes>, n: I64) -> I64 {
  for i in list_range(0, n) {
    send<Bytes>(c, make(i))
  }
  close<Bytes>(c)
  return n
}

function main() -> Unit
effects { io }
{
  const p = Packet { kind: 2, body: bytes_of_text("hi") }
  const q = Packet { ..p, body: bytes_push(p.body, 33) }
  print(hex_of_bytes(p.body) + " " + hex_of_bytes(q.body) + " " + text_of_int(int_of_u8(q.body[2])))
  const parts: List<Bytes> = [make(3), bytes_empty(), make(5)]
  var total = bytes_empty()
  for x in parts {
    total = bytes_concat(total, x)
  }
  print(hex_of_bytes(total))
  const o: Option<Bytes> = Some(total)
  match o {
    Some(b) => print(text_of_int(bytes_length(b)))
    None => print("none")
  }
  const t = spawn make(300)
  const u = spawn make(4)
  print(text_of_int(int_of_u32(checksum(wait<Bytes>(t)))) + " " + hex_of_bytes(wait<Bytes>(u)))
  const c = channel<Bytes>(2)
  const f = spawn feed(c, 6)
  var got = 0
  var going = true
  while going {
    match receive<Bytes>(c) {
      Some(b) => {
        got = got + bytes_length(b)
      }
      None => {
        going = false
      }
    }
  }
  print(text_of_int(got) + " " + text_of_int(wait<I64>(f)))
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    let one = agree(&ws, "main", &[]);
    assert!(one.result.is_ok(), "{:?}", one.result);
    let lines: Vec<&str> = one.output.lines().collect();
    assert_eq!(lines[0], "6869 686921 33");
    assert_eq!(lines[1], "00070e00070e151c");
    assert_eq!(lines[2], "8");
    assert!(lines[3].ends_with(" 00070e15"), "{}", lines[3]);
    assert_eq!(lines[4], "15 6");
    let entry = ws.lookup("t", "main").unwrap();
    for mode in MODES {
        agree_on_threads(&ws, entry, mode, None, &one, "bytes in tasks and channels");
    }
}

#[test]
fn a_bytes_another_name_holds_does_not_change_when_one_changes() {
    let body = r#"  const a = bytes_of_text("abc")
  var b = a
  b = bytes_push(b, 100)
  b = bytes_set(b, 0, 65)
  var c = b
  c = bytes_concat(c, c)
  print(show(a) + " " + show(b) + " " + show(c))
  const keep = [a, b]
  var d = keep[1]
  d = bytes_push_u32_be(d, 7)
  print(show(keep[1]) + " " + show(d))"#;
    let out = prints(&main_of(body));
    assert_eq!(
        out,
        "616263 41626364 4162636441626364\n41626364 4162636400000007\n"
    );
}

#[test]
fn every_run_time_error_of_bytes_stops_with_the_same_message_in_every_mode() {
    let cases = [
        (
            "const b = bytes_of_text(\"ab\")\n  const _ = b[2]",
            "index 2 is outside the bytes (length 2)",
        ),
        (
            "const b = bytes_of_text(\"ab\")\n  const _ = b[-1]",
            "index -1 is outside the bytes (length 2)",
        ),
        (
            "const b = bytes_empty()\n  const _ = b[0]",
            "index 0 is outside the bytes (length 0)",
        ),
        (
            "const _ = bytes_slice(bytes_of_text(\"ab\"), 1, 3)",
            "bytes_slice from 1 to 3 is outside the bytes (length 2)",
        ),
        (
            "const _ = bytes_slice(bytes_of_text(\"ab\"), 2, 1)",
            "bytes_slice from 2 to 1 is outside the bytes (length 2)",
        ),
        (
            "const _ = bytes_slice(bytes_of_text(\"ab\"), -1, 1)",
            "bytes_slice from -1 to 1 is outside the bytes (length 2)",
        ),
        (
            "const _ = bytes_set(bytes_of_text(\"ab\"), 2, 0)",
            "index 2 is outside the bytes (length 2)",
        ),
        (
            "const _ = bytes_set(bytes_empty(), -1, 0)",
            "index -1 is outside the bytes (length 0)",
        ),
        (
            "const _ = bytes_find(bytes_of_text(\"ab\"), bytes_empty(), 3)",
            "bytes_find from 3 is outside the bytes (length 2)",
        ),
        (
            "const _ = bytes_find(bytes_of_text(\"ab\"), bytes_empty(), -1)",
            "bytes_find from -1 is outside the bytes (length 2)",
        ),
        (
            "const _ = bytes_u16_le(bytes_of_text(\"ab\"), 1)",
            "bytes_u16_le at 1 reads 2 bytes outside the bytes (length 2)",
        ),
        (
            "const _ = bytes_u16_be(bytes_of_text(\"ab\"), -1)",
            "bytes_u16_be at -1 reads 2 bytes outside the bytes (length 2)",
        ),
        (
            "const _ = bytes_u32_le(bytes_of_text(\"abcd\"), 1)",
            "bytes_u32_le at 1 reads 4 bytes outside the bytes (length 4)",
        ),
        (
            "const _ = bytes_u32_be(bytes_empty(), 0)",
            "bytes_u32_be at 0 reads 4 bytes outside the bytes (length 0)",
        ),
        (
            "const _ = bytes_u64_le(bytes_of_text(\"abcdefg\"), 0)",
            "bytes_u64_le at 0 reads 8 bytes outside the bytes (length 7)",
        ),
        (
            "const _ = bytes_u64_be(bytes_of_text(\"abcdefgh\"), 9223372036854775807)",
            "bytes_u64_be at 9223372036854775807 reads 8 bytes outside the bytes (length 8)",
        ),
        (
            "const _ = bytes_push_u16_le(bytes_empty(), 65536)",
            "bytes_push_u16_le of 65536, which is outside 0 to 65535",
        ),
        (
            "const _ = bytes_push_u16_be(bytes_empty(), -1)",
            "bytes_push_u16_be of -1, which is outside 0 to 65535",
        ),
    ];
    for (body, message) in cases {
        let src = format!("module t\n\nfunction main() -> Unit {{\n  {body}\n}}\n");
        assert_eq!(stops_with(&src), message, "{body}");
    }
}

#[test]
fn a_failed_byte_read_reports_the_frames_of_its_callers_in_every_mode() {
    let src = program(
        "function at(b: Bytes, i: I64) -> U8 {\n  return b[i]\n}\n\nfunction main() -> U8 {\n  const b = bytes_of_text(\"xyz\")\n  return at(b, 3)\n}\n",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let f = agree(&ws, "main", &[]).result.expect_err("the read stops");
    assert_eq!(f.message, "index 3 is outside the bytes (length 3)");
    let names: Vec<&str> = f.frames.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["t.at", "t.main"]);
    assert_eq!(f.frames[0].1, Some((4, 10)));
}

#[test]
fn every_byte_index_agrees_with_the_bytes_in_every_mode() {
    let src = program("function at(b: Bytes, i: I64) -> U8 {\n  return b[i]\n}\n");
    let ws = workspace(&[("t.rift", &src)]);
    let all: Vec<u8> = (0..=255).collect();
    let b = Value::Bytes(Bytes::from_slice(&all));
    for i in [-2i64, -1, 0, 1, 127, 128, 254, 255, 256, i64::MIN, i64::MAX] {
        let o = agree(&ws, "at", &[b.clone(), Value::Int(i)]);
        match all.get(usize::try_from(i).unwrap_or(usize::MAX)) {
            Some(&x) => assert_eq!(o.result, Ok(format!("Int({x})"))),
            None => assert!(o.result.is_err(), "{i}"),
        }
    }
}

/// The program that pushes `n` bytes one at a time.
const PUSHES: &str = "module t\n\nfunction fill(n: I64) -> I64 {\n  var b = bytes_empty()\n  var i = 0\n  while i < n {\n    b = bytes_push(b, u8_wrap(i))\n    i = i + 1\n  }\n  return bytes_length(b) + int_of_u8(b[n - 1])\n}\n";

#[test]
fn a_loop_of_bytes_push_changes_the_bytes_in_place_in_every_mode() {
    let ws = workspace(&[("t.rift", PUSHES)]);
    let entry = ws.lookup("t", "fill").unwrap();
    for mode in MODES {
        // A copy on each pass would allocate the square of the length: 10^12 bytes for a
        // million. Growing in place by doubling allocates a few times the length, and the
        // bytecode interpreter's frames and constants a few megabytes more.
        let ((o, _), bytes) = counting::allocated_by(|| {
            run_entry(&ws, entry, vec![Value::Int(1_000_000)], mode, None)
        });
        assert_eq!(
            o.result,
            Ok(format!("Int({})", 1_000_000 + (999_999 % 256)))
        );
        assert!(bytes < 32_000_000, "{mode:?} allocated {bytes} bytes");
    }
    let mut work = |n: u64| {
        let (_, bytes) = counting::allocated_by(|| {
            run_entry(&ws, entry, vec![Value::Int(n as i64)], Native::Typed, None)
        });
        bytes
    };
    common::assert_linear("bytes_push", 100_000, &mut work);
}

#[test]
fn a_buffer_built_from_pieces_by_bytes_concat_allocates_a_few_times_its_size() {
    let src = "module t\n\nfunction build(pieces: I64) -> I64 {\n  var piece = bytes_empty()\n  for i in list_range(0, 65536) {\n    piece = bytes_push(piece, u8_wrap(i))\n  }\n  var b = bytes_empty()\n  for _ in list_range(0, pieces) {\n    b = bytes_concat(b, piece)\n  }\n  return bytes_length(b)\n}\n";
    let ws = workspace(&[("t.rift", src)]);
    let entry = ws.lookup("t", "build").unwrap();
    for mode in MODES {
        let ((o, _), bytes) =
            counting::allocated_by(|| run_entry(&ws, entry, vec![Value::Int(1024)], mode, None));
        assert_eq!(o.result, Ok(format!("Int({})", 64 << 20)));
        // Doubling to 64 MB reallocates to sizes that sum to under 128 MB; the piece and the
        // list of the loop add little. The peak live memory is below the total.
        assert!(bytes < 200 << 20, "{mode:?} allocated {bytes} bytes");
    }
}

#[test]
fn the_json_form_of_bytes_keeps_every_byte_and_refuses_a_character_above_255() {
    let all: Vec<u8> = (0..=255).collect();
    for b in [Vec::new(), all.clone(), b"GET /".to_vec(), vec![0, 0, 255]] {
        let v = Value::Bytes(Bytes::from_slice(&b));
        let text = encode_value(&v).to_string();
        let back = decode_value(&parse(&text).unwrap()).unwrap();
        assert_eq!(back, v, "{text}");
    }
    let text = encode_value(&Value::Bytes(Bytes::from_slice(b"GET"))).to_string();
    assert_eq!(text, r#"{"bytes":"GET"}"#);
    let bad = parse(r#"{"bytes":"aĀ"}"#).unwrap();
    let e = decode_value(&bad).unwrap_err();
    assert!(e.contains("U+0100"), "{e}");
}

const FILES: &str = r#"module t

function main() -> Result<Unit, Text>
effects { io, fs, env }
{
  const dir = program_args()
  const path = dir[0] + "/data.bin"
  file_write_bytes(path, bytes_of_list([0, 255, 128, 254, 10]))?
  file_append_bytes(path, bytes_of_text("é"))?
  const back = file_read_bytes(path)?
  print(hex_of_bytes(back))
  match file_read(path) {
    Ok(_) => print("text")
    Err(_) => print("not text")
  }
  match file_read_bytes(dir[0] + "/missing.bin") {
    Ok(_) => print("found")
    Err(_) => print("missing")
  }
  return Ok(())
}
"#;

fn run_files(mode: Native, dir: &str, record: bool) -> (String, Option<Trace>) {
    let ws = workspace(&[("t.rift", FILES)]);
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, record).with_args(vec![dir.to_string()]);
    let result = run_with(&ws, mode, &mut host);
    assert!(result.starts_with("Variant(0"), "{result}");
    let trace = host.recorded.take().map(|entries| Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries,
        waiting: false,
        stopped: None,
        returned: None,
    });
    drop(host);
    (String::from_utf8(out).unwrap(), trace)
}

#[test]
fn the_file_effects_of_bytes_write_append_and_read_every_byte_and_replay_byte_equal() {
    for mode in MODES {
        let dir = TestDir::new("rift-bytes-files");
        let (out, trace) = run_files(mode, dir.to_str().unwrap(), true);
        assert_eq!(out, "00ff80fe0ac3a9\nnot text\nmissing\n", "{mode:?}");
        let on_disk = std::fs::read(dir.join("data.bin")).unwrap();
        assert_eq!(on_disk, [0x00, 0xff, 0x80, 0xfe, 0x0a, 0xc3, 0xa9]);
        let text = write_trace(&trace.unwrap());
        assert!(text.contains(r#"{"bytes":"#), "{text}");
        let recorded = read_trace(&text).unwrap();
        assert_eq!(
            write_trace(&recorded),
            text,
            "the trace reads back byte-equal"
        );
        // The replay performs no effect: the file it would read is gone.
        std::fs::remove_file(dir.join("data.bin")).unwrap();
        for again_mode in MODES {
            let ws = workspace(&[("t.rift", FILES)]);
            let recorded = read_trace(&text).unwrap();
            let n = recorded.entries.len();
            let mut again = Vec::new();
            let mut replay = ReplayHost::new(&mut again, recorded);
            let result = run_with(&ws, again_mode, &mut replay);
            assert!(result.starts_with("Variant(0"), "{result}");
            assert_eq!(replay.divergence, None);
            assert_eq!(replay.matched(), n);
            drop(replay);
            assert_eq!(String::from_utf8(again).unwrap(), out);
        }
    }
}

#[test]
fn the_checker_types_bytes() {
    let f = |body: &str| {
        format!("module t\n\nfunction f(b: Bytes, t: Text) -> Unit {{\n  {body}\n}}\n")
    };
    assert!(codes(&f("const _: U8 = b[0]")).is_empty());
    assert_eq!(codes(&f("const _: I64 = b[0]")), ["TYP001"]);
    assert_eq!(codes(&f("const _ = b == t")), ["TYP008"]);
    assert_eq!(codes(&f("const _ = b + b")), ["TYP008"]);
    assert!(codes(&f("const _ = b < b")).is_empty());
    assert!(codes(&f("const _ = map_empty<Bytes, I64>()")).is_empty());
    assert_eq!(codes(&f("const _ = bytes_push(b, 256)")), ["TYP010"]);
}

#[test]
fn a_law_over_bytes_runs_on_generated_bytes() {
    let src = "module laws\n\nlaw hex_round_trips(b: Bytes) {\n  match bytes_of_hex(hex_of_bytes(b)) {\n    Some(c) => return c == b\n    None => return false\n  }\n}\n\nlaw push_adds_one(b: Bytes, x: U8) {\n  const c = bytes_push(b, x)\n  return bytes_length(c) == bytes_length(b) + 1 && c[bytes_length(b)] == x\n}\n\nlaw wrong(b: Bytes) {\n  return bytes_length(b) < 3\n}\n";
    let mut ws = common::build(&[("laws.rift", src)]);
    ws.run_examples();
    let d = common::diags_of(&ws);
    let found: Vec<(&str, &str)> = d.iter().map(|d| (d.code, d.message.as_str())).collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "LAW001");
    let notes = &d[0].notes;
    assert!(
        notes.iter().any(|n| n.starts_with("b: bytes_of_hex(\"")),
        "{notes:?}"
    );
}

#[test]
fn a_map_of_many_bytes_keys_finds_sets_and_removes_each_in_every_mode() {
    // Past `map::SMALL` keys the map has an index, which `Bytes` keys probe with a
    // comparison of their own.
    let src = r#"module t

function key(i: I64) -> Bytes {
  return bytes_push_u32_be(bytes_of_text("k"), u32_wrap(i * 2654435761))
}

function main() -> I64 {
  var m = map_empty<Bytes, I64>()
  for i in list_range(0, 2000) {
    m = map_set<Bytes, I64>(m, key(i), i)
  }
  for i in list_range(0, 1000) {
    m = map_remove<Bytes, I64>(m, key(i * 2))
  }
  m = map_set<Bytes, I64>(m, key(1), 7)
  var sum = 0
  for i in list_range(0, 2000) {
    sum = sum + map_get_or<Bytes, I64>(m, key(i), -1)
  }
  const extra = if map_has<Bytes, I64>(m, bytes_of_text("k")) { 1 } else { 0 }
  return sum * 10 + map_size<Bytes, I64>(m) + extra
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    // The odd keys from 3 to 1999 hold themselves, key 1 holds 7, and the 1000 even keys
    // give -1 each.
    let odd: i64 = (3..2000).step_by(2).sum();
    let want = (odd + 7 - 1000) * 10 + 1000;
    assert_eq!(agree(&ws, "main", &[]).result, Ok(format!("Int({want})")));
}

#[test]
fn byte_and_bytes_literals_have_their_types_escapes_and_errors() {
    let body = r#"  const c: U8 = b'%'
  print(text_of_int(int_of_u8(c)) + " " + text_of_int(int_of_u8(b'\x7f')) + " " + text_of_int(int_of_u8(b'\'')) + " " + show(b"a\r\n\x00\xFF\"é"))
  print(match b"/x"[0] { b'/' => "slash", _ => "other" })"#;
    assert_eq!(
        prints(&main_of(body)),
        "37 127 39 610d0a00ff22c3a9\nslash\n"
    );
    let f = |line: &str| codes(&main_of(&format!("  {line}")));
    assert_eq!(f("const x: I64 = b'a'"), ["TYP001"]);
    assert_eq!(f("const x = b'ab'"), ["SYN005"]);
    assert_eq!(f("const x = b'é'"), ["SYN005"]);
    assert_eq!(f("const x = b\"\\x1\""), ["SYN005"]);
    assert_eq!(f("const x = b\"\\q\""), ["SYN005"]);
    assert_eq!(f("const x = b\"ab"), ["SYN002"]);
    assert_eq!(f("const x = b'a"), ["SYN002"]);
    let src = main_of(
        "  const x = b\"GET \\r\\n\"\n  const y = b'\\t'\n  print(show(x) + text_of_int(int_of_u8(y)))",
    );
    assert_eq!(rift::format::format_file(&src), src);
}

/// `Some(n)` as the number and `None` as `-`, and `Some(b)` in brackets.
const SHOW_OPTIONS: &str = "function n(o: Option<I64>) -> Text {
  return match o {
    Some(v) => text_of_int(v)
    None => \"-\"
  }
}

function d(o: Option<Bytes>) -> Text {
  return match o {
    Some(v) => \"[\" + text_of_bytes_lossy(v) + \"]\"
    None => \"-\"
  }
}
";

#[test]
fn the_search_trim_case_number_and_percent_functions_of_plan_092_agree_in_every_mode() {
    let body = r#"  const h = b"GET /a%20b HTTP/1.1\r\n\r\n"
  print(n(bytes_find(h, b"\r\n\r\n", 0)) + " " + n(bytes_find(h, b"x", 0)) + " " + n(bytes_find(h, b"", 4)) + " " + n(bytes_find(b"ab", b"abc", 0)))
  print(n(bytes_find_byte(h, b' ', 0)) + " " + n(bytes_find_byte(h, b' ', 4)) + " " + n(bytes_find_byte(h, b'z', 0)) + " " + n(bytes_find_byte(h, b'\n', 22)))
  print(yes(bytes_ends_with(h, b"\r\n")) + yes(bytes_ends_with(h, b"")) + yes(bytes_ends_with(b"a", b"ba")))
  var parts: List<Text> = []
  for p in bytes_split(b"a,,b,", b",") {
    parts = list_push<Text>(parts, "[" + text_of_bytes_lossy(p) + "]")
  }
  for p in bytes_split(b"x--y", b"--") {
    parts = list_push<Text>(parts, "[" + text_of_bytes_lossy(p) + "]")
  }
  for p in bytes_split(b"xy", b"") {
    parts = list_push<Text>(parts, "[" + text_of_bytes_lossy(p) + "]")
  }
  print(text_join(parts, ""))
  print("[" + text_of_bytes_lossy(bytes_trim(b" \t a b\t ")) + "][" + text_of_bytes_lossy(bytes_trim(b" \t ")) + "][" + text_of_bytes_lossy(bytes_trim_set(b"--a-b--", b"-")) + "]")
  print(text_of_bytes_lossy(bytes_lower_ascii(b"Content-LENGTH \xc3\x89")) + " " + text_of_bytes_lossy(bytes_upper_ascii(b"keep-alive")))
  print(yes(bytes_equal_ignore_ascii_case(b"Keep-Alive", b"keep-ALIVE")) + yes(bytes_equal_ignore_ascii_case(b"a", b"ab")))
  print(n(int_of_bytes(b"42")) + " " + n(int_of_bytes(b"-9223372036854775808")) + " " + n(int_of_bytes(b"9223372036854775808")) + " " + n(int_of_bytes(b"+1")) + " " + n(int_of_bytes(b"-")) + " " + n(int_of_bytes(b"")) + " " + n(int_of_bytes(b" 1")) + " " + n(int_of_bytes(b"99999999999999999999")))
  print(n(int_of_text("+1")) + " " + n(int_of_text("-12")))
  print(d(percent_decode(b"a%20b%2f%2F")) + " " + d(percent_decode(b"%")) + " " + d(percent_decode(b"a%2")) + " " + d(percent_decode(b"%zz")) + " " + d(percent_decode(b"plain")))
  print(percent_encode(b"a b/~\x00\xff") + " " + percent_encode(bytes_empty()))
  print(text_upper_ascii("é-a") + " " + text_lower_ascii("Ä-B") + " " + yes(text_equal_ignore_ascii_case("Content-Length", "content-length")) + yes(text_equal_ignore_ascii_case("é", "É")))"#;
    let src = format!("{}\n{SHOW_OPTIONS}", main_of(body));
    assert_eq!(
        prints(&src),
        "19 - 4 -\n3 10 - 22\nyesyesno\n[a][][b][][x][y][xy]\n[a b][][a-b]\ncontent-length \u{c9} KEEP-ALIVE\nyesno\n42 -9223372036854775808 - - - - - -\n1 -12\n[a b//] - - - [plain]\na%20b%2F~%00%FF \né-A Ä-b yesno\n"
    );
}

#[test]
fn bytes_find_byte_outside_the_bytes_stops_as_bytes_find_does() {
    for (call, message) in [
        (
            "  const _ = bytes_find_byte(b\"ab\", b'a', 3)",
            "bytes_find_byte from 3 is outside the bytes (length 2)",
        ),
        (
            "  const _ = bytes_find_byte(b\"ab\", b'a', -1)",
            "bytes_find_byte from -1 is outside the bytes (length 2)",
        ),
    ] {
        assert_eq!(stops_with(&main_of(call)), message, "{call}");
    }
}

#[test]
fn bytes_find_is_linear_for_every_pattern_and_agrees_with_a_plain_search() {
    use rift::search::{find_bytes, find_bytes_work};
    // Bytes that make most positions pass the test of two bytes and fail the full
    // comparison, as for text, also bytes that are not UTF-8.
    for (a, b) in [(b'a', b'b'), (0xff, 0xfe)] {
        common::assert_linear(
            "bytes charged for a pattern that almost matches",
            4_000,
            |n| {
                let h = [a, b].repeat(n as usize);
                let mut needle = [a, b].repeat(n as usize / 8);
                needle.push(b);
                let (at, work) = find_bytes_work(&h, &needle);
                assert_eq!(at, None);
                work.charged + h.len() as u64
            },
        );
    }
    let mut x: u64 = 7;
    let mut next = |k: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % k
    };
    for _ in 0..2_000 {
        let h: Vec<u8> = (0..next(200)).map(|_| next(3) as u8).collect();
        let n: Vec<u8> = (0..next(16)).map(|_| next(3) as u8).collect();
        let start = next(h.len() as u64 + 1) as usize;
        let plain = if n.is_empty() {
            Some(start)
        } else {
            (h[start..].windows(n.len()))
                .position(|w| w == n)
                .map(|i| start + i)
        };
        let (found, work) = find_bytes_work(&h[start..], &n);
        assert_eq!(found.map(|i| i + start), plain);
        assert!(work.charged <= 2 * (h.len() - start) as u64 + 1);
        assert_eq!(
            find_bytes(&h, &n, start),
            plain,
            "{n:?} in {h:?} from {start}"
        );
    }
}

#[test]
fn laws_hold_for_the_bytes_and_text_functions_of_plan_092() {
    let src = r#"module laws

law percent_decoding_undoes_percent_encoding(b: Bytes) {
  return percent_decode(bytes_of_text(percent_encode(b))) == Some(b)
}

law int_of_bytes_reads_every_number_text_of_int_writes(n: I64) {
  return int_of_bytes(bytes_of_text(text_of_int(n))) == Some(n) && int_of_text(text_of_int(n)) == Some(n)
}

law int_of_bytes_and_int_of_text_agree_but_for_a_plus(t: Text) {
  const same = int_of_bytes(bytes_of_text(t)) == int_of_text(t)
  return same || (text_starts_with(t, "+") && int_of_bytes(bytes_of_text(t)) == None)
}

law the_parts_of_a_split_joined_by_the_separator_are_the_bytes(b: Bytes, s: Bytes)
requires bytes_length(s) > 0
{
  var joined = bytes_empty()
  var first = true
  for p in bytes_split(b, s) {
    if !first {
      joined = bytes_concat(joined, s)
    }
    joined = bytes_concat(joined, p)
    first = false
  }
  return joined == b
}

law bytes_find_finds_the_first_place_where_the_part_starts(b: Bytes, p: Bytes) {
  return match bytes_find(b, p, 0) {
    Some(i) => bytes_slice(b, i, i + bytes_length(p)) == p && (bytes_length(p) == 0 || bytes_find(bytes_slice(b, 0, i + bytes_length(p) - 1), p, 0) == None)
    None => bytes_length(p) > 0
  }
}

law case_changes_agree_with_the_comparison_that_ignores_case(t: Text) {
  const b = bytes_of_text(t)
  return bytes_equal_ignore_ascii_case(bytes_lower_ascii(b), bytes_upper_ascii(b)) && text_equal_ignore_ascii_case(text_lower_ascii(t), t) && bytes_of_text(text_upper_ascii(t)) == bytes_upper_ascii(b)
}

law a_trim_leaves_no_blank_at_either_end(b: Bytes) {
  const t = bytes_trim(b)
  const n = bytes_length(t)
  return n == 0 || (t[0] != b' ' && t[0] != b'\t' && t[n - 1] != b' ' && t[n - 1] != b'\t')
}

law not_every_bytes_is_empty(b: Bytes) {
  return bytes_length(b) == 0
}
"#;
    let mut ws = common::build(&[("laws.rift", src)]);
    ws.run_examples();
    let found: Vec<(&str, String)> = common::diags_of(&ws)
        .iter()
        .map(|d| (d.code, d.message.clone()))
        .collect();
    // The laws ran: the one that is false fails, and only it.
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].1.contains("not_every_bytes_is_empty"), "{found:?}");
}

#[test]
fn text_find_from_and_text_trim_set_agree_in_every_mode() {
    let body = r#"  const s = "ab-ab-ab"
  for from in [0, 1, 3, 6, 8] {
    match text_find_from(s, "ab", from) {
      Some(i) => print("ascii " + text_of_int(i))
      None => print("ascii none")
    }
  }
  match text_find_from(s, "", 8) {
    Some(i) => print("empty " + text_of_int(i))
    None => print("empty none")
  }
  const u = "éabécdé"
  for from in [0, 1, 4, 7] {
    match text_find_from(u, "é", from) {
      Some(i) => print("uni " + text_of_int(i))
      None => print("uni none")
    }
  }
  print(text_trim_set("---/hello/---", "-/"))
  print(text_trim_set("hello", ""))
  print(text_trim_set("é-hi-é", "é-"))
  print(text_trim_set("aaaa", "a"))
"#;
    let out = prints(&main_of(body));
    assert_eq!(
        out,
        "ascii 0\nascii 3\nascii 3\nascii 6\nascii none\nempty 8\nuni 0\nuni 3\nuni 6\nuni none\nhello\nhello\nhi\n\n"
    );

    for (from, expected) in [
        (
            "-1",
            "text_find_from from -1 is outside the text (length 3)",
        ),
        ("4", "text_find_from from 4 is outside the text (length 3)"),
    ] {
        let src = main_of(&format!(
            "  const _ = text_find_from(\"abc\", \"a\", {from})"
        ));
        assert_eq!(stops_with(&src), expected);
    }
}

#[test]
fn inline_bytes_read_push_and_bic_agree_in_every_mode() {
    let body = r#"  var b = bytes_empty()
  var i = 0
  while i < 16 {
    b = bytes_push(b, u8_wrap(i * 17 + 3))
    i = i + 1
  }
  const shared = b
  b = bytes_push(b, 99)
  print(text_of_int(bytes_length(shared)) + " " + text_of_int(bytes_length(b)) + " " + text_of_int(int_of_u8(b[16])))
  for at in [0, 1, 3, 7] {
    print(
      text_of_int(bytes_u16_le(b, at)) + " " +
      text_of_int(bytes_u16_be(b, at)) + " " +
      text_of_int(int_of_u32(bytes_u32_le(b, at))) + " " +
      text_of_int(int_of_u32(bytes_u32_be(b, at))) + " " +
      text_of_int(int_bits(bytes_u64_le(b, at))) + " " +
      text_of_int(int_bits(bytes_u64_be(b, at)))
    )
  }
  const e32: U32 = 305419896
  const g32: U32 = 2271560481
  const e64: I64 = -123456789012345
  const g64: I64 = 987654321098765
  const e32s: I32 = -12345
  const g32s: I32 = 67890
  const e8: U8 = 170
  const g8: U8 = 240
  print(
    text_of_int(int_of_u32(~e32 & g32)) + " " +
    text_of_int(int_of_u32(g32 & ~e32)) + " " +
    text_of_int(~e64 & g64) + " " +
    text_of_int(g64 & ~e64) + " " +
    text_of_int(int_of_i32(~e32s & g32s)) + " " +
    text_of_int(int_of_u8(~e8 & g8))
  )
"#;
    let out = prints(&main_of(body));
    assert!(out.starts_with("16 17 99\n"), "{out}");

    for (call, expected) in [
        (
            "bytes_u32_be(b\"abc\", 0)",
            "bytes_u32_be at 0 reads 4 bytes outside the bytes (length 3)",
        ),
        (
            "bytes_u32_le(b\"abcd\", 1)",
            "bytes_u32_le at 1 reads 4 bytes outside the bytes (length 4)",
        ),
        (
            "bytes_u16_be(b\"ab\", -1)",
            "bytes_u16_be at -1 reads 2 bytes outside the bytes (length 2)",
        ),
        (
            "bytes_u64_le(b\"12345678\", 9223372036854775807)",
            "bytes_u64_le at 9223372036854775807 reads 8 bytes outside the bytes (length 8)",
        ),
    ] {
        let src = main_of(&format!("  const _ = {call}"));
        assert_eq!(stops_with(&src), expected);
    }
}

#[test]
fn large_file_reads_allocate_the_input_size_once() {
    use rift::host::Host;
    use rift::tasks::TaskId;

    let dir = TestDir::new("rift-file-allocation");
    let path = dir.join("data");
    let args = [Value::text(path.to_str().unwrap())];
    // Split a four-byte character across a read boundary.
    let data = "a".repeat(256 * 1024 - 1) + "🦀" + &"b".repeat(counting::BIG);
    std::fs::write(&path, &data).unwrap();
    let mut host = LiveHost::new(Vec::new(), false);
    for name in ["file_read", "file_read_bytes"] {
        let before = counting::bigs();
        let value = host.effect(&TaskId::root(), name, &args).unwrap();
        let large = counting::bigs() - before;
        let Value::Variant(0, Some(fields)) = value else {
            panic!("{name} failed");
        };
        if name == "file_read" {
            assert_eq!(fields[0].as_text_ascii(), (data.as_str(), false));
        } else {
            assert_eq!(fields[0].as_bytes().as_slice(), data.as_bytes());
        }
        assert_eq!(large, 1, "{name} made {large} large allocations");
    }
}
