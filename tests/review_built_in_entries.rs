//! Each built-in that the runtime implements and that the benchmarks or the examples
//! call in a loop runs through an entry of its own in machine code, and reads the
//! arguments it only reads without taking them (plan 073). `map_get_or` is a built-in
//! that makes no `Option`. These tests run every such built-in in the `off`, `tir`, and
//! `typed` modes on empty arguments, on arguments another value holds, and on arguments
//! nothing else holds; stop each failing built-in two calls deep; run each family at
//! every step limit from 1 to 300 and count live allocations; check that the parameters
//! reading built-ins read are borrowed and that a million calls leave their counts as
//! they were; count the allocations of `map_get_or`; and record and replay a trace of a
//! program that calls built-ins between effects.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::owned::run_with;
use rift::check::SymbolId;
use rift::host::{LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::value::{Items, Key, Map, Value};
use rift::vm::{self, Limits, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// Runs `entry` with `args` in every mode with `max_steps`, checks that the runs agree,
/// and returns the outcome.
fn agree_in_every_mode(
    ws: &Workspace,
    entry: SymbolId,
    args: &[Value],
    max_steps: Option<u64>,
    what: &str,
) -> Outcome {
    let (off, _) = run_entry(ws, entry, args.to_vec(), Native::Off, max_steps);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, entry, args.to_vec(), mode, max_steps);
        assert_eq!(off, o, "{mode:?} differs from off: {what}");
        assert!(
            stats.entry_typed,
            "{mode:?} did not run the entry typed: {what}"
        );
    }
    off
}

/// Runs `entry` of `ws` with `args` in `mode` with `max_steps` twice, then twice more, and
/// checks that the live allocations after the first two runs are those after the last two.
fn no_leak(
    ws: &Workspace,
    entry: SymbolId,
    args: &[Value],
    mode: Native,
    max_steps: Option<u64>,
    what: &str,
) {
    let run = || {
        run_entry(ws, entry, args.to_vec(), mode, max_steps);
    };
    run();
    run();
    let before = counting::live();
    run();
    run();
    assert_eq!(
        counting::live(),
        before,
        "{what}: {mode:?} with limit {max_steps:?} leaks"
    );
}

fn form(ws: &Workspace, name: &str) -> String {
    let id = ws.lookup("t", name).expect("the function exists");
    format!("{}", ws.typed(id).expect("the function has a typed form"))
}

/// Whether each owned parameter of `t.name`'s form is borrowed, in order.
fn borrowed(ws: &Workspace, name: &str) -> Vec<bool> {
    let id = ws.lookup("t", name).expect("the function exists");
    let f = ws.typed(id).expect("the function has a typed form");
    (f.params.iter().enumerate())
        .filter(|&(_, &p)| f.kind(p) == rift::tir::Kind::Value)
        .map(|(i, _)| f.borrows.has(i))
        .collect()
}

fn texts(items: &[&str]) -> Value {
    Value::List(items.iter().map(|t| Value::text(t)).collect::<Items>())
}

fn ints(items: &[i64]) -> Value {
    Value::List(items.iter().map(|&n| Value::Int(n)).collect::<Items>())
}

fn text_map(entries: &[(&str, i64)]) -> Value {
    let mut m = Map::default();
    for &(k, v) in entries {
        m.make_mut().insert(Key(Value::text(k)), Value::Int(v));
    }
    Value::Map(m)
}

const FAMILIES: &str = r#"module t

type Holder = record {
  text: Text
  words: List<Text>
  nums: List<I64>
  map: Map<Text, I64>
}

function show_list(items: List<Text>) -> Text {
  return "[" + text_join(items, ",") + "]"
}

function show_nums(items: List<I64>) -> Text {
  var out: List<Text> = []
  for n in items {
    out = list_push<Text>(out, text_of_int(n))
  }
  return show_list(out)
}

function show_opt(o: Option<I64>) -> Text {
  match o {
    Some(n) => return "Some(" + text_of_int(n) + ")"
    None => return "None"
  }
}

function show_opt_f(o: Option<F64>) -> Text {
  match o {
    Some(x) => return "Some(" + text_of_f64(x) + ")"
    None => return "None"
  }
}

function show_opt_t(o: Option<Text>) -> Text {
  match o {
    Some(t) => return "Some(" + t + ")"
    None => return "None"
  }
}

function yes(b: Bool) -> Text {
  if b {
    return "y"
  }
  return "n"
}

function show_map(m: Map<Text, I64>) -> Text {
  var out: List<Text> = []
  for k in map_keys<Text, I64>(m) {
    out = list_push<Text>(out, k + "=" + text_of_int(map_get_or<Text, I64>(m, k, -1)))
  }
  return show_list(out) + show_nums(map_values<Text, I64>(m)) + text_of_int(map_size<Text, I64>(m))
}

function texts(s: Text, part: Text) -> Text {
  var out = text_of_int(text_length(s))
  out = out + "|" + text_slice(s, 0, text_length(s)) + "|" + text_slice(s, 0, 0)
  out = out + "|" + show_opt(text_find(s, part))
  out = out + "|" + yes(text_contains(s, part)) + yes(text_starts_with(s, part)) + yes(text_ends_with(s, part))
  out = out + "|" + show_list(text_split(s, ",")) + show_list(text_split(s, part + "x"))
  out = out + "|" + text_trim(s) + "|" + text_replace(s, ",", ";") + "|" + text_replace(s, "a", part)
  out = out + "|" + text_upper(s) + "|" + text_lower(s)
  out = out + "|" + show_list(text_chars(s)) + show_nums(text_codes(s)) + text_of_codes(text_codes(s))
  out = out + "|" + show_opt(int_of_text(s)) + show_opt_f(f64_of_text(s))
  return out
}

function numbers(n: I64, x: F64) -> Text {
  var out = text_of_int(n) + "|" + text_of_f64(x) + "|" + text_of_f64_fixed(x, 2) + "|" + text_of_f64_fixed(x, 0)
  out = out + "|" + show_opt(int_add_checked(n, 7)) + show_opt(int_sub_checked(n, 7)) + show_opt(int_mul_checked(n, n))
  out = out + show_opt(int_div_checked(n, 3)) + show_opt(int_rem_checked(n, 3)) + show_opt(int_div_checked(n, 0))
  out = out + show_opt(int_add_checked(9223372036854775807, n))
  return out
}

function lists(words: List<Text>, nums: List<I64>, word: Text) -> Text {
  var out = show_list(list_slice<Text>(words, 0, list_length<Text>(words))) + show_list(list_slice<Text>(words, 0, 0))
  out = out + "|" + show_nums(list_sort<I64>(nums)) + show_list(list_sort<Text>(words))
  out = out + "|" + show_list(list_sort_by_keys<Text, I64>(words, list_map<Text, I64>(words, fn(w: Text) -> I64 { return text_length(w) })))
  out = out + "|" + yes(list_contains<Text>(words, word)) + yes(list_contains<I64>(nums, 3)) + show_opt(list_index_of<Text>(words, word)) + show_opt(list_index_of<I64>(nums, 3))
  out = out + "|" + show_list(list_reverse<Text>(words)) + show_nums(list_reverse<I64>(nums))
  out = out + "|" + show_list(list_insert<Text>(words, 0, word)) + show_nums(list_insert<I64>(nums, list_length<I64>(nums), 5))
  if list_length<Text>(words) > 0 {
    out = out + "|" + show_list(list_remove<Text>(words, 0)) + show_nums(list_remove<I64>(nums, 0))
  }
  out = out + "|" + show_nums(list_range(0, list_length<I64>(nums))) + show_list(list_concat<Text>(words, words)) + show_nums(list_concat<I64>(nums, [1, 2]))
  return out
}

function maps(m: Map<Text, I64>, key: Text) -> Text {
  var out = text_of_int(map_size<Text, I64>(m)) + "|" + show_opt(map_get<Text, I64>(m, key)) + yes(map_has<Text, I64>(m, key))
  out = out + "|" + text_of_int(map_get_or<Text, I64>(m, key, 99)) + text_of_int(map_get_or<Text, I64>(m, key + "?", 98))
  out = out + "|" + show_map(map_set<Text, I64>(m, key, 5)) + show_map(map_remove<Text, I64>(m, key)) + show_map(map_remove<Text, I64>(m, "none"))
  out = out + "|" + show_list(map_keys<Text, I64>(m)) + show_nums(map_values<Text, I64>(m))
  return out
}

function texts_map(m: Map<Text, Text>, key: Text) -> Text {
  return show_opt_t(map_get<Text, Text>(m, key)) + map_get_or<Text, Text>(m, key, "default") + map_get_or<Text, Text>(m, key + "?", "default")
}

function unique_text(n: I64) -> Text {
  return text_of_int(n) + ", a ,b"
}

function unique_words(n: I64) -> List<Text> {
  return ["w" + text_of_int(n), "a", "bb"]
}

function unique_map(n: I64) -> Map<Text, I64> {
  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "k" + text_of_int(n), n)
  m = map_set<Text, I64>(m, "a", 1)
  return m
}

function main() -> Unit
effects { io }
{
  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "a", 1)
  m = map_set<Text, I64>(m, "bb", 2)
  const h = Holder { text: " a,b,ca ", words: ["ca", "a", "bbb"], nums: [3, 1, 2], map: m }
  // Empty arguments.
  print(texts("", ""))
  print(lists([], [], ""))
  print(maps(map_empty<Text, I64>(), ""))
  // Arguments that a record also holds, read through the record and used again after.
  print(texts(h.text, "a"))
  print(lists(h.words, h.nums, "a"))
  print(maps(h.map, "bb"))
  print(texts(h.text, h.words[0]) + lists(h.words, h.nums, h.words[1]) + maps(h.map, h.words[1]))
  // Arguments that nothing else holds.
  print(texts(unique_text(4), "4"))
  print(lists(unique_words(4), [9, 3], "a"))
  print(maps(unique_map(4), "k4"))
  print(numbers(12, 2.345) + "|" + numbers(-9223372036854775807, -0.004))
  var tm = map_empty<Text, Text>()
  tm = map_set<Text, Text>(tm, "x", "y" + text_of_int(1))
  print(texts_map(tm, "x") + texts_map(tm, "z"))
  print(texts(h.text, "a") + text_of_int(list_length<Text>(h.words)) + show_map(h.map))
}
"#;

const FAMILIES_OUTPUT: &str = concat!(
    "0|||Some(0)|yyy|[][]||||||[][]|NoneNone\n",
    "[][]|[][]|[]|nnNoneNone|[][]|[][5]|[][][1,2]\n",
    "0|Nonen|9998|[=5][5]1[][]0[][]0|[][]\n",
    "8| a,b,ca ||Some(1)|ynn|[ a,b,ca ][ a,b,ca ]|a,b,ca| a;b;ca | a,b,ca | A,B,CA | a,b,ca |[ ,a,,,b,,,c,a, ][32,97,44,98,44,99,97,32] a,b,ca |NoneNone\n",
    "[ca,a,bbb][]|[1,2,3][a,bbb,ca]|[a,ca,bbb]|yySome(1)Some(0)|[bbb,a,ca][2,1,3]|[a,ca,a,bbb][3,1,2,5]|[a,bbb][1,2]|[0,1,2][ca,a,bbb,ca,a,bbb][3,1,2,1,2]\n",
    "2|Some(2)y|298|[a=1,bb=5][1,5]2[a=1][1]1[a=1,bb=2][1,2]2|[a,bb][1,2]\n",
    "8| a,b,ca ||Some(5)|ynn|[ a,b,ca ][ a,b,ca ]|a,b,ca| a;b;ca | ca,b,cca | A,B,CA | a,b,ca |[ ,a,,,b,,,c,a, ][32,97,44,98,44,99,97,32] a,b,ca |NoneNone[ca,a,bbb][]|[1,2,3][a,bbb,ca]|[a,ca,bbb]|yySome(1)Some(0)|[bbb,a,ca][2,1,3]|[a,ca,a,bbb][3,1,2,5]|[a,bbb][1,2]|[0,1,2][ca,a,bbb,ca,a,bbb][3,1,2,1,2]2|Some(1)y|198|[a=5,bb=2][5,2]2[bb=2][2]1[a=1,bb=2][1,2]2|[a,bb][1,2]\n",
    "7|4, a ,b||Some(0)|yyn|[4, a ,b][4, a ,b]|4, a ,b|4; a ;b|4, 4 ,b|4, A ,B|4, a ,b|[4,,, ,a, ,,,b][52,44,32,97,32,44,98]4, a ,b|NoneNone\n",
    "[w4,a,bb][]|[3,9][a,bb,w4]|[a,w4,bb]|yySome(1)Some(1)|[bb,a,w4][3,9]|[a,w4,a,bb][9,3,5]|[a,bb][3]|[0,1][w4,a,bb,w4,a,bb][9,3,1,2]\n",
    "2|Some(4)y|498|[k4=5,a=1][5,1]2[a=1][1]1[k4=4,a=1][4,1]2|[k4,a][4,1]\n",
    "12|2.345|2.35|2|Some(19)Some(5)Some(144)Some(4)Some(0)NoneNone|-9223372036854775807|-0.004|0.00|0|Some(-9223372036854775800)NoneNoneSome(-3074457345618258602)Some(-1)NoneSome(0)\n",
    "Some(y1)y1defaultNonedefaultdefault\n",
    "8| a,b,ca ||Some(1)|ynn|[ a,b,ca ][ a,b,ca ]|a,b,ca| a;b;ca | a,b,ca | A,B,CA | a,b,ca |[ ,a,,,b,,,c,a, ][32,97,44,98,44,99,97,32] a,b,ca |NoneNone3[a=1,bb=2][1,2]2\n",
);

#[test]
fn every_built_in_of_the_families_agrees_on_empty_shared_and_unique_arguments() {
    let ws = workspace(&[("t.rift", FAMILIES)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let o = agree_in_every_mode(&ws, main, &[], None, "families");
    assert_eq!(o.output, FAMILIES_OUTPUT);
    assert_eq!(o.result, Ok("Unit".into()));
    for mode in MODES {
        no_leak(&ws, main, &[], mode, None, "families");
    }
}

/// The arguments each family's function runs with at every step limit: an empty value,
/// and a value nothing else holds.
fn family_runs() -> Vec<(&'static str, Vec<Value>)> {
    vec![
        ("texts", vec![Value::text(" a,b,ca "), Value::text("a")]),
        ("texts", vec![Value::text(""), Value::text("")]),
        ("numbers", vec![Value::Int(12), Value::F64(2.345)]),
        (
            "lists",
            vec![
                texts(&["ca", "a", "bbb"]),
                ints(&[3, 1, 2]),
                Value::text("a"),
            ],
        ),
        ("lists", vec![texts(&[]), ints(&[]), Value::text("")]),
        (
            "maps",
            vec![text_map(&[("a", 1), ("bb", 2)]), Value::text("bb")],
        ),
        ("maps", vec![text_map(&[]), Value::text("")]),
    ]
}

#[test]
fn each_family_agrees_at_every_step_limit_from_1_to_300_and_leaks_nothing() {
    let ws = workspace(&[("t.rift", FAMILIES)]);
    for (name, args) in family_runs() {
        let entry = ws.lookup("t", name).unwrap();
        let mut stopped = 0;
        for limit in 1..=300 {
            let what = format!("{name} at limit {limit}");
            let o = agree_in_every_mode(&ws, entry, &args, Some(limit), &what);
            stopped += o.result.is_err() as u32;
            for mode in MODES {
                no_leak(&ws, entry, &args, mode, Some(limit), &what);
            }
        }
        assert!(stopped > 20, "{name}: {stopped}");
    }
}

/// Each failing built-in, two calls below the entry.
const ERRORS: &str = r#"module t

function slice_text(s: Text) -> Text {
  return text_slice(s, 2, 9)
}

function split_text(s: Text) -> List<Text> {
  return text_split(s, "")
}

function replace_text(s: Text) -> Text {
  return text_replace(s, "", "x")
}

function codes_text(codes: List<I64>) -> Text {
  return text_of_codes(codes)
}

function fixed(x: F64) -> Text {
  return text_of_f64_fixed(x, 18)
}

function slice_list(items: List<Text>) -> List<Text> {
  return list_slice<Text>(items, 1, 7)
}

function insert(items: List<Text>) -> List<Text> {
  return list_insert<Text>(items, 9, "x")
}

function remove(items: List<I64>) -> List<I64> {
  return list_remove<I64>(items, -1)
}

function range(n: I64) -> List<I64> {
  return list_range(0, n)
}

function by_keys(items: List<Text>) -> List<Text> {
  return list_sort_by_keys<Text, I64>(items, [1])
}

function set(items: List<Text>) -> List<Text> {
  return list_set<Text>(items, 5, "x")
}

function run(which: I64) -> I64 {
  const t = "abc"
  const l = ["p", "q"]
  if which == 0 {
    return text_length(slice_text(t))
  }
  if which == 1 {
    return list_length<Text>(split_text(t))
  }
  if which == 2 {
    return text_length(replace_text(t))
  }
  if which == 3 {
    return text_length(codes_text([97, -5]))
  }
  if which == 4 {
    return text_length(fixed(1.5))
  }
  if which == 5 {
    return list_length<Text>(slice_list(l))
  }
  if which == 6 {
    return list_length<Text>(insert(l))
  }
  if which == 7 {
    return list_length<I64>(remove([1, 2]))
  }
  if which == 8 {
    return list_length<I64>(range(9223372036854775807))
  }
  if which == 9 {
    return list_length<Text>(by_keys(l))
  }
  return list_length<Text>(set(l))
}
"#;

#[test]
fn each_failing_built_in_stops_at_the_same_site_with_the_same_message_and_frames() {
    let ws = workspace(&[("t.rift", ERRORS)]);
    let run = ws.lookup("t", "run").unwrap();
    let messages = [
        "text_slice from 2 to 9 is outside the text (length 3)",
        "text_split needs a separator that is not empty",
        "text_replace needs a text to replace that is not empty",
        "-5 is not a Unicode character code",
        "text_of_f64_fixed needs 0 to 17 decimals, but got 18",
        "list_slice from 1 to 7 is outside the list (length 2)",
        "list_insert at 9 is outside the list (length 2)",
        "index -1 is outside the list (length 2)",
        "list_range from 0 to 9223372036854775807 needs more memory than there is",
        "list_sort_by_keys needs one key per item, but has 1 keys for 2 items",
        "index 5 is outside the list (length 2)",
    ];
    for (which, want) in messages.iter().enumerate() {
        let what = format!("case {which}");
        let o = agree_in_every_mode(&ws, run, &[Value::Int(which as i64)], None, &what);
        assert_eq!(message(&o), *want, "{what}");
        assert_eq!(frame_names(&o).len(), 2, "{what}: {o:?}");
        assert_eq!(frame_names(&o)[1], "t.run", "{what}");
        for mode in MODES {
            no_leak(&ws, run, &[Value::Int(which as i64)], mode, None, &what);
        }
    }
}

/// A loop of reading built-ins on three parameters, which it only reads.
const READS: &str = r#"module t

function reads(s: Text, words: List<Text>, m: Map<Text, I64>, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    total = total + text_length(s) + map_get_or<Text, I64>(m, s, 1) + map_size<Text, I64>(m)
    if text_contains(s, s) && list_contains<Text>(words, s) && map_has<Text, I64>(m, s) {
      total = total + 1
    }
    i = i + 1
  }
  return total
}
"#;

#[test]
fn a_million_calls_of_reading_built_ins_borrow_their_arguments_and_leave_the_counts_as_they_were() {
    let ws = workspace(&[("t.rift", READS)]);
    assert_eq!(borrowed(&ws, "reads"), [true, true, true]);
    let reads = form(&ws, "reads");
    assert!(!reads.contains("dup") && !reads.contains("drop"), "{reads}");
    assert!(reads.contains("extern text_length(&v0)"), "{reads}");
    let entry = ws.lookup("t", "reads").unwrap();
    let s = Value::text("abc");
    let words = texts(&["x", "abc"]);
    let m = text_map(&[("abc", 5)]);
    let start = (s.count(), m.count());
    for mode in MODES {
        let n = if mode == Native::Off {
            10_000
        } else {
            1_000_000
        };
        let args = vec![s.clone(), words.clone(), m.clone(), Value::Int(n)];
        let (o, _) = run_entry(&ws, entry, args, mode, None);
        assert_eq!(o.result, Ok(format!("Int({})", n * 10)), "{mode:?}");
        assert_eq!((s.count(), m.count()), start, "{mode:?}");
    }
}

/// `map_get_or` on a hit and a miss, with a number and a text value.
const LOOKUPS: &str = r#"module t

function lookups(m: Map<Text, I64>, tm: Map<Text, Text>, hit: Text, miss: Text, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    total = total + map_get_or<Text, I64>(m, hit, 0) + map_get_or<Text, I64>(m, miss, 1)
    total = total + text_length(map_get_or<Text, Text>(tm, hit, "")) + text_length(map_get_or<Text, Text>(tm, miss, "dd"))
    i = i + 1
  }
  return total
}
"#;

#[test]
fn map_get_or_makes_no_allocation_on_a_hit_or_a_miss_in_every_mode() {
    let ws = workspace(&[("t.rift", LOOKUPS)]);
    let lookups = form(&ws, "lookups");
    assert!(lookups.contains("extern map_get_or("), "{lookups}");
    assert!(!lookups.contains("call prelude.map_get_or"), "{lookups}");
    let entry = ws.lookup("t", "lookups").unwrap();
    let m = text_map(&[("k", 4)]);
    let mut tm = Map::default();
    tm.make_mut()
        .insert(Key(Value::text("k")), Value::text("three"));
    let tm = Value::Map(tm);
    let args = |n: i64| {
        vec![
            m.clone(),
            tm.clone(),
            Value::text("k"),
            Value::text("q"),
            Value::Int(n),
        ]
    };
    for mode in MODES {
        // The first run makes the code; the two after it differ only in the passes.
        run_entry(&ws, entry, args(1), mode, None);
        let (few, few_made) = counting::made_by(|| run_entry(&ws, entry, args(10), mode, None).0);
        let (many, many_made) =
            counting::made_by(|| run_entry(&ws, entry, args(100_000), mode, None).0);
        assert_eq!(few.result, Ok("Int(120)".into()), "{mode:?}");
        assert_eq!(many.result, Ok("Int(1200000)".into()), "{mode:?}");
        assert_eq!(few_made, many_made, "{mode:?}");
    }
}

/// Built-ins between effects, so a trace holds what they computed.
const TRACED: &str = r#"module t

function main() -> Unit
effects { io, env }
{
  var counts = map_empty<Text, I64>()
  for arg in program_args() {
    for w in text_split(text_lower(arg), ",") {
      counts = map_set<Text, I64>(counts, w, map_get_or<Text, I64>(counts, w, 0) + 1)
      print(w + "=" + text_of_int(map_get_or<Text, I64>(counts, w, 0)))
    }
  }
  print(text_join(map_keys<Text, I64>(counts), " "))
}
"#;

fn record_traced(mode: Native) -> (String, String) {
    let ws = workspace(&[("t.rift", TRACED)]);
    let mut out = Vec::new();
    let args = vec!["A,b".to_string(), "b,C,a".to_string()];
    let mut host = LiveHost::new(&mut out, true).with_args(args);
    assert_eq!(run_with(&ws, mode, &mut host), "Unit");
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        waiting: false,
        returned: None,
    };
    drop(host);
    (write_trace(&trace), String::from_utf8(out).unwrap())
}

#[test]
fn a_trace_of_built_ins_between_effects_records_and_replays_the_same_in_every_mode() {
    let ws = workspace(&[("t.rift", TRACED)]);
    let (base, base_out) = record_traced(Native::Off);
    assert_eq!(base_out, "a=1\nb=1\nb=2\nc=1\na=2\na b c\n");
    for mode in MODES {
        let (trace, out) = record_traced(mode);
        assert_eq!(trace, base, "{mode:?}");
        assert_eq!(out, base_out, "{mode:?}");
        let recorded = read_trace(&base).unwrap();
        let n = recorded.entries.len();
        let mut again = Vec::new();
        let mut replay = ReplayHost::new(&mut again, recorded);
        assert_eq!(run_with(&ws, mode, &mut replay), "Unit");
        assert_eq!(replay.divergence, None);
        assert_eq!(replay.matched(), n);
        drop(replay);
        assert_eq!(String::from_utf8(again).unwrap(), base_out);
    }
}

#[test]
fn an_effect_the_host_refuses_stops_at_the_same_site_in_every_mode() {
    let ws = workspace(&[("t.rift", TRACED)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let mut outcomes = Vec::new();
    for mode in MODES {
        let empty = Trace {
            entry: "t.main".into(),
            program: "p".into(),
            entries: Vec::new(),
            waiting: false,
            returned: None,
        };
        let mut out = Vec::new();
        let mut replay = ReplayHost::new(&mut out, empty);
        let limits = Limits {
            max_steps: None,
            native: mode,
            tasks: 1,
        };
        let r = vm::run(&ws, main, Vec::new(), &mut replay, limits);
        let trap = r.expect_err("a replay of an empty trace stops at the first effect");
        outcomes.push(failure(&ws, trap));
    }
    assert_eq!(outcomes[0], outcomes[1]);
    assert_eq!(outcomes[0], outcomes[2]);
    assert_eq!(outcomes[0].frames.len(), 1, "{:?}", outcomes[0]);
}

/// `list_sort` of a list of each integer type that the caller still holds, followed by
/// the caller's list, and of a list the function built and nothing else holds.
const SORTS: &str = r#"module t

function sort_i64(xs: List<I64>) -> List<I64> {
  const sorted = list_sort<I64>(xs)
  return list_concat<I64>(sorted, xs)
}

function sort_i32(xs: List<I32>) -> List<I32> {
  const sorted = list_sort<I32>(xs)
  return list_concat<I32>(sorted, xs)
}

function sort_u8(xs: List<U8>) -> List<U8> {
  const sorted = list_sort<U8>(xs)
  return list_concat<U8>(sorted, xs)
}

function sort_u32(xs: List<U32>) -> List<U32> {
  const sorted = list_sort<U32>(xs)
  return list_concat<U32>(sorted, xs)
}

function sort_u64(xs: List<U64>) -> List<U64> {
  const sorted = list_sort<U64>(xs)
  return list_concat<U64>(sorted, xs)
}

function sort_own(n: I64, spread: I64) -> List<I64> {
  var xs: List<I64> = []
  var seed = 42
  var i = 0
  while i < n {
    seed = seed * 48271 % 2147483647
    xs = list_push<I64>(xs, seed % spread - spread / 2)
    i = i + 1
  }
  return list_sort<I64>(xs)
}
"#;

/// A seeded generator, so a failure repeats.
fn next(state: &mut u64) -> u64 {
    *state ^= *state >> 12;
    *state ^= *state << 25;
    *state ^= *state >> 27;
    state.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

#[test]
fn list_sort_of_each_integer_type_agrees_with_a_comparison_sort_in_every_mode() {
    let ws = workspace(&[("t.rift", SORTS)]);
    // Each type's function, the smallest and the largest word of a list of the type,
    // and whether the type's order is the unsigned order of the words.
    let kinds: [(&str, i64, i64, bool); 5] = [
        ("sort_i64", i64::MIN, i64::MAX, false),
        ("sort_i32", i32::MIN as i64, i32::MAX as i64, false),
        ("sort_u8", 0, u8::MAX as i64, false),
        ("sort_u32", 0, u32::MAX as i64, false),
        // A `U64` is held as its bits: 0 to the largest `U64`, which is the word -1.
        ("sort_u64", 0, -1, true),
    ];
    let mut state = 0x5EED_0100;
    for (name, low, high, unsigned) in kinds {
        let entry = ws.lookup("t", name).unwrap();
        let width = (high as u64).wrapping_sub(low as u64) as u128 + 1;
        for n in [0usize, 1, 2, 255, 256, 257, 100_000] {
            let any = |state: &mut u64| {
                (low as u64).wrapping_add((next(state) as u128 % width) as u64) as i64
            };
            let random: Vec<i64> = (0..n).map(|_| any(&mut state)).collect();
            let mut ascending = random.clone();
            if unsigned {
                ascending.sort_unstable_by_key(|&w| w as u64);
            } else {
                ascending.sort_unstable();
            }
            let descending: Vec<i64> = ascending.iter().rev().copied().collect();
            let ends: Vec<i64> = (0..n)
                .map(|i| match i % 4 {
                    0 => low,
                    1 => high,
                    _ => any(&mut state),
                })
                .collect();
            let near: Vec<i64> = (0..n)
                .map(|_| (low as u64).wrapping_add(next(&mut state) % 200) as i64)
                .collect();
            let shapes = [
                ("random", random),
                ("ascending", ascending),
                ("descending", descending),
                ("equal", vec![high; n]),
                ("the ends", ends),
                ("near the smallest", near),
            ];
            for (shape, words) in shapes {
                let what = format!("{name} of {n} {shape}");
                let mut want = words.clone();
                if unsigned {
                    want.sort_unstable_by_key(|&w| w as u64);
                } else {
                    want.sort_unstable();
                }
                want.extend_from_slice(&words);
                let arg = ints(&words);
                // The runs get copies of `arg`, which this test still holds.
                let args = std::slice::from_ref(&arg);
                let o = agree_in_every_mode(&ws, entry, args, None, &what);
                assert_eq!(o.result, Ok(format!("{:?}", ints(&want))), "{what}");
                assert_eq!(arg, ints(&words), "the caller's list changed: {what}");
            }
        }
    }
}

#[test]
fn list_sort_of_a_list_nothing_else_holds_agrees_in_every_mode_and_leaks_nothing() {
    let ws = workspace(&[("t.rift", SORTS)]);
    let entry = ws.lookup("t", "sort_own").unwrap();
    for n in [0i64, 1, 2, 255, 256, 257, 100_000] {
        // Words in one digit, in three, and in four with negative numbers.
        for spread in [200i64, 1_000_000, 2_000_000_000] {
            let what = format!("{n} words of spread {spread}");
            let mut seed = 42i64;
            let mut want: Vec<i64> = (0..n)
                .map(|_| {
                    seed = seed * 48271 % 2147483647;
                    seed % spread - spread / 2
                })
                .collect();
            want.sort_unstable();
            let args = [Value::Int(n), Value::Int(spread)];
            let o = agree_in_every_mode(&ws, entry, &args, None, &what);
            assert_eq!(o.result, Ok(format!("{:?}", ints(&want))), "{what}");
        }
    }
    for mode in MODES {
        let args = [Value::Int(5000), Value::Int(1_000_000)];
        no_leak(&ws, entry, &args, mode, None, "sort_own");
    }
}

/// A `map_get_or` and then a `map_set` of the same map, with the key the lookup found,
/// with another key, with another map, and with the map changed between the two; and
/// `map_update`, whose take and put are a lookup and a set too. A set after a lookup
/// of its key hashes nothing (`MapData::insert_noted`), and each function must give
/// what a set that looks its key up again gives.
const GET_THEN_SET: &str = r#"module t

type Holder = record {
  map: Map<Text, I64>
  spare: I64
}

function bump(n: I64) -> I64 {
  return n + 1
}

function name(i: I64) -> Text {
  return "k" + text_of_int(i % 7)
}

function shown(m: Map<Text, I64>) -> Text {
  var out = ""
  for k in map_keys<Text, I64>(m) {
    out = out + k + "=" + text_of_int(map_get_or<Text, I64>(m, k, -1)) + " "
  }
  return out
}

function count(n: I64, distinct: I64) -> Text {
  var m = map_empty<Text, I64>()
  var i = 0
  while i < n {
    const k = "k" + text_of_int(i * 7 % distinct)
    m = map_set<Text, I64>(m, k, map_get_or<Text, I64>(m, k, 0) + 1)
    i = i + 1
  }
  return shown(m)
}

function count_with_a_call(n: I64, distinct: I64) -> I64 {
  var m = map_empty<I64, I64>()
  var i = 0
  while i < n {
    const k = i * 7 % distinct
    m = map_set<I64, I64>(m, k, bump(map_get_or<I64, I64>(m, k, 0)))
    i = i + 1
  }
  var sum = 0
  for k in map_keys<I64, I64>(m) {
    sum = sum * 31 % 1000000007 + k * map_get_or<I64, I64>(m, k, 0)
  }
  return sum
}

function count_shared(n: I64) -> Text {
  var m = map_empty<Text, I64>()
  var before = m
  var i = 0
  while i < n {
    const k = name(i)
    before = m
    m = map_set<Text, I64>(m, k, map_get_or<Text, I64>(m, k, 0) + 1)
    i = i + 1
  }
  return shown(before) + "| " + shown(m)
}

function count_in_a_field(n: I64) -> Text {
  var h = Holder { map: map_empty<Text, I64>(), spare: 0 }
  var i = 0
  while i < n {
    h = Holder { ..h, map: map_set<Text, I64>(h.map, name(i), map_get_or<Text, I64>(h.map, name(i), 0) + 1) }
    i = i + 1
  }
  return shown(h.map)
}

function other_keys_and_maps(n: I64) -> Text {
  var m = map_empty<Text, I64>()
  var o = map_empty<Text, I64>()
  var i = 0
  while i < n {
    const a = name(i)
    const b = name(i + 1)
    m = map_set<Text, I64>(m, b, map_get_or<Text, I64>(m, a, 0) + 1)
    m = map_set<Text, I64>(m, a, map_get_or<Text, I64>(m, a, 0) + map_get_or<Text, I64>(m, b, 0))
    o = map_set<Text, I64>(o, a, map_get_or<Text, I64>(m, a, 0) + 1)
    m = map_set<Text, I64>(m, a, map_get_or<Text, I64>(o, a, 0) + 1)
    const got = map_get_or<Text, I64>(m, b, 0)
    m = map_remove<Text, I64>(m, b)
    m = map_set<Text, I64>(m, b, got + i)
    const kept = map_get_or<Text, I64>(m, a, 0)
    m = map_remove<Text, I64>(m, name(i + 3))
    m = map_set<Text, I64>(m, a, kept * 2)
    i = i + 1
  }
  return shown(m) + "| " + shown(o)
}

function update(n: I64, distinct: I64) -> Text {
  var m = map_empty<Text, I64>()
  var i = 0
  while i < n {
    const k = "k" + text_of_int(i * 7 % distinct)
    const add = i
    m = map_update<Text, I64>(m, k, 0, fn(v: I64) -> I64 { return v + add })
    m = map_update<Text, I64>(m, k, 0, bump)
    i = i + 1
  }
  return shown(m)
}

function add_to_each(m: Map<Text, I64>, n: I64) -> Text {
  var counts = m
  var i = 0
  while i < n {
    const k = name(i)
    counts = map_set<Text, I64>(counts, k, map_get_or<Text, I64>(counts, k, 0) + 1)
    i = i + 1
  }
  return shown(counts)
}

function update_each(m: Map<Text, I64>, n: I64) -> Text {
  var counts = m
  var i = 0
  while i < n {
    counts = map_update<Text, I64>(counts, name(i), 0, bump)
    i = i + 1
  }
  return shown(counts)
}
"#;

/// A map as the tests below expect it: its entries in insertion order.
#[derive(Default)]
struct Model(Vec<(String, i64)>);

impl Model {
    fn get(&self, key: &str) -> i64 {
        self.0.iter().find(|e| e.0 == key).map_or(0, |e| e.1)
    }

    fn set(&mut self, key: &str, value: i64) {
        match self.0.iter_mut().find(|e| e.0 == key) {
            Some(e) => e.1 = value,
            None => self.0.push((key.into(), value)),
        }
    }

    fn remove(&mut self, key: &str) {
        self.0.retain(|e| e.0 != key);
    }

    /// What the program's `shown` returns.
    fn shown(&self) -> String {
        self.0.iter().map(|(k, v)| format!("{k}={v} ")).collect()
    }
}

fn text_result(text: &str) -> Result<String, Failure> {
    Ok(format!("{:?}", Value::text(text)))
}

#[test]
fn a_set_after_a_lookup_gives_the_map_of_a_plain_set_in_every_mode() {
    let ws = workspace(&[("t.rift", GET_THEN_SET)]);
    let name = |i: i64| format!("k{}", i % 7);
    // Three keys, then enough new keys for the table to get its index and to grow it
    // several times.
    for (n, distinct) in [(0i64, 1i64), (40, 3), (9, 9), (3000, 700)] {
        let what = format!("{n} words, {distinct} distinct");
        let mut m = Model::default();
        for i in 0..n {
            let k = format!("k{}", i * 7 % distinct);
            m.set(&k, m.get(&k) + 1);
        }
        let args = [Value::Int(n), Value::Int(distinct)];
        let entry = ws.lookup("t", "count").unwrap();
        let o = agree_in_every_mode(&ws, entry, &args, None, &what);
        assert_eq!(o.result, text_result(&m.shown()), "count: {what}");

        let mut sum = 0i64;
        for (k, v) in &m.0 {
            sum = sum * 31 % 1_000_000_007 + k[1..].parse::<i64>().unwrap() * v;
        }
        let entry = ws.lookup("t", "count_with_a_call").unwrap();
        let o = agree_in_every_mode(&ws, entry, &args, None, &what);
        assert_eq!(
            o.result,
            Ok(format!("{:?}", Value::Int(sum))),
            "a call: {what}"
        );

        let mut m = Model::default();
        for i in 0..n {
            let k = format!("k{}", i * 7 % distinct);
            m.set(&k, m.get(&k) + i);
            m.set(&k, m.get(&k) + 1);
        }
        let entry = ws.lookup("t", "update").unwrap();
        let o = agree_in_every_mode(&ws, entry, &args, None, &what);
        assert_eq!(o.result, text_result(&m.shown()), "update: {what}");
    }
    for n in [0i64, 1, 8, 50] {
        let what = format!("{n} rounds");
        let (mut before, mut m) = (Model::default(), Model::default());
        for i in 0..n {
            before = Model(m.0.clone());
            m.set(&name(i), m.get(&name(i)) + 1);
        }
        let entry = ws.lookup("t", "count_shared").unwrap();
        let o = agree_in_every_mode(&ws, entry, &[Value::Int(n)], None, &what);
        let want = format!("{}| {}", before.shown(), m.shown());
        assert_eq!(o.result, text_result(&want), "shared: {what}");

        let entry = ws.lookup("t", "count_in_a_field").unwrap();
        let o = agree_in_every_mode(&ws, entry, &[Value::Int(n)], None, &what);
        assert_eq!(o.result, text_result(&m.shown()), "a field: {what}");

        let (mut m, mut other) = (Model::default(), Model::default());
        for i in 0..n {
            let (a, b) = (name(i), name(i + 1));
            m.set(&b, m.get(&a) + 1);
            m.set(&a, m.get(&a) + m.get(&b));
            other.set(&a, m.get(&a) + 1);
            m.set(&a, other.get(&a) + 1);
            let got = m.get(&b);
            m.remove(&b);
            m.set(&b, got + i);
            let kept = m.get(&a);
            m.remove(&name(i + 3));
            m.set(&a, kept * 2);
        }
        let entry = ws.lookup("t", "other_keys_and_maps").unwrap();
        let o = agree_in_every_mode(&ws, entry, &[Value::Int(n)], None, &what);
        let want = format!("{}| {}", m.shown(), other.shown());
        assert_eq!(o.result, text_result(&want), "other keys: {what}");
    }
}

#[test]
fn a_set_after_a_lookup_agrees_at_every_step_limit_and_leaks_nothing() {
    let ws = workspace(&[("t.rift", GET_THEN_SET)]);
    let runs: [(&str, Vec<Value>); 5] = [
        ("count", vec![Value::Int(12), Value::Int(5)]),
        ("count_with_a_call", vec![Value::Int(12), Value::Int(5)]),
        ("count_shared", vec![Value::Int(6)]),
        ("other_keys_and_maps", vec![Value::Int(3)]),
        ("update", vec![Value::Int(8), Value::Int(3)]),
    ];
    for (name, args) in runs {
        let entry = ws.lookup("t", name).unwrap();
        let mut stopped = 0;
        for limit in 1..=200 {
            let what = format!("{name} at limit {limit}");
            let o = agree_in_every_mode(&ws, entry, &args, Some(limit), &what);
            stopped += o.result.is_err() as u32;
            for mode in MODES {
                no_leak(&ws, entry, &args, mode, Some(limit), &what);
            }
        }
        assert!(stopped > 20, "{name}: {stopped}");
    }
}

#[test]
fn an_overflow_between_a_lookup_and_its_set_stops_the_same_way_and_leaves_the_callers_map() {
    let ws = workspace(&[("t.rift", GET_THEN_SET)]);
    // The key the loop reaches first, and one it reaches after it set others.
    for full in ["k0", "k4"] {
        for name in ["add_to_each", "update_each"] {
            let what = format!("{name} with {full} at the largest I64");
            let entry = ws.lookup("t", name).unwrap();
            let entries = [("k1", 5), (full, i64::MAX), ("k9", 9)];
            let map = text_map(&entries);
            let args = [map.clone(), Value::Int(10)];
            let o = agree_in_every_mode(&ws, entry, &args, None, &what);
            assert!(message(&o).contains("overflow"), "{what}: {o:?}");
            let function = format!("t.{name}");
            assert_eq!(frame_names(&o).last(), Some(&function.as_str()), "{what}");
            assert_eq!(map, text_map(&entries), "the caller's map changed: {what}");
            for mode in MODES {
                no_leak(&ws, entry, &args, mode, None, &what);
            }
            // The same calls with no overflow change only the function's own copy.
            let entries = [("k1", 5), (full, 7), ("k9", 9)];
            let map = text_map(&entries);
            let args = [map.clone(), Value::Int(10)];
            let o = agree_in_every_mode(&ws, entry, &args, None, &what);
            let mut m = Model(entries.iter().map(|&(k, v)| (k.into(), v)).collect());
            for i in 0..10 {
                let k = format!("k{}", i % 7);
                m.set(&k, m.get(&k) + 1);
            }
            assert_eq!(o.result, text_result(&m.shown()), "{what}");
            assert_eq!(map, text_map(&entries), "the caller's map changed: {what}");
        }
    }
}
