//! Blocks in the arms of a `match` value and the branches of an `if` value (plan 092):
//! `{ statements; value }`, whose value is the expression on its last line, in every
//! mode, with the errors for a block that gives no value.

mod common;

use common::modes::*;
use common::{build, diags_of};
use rift::vm::{self, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// What `main` of `body` prints, the same in every mode and at every step limit up to
/// its steps.
fn output(body: &str) -> String {
    let ws = workspace(&[("t.rift", &program(body))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for name in ["pick", "words", "main"] {
        common::assert_lambdas_numbered_as_bytecode(&ws, ws.lookup("t", name).unwrap());
    }
    let (first, _) = run_entry(&ws, main, Vec::new(), Native::Off, None);
    assert_eq!(first.result, Ok("Unit".into()), "{}", first.output);
    for mode in MODES {
        let (o, _) = run_entry(&ws, main, Vec::new(), mode, None);
        assert_eq!(o, first, "{mode:?}");
        for limit in (0..first.steps).step_by(7) {
            let (base, _) = run_entry(&ws, main, Vec::new(), Native::Off, Some(limit));
            let (o, _) = run_entry(&ws, main, Vec::new(), mode, Some(limit));
            assert_eq!(o, base, "{mode:?} at {limit} steps");
        }
    }
    first.output
}

const PROGRAM: &str = "function parse(part: Text) -> Result<Text, I64> {
  const n = match int_of_text(part) {
    Some(v) => {
      const doubled = v * 2
      doubled + 1
    }
    None => {
      return Err(400)
    }
  }
  return Ok(text_of_int(n))
}

function count(xs: List<I64>) -> I64 {
  var seen = 0
  var total = 0
  for x in xs {
    total = total + if x > 2 {
      seen = seen + 1
      var k = 0
      while k < x {
        k = k + 1
        if k == 3 {
          break
        }
      }
      k
    } else {
      0
    }
  }
  return total * 100 + seen
}

function shown(r: Result<Text, I64>) -> Text {
  return match r {
    Ok(t) => t
    Err(s) => text_of_int(s)
  }
}

function pick(o: Option<I64>, d: I64) -> I64 {
  return d + match o {
    Some(v) => {
      if v > 10 {
        return -1
      }
      v
    }
    None => {
      const x = d * 2
      match x {
        0 => 7
        _ => {
          const add = fn(y: I64) -> I64 { return y + x }
          add(1)
        }
      }
    }
  }
}

function words(xs: List<Text>) -> List<Text> {
  var out: List<Text> = []
  for x in xs {
    out = list_push<Text>(out, if text_length(x) > 2 {
      const upper = text_upper(x)
      upper + \"!\"
    } else if x == \"\" {
      \"-\"
    } else {
      x
    })
  }
  return out
}

function main() -> Unit
effects { io }
{
  print(shown(parse(\"4\")) + \" \" + shown(parse(\"x\")))
  print(text_of_int(count([1, 5, 2, 3, 9])))
  print(text_of_int(pick(Some(3), 1)) + \" \" + text_of_int(pick(Some(30), 1)) + \" \" + text_of_int(pick(None, 0)) + \" \" + text_of_int(pick(None, 2)))
  print(text_join(words([\"ab\", \"abc\", \"\"]), \",\"))
  const u = match 3 {
    3 => {
      print(\"three\")
    }
    _ => print(\"other\")
  }
  print(if u == () { \"unit\" } else { \"no\" })
}
";

#[test]
fn a_block_in_an_arm_or_a_branch_gives_its_last_line_in_every_mode() {
    assert_eq!(
        output(PROGRAM),
        "9 400\n903\n4 -1 7 7\nab,ABC!,-\nthree\nunit\n"
    );
}

#[test]
fn the_formatter_keeps_blocks_in_arms_as_they_are() {
    let src = program(PROGRAM);
    assert_eq!(rift::format::format_file(&src), src);
}

/// The code and message of each error of `body`.
fn errors(body: &str) -> Vec<(String, String)> {
    let ws = build(&[("t.rift", &program(body))]);
    diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| (d.code.to_string(), d.message.clone()))
        .collect()
}

#[test]
fn a_block_that_gives_no_value_where_one_is_needed_is_an_error_that_names_the_arm() {
    let cases = [
        (
            "function f(o: Option<I64>) -> I64 {\n  var n = 0\n  const x = match o {\n    Some(v) => v\n    None => {\n      n = 1\n    }\n  }\n  return x + n\n}\n",
            "TYP001",
            "arm 2 ends in a statement, so it gives no value; end it with the `I64` value it gives",
        ),
        (
            "function f(c: Bool) -> I64 {\n  var n = 0\n  return if c {\n    n = 1\n  } else {\n    2\n  }\n}\n",
            "TYP001",
            "branch 1 ends in a statement, so it gives no value; end it with the `I64` value it gives",
        ),
        (
            "function f(o: Option<I64>) -> I64 {\n  const x = match o {\n    Some(v) => {\n      return v\n    }\n    None => {\n      return 0\n    }\n  }\n  return x\n}\n",
            "RET002",
            "every arm of this value returns, breaks, or continues, so the code that uses the value never runs; write it as a statement",
        ),
        (
            "function f(o: Option<I64>) -> I64 {\n  return match o {\n    Some(v) => {\n      return v\n      v\n    }\n    None => 0\n  }\n}\n",
            "RET002",
            "this value is never reached; every path before it returns, breaks, or continues",
        ),
    ];
    for (body, code, message) in cases {
        let found = errors(body);
        assert_eq!(found, [(code.to_string(), message.to_string())], "{body}");
    }
    let leaves = "function f(xs: List<I64>) -> I64 {\n  var t = 0\n  for x in xs {\n    t = t + if x > 1 {\n      break\n    } else {\n      x\n    }\n  }\n  return t\n}\n";
    let found = errors(leaves);
    assert_eq!(
        found[0],
        (
            "LOP001".to_string(),
            "`break` cannot leave the block of an arm or a branch used as a value; it affects only loops inside the block".to_string()
        )
    );
    // Every arm `Unit`: a block that ends in a statement fits.
    let unit = "function f(o: Option<I64>) -> Unit {\n  var n = 0\n  const u = match o {\n    Some(v) => {\n      n = v\n    }\n    None => ()\n  }\n  return u\n}\n";
    assert_eq!(errors(unit), Vec::new());
}
