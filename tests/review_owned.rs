//! Owned values in the typed form (plan 042): functions that hold text, lists, and maps
//! run in the typed interpreter. Each program runs in the bytecode interpreter only
//! (`off`) and with the typed form (`tir`). The two runs must print the same output, end
//! the same way with the same error message and frames, and count the same steps.

mod common;

use common::modes::{self, *};
use common::{TestDir, numbers};
use rift::check::SymbolId;
use rift::host::{LiveHost, ReplayHost, Trace, write_trace};
use rift::store::Workspace;
use rift::vm::{self, Limits, Native, Stats};

const M: Modes = Modes {
    base: Native::Off,
    new: Native::Tir,
};

/// Runs the program's `main` in both modes and checks that the runs agree, and that the
/// run in `tir` mode ran in the typed form from its start exactly when `main` has a
/// typed form. Also returns what the `tir` run counted.
fn agree_typed(ws: &Workspace, max_steps: Option<u64>, what: &str) -> (Outcome, Stats) {
    let (o, stats) = agree_main(M, ws, max_steps, what);
    let main = vm::find_entry(ws, None).unwrap();
    let typed = rift::tir::qualifies(ws, main).is_ok();
    assert_eq!(stats.entry_typed, typed, "{what}");
    (o, stats)
}

/// Like `agree_typed`, for a program whose `main` has a typed form.
fn agree_owned(src: &str, max_steps: Option<u64>) -> Outcome {
    let ws = workspace(&[("t.rift", src)]);
    if let Err(reason) = qualifies(&ws, "main") {
        panic!("`main` has no typed form: {reason}");
    }
    agree_typed(&ws, max_steps, src).0
}

/// Like `agree_typed`, for a program whose `main` has no typed form.
fn agree_bytecode(src: &str) -> Outcome {
    let ws = workspace(&[("t.rift", src)]);
    assert!(qualifies(&ws, "main").is_err());
    agree_typed(&ws, None, src).0
}

/// Whether `t.name` runs in the typed form, with every function it can call.
fn qualifies(ws: &Workspace, name: &str) -> Result<(), String> {
    let id = ws
        .lookup("t", name)
        .expect("the program defines the function");
    rift::tir::qualifies(ws, id)
}

const TEXT: &str = "function shout(s: Text) -> Text {
  return text_upper(s) + \"!\"
}

function relations(a: Text, b: Text) -> Text {
  var out = \"\"
  if a < b {
    out = out + \"<\"
  }
  if a <= b {
    out = out + \"<=\"
  }
  if a > b {
    out = out + \">\"
  }
  if a >= b {
    out = out + \">=\"
  }
  if a == b {
    out = out + \"==\"
  }
  if a != b {
    out = out + \"!=\"
  }
  return out
}

function main() -> Unit
effects { io }
{
  const greeting = \"hello\" + \", \" + \"world\"
  print(greeting)
  print(shout(greeting))
  print(relations(\"abc\", \"abd\"))
  print(relations(\"abc\", \"abc\"))
  print(relations(\"b\", \"abc\"))
  print(relations(\"\", \"a\"))
  print(relations(\"z\", \"\u{e9}\"))
  print(text_of_int(text_length(\"\u{e9}t\u{e9}\")))
  print(text_slice(\"\u{e9}t\u{e9} long\", 1, 4))
  print(text_of_f64(2.5))
  print(text_of_f64_fixed(2.25, 1))
  print(text_trim(\"  padded  \") + \"|\")
  print(text_replace(\"a-b-c\", \"-\", \"+\"))
  print(text_lower(\"MiXeD\"))
  if text_contains(greeting, \"world\") && text_starts_with(greeting, \"he\") && text_ends_with(greeting, \"ld\") {
    print(\"found\")
  }
  print(text_join(text_split(\"a,b,c\", \",\"), \";\"))
  print(text_join(text_chars(\"xyz\"), \".\"))
  print(text_of_codes(text_codes(\"code\")))
  print(text_of_int(0 - 17))
}
";

#[test]
fn text_literals_concatenation_compares_and_built_ins_agree() {
    let o = agree_owned(&program(TEXT), None);
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(
        o.output,
        "hello, world\nHELLO, WORLD!\n<<=!=\n<=>===\n>>=!=\n<<=!=\n<<=!=\n3\nt\u{e9} \n2.5\n2.2\npadded|\na+b+c\nmixed\nfound\na;b;c\nx.y.z\ncode\n-17\n"
    );
}

/// `text_find` returns an `Option`, so the function that calls it stays in bytecode.
#[test]
fn a_text_built_in_that_returns_an_option_keeps_its_caller_in_bytecode() {
    let src = program(
        "function position(s: Text, part: Text) -> I64 {
  match text_find(s, part) {
    Some(i) => {
      return i
    }
    None => {
      return 0 - 1
    }
  }
}

function main() -> Unit
effects { io }
{
  print(text_of_int(position(\"hello\", \"ll\")))
  print(text_of_int(position(\"hello\", \"z\")))
}
",
    );
    let o = agree_bytecode(&src);
    assert_eq!(o.output, "2\n-1\n");
    let ws = workspace(&[("t.rift", &src)]);
    assert!(qualifies(&ws, "position").is_err());
}

#[test]
fn a_bad_text_slice_three_calls_deep_reports_every_frame() {
    let src = program(
        "function cut(s: Text, n: I64) -> Text {
  return text_slice(s, 0, n)
}

function middle(s: Text, n: I64) -> Text {
  return cut(s + \"!\", n)
}

function outer(s: Text, n: I64) -> Text {
  return middle(s, n + 1)
}

function main() -> Unit
effects { io }
{
  print(outer(\"abc\", 2))
  print(outer(\"abc\", 10))
}
",
    );
    let o = agree_owned(&src, None);
    assert_eq!(o.output, "abc\n");
    assert_eq!(frame_names(&o), ["t.cut", "t.middle", "t.outer", "t.main"]);
    assert!(message(&o).contains("text_slice"), "{}", message(&o));
}

const LISTS: &str = "function sum(xs: List<I64>) -> I64 {
  var total = 0
  for x in xs {
    total = total + x
  }
  return total
}

function sum_odd_below(xs: List<I64>, limit: I64) -> I64 {
  var total = 0
  for x in xs {
    if x % 2 == 0 {
      continue
    }
    if x > limit {
      break
    }
    total = total + x
  }
  return total
}

function first_above(xs: List<I64>, limit: I64) -> I64 {
  for x in xs {
    if x > limit {
      return x
    }
  }
  return 0 - 1
}

function floats(xs: List<F64>) -> F64 {
  var total = 0.0
  for x in xs {
    total = total + x * 0.5
  }
  return total
}

function main() -> Unit
effects { io }
{
  var xs = [3, 1, 4, 1, 5, 9, 2, 6]
  print(text_of_int(sum(xs)))
  print(text_of_int(sum_odd_below(xs, 6)))
  print(text_of_int(first_above(xs, 4)))
  print(text_of_int(first_above(xs, 40)))
  xs = list_push<I64>(xs, 7)
  xs = list_set<I64>(xs, 0, 30)
  print(text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(xs[0]) + \" \" + text_of_int(xs[8]))
  const part = list_slice<I64>(xs, 2, 5)
  print(text_of_int(sum(part)) + \" \" + text_of_int(list_length<I64>(part)))
  const sorted = list_sort<I64>(xs)
  print(text_of_int(sorted[0]) + \" \" + text_of_int(sorted[8]))
  print(text_of_int(sum(list_reverse<I64>(list_range(0, 5)))))
  print(text_of_int(sum(list_concat<I64>([1, 2], [3]))))
  print(text_of_int(sum(list_insert<I64>(list_remove<I64>(xs, 0), 0, 100))))
  if list_contains<I64>(xs, 9) {
    print(\"has 9\")
  }
  const grid = [[1, 2], [3, 4, 5], []]
  var cells = 0
  for row in grid {
    for cell in row {
      cells = cells + cell
    }
  }
  print(text_of_int(cells) + \" \" + text_of_int(grid[1][2]) + \" \" + text_of_int(list_length<List<I64>>(list_push<List<I64>>(grid, [6]))))
  const names = [\"ada\", \"bob\", \"cy\"]
  var joined = \"\"
  for n in names {
    joined = joined + n + \"/\"
  }
  print(joined + text_join(names, \",\"))
  print(text_of_f64(floats([1.5, 2.25, 0.0 - 4.0])))
  const flags = [true, false, true]
  if flags[0] && !flags[1] {
    print(\"flags\")
  }
  print(text_of_int(xs[20]))
}
";

#[test]
fn list_literals_indexing_built_ins_and_for_loops_agree() {
    let o = agree_owned(&program(LISTS), None);
    assert_eq!(
        o.output,
        "31\n10\n5\n-1\n9 30 7\n10 3\n1 30\n10\n6\n135\nhas 9\n15 5 4\nada/bob/cy/ada,bob,cy\n-0.125\nflags\n"
    );
    assert_eq!(message(&o), "index 20 is outside the list (length 9)");
    assert_eq!(frame_names(&o), ["t.main"]);
}

#[test]
fn maps_through_their_built_ins_agree() {
    let src = program(
        "function count_words(words: List<Text>) -> Map<Text, I64> {
  var counts = map_empty<Text, I64>()
  var seen: List<Text> = []
  for w in words {
    if map_has<Text, I64>(counts, w) {
      seen = list_push<Text>(seen, w)
    }
    counts = map_set<Text, I64>(counts, w, text_length(w))
  }
  return counts
}

function main() -> Unit
effects { io }
{
  var counts = count_words(text_split(\"the cat and the hat and the end\", \" \"))
  print(text_of_int(map_size<Text, I64>(counts)))
  print(text_join(map_keys<Text, I64>(counts), \",\"))
  var total = 0
  for v in map_values<Text, I64>(counts) {
    total = total + v
  }
  print(text_of_int(total))
  counts = map_remove<Text, I64>(counts, \"cat\")
  counts = map_remove<Text, I64>(counts, \"dog\")
  print(text_of_int(map_size<Text, I64>(counts)))
  var squares = map_empty<I64, F64>()
  var i = 0
  while i < 5 {
    squares = map_set<I64, F64>(squares, i * i, f64_of_int(i) / 2.0)
    i = i + 1
  }
  if map_has<I64, F64>(squares, 16) && !map_has<I64, F64>(squares, 15) {
    print(\"squares\")
  }
  print(text_of_int(list_length<I64>(map_keys<I64, F64>(squares))))
}
",
    );
    let o = agree_owned(&src, None);
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output, "5\nthe,cat,and,hat,end\n15\n4\nsquares\n5\n");
}

const SHAPES: &str = "function grow(xs: List<I64>, x: I64) -> List<I64> {
  return list_push<I64>(xs, x)
}

function find_name(names: List<Text>, start: Text) -> Text {
  var i = 0
  while i < list_length<Text>(names) {
    const name = names[i]
    if text_starts_with(name, start) {
      return name
    }
    i = i + 1
  }
  return \"none\"
}

function pick(flag: Bool, n: I64) -> Text {
  const label = \"n\" + text_of_int(n)
  if flag {
    return label + \"?\"
  }
  return \"skipped\"
}

function main() -> Unit
effects { io }
{
  const a = [1, 2]
  const b = list_push<I64>(a, 3)
  print(text_of_int(list_length<I64>(a)) + \" \" + text_of_int(list_length<I64>(b)))
  const c = grow(b, 4)
  print(text_of_int(list_length<I64>(b)) + \" \" + text_of_int(list_length<I64>(c)))
  print(pick(true, 1) + \" \" + pick(false, 2))
  var s = \"\"
  var i = 0
  while i < 5 {
    s = s + text_of_int(i)
    i = i + 1
  }
  print(s)
  print(find_name([\"apple\", \"banana\", \"cherry\"], \"b\") + \" \" + find_name([\"apple\"], \"z\"))
  var xs = [1]
  xs = [2, 3]
  xs = list_push<I64>(xs, 4)
  print(text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(xs[0]))
  var doubled: List<I64> = []
  for x in xs {
    doubled = list_push<I64>(doubled, x * 2)
  }
  print(text_of_int(doubled[2]))
  var again = xs
  for x in xs {
    again = list_push<I64>(again, x)
  }
  print(text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(list_length<I64>(again)))
  const twice = s + s
  if twice == \"0123401234\" {
    print(twice)
  }
}
";

#[test]
fn every_ownership_shape_agrees() {
    let o = agree_owned(&program(SHAPES), None);
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(
        o.output,
        "2 3\n3 4\nn1? skipped\n01234\nbanana none\n3 2\n8\n3 6\n0123401234\n"
    );
}

#[test]
fn one_million_pushes_change_the_list_in_place() {
    let src = program(
        "function main() -> Unit
effects { io }
{
  var items: List<I64> = []
  var i = 0
  while i < 1000000 {
    items = list_push<I64>(items, i)
    i = i + 1
  }
  print(text_of_int(list_length<I64>(items)) + \" \" + text_of_int(items[999999]))
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let start = std::time::Instant::now();
    let (o, stats) = run_entry(
        &ws,
        vm::find_entry(&ws, None).unwrap(),
        Vec::new(),
        Native::Tir,
        None,
    );
    let took = start.elapsed();
    assert!(stats.entry_typed);
    assert_eq!(o.output, "1000000 999999\n");
    // A copy on each push would take hours. A debug build runs the interpreter about
    // twenty times slower.
    let limit = if cfg!(debug_assertions) { 30.0 } else { 1.0 };
    assert!(
        took.as_secs_f64() < limit,
        "one million pushes took {took:?}"
    );
}

#[test]
fn sieve_at_its_real_size_counts_the_primes() {
    let path = manifest("bench/lang/rift/sieve.rift");
    let text = std::fs::read_to_string(&path).unwrap();
    let ws = workspace(&[("sieve.rift", &text)]);
    let (o, stats) = agree_typed(&ws, None, &path);
    assert!(stats.entry_typed);
    assert_eq!(o.output, "348513\n");
}

/// Runs `main` of `ws` in `native` mode with `host`, and returns the result and steps.
fn run_with(ws: &Workspace, native: Native, host: &mut dyn rift::host::Host) -> String {
    let entry = vm::find_entry(ws, None).unwrap();
    let limits = Limits {
        max_steps: None,
        native,
    };
    match vm::run(ws, entry, Vec::new(), host, limits) {
        Ok(v) => format!("{v:?}"),
        Err(t) => format!("{:?}", failure(ws, t)),
    }
}

const EFFECTS: &str = "function noisy(label: Text, n: I64) -> I64
effects { io }
{
  print(label + text_of_int(n))
  return n
}

function main() -> Unit
effects { io, env, fs }
{
  print(\"start\")
  eprint(\"to stderr\")
  const args = program_args()
  for a in args {
    print(\"arg \" + a)
  }
  print(text_of_int(noisy(\"a\", 1) + noisy(\"b\", 2)))
  if !file_exists(\"/no/such/file/for/rift\") {
    print(\"missing\")
  }
  set_exit_status(3)
  print(\"end\")
}
";

/// Records a run of `EFFECTS` in `mode`, and returns the trace text and the output.
fn record(ws: &Workspace, mode: Native) -> (String, Vec<u8>, u8) {
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true).with_args(vec!["x".into(), "y z".into()]);
    let result = run_with(ws, mode, &mut host);
    assert_eq!(result, "Unit");
    let status = rift::host::Host::exit_status(&host);
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        returned: None,
    };
    drop(host);
    (write_trace(&trace), out, status)
}

/// Replays `trace` in `mode`, and returns the output.
fn replay(ws: &Workspace, mode: Native, trace: &str) -> Vec<u8> {
    let trace = rift::host::read_trace(trace).unwrap();
    let n = trace.entries.len();
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, trace);
    assert_eq!(run_with(ws, mode, &mut host), "Unit");
    assert_eq!(host.divergence, None);
    assert_eq!(host.matched(), n);
    drop(host);
    out
}

#[test]
fn effects_run_in_the_same_order_and_record_the_same_trace() {
    let ws = workspace(&[("t.rift", &program(EFFECTS))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    let (off, off_out, off_status) = record(&ws, Native::Off);
    let (tir, tir_out, tir_status) = record(&ws, Native::Tir);
    assert_eq!(off, tir);
    assert_eq!(off_out, tir_out);
    assert_eq!((off_status, tir_status), (3, 3));
    assert_eq!(
        String::from_utf8(off_out.clone()).unwrap(),
        "start\narg x\narg y z\na1\nb2\n3\nmissing\nend\n"
    );
    assert_eq!(replay(&ws, Native::Tir, &off), off_out);
    assert_eq!(replay(&ws, Native::Off, &tir), off_out);
}

const RANDOM: &str = "function main() -> Unit
effects { io, clock, random }
{
  const start = now_ms()
  var rolls = \"\"
  var i = 0
  while i < 20 {
    rolls = rolls + text_of_int(random_below(6))
    i = i + 1
  }
  print(rolls)
  if now_ms() >= start {
    print(\"time moves on\")
  }
  print(text_of_int(random_below(0)))
}
";

#[test]
fn a_recording_in_one_mode_replays_in_the_other() {
    let ws = workspace(&[("t.rift", &program(RANDOM))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    for (from, to) in [(Native::Off, Native::Tir), (Native::Tir, Native::Off)] {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, true);
        let recorded = run_with(&ws, from, &mut host);
        assert!(recorded.contains("random_below"), "{recorded}");
        let trace = Trace {
            entry: "t.main".into(),
            program: "p".into(),
            entries: host.recorded.take().unwrap(),
            returned: None,
        };
        drop(host);
        let n = trace.entries.len();
        assert_eq!(n, 25);
        let mut again = Vec::new();
        let mut replay = ReplayHost::new(&mut again, trace.clone());
        let replayed = run_with(&ws, to, &mut replay);
        assert_eq!(replayed, recorded);
        assert_eq!(replay.divergence, None);
        assert_eq!(replay.matched(), n);
        drop(replay);
        assert_eq!(again, out);
        // Replaying the trace's text gives the same text back.
        let text = write_trace(&trace);
        assert_eq!(write_trace(&rift::host::read_trace(&text).unwrap()), text);
    }
}

#[test]
fn file_effects_agree() {
    let dir = TestDir::new("rift-review-owned-files");
    let path = dir.join("note.txt");
    let src = program(&format!(
        "function save(path: Text, text: Text) -> Unit
effects {{ fs }}
{{
  match file_write(path, text) {{
    Ok(_) => {{
      return
    }}
    Err(e) => {{
      return
    }}
  }}
}}

function load(path: Text) -> Text
effects {{ fs }}
{{
  match file_read(path) {{
    Ok(t) => {{
      return t
    }}
    Err(e) => {{
      return \"error\"
    }}
  }}
}}

function main() -> Unit
effects {{ io, fs }}
{{
  const path = \"{}\"
  save(path, \"first\")
  print(load(path))
  save(path, load(path) + \" second\")
  print(load(path))
}}
",
        path.display()
    ));
    // `file_read` and `file_write` return a `Result`, so their callers stay in bytecode.
    let o = agree_bytecode(&src);
    assert_eq!(o.output, "first\nfirst second\n");
}

const STEPS: &str = "function label(n: I64) -> Text {
  return \"n\" + text_of_int(n)
}

function main() -> Unit
effects { io }
{
  var names: List<Text> = []
  var i = 0
  while i < 20 {
    names = list_push<Text>(names, label(i))
    i = i + 1
  }
  var long = 0
  for n in names {
    if text_length(n) > 2 {
      long = long + 1
      continue
    }
    if n == \"n5\" {
      break
    }
  }
  print(text_of_int(long))
}
";

#[test]
fn every_step_limit_from_1_to_300_agrees_on_a_for_loop_with_text_and_calls() {
    let ws = workspace(&[("t.rift", &program(STEPS))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    let (o, _) = agree_typed(&ws, None, "no step limit");
    assert_eq!(o.output, "0\n");
    let mut stopped = 0;
    for limit in 1..=300 {
        let (o, _) = agree_typed(&ws, Some(limit), &format!("step limit {limit}"));
        if o.result.is_err() {
            stopped += 1;
        }
    }
    assert!(o.steps > 80 && o.steps < 300, "{} steps", o.steps);
    assert_eq!(stopped, o.steps - 1);
}

#[test]
fn a_main_that_returns_a_result_does_not_qualify_and_runs_as_before() {
    let src = program(
        "function main() -> Result<Unit, Text>
effects { io }
{
  print(\"before\")
  return Err(\"failed\")
}
",
    );
    let o = agree_bytecode(&src);
    assert_eq!(o.output, "before\n");
    assert_eq!(
        o.result,
        Ok("Variant(1, Some(Fields([Text(\"failed\")])))".into())
    );
}

#[test]
fn the_benchmark_programs_agree() {
    modes::every_benchmark_program_agrees(M);
    let mut typed = Vec::new();
    for name in modes::BENCHMARKS {
        let path = manifest(&format!("bench/lang/rift/{name}.rift"));
        let text = std::fs::read_to_string(&path).unwrap();
        let ws = workspace(&[(&format!("{name}.rift"), &text)]);
        let (_, stats) = agree_typed(&ws, None, &path);
        if stats.entry_typed {
            typed.push(name);
        }
    }
    assert_eq!(typed, ["fib", "loop", "sieve", "sort", "strings"]);
}

#[test]
fn generated_programs_with_lists_and_text_agree() {
    let mut rng = numbers::Rng(numbers::SEED ^ 0x42);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    let (mut functions, mut qualify, mut mains) = (0, 0, 0);
    for n in 0..2000 {
        let (src, next) = numbers::generated_owned_program(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        for id in 0..ws.headers.len() as SymbolId {
            if ws.qualified_name(id).starts_with("t.") {
                functions += 1;
                if rift::tir::qualifies(&ws, id).is_ok() {
                    qualify += 1;
                }
            }
        }
        let (o, stats) = agree_typed(&ws, Some(5000), &format!("program {n}:\n{src}"));
        mains += stats.entry_typed as u32;
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!("functions: {functions}, in the typed form: {qualify}, `main` in it: {mains}");
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

/// `s` is read after `text_length` takes it, so a `Dup` comes first; `+` borrows it, so
/// a `Drop` comes after; `text_upper` takes the last reference.
const TWICE: &str = "function twice(s: Text) -> Text {
  const n = text_length(s)
  if n > 3 {
    return s + s
  }
  return text_upper(s)
}
";

#[test]
fn the_printed_form_gives_up_each_owned_value_once() {
    let ws = workspace(&[("t.rift", &program(TWICE))]);
    let form = ws
        .typed(ws.lookup("t", "twice").unwrap())
        .unwrap()
        .to_string();
    assert_eq!(
        form,
        "func t.twice(v0: Value) -> Value
b0:
  step                          ; 2:13
  v6 = dup v0                   ; 2:13
  v1 = extern text_length(v6)   ; 2:13
  v2 = const 3                  ; 3:10
  v3 = gt.I64 v1, v2            ; 3:6
  branch v3, b1(), b2()
b1:
  v4 = concat v0, v0            ; 4:12
  drop v0                       ; 4:12
  return v4
b2:
  step                          ; 6:10
  v5 = extern text_upper(v0)    ; 6:10
  return v5
"
    );
    // The sieve's inner loop passes its list to `list_set` without a `Dup`, so the list
    // changes in place.
    let path = manifest("bench/lang/rift/sieve.rift");
    let text = std::fs::read_to_string(&path).unwrap();
    let ws = workspace(&[("sieve.rift", &text)]);
    let sieve = ws
        .typed(ws.lookup("sieve", "main").unwrap())
        .unwrap()
        .to_string();
    let inner = "b7(v23: Value, v24: I64):
  v25 = le.I64 v24, v0          ; 17:13
  branch v25, b8(), b9()
b8:
  v26 = const true              ; 18:50
  v27 = box v26                 ; 18:21
  step                          ; 18:21
  v28 = extern list_set(v23, v24, v27) ; 18:21
  v29 = add.I64 v24, v15        ; 19:13
  step                          ; 17:13
  jump b7(v28, v29)
";
    assert!(sieve.contains(inner), "{sieve}");
    assert!(!sieve.contains("dup"), "{sieve}");
}
