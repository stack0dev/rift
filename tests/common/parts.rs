//! Generated programs that change a list inside a list, a map, or a record and put it
//! back, with reads of what holds it before, inside, and after the change.

use super::numbers::Rng;
use std::fmt::Write as _;

pub const START: &str = "module t

type S = record {
  xs: List<I64>
  rows: List<List<I64>>
  groups: Map<Text, List<I64>>
  n: I64
}

function show(xs: List<I64>) -> Text {
  var out = \"[\"
  for x in xs { out = out + text_of_int(x) + \" \" }
  return out + \"]\"
}

function show_all(g: List<List<I64>>) -> Text {
  var out = \"\"
  for xs in g { out = out + show(xs) }
  return out
}

function show_map(m: Map<I64, List<I64>>) -> Text {
  var out = \"\"
  for k in map_keys<I64, List<I64>>(m) { out = out + text_of_int(k) + show(map_get_or<I64, List<I64>>(m, k, [])) }
  return out
}

function show_record(s: S) -> Text {
  var out = show(s.xs) + show_all(s.rows) + text_of_int(s.n)
  for k in map_keys<Text, List<I64>>(s.groups) { out = out + k + show(map_get_or<Text, List<I64>>(s.groups, k, [])) }
  return out
}

function grown(xs: List<I64>, x: I64) -> List<I64> { return list_push<I64>(xs, x) }

function longer(xs: List<I64>, ys: List<I64>) -> List<I64> {
  if list_length<I64>(xs) > 12 { return [x_of(xs), x_of(ys)] }
  return list_concat<I64>(xs, ys)
}

function x_of(xs: List<I64>) -> I64 { return xs[list_length<I64>(xs) - 1] }

function put(m: Map<I64, List<I64>>, k: I64, x: I64) -> Map<I64, List<I64>> {
  return map_set<I64, List<I64>>(m, k, list_push<I64>(map_get_or<I64, List<I64>>(m, k, [k]), x))
}
";

const AT: &[&str] = &["i", "0", "2 - i", "(i + 1) % 3", "i"];

/// A list that a place holds: a row of `g` or of `s`, a list of `m` or of `s`.
fn part(rng: &mut Rng, at: &str) -> String {
    match rng.below(5) {
        0 | 1 => format!("g[{at}]"),
        2 => format!("map_get_or<I64, List<I64>>(m, {at}, [7, {at}])"),
        3 => format!("s.rows[{at}]"),
        _ => "s.xs".into(),
    }
}

fn number(rng: &mut Rng, at: &str) -> String {
    let other = rng.pick(AT);
    let at = if rng.below(2) == 0 { at } else { other };
    match rng.below(6) {
        0 => "i".into(),
        1 => format!("{}[0] + 1", part(rng, at)),
        2 => format!("list_length<I64>({})", part(rng, at)),
        3 => format!("x_of({})", part(rng, at)),
        4 => "map_size<I64, List<I64>>(m) + s.n".into(),
        _ => format!("{} % 5", rng.pick(&["i", "s.n", "i * 7"])),
    }
}

/// An expression that changes the list `from`, the part at `at`.
fn change(rng: &mut Rng, from: &str, at: &str) -> String {
    let n = number(rng, at);
    match rng.below(9) {
        0 | 1 => format!("list_push<I64>({from}, {n})"),
        2 | 3 => format!("list_set<I64>({from}, 1, {n})"),
        4 => format!("grown({from}, {n})"),
        5 => {
            let other = part(rng, at);
            format!("longer({from}, {other})")
        }
        6 => format!("list_set<I64>(list_push<I64>({from}, {n}), 0, i)"),
        7 => format!("(if {n} > 4 {{ list_push<I64>({from}, 3) }} else {{ {from} }})"),
        // Stops when the list is short.
        _ => format!("list_set<I64>({from}, 2, {n})"),
    }
}

/// One statement that puts a part back.
fn put(rng: &mut Rng, k: usize) -> String {
    let at = rng.pick(AT);
    // Most reads are of the place of the put.
    let read = if rng.below(5) == 0 { rng.pick(AT) } else { at };
    let (holds, name) = [
        (format!("g[{read}]"), "g"),
        (
            format!("map_get_or<I64, List<I64>>(m, {read}, [9, {read}])"),
            "m",
        ),
        (format!("s.rows[{read}]"), "rows"),
        ("s.xs".to_string(), "xs"),
        (
            format!("map_get_or<Text, List<I64>>(s.groups, text_of_int({read}), [4, 5])"),
            "groups",
        ),
    ][rng.below(5) as usize]
        .clone();
    let (mut before, mut from) = (String::new(), holds.clone());
    if rng.below(3) == 0 {
        before = format!("const e{k} = {holds}\n    ");
        from = format!("e{k}");
        if rng.below(3) == 0 {
            let _ = write!(before, "print(show(e{k}))\n    ");
        }
    }
    let value = change(rng, &from, read);
    let put = match name {
        "g" => format!("g = list_set<List<I64>>(g, {at}, {value})"),
        "m" => format!("m = map_set<I64, List<I64>>(m, {at}, {value})"),
        "rows" => {
            let xs = rng.pick(&["", ", xs: list_push<I64>(s.xs, s.n)", ", n: s.n + 1"]);
            format!("s = S {{ ..s, rows: list_set<List<I64>>(s.rows, {at}, {value}){xs} }}")
        }
        "xs" => {
            let n = rng.pick(&["", ", n: list_length<I64>(s.xs)", ", n: s.n + 1"]);
            format!("s = S {{ ..s, xs: {value}{n} }}")
        }
        _ => format!(
            "s = S {{ ..s, groups: map_set<Text, List<I64>>(s.groups, text_of_int({at}), {value}) }}"
        ),
    };
    match rng.below(6) {
        0 => format!("{before}if s.n % 2 == 0 {{ {put} }}"),
        1 if !before.is_empty() => format!("{before}{put}\n    print(show(e{k}))"),
        _ => format!("{before}{put}"),
    }
}

/// The body of a loop over `i` from 0 to 2: puts, beside statements that give a holder or
/// a part another reference, or take one away.
fn body(rng: &mut Rng) -> String {
    let mut out = String::new();
    for k in 0..2 + rng.below(5) as usize {
        let at = rng.pick(AT);
        let line = match rng.below(14) {
            0 => "held = g".into(),
            1 => "held = []".into(),
            2 => format!("held = list_push<List<I64>>(held, {})", part(rng, at)),
            3 => "kept = m".into(),
            4 => "old = s".into(),
            5 => format!(
                "match map_get<I64, List<I64>>(m, {at}) {{
      Some(xs) => {{ m = map_set<I64, List<I64>>(m, {at}, {}) }}
      None => {{ m = map_set<I64, List<I64>>(m, {at}, [i, 1]) }}
    }}",
                change(rng, "xs", at)
            ),
            6 => format!("m = put(m, {at}, {})", number(rng, at)),
            7 => {
                let (a, b) = (number(rng, at), rng.pick(&["0", "1"]));
                format!(
                    "const x{k} = {a}\n    g = list_update<List<I64>>(g, {at}, fn(xs: List<I64>) -> List<I64> {{ return list_set<I64>(xs, {b}, x{k}) }})"
                )
            }
            _ => put(rng, k),
        };
        let _ = writeln!(out, "    {line}");
    }
    out
}

/// A function `name` that runs a generated loop and prints every value it leaves.
pub fn function(rng: &mut Rng, name: &str) -> String {
    format!(
        "
function {name}() -> Unit
effects {{ io }}
{{
  var g = [[1, 2], [3, 4, 5], [6, 7]]
  var m = map_set<I64, List<I64>>(map_empty<I64, List<I64>>(), 1, [8, 9])
  var s = S {{ xs: [1, 1], rows: [[2, 2], [3, 3], [4, 4]], groups: map_empty<Text, List<I64>>(), n: 0 }}
  var held: List<List<I64>> = []
  var kept = map_empty<I64, List<I64>>()
  var old = s
  for i in list_range(0, 3) {{
{}  }}
  print(show_all(g) + show_map(m))
  print(show_record(s))
  print(show_all(held) + show_map(kept))
  print(show_record(old))
}}
",
        body(rng)
    )
}
