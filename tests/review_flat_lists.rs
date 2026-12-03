//! Lists of integers, `F64`, and `Bool` are stored flat (plan 054). These tests pin
//! what every prelude list function gives on each element type, from the commit before
//! the change, and check that every mode gives the same.

mod common;

use common::modes::workspace;
use common::owned::run_with;
use rift::host::{LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::value::{Items, Value};
use rift::vm::Native;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// One element type: its name, the functions that show and order its values, a list
/// of five, one more value, and whether `list_sort` takes it.
struct Elem {
    name: &'static str,
    defs: &'static str,
    list: &'static str,
    extra: &'static str,
    sorts: bool,
}

const ELEMS: &[Elem] = &[
    Elem {
        name: "I64",
        defs: "function show(x: I64) -> Text {\n  return text_of_int(x)\n}\n\nfunction less(p: I64, q: I64) -> Bool {\n  return p < q\n}\n",
        list: "[3, -1, 9223372036854775807, -9223372036854775808, -1]",
        extra: "7",
        sorts: true,
    },
    Elem {
        name: "U64",
        defs: "function digit(d: U64) -> Text {\n  const digits = [\"0\", \"1\", \"2\", \"3\", \"4\", \"5\", \"6\", \"7\", \"8\", \"9\"]\n  var i = 0\n  var n: U64 = 0\n  while n < d {\n    n = n + 1\n    i = i + 1\n  }\n  return digits[i]\n}\n\nfunction show(x: U64) -> Text {\n  if x < 10 {\n    return digit(x)\n  }\n  return show(x / 10) + digit(x % 10)\n}\n\nfunction less(p: U64, q: U64) -> Bool {\n  return p < q\n}\n",
        list: "[18446744073709551615, 1, 0, 9223372036854775808, 1]",
        extra: "9223372036854775807",
        sorts: true,
    },
    Elem {
        name: "F64",
        defs: "function show(x: F64) -> Text {\n  return text_of_f64(x)\n}\n\nfunction less(p: F64, q: F64) -> Bool {\n  return p < q\n}\n",
        list: "[2.5, -0.0, 0.0 / 0.0, 0.0, -1.0 / 0.0]",
        extra: "1.0 / 0.0",
        sorts: true,
    },
    Elem {
        name: "Bool",
        defs: "function show(x: Bool) -> Text {\n  return if x { \"t\" } else { \"f\" }\n}\n\nfunction less(p: Bool, q: Bool) -> Bool {\n  return !p && q\n}\n",
        list: "[true, false, true, true, false]",
        extra: "false",
        sorts: true,
    },
    Elem {
        name: "Text",
        defs: "function show(x: Text) -> Text {\n  return \"'\" + x + \"'\"\n}\n\nfunction less(p: Text, q: Text) -> Bool {\n  return p < q\n}\n",
        list: "[\"b\", \"a\", \"é\", \"\", \"a\"]",
        extra: "\"z\"",
        sorts: true,
    },
    Elem {
        name: "List<I64>",
        defs: "function show(x: List<I64>) -> Text {\n  var parts: List<Text> = []\n  for n in x {\n    parts = list_push<Text>(parts, text_of_int(n))\n  }\n  return \"(\" + text_join(parts, \" \") + \")\"\n}\n\nfunction less(p: List<I64>, q: List<I64>) -> Bool {\n  return list_length<I64>(p) < list_length<I64>(q)\n}\n",
        list: "[[1, 2], [], [3], [1, 2], [-4, 5, 6]]",
        extra: "[9]",
        sorts: false,
    },
    Elem {
        name: "Score",
        defs: "type Score = nominal U64\n\nfunction show(x: Score) -> Text {\n  if x.value == 18446744073709551615 {\n    return \"max\"\n  }\n  return if x.value < 9223372036854775808 { \"low\" } else { \"high\" }\n}\n\nfunction less(p: Score, q: Score) -> Bool {\n  return p.value < q.value\n}\n",
        list: "[Score(18446744073709551615), Score(1), Score(9223372036854775808), Score(0), Score(1)]",
        extra: "Score(5)",
        sorts: true,
    },
];

/// A program that calls every prelude list function on lists of `e` and prints each
/// result.
fn program_of(e: &Elem) -> String {
    let t = e.name;
    let sort = if e.sorts {
        format!(
            "  print(\"sort \" + all(list_sort<{t}>(a)))\n  print(\"sort pushed \" + all(list_sort<{t}>(list_push<{t}>(a, x))))\n  print(\"sort by own keys \" + all(list_sort_by_keys<{t}, {t}>(a, a)))\n  print(\"keys sorted \" + all(list_sort_by_keys<{t}, I64>(a, [3, 1, 4, 1, 5])))\n  print(\"a is unchanged \" + all(a))\n"
        )
    } else {
        format!(
            "  print(\"keys sorted \" + all(list_sort_by_keys<{t}, I64>(a, [3, 1, 4, 1, 5])))\n"
        )
    };
    format!(
        "module t

{defs}
function all(xs: List<{t}>) -> Text {{
  var parts: List<Text> = []
  for x in xs {{
    parts = list_push<Text>(parts, show(x))
  }}
  return \"[\" + text_join(parts, \",\") + \"]\"
}}

function yes(b: Bool) -> Text {{
  return if b {{ \"yes\" }} else {{ \"no\" }}
}}

function at(i: Option<I64>) -> Text {{
  match i {{
    Some(n) => return text_of_int(n)
    None => return \"none\"
  }}
}}

function one(v: Option<{t}>) -> Text {{
  match v {{
    Some(y) => return show(y)
    None => return \"none\"
  }}
}}

/// Builds the list one element at a time, from empty.
function rebuilt(xs: List<{t}>) -> List<{t}> {{
  var out: List<{t}> = []
  for x in xs {{
    out = list_push<{t}>(out, x)
  }}
  return out
}}

/// Empties the list by removal, then pushes `x` twice.
function emptied(xs: List<{t}>, x: {t}) -> List<{t}> {{
  var out = xs
  while list_length<{t}>(out) > 0 {{
    out = list_remove<{t}>(out, 0)
  }}
  out = list_push<{t}>(out, x)
  return list_push<{t}>(out, x)
}}

function main() -> Unit
effects {{ io }}
{{
  const a: List<{t}> = {list}
  const x: {t} = {extra}
  const n = list_length<{t}>(a)
  print(\"a \" + all(a))
  print(\"length \" + text_of_int(n))
  print(\"push \" + all(list_push<{t}>(a, x)))
  print(\"set \" + all(list_set<{t}>(a, 1, x)))
  print(\"update \" + all(list_update<{t}>(a, 2, fn(v: {t}) -> {t} {{ return x }})))
  print(\"update keeps \" + all(list_update<{t}>(a, 0, fn(v: {t}) -> {t} {{ return v }})))
  print(\"slice \" + all(list_slice<{t}>(a, 1, 3)) + all(list_slice<{t}>(a, 0, 0)) + all(list_slice<{t}>(a, 0, n)))
  print(\"concat \" + all(list_concat<{t}>(a, list_reverse<{t}>(a))) + all(list_concat<{t}>([], a)) + all(list_concat<{t}>(a, [])))
{sort}  print(\"contains \" + yes(list_contains<{t}>(a, x)) + yes(list_contains<{t}>(a, a[0])) + yes(list_contains<{t}>(a, a[2])))
  print(\"index of \" + at(list_index_of<{t}>(a, a[1])) + at(list_index_of<{t}>(a, x)) + at(list_index_of<{t}>(a, a[2])) + at(list_index_of<{t}>(a, a[4])))
  print(\"reverse \" + all(list_reverse<{t}>(a)) + all(list_reverse<{t}>([])))
  print(\"insert \" + all(list_insert<{t}>(a, 0, x)) + all(list_insert<{t}>(a, n, x)) + all(list_insert<{t}>(a, 2, x)) + all(list_insert<{t}>([], 0, x)))
  print(\"remove \" + all(list_remove<{t}>(a, 0)) + all(list_remove<{t}>(a, n - 1)) + all(list_remove<{t}>(a, 2)))
  print(\"index \" + show(a[0]) + show(a[n - 1]))
  print(\"map \" + all(list_map<{t}, {t}>(a, fn(v: {t}) -> {t} {{ return x }})))
  print(\"filter \" + all(list_filter<{t}>(a, fn(v: {t}) -> Bool {{ return less(v, a[0]) }})))
  print(\"fold \" + text_of_int(list_fold<{t}, I64>(a, 0, fn(c: I64, v: {t}) -> I64 {{ return if less(v, x) {{ c + 1 }} else {{ c }} }})))
  print(\"any \" + yes(list_any<{t}>(a, fn(v: {t}) -> Bool {{ return less(x, v) }})))
  print(\"all \" + yes(list_all<{t}>(a, fn(v: {t}) -> Bool {{ return less(v, x) }})))
  print(\"find \" + one(list_find<{t}>(a, fn(v: {t}) -> Bool {{ return less(v, a[0]) }})))
  print(\"index by \" + at(list_index_by<{t}>(a, fn(v: {t}) -> Bool {{ return less(a[0], v) }})))
  print(\"sort by \" + all(list_sort_by<{t}>(a, less)))
  print(\"min by \" + one(list_min_by<{t}>(a, less)) + one(list_min_by<{t}>([], less)))
  print(\"max by \" + one(list_max_by<{t}>(a, less)))
  print(\"equal \" + yes(a == list_slice<{t}>(a, 0, n)) + yes(a == list_push<{t}>(a, x)) + yes(a == rebuilt(a)) + yes(a == a))
  const e: List<{t}> = []
  print(\"empty \" + yes(e == list_slice<{t}>(a, 0, 0)) + yes(e == list_remove<{t}>([x], 0)) + yes(list_remove<{t}>([x], 0) == list_remove<{t}>(a, 0)))
  print(\"emptied \" + all(emptied(a, x)) + yes(emptied(a, x) == [x, x]))
  var m = map_empty<I64, {t}>()
  var i = 0
  for v in a {{
    m = map_set<I64, {t}>(m, i, v)
    i = i + 1
  }}
  print(\"map values \" + all(map_values<I64, {t}>(m)))
  var grown: List<{t}> = []
  var j = 0
  while j < 1000 {{
    grown = list_push<{t}>(grown, a[j % n])
    j = j + 1
  }}
  print(\"grown \" + text_of_int(list_length<{t}>(grown)) + \" \" + show(grown[999]) + \" \" + yes(list_slice<{t}>(grown, 5, 10) == a))
  var changed = a
  var k = 0
  while k < n {{
    changed = list_set<{t}>(changed, k, a[n - 1 - k])
    k = k + 1
  }}
  print(\"changed in place \" + all(changed) + \" a \" + all(a))
  const nested = [a, list_reverse<{t}>(a), []]
  print(\"nested \" + text_of_int(list_length<List<{t}>>(nested)) + all(nested[1]) + all(nested[2]))
}}
",
        defs = e.defs,
        list = e.list,
        extra = e.extra,
    )
}

/// The output of `program_of` for each element type, at commit 0227682 in `off` mode.
const PINNED: &[(&str, &str)] = &[
    (
        "I64",
        "a [3,-1,9223372036854775807,-9223372036854775808,-1]\nlength 5\npush [3,-1,9223372036854775807,-9223372036854775808,-1,7]\nset [3,7,9223372036854775807,-9223372036854775808,-1]\nupdate [3,-1,7,-9223372036854775808,-1]\nupdate keeps [3,-1,9223372036854775807,-9223372036854775808,-1]\nslice [-1,9223372036854775807][][3,-1,9223372036854775807,-9223372036854775808,-1]\nconcat [3,-1,9223372036854775807,-9223372036854775808,-1,-1,-9223372036854775808,9223372036854775807,-1,3][3,-1,9223372036854775807,-9223372036854775808,-1][3,-1,9223372036854775807,-9223372036854775808,-1]\nsort [-9223372036854775808,-1,-1,3,9223372036854775807]\nsort pushed [-9223372036854775808,-1,-1,3,7,9223372036854775807]\nsort by own keys [-9223372036854775808,-1,-1,3,9223372036854775807]\nkeys sorted [-1,-9223372036854775808,3,9223372036854775807,-1]\na is unchanged [3,-1,9223372036854775807,-9223372036854775808,-1]\ncontains noyesyes\nindex of 1none21\nreverse [-1,-9223372036854775808,9223372036854775807,-1,3][]\ninsert [7,3,-1,9223372036854775807,-9223372036854775808,-1][3,-1,9223372036854775807,-9223372036854775808,-1,7][3,-1,7,9223372036854775807,-9223372036854775808,-1][7]\nremove [-1,9223372036854775807,-9223372036854775808,-1][3,-1,9223372036854775807,-9223372036854775808][3,-1,-9223372036854775808,-1]\nindex 3-1\nmap [7,7,7,7,7]\nfilter [-1,-9223372036854775808,-1]\nfold 4\nany yes\nall no\nfind -1\nindex by 2\nsort by [-9223372036854775808,-1,-1,3,9223372036854775807]\nmin by -9223372036854775808none\nmax by 9223372036854775807\nequal yesnoyesyes\nempty yesyesno\nemptied [7,7]yes\nmap values [3,-1,9223372036854775807,-9223372036854775808,-1]\ngrown 1000 -1 yes\nchanged in place [-1,-9223372036854775808,9223372036854775807,-1,3] a [3,-1,9223372036854775807,-9223372036854775808,-1]\nnested 3[-1,-9223372036854775808,9223372036854775807,-1,3][]\n",
    ),
    (
        "U64",
        "a [18446744073709551615,1,0,9223372036854775808,1]\nlength 5\npush [18446744073709551615,1,0,9223372036854775808,1,9223372036854775807]\nset [18446744073709551615,9223372036854775807,0,9223372036854775808,1]\nupdate [18446744073709551615,1,9223372036854775807,9223372036854775808,1]\nupdate keeps [18446744073709551615,1,0,9223372036854775808,1]\nslice [1,0][][18446744073709551615,1,0,9223372036854775808,1]\nconcat [18446744073709551615,1,0,9223372036854775808,1,1,9223372036854775808,0,1,18446744073709551615][18446744073709551615,1,0,9223372036854775808,1][18446744073709551615,1,0,9223372036854775808,1]\nsort [0,1,1,9223372036854775808,18446744073709551615]\nsort pushed [0,1,1,9223372036854775807,9223372036854775808,18446744073709551615]\nsort by own keys [0,1,1,9223372036854775808,18446744073709551615]\nkeys sorted [1,9223372036854775808,18446744073709551615,0,1]\na is unchanged [18446744073709551615,1,0,9223372036854775808,1]\ncontains noyesyes\nindex of 1none21\nreverse [1,9223372036854775808,0,1,18446744073709551615][]\ninsert [9223372036854775807,18446744073709551615,1,0,9223372036854775808,1][18446744073709551615,1,0,9223372036854775808,1,9223372036854775807][18446744073709551615,1,9223372036854775807,0,9223372036854775808,1][9223372036854775807]\nremove [1,0,9223372036854775808,1][18446744073709551615,1,0,9223372036854775808][18446744073709551615,1,9223372036854775808,1]\nindex 184467440737095516151\nmap [9223372036854775807,9223372036854775807,9223372036854775807,9223372036854775807,9223372036854775807]\nfilter [1,0,9223372036854775808,1]\nfold 3\nany yes\nall no\nfind 1\nindex by none\nsort by [0,1,1,9223372036854775808,18446744073709551615]\nmin by 0none\nmax by 18446744073709551615\nequal yesnoyesyes\nempty yesyesno\nemptied [9223372036854775807,9223372036854775807]yes\nmap values [18446744073709551615,1,0,9223372036854775808,1]\ngrown 1000 1 yes\nchanged in place [1,9223372036854775808,0,1,18446744073709551615] a [18446744073709551615,1,0,9223372036854775808,1]\nnested 3[1,9223372036854775808,0,1,18446744073709551615][]\n",
    ),
    (
        "F64",
        "a [2.5,-0.0,NaN,0.0,-inf]\nlength 5\npush [2.5,-0.0,NaN,0.0,-inf,inf]\nset [2.5,inf,NaN,0.0,-inf]\nupdate [2.5,-0.0,inf,0.0,-inf]\nupdate keeps [2.5,-0.0,NaN,0.0,-inf]\nslice [-0.0,NaN][][2.5,-0.0,NaN,0.0,-inf]\nconcat [2.5,-0.0,NaN,0.0,-inf,-inf,0.0,NaN,-0.0,2.5][2.5,-0.0,NaN,0.0,-inf][2.5,-0.0,NaN,0.0,-inf]\nsort [-inf,-0.0,0.0,2.5,NaN]\nsort pushed [-inf,-0.0,0.0,2.5,inf,NaN]\nsort by own keys [-inf,-0.0,0.0,2.5,NaN]\nkeys sorted [-0.0,0.0,2.5,NaN,-inf]\na is unchanged [2.5,-0.0,NaN,0.0,-inf]\ncontains noyesno\nindex of 1nonenone4\nreverse [-inf,0.0,NaN,-0.0,2.5][]\ninsert [inf,2.5,-0.0,NaN,0.0,-inf][2.5,-0.0,NaN,0.0,-inf,inf][2.5,-0.0,inf,NaN,0.0,-inf][inf]\nremove [-0.0,NaN,0.0,-inf][2.5,-0.0,NaN,0.0][2.5,-0.0,0.0,-inf]\nindex 2.5-inf\nmap [inf,inf,inf,inf,inf]\nfilter [-0.0,0.0,-inf]\nfold 4\nany no\nall no\nfind -0.0\nindex by none\nsort by [-0.0,2.5,NaN,-inf,0.0]\nmin by -infnone\nmax by 0.0\nequal nononono\nempty yesyesno\nemptied [inf,inf]yes\nmap values [2.5,-0.0,NaN,0.0,-inf]\ngrown 1000 -inf no\nchanged in place [-inf,0.0,NaN,-0.0,2.5] a [2.5,-0.0,NaN,0.0,-inf]\nnested 3[-inf,0.0,NaN,-0.0,2.5][]\n",
    ),
    (
        "Bool",
        "a [t,f,t,t,f]\nlength 5\npush [t,f,t,t,f,f]\nset [t,f,t,t,f]\nupdate [t,f,f,t,f]\nupdate keeps [t,f,t,t,f]\nslice [f,t][][t,f,t,t,f]\nconcat [t,f,t,t,f,f,t,t,f,t][t,f,t,t,f][t,f,t,t,f]\nsort [f,f,t,t,t]\nsort pushed [f,f,f,t,t,t]\nsort by own keys [f,f,t,t,t]\nkeys sorted [f,t,t,t,f]\na is unchanged [t,f,t,t,f]\ncontains yesyesyes\nindex of 1101\nreverse [f,t,t,f,t][]\ninsert [f,t,f,t,t,f][t,f,t,t,f,f][t,f,f,t,t,f][f]\nremove [f,t,t,f][t,f,t,t][t,f,t,f]\nindex tf\nmap [f,f,f,f,f]\nfilter [f,f]\nfold 0\nany yes\nall no\nfind f\nindex by none\nsort by [f,f,t,t,t]\nmin by fnone\nmax by t\nequal yesnoyesyes\nempty yesyesno\nemptied [f,f]yes\nmap values [t,f,t,t,f]\ngrown 1000 f yes\nchanged in place [f,t,t,f,t] a [t,f,t,t,f]\nnested 3[f,t,t,f,t][]\n",
    ),
    (
        "Text",
        "a ['b','a','é','','a']\nlength 5\npush ['b','a','é','','a','z']\nset ['b','z','é','','a']\nupdate ['b','a','z','','a']\nupdate keeps ['b','a','é','','a']\nslice ['a','é'][]['b','a','é','','a']\nconcat ['b','a','é','','a','a','','é','a','b']['b','a','é','','a']['b','a','é','','a']\nsort ['','a','a','b','é']\nsort pushed ['','a','a','b','z','é']\nsort by own keys ['','a','a','b','é']\nkeys sorted ['a','','b','é','a']\na is unchanged ['b','a','é','','a']\ncontains noyesyes\nindex of 1none21\nreverse ['a','','é','a','b'][]\ninsert ['z','b','a','é','','a']['b','a','é','','a','z']['b','a','z','é','','a']['z']\nremove ['a','é','','a']['b','a','é','']['b','a','','a']\nindex 'b''a'\nmap ['z','z','z','z','z']\nfilter ['a','','a']\nfold 4\nany yes\nall no\nfind 'a'\nindex by 2\nsort by ['','a','a','b','é']\nmin by ''none\nmax by 'é'\nequal yesnoyesyes\nempty yesyesno\nemptied ['z','z']yes\nmap values ['b','a','é','','a']\ngrown 1000 'a' yes\nchanged in place ['a','','é','a','b'] a ['b','a','é','','a']\nnested 3['a','','é','a','b'][]\n",
    ),
    (
        "List<I64>",
        "a [(1 2),(),(3),(1 2),(-4 5 6)]\nlength 5\npush [(1 2),(),(3),(1 2),(-4 5 6),(9)]\nset [(1 2),(9),(3),(1 2),(-4 5 6)]\nupdate [(1 2),(),(9),(1 2),(-4 5 6)]\nupdate keeps [(1 2),(),(3),(1 2),(-4 5 6)]\nslice [(),(3)][][(1 2),(),(3),(1 2),(-4 5 6)]\nconcat [(1 2),(),(3),(1 2),(-4 5 6),(-4 5 6),(1 2),(3),(),(1 2)][(1 2),(),(3),(1 2),(-4 5 6)][(1 2),(),(3),(1 2),(-4 5 6)]\nkeys sorted [(),(1 2),(1 2),(3),(-4 5 6)]\ncontains noyesyes\nindex of 1none24\nreverse [(-4 5 6),(1 2),(3),(),(1 2)][]\ninsert [(9),(1 2),(),(3),(1 2),(-4 5 6)][(1 2),(),(3),(1 2),(-4 5 6),(9)][(1 2),(),(9),(3),(1 2),(-4 5 6)][(9)]\nremove [(),(3),(1 2),(-4 5 6)][(1 2),(),(3),(1 2)][(1 2),(),(1 2),(-4 5 6)]\nindex (1 2)(-4 5 6)\nmap [(9),(9),(9),(9),(9)]\nfilter [(),(3)]\nfold 1\nany yes\nall no\nfind ()\nindex by 4\nsort by [(),(3),(1 2),(1 2),(-4 5 6)]\nmin by ()none\nmax by (-4 5 6)\nequal yesnoyesyes\nempty yesyesno\nemptied [(9),(9)]yes\nmap values [(1 2),(),(3),(1 2),(-4 5 6)]\ngrown 1000 (-4 5 6) yes\nchanged in place [(-4 5 6),(1 2),(3),(),(1 2)] a [(1 2),(),(3),(1 2),(-4 5 6)]\nnested 3[(-4 5 6),(1 2),(3),(),(1 2)][]\n",
    ),
    (
        "Score",
        "a [max,low,high,low,low]\nlength 5\npush [max,low,high,low,low,low]\nset [max,low,high,low,low]\nupdate [max,low,low,low,low]\nupdate keeps [max,low,high,low,low]\nslice [low,high][][max,low,high,low,low]\nconcat [max,low,high,low,low,low,low,high,low,max][max,low,high,low,low][max,low,high,low,low]\nsort [low,low,low,high,max]\nsort pushed [low,low,low,low,high,max]\nsort by own keys [low,low,low,high,max]\nkeys sorted [low,low,max,high,low]\na is unchanged [max,low,high,low,low]\ncontains noyesyes\nindex of 1none21\nreverse [low,low,high,low,max][]\ninsert [low,max,low,high,low,low][max,low,high,low,low,low][max,low,low,high,low,low][low]\nremove [low,high,low,low][max,low,high,low][max,low,low,low]\nindex maxlow\nmap [low,low,low,low,low]\nfilter [low,high,low,low]\nfold 3\nany yes\nall no\nfind low\nindex by none\nsort by [low,low,low,high,max]\nmin by lownone\nmax by max\nequal yesnoyesyes\nempty yesyesno\nemptied [low,low]yes\nmap values [max,low,high,low,low]\ngrown 1000 low yes\nchanged in place [low,low,high,low,max] a [max,low,high,low,low]\nnested 3[low,low,high,low,max][]\n",
    ),
];

fn output(src: &str, mode: Native) -> String {
    let ws = workspace(&[("t.rift", src)]);
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let result = run_with(&ws, mode, &mut host);
    drop(host);
    assert_eq!(result, "Unit", "{src}");
    String::from_utf8(out).unwrap()
}

#[test]
fn every_list_function_gives_the_pinned_output_on_each_element_type_in_every_mode() {
    for e in ELEMS {
        let src = program_of(e);
        let pinned = PINNED
            .iter()
            .find(|(name, _)| *name == e.name)
            .map(|(_, out)| *out);
        assert!(pinned.is_some(), "no pinned output for {}", e.name);
        for mode in [Native::Off, Native::Tir, Native::Typed] {
            let got = output(&src, mode);
            assert_eq!(Some(got.as_str()), pinned, "{} in {mode:?}", e.name);
        }
    }
    assert_eq!(PINNED.len(), ELEMS.len());
}

/// A call of a list function that stops the program, on a list of each element type.
fn stops(t: &str, list: &str, x: &str) -> Vec<String> {
    [
        format!("list_set<{t}>(a, 5, {x})"),
        format!("list_set<{t}>(a, -1, {x})"),
        format!("list_insert<{t}>(a, 6, {x})"),
        format!("list_remove<{t}>(a, 5)"),
        format!("list_remove<{t}>([], 0)"),
        format!("list_slice<{t}>(a, 2, 1)"),
        format!("list_slice<{t}>(a, 0, 6)"),
        format!("list_sort_by_keys<{t}, I64>(a, [1])"),
        format!("list_update<{t}>(a, 5, fn(v: {t}) -> {t} {{ return v }})"),
        "[a[5]]".to_string(),
    ]
    .into_iter()
    .map(|call| {
        format!(
            "module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  const a: List<{t}> = {list}\n  const b = {call}\n  print(text_of_int(list_length<{t}>(b)))\n}}\n"
        )
    })
    .collect()
}

/// What `stops` gives, at commit 0227682 in `off` mode. Each element type gives the same.
const STOPS: &[&str] = &[
    "Failure { message: \"index 5 is outside the list (length 5)\", frames: [(\"t.main\", Some((7, 13)))], omitted: 0 }",
    "Failure { message: \"index -1 is outside the list (length 5)\", frames: [(\"t.main\", Some((7, 13)))], omitted: 0 }",
    "Failure { message: \"list_insert at 6 is outside the list (length 5)\", frames: [(\"t.main\", Some((7, 13)))], omitted: 0 }",
    "Failure { message: \"index 5 is outside the list (length 5)\", frames: [(\"t.main\", Some((7, 13)))], omitted: 0 }",
    "Failure { message: \"index 0 is outside the list (length 0)\", frames: [(\"t.main\", Some((7, 13)))], omitted: 0 }",
    "Failure { message: \"list_slice from 2 to 1 is outside the list (length 5)\", frames: [(\"t.main\", Some((7, 13)))], omitted: 0 }",
    "Failure { message: \"list_slice from 0 to 6 is outside the list (length 5)\", frames: [(\"t.main\", Some((7, 13)))], omitted: 0 }",
    "Failure { message: \"list_sort_by_keys needs one key per item, but has 1 keys for 5 items\", frames: [(\"t.main\", Some((7, 13)))], omitted: 0 }",
    "Failure { message: \"index 5 is outside the list (length 5)\", frames: [(\"t.main\", Some((7, 13)))], omitted: 0 }",
    "Failure { message: \"index 5 is outside the list (length 5)\", frames: [(\"t.main\", Some((7, 14)))], omitted: 0 }",
];

#[test]
fn a_list_function_outside_the_list_stops_with_the_same_message_on_each_element_type() {
    for (t, list, x) in [
        ("I64", "[1, 2, 3, 4, 5]", "0"),
        ("F64", "[1.0, 2.0, 3.0, 4.0, 5.0]", "0.0"),
        ("Bool", "[true, false, true, false, true]", "false"),
        ("Text", "[\"a\", \"b\", \"c\", \"d\", \"e\"]", "\"z\""),
    ] {
        let sources = stops(t, list, x);
        assert_eq!(sources.len(), STOPS.len());
        for (src, want) in sources.iter().zip(STOPS) {
            let ws = workspace(&[("t.rift", src)]);
            for mode in [Native::Off, Native::Tir, Native::Typed] {
                let mut host = LiveHost::new(Vec::new(), false);
                assert_eq!(run_with(&ws, mode, &mut host), *want, "{src} in {mode:?}");
            }
        }
    }
}

/// Reads numbers from the arguments into lists of each kind and prints what they hold.
const TRACED: &str = "module t

function main() -> Unit
effects { io, env, fs }
{
  var ints: List<I64> = []
  var floats: List<F64> = []
  var flags: List<Bool> = []
  var words: List<Text> = []
  for a in program_args() {
    match int_of_text(a) {
      Some(n) => {
        ints = list_push<I64>(ints, n)
        floats = list_push<F64>(floats, f64_of_int(n) / 2.0)
        flags = list_push<Bool>(flags, n % 2 == 0)
      }
      None => words = list_push<Text>(words, a)
    }
  }
  ints = list_sort<I64>(ints)
  floats = list_reverse<F64>(floats)
  var shown: List<Text> = []
  for n in ints {
    shown = list_push<Text>(shown, text_of_int(n))
  }
  for f in floats {
    shown = list_push<Text>(shown, text_of_f64(f))
  }
  for b in flags {
    if b && file_exists(\"/no/such/file/for/rift/\" + text_of_int(list_length<Text>(shown))) {
      shown = list_push<Text>(shown, \"found\")
    } else {
      shown = list_push<Text>(shown, if b { \"even\" } else { \"odd\" })
    }
  }
  print(text_join(list_concat<Text>(shown, words), \" \"))
}
";

const TRACE_ARGS: &[&str] = &["3", "x", "-8", "10", "y", "7"];

/// The trace of `TRACED` with `TRACE_ARGS`, recorded at commit 0227682 in `off` mode.
const TRACE_AT_BASE: &str = "{\"rift_trace\":1,\"version\":\"0.0.1\",\"entry\":\"t.main\",\"program\":\"p\"}\n{\"effect\":\"program_args\",\"args\":[],\"result\":{\"list\":[\"3\",\"x\",\"-8\",\"10\",\"y\",\"7\"]}}\n{\"effect\":\"file_exists\",\"args\":[\"/no/such/file/for/rift/9\"],\"result\":false}\n{\"effect\":\"file_exists\",\"args\":[\"/no/such/file/for/rift/10\"],\"result\":false}\n{\"effect\":\"print\",\"args\":[\"-8 3 7 10 3.5 5.0 -4.0 1.5 odd even even odd x y\"],\"result\":null}\n";

fn record_traced(mode: Native) -> (String, String) {
    let ws = workspace(&[("t.rift", TRACED)]);
    let mut out = Vec::new();
    let mut host =
        LiveHost::new(&mut out, true).with_args(TRACE_ARGS.iter().map(|a| a.to_string()).collect());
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

#[test]
fn a_trace_with_lists_of_each_kind_replays_and_records_the_same_bytes() {
    let ws = workspace(&[("t.rift", TRACED)]);
    let expected = TRACE_AT_BASE.replace(
        "\"version\":\"0.0.1\"",
        &format!("\"version\":\"{}\"", rift::VERSION),
    );
    for mode in [Native::Off, Native::Tir, Native::Typed] {
        let (trace, out) = record_traced(mode);
        assert_eq!(trace, expected, "{mode:?}");
        assert_eq!(out, "-8 3 7 10 3.5 5.0 -4.0 1.5 odd even even odd x y\n");
        let base = read_trace(TRACE_AT_BASE).unwrap();
        let n = base.entries.len();
        let mut again = Vec::new();
        let mut replay = ReplayHost::new(&mut again, base);
        assert_eq!(run_with(&ws, mode, &mut replay), "Unit");
        assert_eq!(replay.divergence, None);
        assert_eq!(replay.matched(), n);
        drop(replay);
        assert_eq!(String::from_utf8(again).unwrap(), out);
    }
}

thread_local! {
    /// Allocations made on this thread and not freed yet. Memory freed on another thread
    /// counts there.
    static LIVE: Cell<i64> = const { Cell::new(0) };
}

fn count(change: i64) {
    // During the thread's teardown the counter is gone; nothing is measured then.
    let _ = LIVE.try_with(|live| live.set(live.get() + change));
}

/// The system allocator, with a count of live allocations per thread.
struct Counting;

// SAFETY: every method passes its arguments to `System` unchanged and returns its result,
// so `System`'s guarantees hold; the count is a thread-local `Cell` that needs no
// allocation.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps `GlobalAlloc::alloc`'s contract, which is `System`'s.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            count(1);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            count(1);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller passes memory this allocator gave, which `System` gave.
        unsafe { System.dealloc(ptr, layout) };
        count(-1);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: as in `dealloc`; a reallocation keeps the count.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn live() -> i64 {
    LIVE.with(Cell::get)
}

/// Builds, shares, updates, and drops lists of each kind `n` times.
fn churn(n: usize) -> String {
    format!(
        "module t

type Holder = record {{
  ints: List<I64>
  floats: List<F64>
}}

function main() -> Unit
effects {{ io }}
{{
  var total = 0
  var i = 0
  while i < {n} {{
    var ints: List<I64> = list_range(0, 50)
    var floats: List<F64> = [1.5, -0.0]
    var flags: List<Bool> = [true]
    var words: List<Text> = [\"a\"]
    var nested: List<List<I64>> = [ints]
    const shared = ints
    ints = list_push<I64>(ints, i)
    ints = list_set<I64>(ints, 0, i)
    const now = i
    ints = list_update<I64>(ints, 1, fn(v: I64) -> I64 {{ return v + now }})
    floats = list_push<F64>(floats, 2.0)
    floats = list_update<F64>(floats, 0, fn(v: F64) -> F64 {{ return v * 2.0 }})
    flags = list_push<Bool>(list_push<Bool>(flags, false), i % 2 == 0)
    flags = list_set<Bool>(flags, 0, false)
    words = list_push<Text>(words, text_of_int(i))
    nested = list_push<List<I64>>(nested, shared)
    nested = list_update<List<I64>>(nested, 0, fn(v: List<I64>) -> List<I64> {{ return list_push<I64>(v, 1) }})
    const h = Holder {{ ints: list_reverse<I64>(ints), floats: list_sort<F64>(floats) }}
    const h2 = Holder {{ ..h, ints: list_concat<I64>(h.ints, shared) }}
    total = total + list_length<I64>(h2.ints) + list_length<F64>(h.floats) + list_length<Bool>(flags)
    total = total + list_length<Text>(words) + list_length<List<I64>>(nested) + list_length<I64>(shared)
    total = total + list_length<I64>(list_remove<I64>(list_insert<I64>(shared, 3, 9), 0))
    total = total + list_length<Bool>(list_slice<Bool>(flags, 1, 3))
    i = i + 1
  }}
  print(text_of_int(total))
}}
"
    )
}

#[test]
fn building_sharing_updating_and_dropping_lists_of_each_kind_frees_every_allocation() {
    for mode in [Native::Off, Native::Tir, Native::Typed] {
        for n in [10, 1000] {
            let ws = workspace(&[("t.rift", &churn(n))]);
            // The first run builds the code that the workspace keeps.
            let mut host = LiveHost::new(Vec::new(), false);
            assert_eq!(run_with(&ws, mode, &mut host), "Unit");
            drop(host);
            let want = format!("{}\n", 213 * n).into_bytes();
            // The output buffer is allocated before the count starts and does not grow.
            let mut out = Vec::with_capacity(want.len());
            let before = live();
            let mut host = LiveHost::new(&mut out, false);
            assert_eq!(run_with(&ws, mode, &mut host), "Unit");
            drop(host);
            assert_eq!(live(), before, "{mode:?} with n = {n}");
            assert_eq!(out, want);
        }
    }
}

#[test]
fn values_of_each_kind_in_lists_free_every_allocation() {
    let before = live();
    for round in 0..200usize {
        let ints = Value::List(Items::from(
            (0..round as i64).map(Value::Int).collect::<Vec<_>>(),
        ));
        let floats = Value::List(Items::from(vec![Value::F64(0.5); round]));
        let flags = Value::List(Items::from(vec![Value::Bool(true); round]));
        let words = Value::List(Items::from(vec![Value::text("w"); round]));
        let nested = Value::List(Items::from(vec![
            ints.clone(),
            floats.clone(),
            flags.clone(),
            words.clone(),
        ]));
        let copy = nested.clone();
        drop((ints, floats, flags, words));
        assert_eq!(copy, nested);
    }
    assert_eq!(live(), before);
}

#[test]
fn dropping_a_list_of_lists_a_million_deep_does_not_overflow_the_stack() {
    // A thread with a small stack: a recursive drop of a million levels would overflow it.
    let deep = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut v = Value::List(Items::default());
            for i in 0..1_000_000 {
                v = Value::List(Items::from(vec![v, Value::Int(i)]));
            }
            drop(v);
            let mut v = Value::List(Items::from(vec![Value::Int(1)]));
            for _ in 0..1_000_000 {
                v = Value::List(Items::from(vec![v]));
            }
            drop(v);
        });
    deep.unwrap().join().unwrap();
}

#[test]
fn a_program_drops_a_list_of_lists_a_million_deep() {
    let src = "module t

type Tree = record {
  kids: List<Tree>
  weights: List<F64>
}

function main() -> Unit
effects { io }
{
  var t = Tree { kids: [], weights: [1.0] }
  var i = 0
  while i < 1000000 {
    t = Tree { kids: [t], weights: [2.0, 3.0] }
    i = i + 1
  }
  print(text_of_int(list_length<Tree>(t.kids)))
}
";
    let ws = workspace(&[("t.rift", src)]);
    for mode in [Native::Off, Native::Tir, Native::Typed] {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        assert_eq!(run_with(&ws, mode, &mut host), "Unit");
        drop(host);
        assert_eq!(String::from_utf8(out).unwrap(), "1\n");
    }
}

#[test]
fn list_range_reports_a_size_the_machine_cannot_give() {
    let src = "module t

function main() -> Unit
effects { io }
{
  print(text_of_int(list_length<I64>(list_range(0, 9223372036854775807))))
}
";
    let ws = workspace(&[("t.rift", src)]);
    for mode in [Native::Off, Native::Tir, Native::Typed] {
        let mut host = LiveHost::new(Vec::new(), false);
        assert_eq!(
            run_with(&ws, mode, &mut host),
            "Failure { message: \"list_range from 0 to 9223372036854775807 needs more memory than there is\", frames: [(\"t.main\", Some((6, 38)))], omitted: 0 }"
        );
    }
}
