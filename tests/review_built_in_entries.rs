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
  out = out + "|" + show_opt(text_find_last(s, part))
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
    "0|||Some(0)|Some(0)|yyy|[][]||||||[][]|NoneNone\n",
    "[][]|[][]|[]|nnNoneNone|[][]|[][5]|[][][1,2]\n",
    "0|Nonen|9998|[=5][5]1[][]0[][]0|[][]\n",
    "8| a,b,ca ||Some(1)|Some(6)|ynn|[ a,b,ca ][ a,b,ca ]|a,b,ca| a;b;ca | a,b,ca | A,B,CA | a,b,ca |[ ,a,,,b,,,c,a, ][32,97,44,98,44,99,97,32] a,b,ca |NoneNone\n",
    "[ca,a,bbb][]|[1,2,3][a,bbb,ca]|[a,ca,bbb]|yySome(1)Some(0)|[bbb,a,ca][2,1,3]|[a,ca,a,bbb][3,1,2,5]|[a,bbb][1,2]|[0,1,2][ca,a,bbb,ca,a,bbb][3,1,2,1,2]\n",
    "2|Some(2)y|298|[a=1,bb=5][1,5]2[a=1][1]1[a=1,bb=2][1,2]2|[a,bb][1,2]\n",
    "8| a,b,ca ||Some(5)|Some(5)|ynn|[ a,b,ca ][ a,b,ca ]|a,b,ca| a;b;ca | ca,b,cca | A,B,CA | a,b,ca |[ ,a,,,b,,,c,a, ][32,97,44,98,44,99,97,32] a,b,ca |NoneNone[ca,a,bbb][]|[1,2,3][a,bbb,ca]|[a,ca,bbb]|yySome(1)Some(0)|[bbb,a,ca][2,1,3]|[a,ca,a,bbb][3,1,2,5]|[a,bbb][1,2]|[0,1,2][ca,a,bbb,ca,a,bbb][3,1,2,1,2]2|Some(1)y|198|[a=5,bb=2][5,2]2[bb=2][2]1[a=1,bb=2][1,2]2|[a,bb][1,2]\n",
    "7|4, a ,b||Some(0)|Some(0)|yyn|[4, a ,b][4, a ,b]|4, a ,b|4; a ;b|4, 4 ,b|4, A ,B|4, a ,b|[4,,, ,a, ,,,b][52,44,32,97,32,44,98]4, a ,b|NoneNone\n",
    "[w4,a,bb][]|[3,9][a,bb,w4]|[a,w4,bb]|yySome(1)Some(1)|[bb,a,w4][3,9]|[a,w4,a,bb][9,3,5]|[a,bb][3]|[0,1][w4,a,bb,w4,a,bb][9,3,1,2]\n",
    "2|Some(4)y|498|[k4=5,a=1][5,1]2[a=1][1]1[k4=4,a=1][4,1]2|[k4,a][4,1]\n",
    "12|2.345|2.35|2|Some(19)Some(5)Some(144)Some(4)Some(0)NoneNone|-9223372036854775807|-0.004|0.00|0|Some(-9223372036854775800)NoneNoneSome(-3074457345618258602)Some(-1)NoneSome(0)\n",
    "Some(y1)y1defaultNonedefaultdefault\n",
    "8| a,b,ca ||Some(1)|Some(6)|ynn|[ a,b,ca ][ a,b,ca ]|a,b,ca| a;b;ca | a,b,ca | A,B,CA | a,b,ca |[ ,a,,,b,,,c,a, ][32,97,44,98,44,99,97,32] a,b,ca |NoneNone3[a=1,bb=2][1,2]2\n",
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

/// Sorts of integers by each way `list_sort` has (by counting, by radix, and by
/// comparison for few values in many digits and for a short list), and sets after
/// lookups on maps of each key type, with an effect after each, so that a trace has
/// what each computed.
const TRACED_SORTS_AND_MAPS: &str = r#"module t

function numbers(n: I64, spread: I64, seed: I64) -> List<I64> {
  var xs: List<I64> = []
  var s = seed
  var i = 0
  while i < n {
    s = s * 48271 % 2147483647
    xs = list_push<I64>(xs, s % spread - spread / 2)
    i = i + 1
  }
  return xs
}

function sum_of(xs: List<I64>) -> I64 {
  var check = 0
  for x in xs {
    check = (check * 31 + x) % 1000000007
  }
  return check
}

function main() -> Unit
effects { io, env }
{
  for arg in program_args() {
    const seed = text_length(arg) + 41
    print("one digit " + text_of_int(sum_of(list_sort<I64>(numbers(600, 200, seed)))))
    print("radix " + text_of_int(sum_of(list_sort<I64>(numbers(600, 1000000, seed)))))
    print("short " + text_of_int(sum_of(list_sort<I64>(numbers(40, 1000000, seed)))))
    var few: List<I64> = []
    for x in numbers(600, 4, seed) {
      few = list_push<I64>(few, x * 2305843009213693952 + x)
    }
    print("few values " + text_of_int(sum_of(list_sort<I64>(few))))
    var texts = map_empty<Text, I64>()
    var bytes = map_empty<Bytes, I64>()
    var bools = map_empty<Bool, I64>()
    var ints = map_empty<I64, I64>()
    for w in text_split(arg, ",") {
      texts = map_set<Text, I64>(texts, w, map_get_or<Text, I64>(texts, w, 0) + 1)
      const b = bytes_of_text(w)
      bytes = map_set<Bytes, I64>(bytes, b, map_get_or<Bytes, I64>(bytes, b, 0) + 2)
      const long = text_length(w) > 1
      bools = map_set<Bool, I64>(bools, long, map_get_or<Bool, I64>(bools, long, 0) + 3)
      ints = map_update<I64, I64>(ints, text_length(w), 0, fn(v: I64) -> I64 { return v + 4 })
      print(w + " " + text_of_int(map_get_or<Text, I64>(texts, w, 0)) + " " + text_of_int(map_get_or<Bytes, I64>(bytes, b, 0)) + " " + text_of_int(map_get_or<Bool, I64>(bools, long, 0)) + " " + text_of_int(map_get_or<I64, I64>(ints, text_length(w), 0)))
    }
    print(text_join(map_keys<Text, I64>(texts), " "))
  }
}
"#;

/// Runs `src` in `mode` with the program arguments `args` and returns its trace and
/// what it printed.
fn record_traced(src: &str, args: &[&str], mode: Native) -> (String, String) {
    let ws = workspace(&[("t.rift", src)]);
    let mut out = Vec::new();
    let args = args.iter().map(|a| a.to_string()).collect();
    let mut host = LiveHost::new(&mut out, true).with_args(args);
    assert_eq!(run_with(&ws, mode, &mut host), "Unit");
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        waiting: false,
        stopped: None,
        returned: None,
    };
    drop(host);
    (write_trace(&trace), String::from_utf8(out).unwrap())
}

/// Records `src` with `args` in each mode, checks that each trace and output is the
/// `off` mode's, and replays that trace in each mode. Returns the output.
fn traces_and_replays_agree(src: &str, args: &[&str]) -> String {
    let ws = workspace(&[("t.rift", src)]);
    let (base, base_out) = record_traced(src, args, Native::Off);
    for mode in MODES {
        let (trace, out) = record_traced(src, args, mode);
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
    base_out
}

#[test]
fn a_trace_of_built_ins_between_effects_records_and_replays_the_same_in_every_mode() {
    let out = traces_and_replays_agree(TRACED, &["A,b", "b,C,a"]);
    assert_eq!(out, "a=1\nb=1\nb=2\nc=1\na=2\na b c\n");
}

#[test]
fn a_trace_of_sorts_and_of_sets_after_lookups_records_and_replays_the_same_in_every_mode() {
    let out = traces_and_replays_agree(TRACED_SORTS_AND_MAPS, &["a,bb,a", "bb,c,bb,ddd"]);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 17, "{out}");
    // The sorts, against the same lists sorted here.
    for (arg, at) in [("a,bb,a", 0), ("bb,c,bb,ddd", 8)] {
        let numbers = |n: i64, spread: i64| {
            let mut s = arg.len() as i64 + 41;
            let mut xs: Vec<i64> = (0..n)
                .map(|_| {
                    s = s * 48271 % 2147483647;
                    s % spread - spread / 2
                })
                .collect();
            xs.sort_unstable();
            xs
        };
        let sum = |xs: &[i64]| {
            let m = 1_000_000_007i128;
            xs.iter().fold(0i128, |t, &x| (t * 31 + x as i128) % m) as i64
        };
        // Rift's `%` of a negative number is the remainder of the division, as Rust's.
        assert_eq!(lines[at], format!("one digit {}", sum(&numbers(600, 200))));
        assert_eq!(
            lines[at + 1],
            format!("radix {}", sum(&numbers(600, 1000000)))
        );
        assert_eq!(
            lines[at + 2],
            format!("short {}", sum(&numbers(40, 1000000)))
        );
        let mut few: Vec<i64> = (numbers(600, 4).iter())
            .map(|x| x * 2305843009213693952 + x)
            .collect();
        few.sort_unstable();
        assert_eq!(lines[at + 3], format!("few values {}", sum(&few)));
    }
    assert_eq!(
        lines[4..8],
        ["a 1 2 3 4", "bb 1 2 3 4", "a 2 4 6 8", "a bb"]
    );
    assert_eq!(
        lines[12..17],
        [
            "bb 1 2 3 4",
            "c 1 2 3 4",
            "bb 2 4 6 8",
            "ddd 1 2 9 4",
            "bb c ddd"
        ]
    );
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
            stopped: None,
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

/// Tasks that read one map and a task that sets keys of its own copy of it; a map sent
/// on a channel and a map given to a spawned task, each set there after a lookup here.
/// A lookup notes an entry in the map it reads (`map::Noted`), so these are the
/// programs in which a note is written while another task reads or copies the map.
const SHARED_MAPS: &str = r#"module t

type Config = record {
  limits: Map<I64, I64>
  name: Text
}

function reader(c: Config, seed: I64, n: I64) -> I64 {
  var total = seed
  var i = 0
  while i < n {
    total = (total + map_get_or<I64, I64>(c.limits, (i + seed) % 64, 0)) % 1000000007
    i = i + 1
  }
  return total
}

function writer(c: Config, n: I64) -> I64 {
  var own = c.limits
  var i = 0
  while i < n {
    const k = i * 7 % 80
    own = map_set<I64, I64>(own, k, map_get_or<I64, I64>(own, k, 0) + 1)
    i = i + 1
  }
  var total = 0
  for k in map_keys<I64, I64>(own) {
    total = (total * 31 + k * map_get_or<I64, I64>(own, k, 0)) % 1000000007
  }
  return total
}

function shared(readers: I64, n: I64) -> I64 {
  var limits = map_empty<I64, I64>()
  for k in list_range(0, 64) {
    limits = map_set<I64, I64>(limits, k, k * 3)
  }
  const c = Config { limits: limits, name: "shared" }
  var tasks: List<Task<I64>> = []
  for k in list_range(0, readers) {
    tasks = list_push<Task<I64>>(tasks, spawn reader(c, k, n))
  }
  const w = spawn writer(c, n)
  var total = 0
  for t in tasks {
    total = (total + wait<I64>(t)) % 1000000007
  }
  total = (total * 31 + wait<I64>(w)) % 1000000007
  for k in map_keys<I64, I64>(c.limits) {
    total = (total * 31 + map_get_or<I64, I64>(c.limits, k, -1)) % 1000000007
  }
  return total
}

function count_up(m: Map<Text, I64>, n: I64) -> I64 {
  var own = m
  var i = 0
  while i < n {
    const k = "k" + text_of_int(i % 5)
    own = map_set<Text, I64>(own, k, map_get_or<Text, I64>(own, k, 0) + 1)
    i = i + 1
  }
  var total = 0
  for k in map_keys<Text, I64>(own) {
    total = total * 100 + map_get_or<Text, I64>(own, k, 0)
  }
  return total
}

function receiver(c: Channel<Map<Text, I64>>, n: I64) -> I64 {
  match receive<Map<Text, I64>>(c) {
    Some(m) => return count_up(m, n)
    None => return -1
  }
}

function sent(n: I64) -> I64 {
  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "k1", 10)
  m = map_set<Text, I64>(m, "k3", 30)
  const c = channel<Map<Text, I64>>(1)
  const t = spawn receiver(c, n)
  const before = map_get_or<Text, I64>(m, "k3", 0)
  send<Map<Text, I64>>(c, m)
  const there = wait<I64>(t)
  return there * 10000 + before * 100 + map_get_or<Text, I64>(m, "k1", 0) + map_size<Text, I64>(m)
}

function given(n: I64) -> I64 {
  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "k1", 10)
  m = map_set<Text, I64>(m, "k3", 30)
  const before = map_get_or<Text, I64>(m, "k3", 0)
  const t = spawn count_up(m, n)
  const here = count_up(m, n + 1)
  return wait<I64>(t) * 100000000 + here * 100 + before + map_size<Text, I64>(m)
}
"#;

#[test]
fn tasks_that_read_one_map_while_a_task_sets_keys_of_its_copy_agree_in_every_mode() {
    let ws = workspace(&[("t.rift", SHARED_MAPS)]);
    // The reader looks its map up through the record it borrows, so the map has one
    // reference at the lookup in the typed form whatever holds the record.
    let reader = form(&ws, "reader");
    assert!(reader.contains("v0: &Value"), "{reader}");
    assert!(reader.contains("borrow"), "{reader}");
    let entry = ws.lookup("t", "shared").unwrap();
    for (readers, n) in [(1i64, 50i64), (7, 400), (7, 3000)] {
        let what = format!("{readers} readers, {n} rounds");
        let m = 1_000_000_007i64;
        let mut total = 0i64;
        for seed in 0..readers {
            let mut t = seed;
            for i in 0..n {
                t = (t + 3 * ((i + seed) % 64)) % m;
            }
            total = (total + t) % m;
        }
        let mut own: Vec<(i64, i64)> = (0..64).map(|k| (k, 3 * k)).collect();
        for i in 0..n {
            let k = i * 7 % 80;
            match own.iter_mut().find(|e| e.0 == k) {
                Some(e) => e.1 += 1,
                None => own.push((k, 1)),
            }
        }
        let written = own.iter().fold(0, |t, &(k, v)| (t * 31 + k * v) % m);
        total = (total * 31 + written) % m;
        for k in 0..64 {
            total = (total * 31 + 3 * k) % m;
        }
        let args = [Value::Int(readers), Value::Int(n)];
        let one = agree_in_every_mode(&ws, entry, &args, None, &what);
        assert_eq!(one.result, Ok(format!("{:?}", Value::Int(total))), "{what}");
        for mode in MODES {
            for tasks in [2, 8] {
                let (many, _) = run_entry_tasks(&ws, entry, args.to_vec(), mode, None, tasks);
                assert_parallel_agrees(&one, &many, &format!("{what}, {mode:?}, {tasks} threads"));
            }
            no_leak(&ws, entry, &args, mode, None, &what);
        }
    }
}

#[test]
fn a_map_sent_on_a_channel_or_given_to_a_task_is_set_there_as_in_one_task() {
    let ws = workspace(&[("t.rift", SHARED_MAPS)]);
    // What `count_up` returns for the map of k1 = 10 and k3 = 30 after `n` rounds.
    let count_up = |n: i64| {
        let mut own: Vec<(i64, i64)> = vec![(1, 10), (3, 30)];
        for i in 0..n {
            match own.iter_mut().find(|e| e.0 == i % 5) {
                Some(e) => e.1 += 1,
                None => own.push((i % 5, 1)),
            }
        }
        own.iter().fold(0, |t, &(_, v)| t * 100 + v)
    };
    for n in [0i64, 1, 4, 23] {
        let what = format!("{n} rounds");
        for (name, want) in [
            ("sent", count_up(n) * 10000 + 30 * 100 + 10 + 2),
            (
                "given",
                count_up(n) * 100_000_000 + count_up(n + 1) * 100 + 30 + 2,
            ),
        ] {
            let entry = ws.lookup("t", name).unwrap();
            let args = [Value::Int(n)];
            let one = agree_in_every_mode(&ws, entry, &args, None, &what);
            assert_eq!(
                one.result,
                Ok(format!("{:?}", Value::Int(want))),
                "{name}: {what}"
            );
            for mode in MODES {
                for tasks in [2, 8] {
                    let (many, _) = run_entry_tasks(&ws, entry, args.to_vec(), mode, None, tasks);
                    let what = format!("{name}: {what}, {mode:?}, {tasks} threads");
                    assert_parallel_agrees(&one, &many, &what);
                }
                no_leak(&ws, entry, &args, mode, None, &what);
            }
        }
    }
}

/// The get-then-set pattern and `map_update` on maps whose keys are `Bytes` and `Bool`,
/// which a set after a lookup compares in ways of their own.
const OTHER_KEYS: &str = r#"module t

function shown_bytes(m: Map<Bytes, I64>) -> Text {
  var out = ""
  for k in map_keys<Bytes, I64>(m) {
    out = out + text_of_int(bytes_length(k)) + ":" + text_of_int(map_get_or<Bytes, I64>(m, k, -1)) + " "
  }
  return out
}

function count_bytes(n: I64) -> Text {
  const keys = [b"a", b"bb", b"", b"\x00\xff", b"bb", b"ccc"]
  var m = map_empty<Bytes, I64>()
  var i = 0
  while i < n {
    const k = keys[i % 6]
    m = map_set<Bytes, I64>(m, k, map_get_or<Bytes, I64>(m, k, 0) + 1)
    m = map_update<Bytes, I64>(m, bytes_push(k, 7), 100, fn(v: I64) -> I64 { return v + 2 })
    i = i + 1
  }
  const kept = map_get_or<Bytes, I64>(m, b"bb", 0)
  m = map_remove<Bytes, I64>(m, b"bb")
  m = map_set<Bytes, I64>(m, b"bb", kept * 10)
  return shown_bytes(m)
}

function count_bools(n: I64) -> Text {
  var m = map_empty<Bool, I64>()
  var i = 0
  while i < n {
    const k = i % 3 == 0
    m = map_set<Bool, I64>(m, k, map_get_or<Bool, I64>(m, k, 0) + i)
    m = map_update<Bool, I64>(m, !k, 1, fn(v: I64) -> I64 { return v * 2 % 1000003 })
    i = i + 1
  }
  var out = ""
  for k in map_keys<Bool, I64>(m) {
    out = out + (if k { "t" } else { "f" }) + "=" + text_of_int(map_get_or<Bool, I64>(m, k, -1)) + " "
  }
  return out
}
"#;

#[test]
fn a_set_after_a_lookup_of_a_bytes_or_a_bool_key_agrees_in_every_mode() {
    let ws = workspace(&[("t.rift", OTHER_KEYS)]);
    let keys: [&[u8]; 6] = [b"a", b"bb", b"", b"\x00\xff", b"bb", b"ccc"];
    for n in [0i64, 1, 6, 7, 40] {
        let what = format!("{n} rounds");
        let mut m: Vec<(Vec<u8>, i64)> = Vec::new();
        let set = |m: &mut Vec<(Vec<u8>, i64)>, k: &[u8], f: &dyn Fn(Option<i64>) -> i64| match m
            .iter_mut()
            .find(|e| e.0 == k)
        {
            Some(e) => e.1 = f(Some(e.1)),
            None => m.push((k.to_vec(), f(None))),
        };
        for i in 0..n {
            let k = keys[i as usize % 6];
            set(&mut m, k, &|v| v.unwrap_or(0) + 1);
            let longer = [k, &[7][..]].concat();
            set(&mut m, &longer, &|v| v.unwrap_or(100) + 2);
        }
        let kept = m.iter().find(|e| e.0 == b"bb").map_or(0, |e| e.1);
        m.retain(|e| e.0 != b"bb");
        m.push((b"bb".to_vec(), kept * 10));
        let want: String = m.iter().map(|(k, v)| format!("{}:{v} ", k.len())).collect();
        let entry = ws.lookup("t", "count_bytes").unwrap();
        let o = agree_in_every_mode(&ws, entry, &[Value::Int(n)], None, &what);
        assert_eq!(o.result, text_result(&want), "bytes: {what}");

        let mut m: Vec<(bool, i64)> = Vec::new();
        for i in 0..n {
            let k = i % 3 == 0;
            match m.iter_mut().find(|e| e.0 == k) {
                Some(e) => e.1 += i,
                None => m.push((k, i)),
            }
            match m.iter_mut().find(|e| e.0 != k) {
                Some(e) => e.1 = e.1 * 2 % 1_000_003,
                None => m.push((!k, 2)),
            }
        }
        let want: String = (m.iter())
            .map(|&(k, v)| format!("{}={v} ", if k { "t" } else { "f" }))
            .collect();
        let entry = ws.lookup("t", "count_bools").unwrap();
        let o = agree_in_every_mode(&ws, entry, &[Value::Int(n)], None, &what);
        assert_eq!(o.result, text_result(&want), "bools: {what}");
        for mode in MODES {
            no_leak(&ws, entry, &[Value::Int(n)], mode, None, &what);
        }
    }
}

#[test]
fn private_list_outputs_and_ranges_agree_at_every_step_and_release_buffers() {
    let src = program(r#"
function decimal(n: I64) -> Text {
  var parts: List<Text> = []
  var i = 0
  while i < n {
    parts = list_push<Text>(parts, "é" + text_of_int(i - 2) + ";")
    i = i + 1
  }
  return text_join(parts, "▸")
}
function triple(n: I64) -> Text {
  const words = ["甲", "", "z"]
  var parts: List<Text> = []
  var i = 0
  while i < n {
    const a = words[i % 3]
    const b = words[1]
    const c = words[2]
    parts = list_push<Text>(parts, a + b + c)
    i = i + 1
  }
  return text_join(parts, "")
}
function blanks(n: I64) -> Text {
  var parts: List<Text> = []
  var i = 0
  while i < n {
    parts = list_push<Text>(parts, "")
    i = i + 1
  }
  return text_join(parts, "∕")
}
function nested(n: I64) -> Text {
  var items: List<Json> = []
  var i = 0
  while i < n {
    var fields = map_empty<Text, Json>()
    fields = map_set<Text, Json>(fields, "é", Json.Array([Json.Int(i), Json.Text("LONG"), Json.Text("a\"b\nc")]))
    items = list_push<Json>(items, Json.Object(fields))
    i = i + 1
  }
  return json_text(Json.Array(items))
}
function fails(n: I64) -> Text {
  var parts: List<Text> = []
  var i = 0
  while i < n {
    parts = list_push<Text>(parts, text_of_int(10 / (i - 2)))
    i = i + 1
  }
  return text_join(parts, "-")
}
function ranges(n: I64) -> I64 {
  var sum = 0
  for i in list_range(3, 10) {
    if i > n + 4 {
      break
    }
    sum = sum + i
  }
  for j in list_range(9223372036854775804, 9223372036854775807) {
    sum = sum + j % 3
  }
  return sum
}
"#).replace("LONG", &"界".repeat(150));
    let ws = workspace(&[("t.rift", &src)]);
    for name in ["decimal", "triple", "blanks", "nested", "fails", "ranges"] {
        let entry = ws.lookup("t", name).unwrap();
        for n in [0, 1, 5] {
            let args = [Value::Int(n)];
            let case = format!("{name}({n})");
            let full = agree_in_every_mode(&ws, entry, &args, None, &case);
            assert_eq!(full.result.is_err(), name == "fails" && n == 5, "{case}");
            for limit in 1..=full.steps {
                agree_in_every_mode(&ws, entry, &args, Some(limit), &case);
                no_leak(&ws, entry, &args, Native::Typed, Some(limit), &case);
            }
        }
    }
}

#[test]
fn repeated_literals_count_actual_pushes_and_keep_the_separator() {
    let src = program(
        r#"
function repeat(n: I64, sep: Text) -> Text {
  var parts: List<Text> = []
  var i = n
  while i > 0 {
    parts = list_push<Text>(parts, "界")
    i = i - 3
  }
  return text_join(parts, sep) + sep
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    let entry = ws.lookup("t", "repeat").unwrap();
    for sep in ["", "∕", &"x".repeat(510)] {
        for n in [0, 1, 5, 255, 256, 257, 1025] {
            let args = [Value::Int(n * 3 - 1), Value::text(sep)];
            let case = format!("repeat {n}, {} separator bytes", sep.len());
            let full = agree_in_every_mode(&ws, entry, &args, None, &case);
            let expected = vec!["界"; n as usize].join(sep) + sep;
            assert_eq!(full.result, text_result(&expected), "{case}");
            if n <= 5 {
                for limit in 1..=full.steps {
                    agree_in_every_mode(&ws, entry, &args, Some(limit), &case);
                    no_leak(&ws, entry, &args, Native::Typed, Some(limit), &case);
                }
            }
        }
    }
}

#[test]
fn decimal_joins_preserve_steps_and_drop_buffers_on_stops() {
    for item in [
        "text_of_int(i - 2)",
        r#""名" + text_of_int(i - 2)"#,
        r#"text_of_int(i - 2) + "!""#,
        r#"f"名{i - 2}!""#,
        r#"prefix + text_of_int(i - 2)"#,
        r#"text_of_int(i - 2) + prefix"#,
        r#""名" + text_of_int(10 / (i - 2))"#,
        r#"text_of_int(-9223372036854775807 - 1)"#,
    ] {
        let src = program(&format!(
            r#"
function joined(n: I64, prefix: Text) -> Text {{
  var parts: List<Text> = []
  var i = 0
  while i < n {{
    parts = list_push<Text>(parts, {item})
    i = i + 1
  }}
  return text_join(parts, "∕") + prefix
}}"#
        ));
        let ws = workspace(&[("t.rift", &src)]);
        let entry = ws.lookup("t", "joined").unwrap();
        for n in [0, 1, 5] {
            let args = [Value::Int(n), Value::text("界")];
            let case = format!("{item}, n={n}");
            let full = agree_in_every_mode(&ws, entry, &args, None, &case);
            assert_eq!(
                full.result.is_err(),
                n == 5 && item.contains("10 /"),
                "{case}"
            );
            for limit in 1..=full.steps {
                agree_in_every_mode(&ws, entry, &args, Some(limit), &case);
                no_leak(&ws, entry, &args, Native::Typed, Some(limit), &case);
            }
        }
    }
}

#[test]
fn streamed_fields_preserve_steps_and_release_storage_on_all_exits() {
    let src = program(
        r#"
function scan(data: Text) -> I64 {
  var total = 0
  for row in text_split(data, "\n") {
    if row == "" { continue }
    if row == "stop" { break }
    if row == "return" { return total }
    const parts = text_split(row, ";")
    match int_of_text(text_replace(parts[1], ".", "")) {
      Some(n) => total = total + n + text_length(parts[0])
      None => return -1
    }
  }
  return total
}

function nested(data: Text) -> Text {
  var out = ""
  for row in text_split(data, "|") {
    for field in text_split(row, ",") {
      out = out + "[" + field + "]"
    }
  }
  return out
}

function keep(data: Text) -> List<Text> {
  var kept: List<Text> = []
  for field in text_split(data, ",") {
    kept = list_push<Text>(kept, field)
  }
  return kept
}

function lengths(data: Text) -> I64 {
  var holder = [data]
  var out = 0
  for field in text_split(holder[0], ",") {
    holder = list_set<Text>(holder, 0, "changed")
    out = out * 10 + text_length(field)
  }
  return out + text_length(holder[0])
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for (name, data, error) in [
        ("scan", "", false),
        ("scan", "\n\n", false),
        ("scan", "a;1.2\n\n東京;.-3.1\n", false),
        ("scan", "a;1.2\nstop\nmissing", false),
        ("scan", "a;1.2\nreturn\nmissing", false),
        ("scan", "a;1.2\nx;..+..\n", false),
        ("scan", "a;1.2\nmissing", true),
        ("scan", "a;922337203685477580.7", true),
        ("nested", "|,|東京,🦀||a,b,|", false),
        ("keep", ",A,B,é,東京,,", false),
        ("lengths", "aa,é,,東京,", false),
    ] {
        let entry = ws.lookup("t", name).unwrap();
        let args = [Value::text(data)];
        let case = format!("{name}({data:?})");
        let full = agree_in_every_mode(&ws, entry, &args, None, &case);
        assert_eq!(full.result.is_err(), error, "{case}");
        for limit in 0..=full.steps {
            agree_in_every_mode(&ws, entry, &args, Some(limit), &case);
            no_leak(&ws, entry, &args, Native::Typed, Some(limit), &case);
        }
    }
}

#[test]
fn recycled_map_fields_do_not_change_held_values() {
    let src = program(
        r#"
type Item = record { name: Text, count: I64 }
function run() -> Text {
  var items = map_empty<Text, Item>()
  const initial = Item { name: "first", count: 7 }
  items = map_set<Text, Item>(items, "a", initial)
  const old = items
  var values: List<Item> = []
  var parsed: List<Option<I64>> = []
  for line in text_split("a;1.2,a;2.3,b;4.5,a;6.7,a;8.9", ",") {
    const row = text_split(line, ";")
    const key = row[0]
    const n = int_of_text(text_replace(row[1], ".", ""))
    parsed = list_push<Option<I64>>(parsed, n)
    const item = map_get_or<Text, Item>(items, key, initial)
    values = list_push<Item>(values, item)
    items = map_set<Text, Item>(items, key, Item { name: text_of_int(item.count), count: item.count + option_unwrap_or(n, 0) })
  }
  var out = map_get_or<Text, Item>(old, "a", initial).name
  for v in values { out = out + v.name + text_of_int(v.count) }
  for n in parsed { out = out + text_of_int(option_unwrap_or(n, 0)) }
  return out
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    let entry = ws.lookup("t", "run").unwrap();
    let full = agree_in_every_mode(&ws, entry, &[], None, "held values");
    assert!(full.result.is_ok());
    for limit in 1..=full.steps {
        agree_in_every_mode(&ws, entry, &[], Some(limit), "held values");
        no_leak(&ws, entry, &[], Native::Typed, Some(limit), "held values");
    }
}

const COUNT_FIELDS: &str = r#"
function count(data: Text) -> I64 {
  var counts = map_empty<Text, I64>()
  for key in text_split(data, ",") {
    counts = map_set<Text, I64>(counts, key, map_get_or<Text, I64>(counts, key, 0) + 1)
  }
  return map_get_or<Text, I64>(counts, "aa", 0)
}
"#;

#[test]
fn split_keys_and_json_rows_agree_at_each_step() {
    let src = program(&format!(
        "{COUNT_FIELDS}{}",
        r#"
function keys(data: Text) -> List<Map<Text, I64>> {
  var counts = map_empty<Text, I64>()
  var history: List<Map<Text, I64>> = []
  for key in text_split(data, ",") {
    history = list_push<Map<Text, I64>>(history, counts)
    const n = map_get_or<Text, I64>(counts, key, 0)
    const m = map_get_or<Text, I64>(counts, "other", 0)
    counts = map_set<Text, I64>(counts, key, n + m + 1)
  }
  return list_push<Map<Text, I64>>(history, counts)
}

function rows(data: Text) -> Text {
  var out = ""
  for line in text_split(data, "\n") {
    match json_parse(line) {
      Ok(j) => out = out + json_text(j) + json_text(j)
      Err(e) => return e
    }
  }
  return out
}
"#
    ));
    let ws = workspace(&[("t.rift", &src)]);
    for (name, data) in [
        ("count", "aa,aa,é,,a,aa,東京,aa,,"),
        ("keys", ",other,0,1,2,3,4,5,6,7,8,9,é,東京,0,,é,"),
        ("rows", "{\"id\":1}\n[false,null,\"東京\"]\n-3"),
        ("rows", "[]\n{\"id\":"),
    ] {
        let entry = ws.lookup("t", name).unwrap();
        let args = [Value::text(data)];
        let full = agree_in_every_mode(&ws, entry, &args, None, name);
        assert!(full.result.is_ok());
        for limit in 0..=full.steps {
            agree_in_every_mode(&ws, entry, &args, Some(limit), name);
            no_leak(&ws, entry, &args, Native::Typed, Some(limit), name);
        }
    }
}

#[test]
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
fn repeated_fields_and_map_hits_need_no_allocation_per_row() {
    let src = program(&format!(
        "{COUNT_FIELDS}{}",
        r#"
type Total = record { count: I64, sum: I64 }
function aggregate(data: Text) -> I64 {
  var amounts = map_empty<Text, Total>()
  for line in text_split(data, ",") {
    if line != "" {
      const pair = text_split(line, ";")
      match int_of_text(text_replace(pair[1], ".", "")) {
        Some(n) => {
          const key = pair[0]
          const old = map_get_or<Text, Total>(amounts, key, Total { count: 0, sum: 0 })
          amounts = map_set<Text, Total>(amounts, key, Total { count: old.count + 1, sum: old.sum + n })
        }
        None => return -1
      }
    }
  }
  return map_get_or<Text, Total>(amounts, "aa", Total { count: 0, sum: 0 }).sum
}

function lengths(data: Text) -> I64 {
  var total = 0
  for field in text_split(data, ",") {
    total = total + text_length(field)
  }
  return total
}
"#
    ));
    let ws = workspace(&[("t.rift", &src)]);
    if ws.audits_proofs() {
        // Proof audits run the original code.
        return;
    }
    for (name, row, factor) in [
        ("lengths", "aa,", 2),
        ("count", "aa,", 1),
        ("aggregate", "aa;1.2,", 12),
    ] {
        let entry = ws.lookup("t", name).unwrap();
        let measure = |n| {
            let args = vec![Value::text(&row.repeat(n))];
            let ((out, stats), made) =
                counting::made_by(|| run_entry(&ws, entry, args, Native::Typed, None));
            assert!(stats.entry_typed);
            assert_eq!(out.result, Ok(format!("Int({})", factor * n)));
            made
        };
        measure(1);
        assert_eq!(measure(10), measure(5000), "{name}");
    }
}

#[test]
fn split_prefix_checks_the_index_only_when_read() {
    let src = program(
        r#"
function pair(data: Text, pick: Bool) -> Text {
  const parts = text_split(data, ";")
  if pick {
    return parts[1] + "-" + parts[0]
  }
  return "skip"
}

function first(data: Text) -> Text {
  return text_split(data, ";")[0]
}

function second(data: Text) -> Text {
  return text_split(data, ";")[1]
}

function later(data: Text) -> Text {
  return text_split(data, ";")[2]
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for data in [
        "",
        "a",
        "a;",
        ";",
        ";;",
        ";b;c",
        "a;β;東京;d",
        "🦀;;",
        "a;\0x",
        &";".repeat(300),
    ] {
        for (name, pick, min) in [
            ("pair", true, 1),
            ("pair", false, 0),
            ("first", false, 0),
            ("second", false, 1),
            ("later", false, 2),
        ] {
            let entry = ws.lookup("t", name).unwrap();
            let mut args = vec![Value::text(data)];
            if name == "pair" {
                args.push(Value::Bool(pick));
            }
            let full = agree_in_every_mode(&ws, entry, &args, None, name);
            assert_eq!(
                full.result.is_err(),
                data.matches(';').count() < min,
                "{name} {data:?}"
            );
            for limit in 0..=full.steps {
                agree_in_every_mode(&ws, entry, &args, Some(limit), name);
                no_leak(&ws, entry, &args, Native::Typed, Some(limit), name);
            }
        }
    }
}

#[test]
fn input_ranges_keep_their_steps_errors_and_bounds() {
    let src = program(
        r#"
function scan(lo: I64, hi: I64) -> I64 {
  var sum = 0
  for i in list_range(lo, hi) {
    if i == 2 {
      continue
    }
    if i == 4 {
      break
    }
    sum = sum + i % 7
  }
  return sum
}
function count(lo: I64, hi: I64) -> I64 {
  return list_length<I64>(list_range(lo, hi))
}
function inner(lo: I64, hi: I64) -> I64 {
  var sum = 0
  for i in list_range(lo, hi) {
    for j in list_range(lo, i) {
      sum = sum + j % 5
    }
  }
  return sum
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for name in ["scan", "count", "inner"] {
        let entry = ws.lookup("t", name).unwrap();
        for (lo, hi) in [
            (-3, 6),
            (-2, -2),
            (i64::MAX, i64::MIN),
            (i64::MIN, i64::MIN + 3),
            (i64::MAX - 3, i64::MAX),
            (i64::MIN, i64::MAX),
        ] {
            let args = [Value::Int(lo), Value::Int(hi)];
            let case = format!("{name}({lo}, {hi})");
            // The list of all numbers is too long for the machine. A loop over them makes
            // no list and has no end, so it stops only at a step limit.
            let endless = (lo, hi) == (i64::MIN, i64::MAX);
            let steps = if endless && name != "count" {
                let o = agree_in_every_mode(&ws, entry, &args, Some(40), &case);
                assert!(common::modes::by_step_limit(&o), "{case}: {o:?}");
                40
            } else {
                let full = agree_in_every_mode(&ws, entry, &args, None, &case);
                assert_eq!(full.result.is_err(), endless, "{case}");
                full.steps
            };
            for limit in 1..=steps {
                agree_in_every_mode(&ws, entry, &args, Some(limit), &case);
                no_leak(&ws, entry, &args, Native::Typed, Some(limit), &case);
            }
        }
    }
}

#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
#[test]
fn only_private_ranges_within_the_limit_skip_large_allocations() {
    let src = program(
        r#"
function size(n: I64) -> I64 {
  return list_length<I64>(list_range(0, n))
}
function last(n: I64) -> I64 {
  var answer = -1
  for i in list_range(0, n) {
    answer = i
  }
  return answer
}
function first(n: I64) -> I64 {
  for i in list_range(0, n) {
    return i
  }
  return -1
}
function shared(n: I64) -> I64 {
  const xs = list_range(0, n)
  var answer = -1
  for i in xs {
    answer = i
  }
  return answer + xs[0]
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    if ws.audits_proofs() {
        return;
    }
    for (name, n, expected, allocates) in [
        ("first", 200_000, 0, false),
        ("last", 200_000, 199_999, false),
        ("first", 4_194_305, 0, false),
        ("last", 4_194_305, 4_194_304, false),
        ("shared", 200_000, 199_999, true),
        ("size", 4_194_304, 4_194_304, false),
        ("size", 4_194_305, 4_194_305, true),
    ] {
        let entry = ws.lookup("t", name).unwrap();
        let run = || run_entry(&ws, entry, vec![Value::Int(n)], Native::Typed, None);
        run();
        let before = counting::bigs();
        let (out, stats) = run();
        let after = counting::bigs();
        assert!(stats.entry_typed);
        assert_eq!(out.result, Ok(format!("Int({expected})")));
        assert_eq!(after > before, allocates, "{name}({n})");
    }
}

#[test]
fn scalar_fills_keep_step_locations_and_the_counter_after_the_loop() {
    let src = program(
        r#"
function flags() -> I64 {
  var xs: List<Bool> = []
  var i = 0
  while i <= 64 {
    xs = list_push<Bool>(xs, true)
    i = i + 1
  }
  xs = list_set<Bool>(xs, 1, false)
  if xs[0] && !xs[1] && xs[64] {
    return i + list_length<Bool>(xs)
  }
  return -1
}
function two(n: I64) -> I64 {
  var a: List<I64> = []
  var i = 0
  while i < 95 {
    a = list_push<I64>(a, n)
    i = i + 1
  }
  var b: List<F64> = []
  var j = 0
  while j < 64 {
    b = list_push<F64>(b, 1.25)
    j = j + 1
  }
  a = list_push<I64>(a, j)
  if b[63] == 1.25 {
    return a[94] + a[95] + i + j
  }
  return -1
}
function narrow() -> I64 {
  var xs: List<U8> = []
  var i = 0
  while i < 64 {
    xs = list_push<U8>(xs, 254)
    i = i + 1
  }
  return int_of_u8(xs[63])
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for (name, args, expected) in [
        ("flags", vec![], 130),
        ("two", vec![Value::Int(-3)], 220),
        ("narrow", vec![], 254),
    ] {
        let entry = ws.lookup("t", name).unwrap();
        let full = agree_in_every_mode(&ws, entry, &args, None, name);
        assert_eq!(full.result, Ok(format!("Int({expected})")), "{name}");
        for limit in 1..=full.steps {
            agree_in_every_mode(&ws, entry, &args, Some(limit), name);
            no_leak(&ws, entry, &args, Native::Typed, Some(limit), name);
        }
    }
}

#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
#[test]
fn large_fills_allocate_once_and_only_after_the_last_step() {
    let src = program(
        r#"
function fill() -> I64 {
  var xs: List<I64> = []
  var i = 0
  while i < 250000 {
    xs = list_push<I64>(xs, 42)
    i = i + 1
  }
  return xs[249999]
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    if ws.audits_proofs() {
        return;
    }
    let entry = ws.lookup("t", "fill").unwrap();
    let run = |limit| run_entry(&ws, entry, vec![], Native::Typed, limit).0;
    let full = run(None);
    assert_eq!(full.result, Ok("Int(42)".into()));
    let before = counting::bigs();
    assert!(run(Some(full.steps - 1)).result.is_err());
    assert_eq!(counting::bigs(), before);
    assert_eq!(run(Some(full.steps)), full);
    assert_eq!(counting::bigs(), before + 1);
}

#[test]
fn nested_split_fields_stop_at_row_boundaries() {
    let src = program(
        r#"
function labels(data: Text, read: Bool) -> Text {
  var result = ""
  for row in text_split(data, ",") {
    if "" != row {
      const fields = text_split(row, ";")
      result = result + "[" + fields[0] + "]"
      if read {
        result = result + fields[1]
      }
    }
  }
  return result
}

function seconds(data: Text) -> Text {
  var result = ""
  for row in text_split(data, ",") {
    result = result + text_split(row, ";")[1]
  }
  return result
}

function retain(data: Text) -> Text {
  var result = ""
  for row in text_split(data, ",") {
    const first = text_split(row, ";")[0]
    result = result + first + row
  }
  return result
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for data in [
        "",
        ",",
        ",;,,",
        "ab,β;c",
        "é;🦀,,東京;go,",
        "x;,y;two;three",
        "a;\0,b;;",
        "x;1,bad,c;3",
        "bare",
        "a;ab,β;cd,z",
        ";;,;b;,a;z",
    ] {
        for (name, read) in [
            ("labels", false),
            ("labels", true),
            ("seconds", true),
            ("retain", false),
        ] {
            let entry = ws.lookup("t", name).unwrap();
            let mut args = vec![Value::text(data)];
            if name == "labels" {
                args.push(Value::Bool(read));
            }
            let case = format!("{name}({data:?}, {read})");
            let full = agree_in_every_mode(&ws, entry, &args, None, &case);
            let missing = read
                && data
                    .split(',')
                    .any(|row| (name == "seconds" || !row.is_empty()) && !row.contains(';'));
            assert_eq!(full.result.is_err(), missing, "{case}");
            for limit in 0..=full.steps {
                agree_in_every_mode(&ws, entry, &args, Some(limit), &case);
                no_leak(&ws, entry, &args, Native::Typed, Some(limit), &case);
            }
        }
    }
}

#[test]
fn split_numbers_keep_the_index_error_and_parse_only_the_second_field() {
    let src = program(
        r#"
function plain(data: Text) -> Text {
  var result = ""
  for row in text_split(data, ",") {
    if row != "" {
      const fields = text_split(row, ";")
      match int_of_text(fields[1]) {
        Some(n) => result = result + text_of_int(n) + "|"
        None => result = result + "?"
      }
    }
  }
  return result
}

function omit(data: Text) -> Text {
  var result = ""
  for row in text_split(data, ",") {
    if row != "" {
      const fields = text_split(row, ";")
      match int_of_text(text_replace(fields[1], ".", "")) {
        Some(n) => result = result + text_of_int(n) + "|"
        None => result = result + "?"
      }
    }
  }
  return result
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for data in [
        "",
        ",",
        "a;,b;1",
        "a;1.5,b;2;ignore",
        "é;.+.4,;-.6,東京;１２",
        "x;-,x;+0,y; 1",
        "x;9223372036854775807,y;-9223372036854775808",
        "x;9223372036854775808,y;-9223372036854775809",
        "x;-922337203685477580.8,z;...",
        "no separator,b;1",
        "x;3,z",
        "x;\0",
    ] {
        for name in ["plain", "omit"] {
            let args = [Value::text(data)];
            let entry = ws.lookup("t", name).unwrap();
            let case = format!("{name}({data:?})");
            let full = agree_in_every_mode(&ws, entry, &args, None, &case);
            let mut expected = String::new();
            let mut missing = false;
            for row in data.split(',').filter(|row| !row.is_empty()) {
                let Some(field) = row.split(';').nth(1) else {
                    missing = true;
                    break;
                };
                let field = if name == "omit" {
                    field.replace('.', "")
                } else {
                    field.to_owned()
                };
                if let Ok(n) = field.parse::<i64>() {
                    expected.push_str(&format!("{n}|"));
                } else {
                    expected.push('?');
                }
            }
            if missing {
                assert!(full.result.is_err(), "{case}");
            } else {
                assert_eq!(full.result, text_result(&expected), "{case}");
            }
            for limit in 0..=full.steps {
                agree_in_every_mode(&ws, entry, &args, Some(limit), &case);
                no_leak(&ws, entry, &args, Native::Typed, Some(limit), &case);
            }
        }
    }
}
