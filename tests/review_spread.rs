//! A function that has the effects of a function parameter: `effects { ..f }`.

mod common;

use common::*;
use rift::format::format_file;
use rift::host::{LiveHost, ReplayHost, Trace};
use rift::vm::{self, Limits};

const EACH: &str = "function each<T>(items: List<T>, f: fn(T) -> Unit) -> Unit
effects { ..f }
{
  for item in items {
    f(item)
  }
}
";

const SAY: &str = "function say(x: I64) -> Unit
effects { io }
{
  print(text_of_int(x))
}
";

const QUIET: &str = "function quiet(x: I64) -> Unit
{
  const _ = x
}
";

const TICK: &str = "function tick(x: I64) -> Unit
effects { clock }
{
  const _ = now_ms() + x
}
";

fn module(items: &[&str]) -> String {
    format!("module t\n\n{}", items.join("\n"))
}

/// The error codes (lints left out) of the definitions in `items`.
fn error_codes(items: &[&str]) -> Vec<&'static str> {
    diags(&module(items))
        .iter()
        .map(|d| d.code)
        .filter(|c| !rift::diag::is_lint(c))
        .collect()
}

fn error_messages(items: &[&str]) -> Vec<String> {
    diags(&module(items))
        .iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| d.message.clone())
        .collect()
}

fn run(items: &[&str]) -> String {
    let src = module(items);
    let ws = build(&[("t.rift", &src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let main = ws.lookup("t", "main").unwrap();
    vm::run(&ws, main, Vec::new(), &mut host, Limits::default()).unwrap();
    drop(host);
    String::from_utf8(out).unwrap()
}

/// A `main` with `io` and the given body lines.
fn main_with(body: &str) -> String {
    format!("function main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n")
}

// Accepted programs.

#[test]
fn a_caller_with_io_passes_a_function_with_io() {
    let main = main_with("  each<I64>([1, 2], say)");
    assert_eq!(run(&[EACH, SAY, &main]), "1\n2\n");
}

#[test]
fn a_caller_without_effects_passes_a_pure_function() {
    let caller = "function caller() -> Unit\n{\n  each<I64>([1, 2], quiet)\n}\n";
    assert_eq!(error_codes(&[EACH, QUIET, caller]), Vec::<&str>::new());
}

#[test]
fn a_function_value_with_io_is_passed_by_a_caller_with_io() {
    let main = main_with(
        "  each<I64>([3, 4], fn(x: I64) -> Unit effects { io } {\n    print(text_of_int(x * 2))\n  })",
    );
    assert_eq!(run(&[EACH, &main]), "6\n8\n");
}

#[test]
fn a_spread_parameter_can_be_called_through_an_alias() {
    let each = "function each<T>(items: List<T>, f: fn(T) -> Unit) -> Unit
effects { ..f }
{
  for item in items {
    const g = f
    g(item)
  }
}
";
    let main = main_with("  each<I64>([5, 6], say)");
    assert_eq!(run(&[each, SAY, &main]), "5\n6\n");
}

#[test]
fn a_spread_parameter_can_be_passed_to_another_spread_parameter() {
    let twice = "function each_twice<T>(items: List<T>, f: fn(T) -> Unit) -> Unit
effects { ..f }
{
  each<T>(items, f)
  each<T>(items, f)
}
";
    let main = main_with("  each_twice<I64>([1, 2], say)");
    assert_eq!(run(&[EACH, twice, SAY, &main]), "1\n2\n1\n2\n");
}

#[test]
fn listed_effects_and_a_spread_work_together() {
    let shown = "function show_each(items: List<I64>, f: fn(I64) -> Unit) -> Unit
effects { io, ..f }
{
  print(\"start\")
  for item in items {
    f(item)
  }
}
";
    let main = main_with("  show_each([1], quiet)\n  show_each([2], say)");
    assert_eq!(run(&[shown, QUIET, SAY, &main]), "start\nstart\n2\n");
    let pure = "function caller() -> Unit\n{\n  show_each([1], quiet)\n}\n";
    assert_eq!(error_codes(&[shown, QUIET, pure]), vec!["EFF001"]);
}

#[test]
fn two_spread_parameters_need_the_effects_of_both_arguments() {
    let both = "function both(items: List<I64>, f: fn(I64) -> Unit, g: fn(I64) -> Unit) -> Unit
effects { ..f, ..g }
{
  for item in items {
    f(item)
    g(item)
  }
}
";
    let caller = "function caller() -> Unit
effects { io, clock }
{
  both([1], say, tick)
}
";
    assert_eq!(error_codes(&[both, SAY, TICK, caller]), Vec::<&str>::new());
}

#[test]
fn the_list_functions_have_the_effects_of_their_argument() {
    let main = main_with(
        "  const xs = [1, 2, 3]
  const mapped = list_map<I64, I64>(xs, fn(x: I64) -> I64 effects { io } {
    print(text_of_int(x))
    return x
  })
  const kept = list_filter<I64>(xs, fn(x: I64) -> Bool effects { io } {
    print(\"keep\")
    return x > 1
  })
  const sum = list_fold<I64, I64>(xs, 0, fn(a: I64, x: I64) -> I64 effects { io } {
    print(\"fold\")
    return a + x
  })
  const any = list_any<I64>(xs, fn(x: I64) -> Bool effects { io } {
    print(\"any\")
    return x == 1
  })
  const all = list_all<I64>(xs, fn(x: I64) -> Bool effects { io } {
    print(\"all\")
    return x == 1
  })
  const found = list_find<I64>(xs, fn(x: I64) -> Bool effects { io } {
    print(\"find\")
    return x == 2
  })
  print(text_of_int(list_length<I64>(mapped) + list_length<I64>(kept) + sum))
  print(if any { \"a\" } else { \"b\" })
  print(if all { \"a\" } else { \"b\" })
  print(match found { Some(_) => \"s\", None => \"n\" })",
    );
    assert_eq!(
        run(&[&main]),
        "1\n2\n3\nkeep\nkeep\nkeep\nfold\nfold\nfold\nany\nall\nall\nfind\nfind\n11\na\nb\ns\n"
    );
}

#[test]
fn list_map_accepts_a_function_with_io_in_a_caller_with_io() {
    let main = main_with("  const _ = list_map<Text, Unit>([\"a\"], print)");
    assert_eq!(run(&[&main]), "a\n");
    let caller =
        "function caller() -> List<Unit>\n{\n  return list_map<Text, Unit>([\"a\"], print)\n}\n";
    assert_eq!(error_codes(&[caller]), vec!["EFF001"]);
}

#[test]
fn a_recorded_run_with_a_spread_call_replays_exactly() {
    let roll = "function roll(x: I64) -> Unit
effects { io, random }
{
  print(text_of_int(random_below(1000) + x))
}
";
    let main = "function main() -> Unit
effects { io, random }
{
  each<I64>([1, 2], roll)
}
";
    let src = module(&[EACH, roll, main]);
    let ws = build(&[("t.rift", &src)]);
    assert_eq!(error_codes(&[EACH, roll, main]), Vec::<&str>::new());
    let id = ws.lookup("t", "main").unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    vm::run(&ws, id, Vec::new(), &mut host, Limits::default()).unwrap();
    let trace = Trace {
        waiting: false,
        stopped: None,
        returned: None,
        entry: "t.main".into(),
        program: ws.program_hash(),
        entries: host.recorded.take().unwrap(),
    };
    drop(host);
    let out = String::from_utf8(out).unwrap();
    assert_eq!(trace.entries.len(), 4);

    let mut replayed = Vec::new();
    let mut host = ReplayHost::new(&mut replayed, trace);
    vm::run(&ws, id, Vec::new(), &mut host, Limits::default()).unwrap();
    drop(host);
    assert_eq!(String::from_utf8(replayed).unwrap(), out);
}

// Rejected programs.

#[test]
fn a_caller_without_io_cannot_pass_a_function_with_io() {
    let caller = "function caller() -> Unit\n{\n  each<I64>([1, 2], say)\n}\n";
    assert_eq!(error_codes(&[EACH, SAY, caller]), vec!["EFF001"]);
    let messages = error_messages(&[EACH, SAY, caller]);
    assert!(messages[0].contains("io"), "{messages:?}");
}

#[test]
fn a_caller_must_list_the_effects_of_every_spread_argument() {
    let both = "function both(items: List<I64>, f: fn(I64) -> Unit, g: fn(I64) -> Unit) -> Unit
effects { ..f, ..g }
{
  for item in items {
    f(item)
    g(item)
  }
}
";
    let caller = "function caller() -> Unit
effects { io }
{
  both([1], say, tick)
}
";
    assert_eq!(error_codes(&[both, SAY, TICK, caller]), vec!["EFF001"]);
    let messages = error_messages(&[both, SAY, TICK, caller]);
    assert!(messages[0].contains("clock"), "{messages:?}");
}

#[test]
fn the_body_of_a_spread_function_still_needs_its_own_effects() {
    let each = "function each<T>(items: List<T>, f: fn(T) -> Unit) -> Unit
effects { ..f }
{
  print(\"x\")
  for item in items {
    f(item)
  }
}
";
    assert_eq!(error_codes(&[each]), vec!["EFF001"]);
}

#[test]
fn a_spread_parameter_cannot_be_returned() {
    let leak = "function leak(f: fn(I64) -> Unit) -> fn(I64) -> Unit
effects { ..f }
{
  return f
}
";
    assert_eq!(error_codes(&[leak]), vec!["TYP001"]);
}

#[test]
fn a_spread_parameter_cannot_be_returned_through_an_alias() {
    let leak = "function leak(f: fn(I64) -> Unit) -> fn(I64) -> Unit
effects { ..f }
{
  const g = f
  return g
}
";
    assert_eq!(error_codes(&[leak]), vec!["TYP001"]);
}

#[test]
fn a_spread_parameter_cannot_be_passed_as_a_pure_function() {
    let apply = "function apply_pure(f: fn(I64) -> Unit, x: I64) -> Unit
{
  f(x)
}
";
    let bad = "function bad(f: fn(I64) -> Unit) -> Unit
effects { ..f }
{
  apply_pure(f, 1)
}
";
    assert_eq!(error_codes(&[apply, bad]), vec!["TYP001"]);
}

#[test]
fn a_spread_parameter_cannot_be_put_in_a_returned_list() {
    let leak = "function leak(f: fn(I64) -> Unit) -> List<fn(I64) -> Unit>
effects { ..f }
{
  return [f]
}
";
    assert_eq!(error_codes(&[leak]), vec!["TYP001"]);
}

#[test]
fn a_spread_parameter_cannot_get_a_written_function_type() {
    let each = "function each<T>(items: List<T>, f: fn(T) -> Unit) -> Unit
effects { ..f }
{
  const g: fn(T) -> Unit = f
  for item in items {
    g(item)
  }
}
";
    assert_eq!(error_codes(&[each]), vec!["TYP001"]);
}

#[test]
fn a_function_value_cannot_call_a_spread_parameter() {
    let bad = "function bad(f: fn(I64) -> Unit) -> Unit
effects { ..f }
{
  const h = fn(x: I64) -> Unit {
    f(x)
  }
  h(1)
}
";
    assert_eq!(error_codes(&[bad]), vec!["EFF001"]);
    let messages = error_messages(&[bad]);
    assert!(
        messages[0].contains("function parameter"),
        "the message should say why: {messages:?}"
    );
}

#[test]
fn a_spread_must_name_a_function_parameter() {
    let items = "function bad<T>(items: List<T>) -> Unit
effects { ..items }
{
  return ()
}
";
    assert_eq!(error_codes(&[items]), vec!["EFF004"]);
    let nothing = "function bad() -> Unit
effects { ..nothing }
{
  return ()
}
";
    assert_eq!(error_codes(&[nothing]), vec!["EFF004"]);
}

#[test]
fn a_parameter_cannot_be_spread_twice() {
    let twice = "function bad(f: fn(I64) -> Unit) -> Unit
effects { ..f, ..f }
{
  f(1)
}
";
    assert_eq!(error_codes(&[twice]), vec!["EFF003"]);
}

#[test]
fn a_function_with_a_spread_parameter_is_not_a_value() {
    let show_all = "function show_all(f: fn(I64) -> Unit) -> Unit
effects { ..f }
{
  f(1)
}
";
    let user = "function user() -> Unit
{
  const e = show_all
  return ()
}
";
    assert_eq!(error_codes(&[show_all, user]), vec!["TYP004"]);
}

#[test]
fn a_spread_is_a_syntax_error_in_a_function_type_and_on_a_function_value() {
    let in_type = "function bad(f: fn(I64) -> Unit, g: fn(I64) -> Unit effects { ..f }) -> Unit
{
  return ()
}
";
    let found = error_codes(&[in_type]);
    assert!(!found.is_empty());
    assert!(found.iter().all(|c| c.starts_with("SYN")), "{found:?}");

    let on_value = "function bad(f: fn(I64) -> Unit) -> Unit
effects { ..f }
{
  const h = fn(x: I64) -> Unit effects { ..f } {
    return ()
  }
  h(1)
}
";
    let found = error_codes(&[on_value]);
    assert!(!found.is_empty());
    assert!(found.iter().all(|c| c.starts_with("SYN")), "{found:?}");
}

#[test]
fn a_spread_argument_still_needs_the_right_parameter_and_return_types() {
    let wrong_param = "function caller() -> Unit
{
  each<I64>([1], fn(x: Text) -> Unit {
    return ()
  })
}
";
    assert_eq!(error_codes(&[EACH, wrong_param]), vec!["TYP001"]);
    let wrong_return = "function caller() -> Unit
{
  each<I64>([1], fn(x: I64) -> I64 {
    return x
  })
}
";
    assert_eq!(error_codes(&[EACH, wrong_return]), vec!["TYP001"]);
}

// Formatting and incremental checking.

#[test]
fn formatting_an_effects_clause_with_a_spread_is_stable() {
    let src = "module t\n\nfunction f(g: fn(I64) -> Unit) -> Unit\neffects { io,   ..g }\n{\n  print(\"x\")\n  g(1)\n}\n";
    let once = format_file(src);
    assert_eq!(format_file(&once), once);
    assert!(once.contains("effects { io, ..g }"), "{once}");
    assert!(
        diags(&once).iter().all(|d| rift::diag::is_lint(d.code)),
        "{:#?}",
        diags(&once)
    );
}

#[test]
fn changing_a_helper_to_a_spread_rechecks_its_callers() {
    let say_def = SAY;
    let quiet_def = QUIET;
    let plain = "function helper(f: fn(I64) -> Unit) -> Unit\neffects { io }\n{\n  f(1)\n}\n";
    let spread = "function helper(f: fn(I64) -> Unit) -> Unit\neffects { ..f }\n{\n  f(1)\n}\n";
    let caller_io_quiet = "function caller() -> Unit\neffects { io }\n{\n  helper(quiet)\n}\n";
    let caller_quiet = "function caller() -> Unit\n{\n  helper(quiet)\n}\n";
    let caller_say = "function caller() -> Unit\n{\n  helper(say)\n}\n";
    let caller_io_say = "function caller() -> Unit\neffects { io }\n{\n  helper(say)\n}\n";

    let src = module(&[plain, say_def, quiet_def, caller_io_quiet]);
    let mut ws = build(&[("t.rift", &src)]);
    let check = |ws: &rift::store::Workspace, expect: &[&str]| {
        assert_eq!(
            normalized_with_repairs(ws),
            normalized_with_repairs(&cold_rebuild(ws))
        );
        let found: Vec<_> = diags_of(ws)
            .iter()
            .map(|d| d.code)
            .filter(|c| !rift::diag::is_lint(c))
            .collect();
        assert_eq!(found, expect);
    };
    // Clean: a pure argument for a plain helper.
    check(&ws, &[]);

    // The helper takes a spread. The caller still lists io it no longer needs.
    let helper = ws.lookup("t", "helper").unwrap();
    ws.replace_def(helper, spread.into());
    check(&ws, &[]);
    assert!(diags_of(&ws).iter().any(|d| d.code == "LNT003"));

    // The caller drops io. Still clean.
    let caller = ws.lookup("t", "caller").unwrap();
    ws.replace_def(caller, caller_quiet.into());
    check(&ws, &[]);

    // The caller passes a function with io and lists no effect.
    ws.replace_def(caller, caller_say.into());
    check(&ws, &["EFF001"]);

    // The caller lists io. Clean.
    ws.replace_def(caller, caller_io_say.into());
    check(&ws, &[]);

    // The helper goes back to a plain clause. Passing `say` is now a type error.
    ws.replace_def(helper, plain.into());
    check(&ws, &["TYP001"]);
}
