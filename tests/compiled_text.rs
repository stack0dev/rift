//! The functions of text whose positions count characters, and the case of text by the rules
//! of Unicode, in compiled programs and modules.

mod common;
#[path = "common/compiled.rs"]
mod compiled;

use compiled::{Random, agree_in_wasm, agree_with_bytecode, compile, has_cc, output};
use std::fmt::Write;
use std::process::Command;

/// `rift build --wasm` does not have `text_find_from`, so a module runs the program with
/// `text_find` in its place.
fn agree(name: &str, source: &str) {
    let in_wasm = source.replace("text_find_from(t, part, from)", "text_find(t, part)");
    agree_in_wasm(&format!("{name}_wasm"), &in_wasm);
    if has_cc() {
        let dir = common::TestDir::new(name);
        compile(&dir, source);
        agree_with_bytecode(&dir, source);
    }
}

/// Prints each answer about `t`. The functions of position are called twice, since the
/// first call can keep what it found about the text.
const REPORT: &str = r#"
function position(found: Option<I64>) -> Text => match found { Some(i) => text_of_int(i) None => "-" }

function report(t: Text, part: Text) -> Text {
  const n = text_length(t)
  var out = text_of_int(n) + " " + text_of_int(text_length(t))
  for from in [0, n / 3, n] {
    out = out + " " + position(text_find_from(t, part, from))
    out = out + " [" + text_slice(t, from / 2, from) + "]"
    out = out + text_of_int(text_length(text_slice(t, from / 2, n)))
  }
  out = out + " " + position(text_find(t, part)) + " " + position(text_find_last(t, part))
  return out + " " + text_upper(t) + " " + text_lower(t) + " " + text_upper_ascii(t) + " " + text_lower_ascii(t)
}
"#;

const PIECES: [&str; 22] = [
    "a",
    "B",
    "word ",
    "Z.",
    " ",
    "0123456789",
    "ß",
    "É",
    "é",
    "Σ",
    "ΑΣ",
    "ΟΔΟΣ ",
    "σ",
    "ς",
    "İ",
    "ŉ",
    "ﬁ",
    "ǅ",
    "中文",
    "🌍",
    "\u{301}",
    "the quick brown fox jumps over ",
];

#[test]
fn positions_and_the_case_of_generated_texts_agree_with_bytecode() {
    for seed in 1..5 {
        let mut random = Random(seed * 0x9E37_79B9);
        let mut source =
            format!("module main\n{REPORT}\nfunction main() -> Unit\neffects {{ io }}\n{{\n");
        for i in 0..60 {
            // Some texts have only ASCII, and lengths on both sides of 32 bytes.
            let pieces = if i % 3 == 0 {
                &PIECES[..6]
            } else {
                &PIECES[..]
            };
            let _ = writeln!(source, "  var t{i} = \"\"");
            for _ in 0..random.below(9) {
                let piece = random.pick(pieces);
                let _ = writeln!(source, "  t{i} = t{i} + \"{piece}\"");
                if random.below(3) == 0 {
                    let _ = writeln!(source, "  print(text_of_int(text_length(t{i})))");
                }
            }
            let part = random.pick(pieces);
            let _ = writeln!(source, "  print(report(t{i}, \"{part}\"))");
        }
        source += "}\n";
        agree("compiled_text", &source);
    }
}

#[test]
fn a_text_that_grows_after_its_length_was_read_is_read_again() {
    let source = r#"module main

function main() -> Unit
effects { io }
{
  var t = "0123456789012345678901234567890123456789"
  for i in list_range(0, 12) {
    t = t + "abcdef"
    print(text_of_int(text_length(t)))
    if i % 4 == 3 { t = t + "é" }
    print(text_of_int(text_length(t)) + text_slice(t, text_length(t) - 3, text_length(t)))
  }
  print(text_lower(t + "ÀΣ") + text_upper(t))
}
"#;
    agree("compiled_text_grows", source);
}

#[test]
fn a_text_whose_length_was_read_is_equal_to_one_that_was_not_and_finds_its_key() {
    let source = r#"module main

function join(a: Text, b: Text) -> Text => a + b

function main() -> Unit
effects { io }
{
  var counts: Map<Text, I64> = map_empty()
  for word in ["key", "clé"] {
    const read = join(word, "!")
    print(text_of_int(text_length(read)))
    counts = map_set(counts, read, 1)
    counts = map_set(counts, join(word, "!"), map_get_or(counts, join(word, "!"), 0) + 1)
    print(if Some(read) == Some(join(word, "!")) { "equal" } else { "not equal" })
    print(json_text(Json.Text(read)))
  }
  for key in list_sort(map_keys(counts)) { print(key + text_of_int(map_get_or(counts, key, 0))) }
}
"#;
    agree("compiled_text_keys", source);
}

#[test]
fn the_case_of_text_as_a_function_value_follows_unicode() {
    let source = r#"module main

function main() -> Unit
effects { io }
{
  const words = ["Straße", "ΣΊΣΥΦΟΣ", "ΑΣ'Β ΑΣ' Σ", "abc", ""]
  print(text_join(list_map(words, text_upper), "|"))
  print(text_join(list_map(words, text_lower), "|"))
}
"#;
    agree("compiled_text_values", source);
}

/// Reading four million characters in pieces of five takes a few milliseconds when a
/// position is an offset. Counting from the start of the text for each piece would take
/// 10^12 steps, which `bounded` ends.
const LONG: &str = r#"module main

function main() -> Unit
effects { io }
{
  var text = "abcdefghij"
  while text_length(text) < 4000000 { text = text + text }
  var found = 0
  var at = 0
  while at + 5 <= text_length(text) {
    if text_slice(text, at, at + 5) == "abcde" && FOUND { found += 1 }
    at += 5
  }
  print(text_of_int(found))
}
"#;

#[test]
fn a_piece_of_a_long_ascii_text_is_found_without_reading_what_is_before_it() {
    agree_in_wasm("wasm_text_long", &LONG.replace("FOUND", "true"));
    if !has_cc() {
        return;
    }
    let source = &LONG.replace("FOUND", r#"text_find_from(text, "a", at) == Some(at)"#);
    let dir = common::TestDir::new("compiled_text_long");
    compile(&dir, source);
    let out = output(Command::new(dir.join("t")).env("ASAN_OPTIONS", "detect_leaks=0"));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "524288\n");
}

/// A literal keeps its length in its value (`RiftVal::literal`), so these programs use
/// literals with a zero byte, with wide characters, empty, and longer than 32 bytes, next to
/// texts with the same bytes made at run time.
#[test]
fn a_literal_agrees_with_a_text_of_the_same_bytes_in_every_use() {
    let literals = [
        r#""""#,
        r#""\0""#,
        r#""a\0b""#,
        r#""a\0c""#,
        r#""a""#,
        r#""é""#,
        r#""a\0é中文🌍""#,
        r#""the quick brown fox jumps over the lazy dog""#,
        r#""the quick brown fox jumps over the lazy dög""#,
    ];
    let mut source = format!(
        "module main\n{REPORT}\n{}\nfunction main() -> Unit\neffects {{ io }}\n{{\n",
        r#"
type Named = record { name: Text, tags: List<Text> }

/// A text with the bytes of `t` in memory of its own.
function made(t: Text) -> Text => text_slice(t + "x", 0, text_length(t))

function compared(a: Text, b: Text) -> Text {
  const own = made(b)
  const same = [a == b, a == own, own == a, a != own, a < own, a <= own, a > own, a >= own]
  const kept = map_set(map_set(map_empty<Text, I64>(), a, 1), own, 2)
  const x = Named { name: a, tags: [a, own] }
  const y = Named { name: own, tags: [own, a] }
  var out = text_of_int(map_size(kept)) + " " + text_of_int(map_get_or(kept, a, 0))
  for s in same {
    out = out + (if s { "t" } else { "f" })
  }
  out = out + (if x == y { "t" } else { "f" }) + (if list_contains([a], own) { "t" } else { "f" })
  return out + text_of_int(text_length(a + b)) + text_of_int(list_length(text_split(a + "|" + own, "|")))
}
"#
    );
    for a in literals {
        writeln!(source, "  print(report({a}, \"b\") + report({a}, {a}))").unwrap();
        writeln!(source, "  print(text_of_int(text_length({a})) + {a})").unwrap();
        for b in literals {
            writeln!(source, "  print(compared({a}, {b}))").unwrap();
        }
    }
    source.push_str("}\n");
    agree("compiled_text_literals", &source);
}

/// Before, each use of a literal counted its bytes, and `text_length` read them again.
#[test]
fn a_literal_of_a_compiled_program_is_written_with_its_length() {
    let dir = common::TestDir::new("compiled_text_literal_length");
    let path = dir.join("app.rift");
    std::fs::write(
        &path,
        "module main\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"plain\")\n  print(\"é\\0\")\n}\n",
    )
    .unwrap();
    let out = dir.join("app.c");
    let status = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["build", "--aot-c"])
        .arg(&path)
        .arg("--emit-c")
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success());
    let c = std::fs::read_to_string(&out).unwrap();
    assert!(c.contains("rift_val_text_const(\"plain\", 5, true)"));
    assert!(c.contains(", 3, false)"));
}

#[test]
fn trim_removes_every_unicode_whitespace_and_nothing_else() {
    // Every character with the property White_Space, and the ones next to them.
    let mut codes: Vec<u32> = (0..=0x3001)
        .filter(|&c| char::from_u32(c).is_some_and(char::is_whitespace))
        .flat_map(|c| [c.saturating_sub(1), c, c + 1])
        .chain([0xFEFF, 0x1_F30D])
        .collect();
    codes.dedup();
    let codes: Vec<String> = codes.iter().map(u32::to_string).collect();
    let source = format!(
        "module main

function main() -> Unit effects {{ io }} {{
  for c in [{}] {{
    const around = text_of_codes([c, 32, c, 97, c, 98, 9, c, c])
    const alone = text_of_codes([c, c])
    const ends = text_trim(around + \"x\")
    for t in [text_trim(around), text_trim(alone), ends] {{
      print(text_of_int(c) + \":\" + text_of_int(text_length(t)))
    }}
  }}
}}
",
        codes.join(", ")
    );
    agree("trim_whitespace", &source);
}

#[test]
fn a_part_that_is_the_whole_text_is_a_value_of_its_own() {
    // Each function gives back all of its text, which shares the allocation; a text that
    // grows after that leaves the other as it was.
    let source = r#"module main

function whole(t: Text) -> List<Text> effects { io } {
  return [
    text_split(t, ",")[0],
    text_split(t, "no such part")[0],
    text_join([t], ", "),
    text_replace(t, "no such part", "-"),
    text_replace(t, "~", ""),
    text_trim(t),
    text_trim_set(t, "~"),
    text_slice(t, 0, text_length(t)),
  ]
}

function main() -> Unit effects { io } {
  for start in ["", "a", "é and more", "a text of more than sixteen bytes", "日本"] {
    const t = start + text_slice("x", 1, 1)
    var parts = whole(t)
    for i in list_range(0, list_length(parts)) {
      var grown = parts[i]
      grown = grown + "!"
      parts = list_set(parts, i, parts[i] + text_of_int(i))
      print(t + "|" + grown + "|" + parts[i])
    }
  }
  print(text_join([], "-") + "|" + text_join(["é"], "-") + "|" + text_join(["a", "é"], "-"))
}
"#;
    agree("whole_parts", source);
}
