use rift::store::{Located, LocatedRepair, PRELUDE_PATH, Workspace};

fn build(files: &[(&str, &str)]) -> Workspace {
    let inputs = files
        .iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    Workspace::build(inputs, 1).0
}

fn diags_of(ws: &Workspace) -> Vec<Located> {
    ws.diagnostics()
        .into_iter()
        .filter(|d| d.at.file != PRELUDE_PATH)
        .collect()
}

fn diags(src: &str) -> Vec<Located> {
    diags_of(&build(&[("test.rift", src)]))
}

fn codes(src: &str) -> Vec<&'static str> {
    diags(src).iter().map(|d| d.code).collect()
}

/// Converts a 1-based line and character column to a byte offset.
fn offset(text: &str, line: u32, col: u32) -> usize {
    let mut line_start = 0;
    for _ in 1..line {
        line_start += text[line_start..].find('\n').expect("line exists") + 1;
    }
    text[line_start..]
        .char_indices()
        .nth(col as usize - 1)
        .map_or(text.len(), |(i, _)| line_start + i)
}

/// Applies one repair to the files it edits.
fn apply(files: &mut [(String, String)], repair: &LocatedRepair) {
    let mut edits = repair.edits.clone();
    edits.sort_by_key(|e| std::cmp::Reverse((e.at.line, e.at.col)));
    for e in edits {
        let (_, text) = files
            .iter_mut()
            .find(|(p, _)| *p == e.at.file)
            .expect("edited file exists");
        let start = offset(text, e.at.line, e.at.col);
        let end = offset(text, e.at.end_line, e.at.end_col);
        text.replace_range(start..end, &e.text);
    }
}

/// Checks `files`, expects exactly one diagnostic with `code`, applies its first repair,
/// and expects the result to check clean.
fn repair_fixes(files: &[(&str, &str)], code: &str) -> Vec<(String, String)> {
    let found = diags_of(&build(files));
    assert_eq!(found.len(), 1, "expected one diagnostic, got {found:#?}");
    assert_eq!(found[0].code, code);
    let repair = found[0]
        .repairs
        .first()
        .unwrap_or_else(|| panic!("{code} has no repair"));
    let mut owned: Vec<(String, String)> = files
        .iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    apply(&mut owned, repair);
    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let after = diags_of(&build(&refs));
    assert!(
        after.is_empty(),
        "after applying `{}`:\n{}\n{after:#?}",
        repair.title,
        owned[0].1
    );
    owned
}

const CLEAN: &str = r#"module shop

type ItemId = nominal I64

type Item = record {
  id: ItemId
  name: Text
  stock: U32
}

type ReadError = union {
  Missing
  Unavailable(Text)
}

type Pair<A, B> = record {
  first: A
  second: B
}

/// Returns its argument.
function identity<T>(value: T) -> T
{
  return value
}

function remove_one(item: Item) -> Result<Item, ReadError>
requires item.stock > 0
ensures true
{
  if item.stock == 0 {
    return Err(ReadError.Missing)
  }
  return Ok(Item { id: item.id, name: item.name, stock: item.stock - 1 })
}

function describe(error: ReadError) -> Text
{
  match error {
    ReadError.Missing => {
      return "missing"
    }
    ReadError.Unavailable(reason) => {
      return "unavailable: " + reason
    }
  }
}

function report(item: Item) -> Unit
effects { io }
{
  const pair = Pair<I64, Text> { first: identity<I64>(item.id.value), second: item.name }
  print(pair.second + text_of_int(pair.first))
  var count: U32 = 0
  while count < item.stock && !false {
    count = count + 1
  }
  match remove_one(item) {
    Ok(next) => print(next.name)
    Err(e) => print(describe(e))
  }
  const _ = text_length("done")
}
"#;

#[test]
fn clean_program_has_no_errors() {
    let found = diags(CLEAN);
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn unknown_name_suggests_the_close_match() {
    let src = "module t\n\nfunction f(count: I64) -> I64\n{\n  return coutn + 1\n}\n";
    let fixed = repair_fixes(&[("test.rift", src)], "NAM001");
    assert!(fixed[0].1.contains("return count + 1"));
}

#[test]
fn missing_effect_repair_adds_an_effects_clause() {
    let src = "module t\n\nfunction greet() -> Unit\n{\n  print(\"hi\")\n}\n";
    let fixed = repair_fixes(&[("test.rift", src)], "EFF001");
    assert!(
        fixed[0].1.contains("-> Unit\neffects { io }\n{"),
        "{}",
        fixed[0].1
    );
}

#[test]
fn missing_effect_repair_extends_an_existing_clause() {
    let net_fn = "module t\n\nfunction greet() -> Unit\neffects { net }\n{\n  print(\"hi\")\n}\n";
    let fixed = repair_fixes(&[("test.rift", net_fn)], "EFF001");
    assert!(fixed[0].1.contains("effects { net, io }"), "{}", fixed[0].1);
}

#[test]
fn non_exhaustive_match_repair_adds_the_missing_arms() {
    let src = "module t\n\ntype Kind = union {\n  A\n  B(I64)\n  C(Text, I64)\n}\n\nfunction f(k: Kind) -> Unit\n{\n  match k {\n    Kind.A => {\n    }\n  }\n}\n";
    let fixed = repair_fixes(&[("test.rift", src)], "MAT001");
    assert!(
        fixed[0]
            .1
            .contains("    Kind.B(_) => {\n    }\n    Kind.C(_, _) => {\n    }\n  }"),
        "{}",
        fixed[0].1
    );
}

#[test]
fn assigning_a_constant_repair_makes_it_var() {
    let src =
        "module t\n\nfunction f() -> I64\n{\n  const total = 1\n  total = 2\n  return total\n}\n";
    let fixed = repair_fixes(&[("test.rift", src)], "TYP009");
    assert!(fixed[0].1.contains("var total = 1"));
}

#[test]
fn using_a_module_without_import_repair_adds_the_import() {
    let a = "module a\n\nfunction one() -> I64\n{\n  return 1\n}\n";
    let b = "module b\n\nfunction two() -> I64\n{\n  return a.one() + 1\n}\n";
    let fixed = repair_fixes(&[("a.rift", a), ("b.rift", b)], "NAM004");
    assert!(
        fixed[1].1.starts_with("module b\nimport a\n"),
        "{}",
        fixed[1].1
    );
}

#[test]
fn unknown_field_suggests_the_close_match() {
    let src = "module t\n\ntype P = record {\n  width: I64\n}\n\nfunction f(p: P) -> I64\n{\n  return p.widht\n}\n";
    repair_fixes(&[("test.rift", src)], "TYP005");
}

#[test]
fn type_errors_have_stable_codes() {
    let cases: &[(&str, &str)] = &[
        ("function f() -> I64\n{\n  return \"text\"\n}\n", "TYP001"),
        (
            "function g(a: I64) -> I64\n{\n  return a\n}\n\nfunction f() -> I64\n{\n  return g(1, 2)\n}\n",
            "TYP002",
        ),
        (
            "function id<T>(v: T) -> T\n{\n  return v\n}\n\nfunction f() -> I64\n{\n  return id(1)\n}\n",
            "TYP003",
        ),
        ("function f() -> U8\n{\n  return 300\n}\n", "TYP010"),
        ("function f() -> Unit\n{\n  const r = Ok(1)\n}\n", "TYP007"),
        (
            "function g() -> I64\n{\n  return 1\n}\n\nfunction f() -> Unit\n{\n  g()\n}\n",
            "TYP011",
        ),
        (
            "function f(a: I64, b: U32) -> I64\n{\n  return a + b\n}\n",
            "TYP008",
        ),
        (
            "function f(a: I64) -> I64\n{\n  if a > 0 {\n    return 1\n  }\n}\n",
            "RET001",
        ),
        (
            "function f() -> I64\n{\n  return 1\n  return 2\n}\n",
            "RET002",
        ),
        ("function f() -> Unit\neffects { nett }\n{\n}\n", "EFF002"),
        ("type item = record {\n  a: I64\n}\n", "NAM005"),
        (
            "function f() -> I64\n{\n  return 1\n}\n\nfunction f() -> I64\n{\n  return 2\n}\n",
            "NAM002",
        ),
        (
            "function f(a: I64) -> I64\n{\n  const a = 2\n  return a\n}\n",
            "NAM006",
        ),
        ("function f(x: Strng) -> Unit\n{\n}\n", "NAM003"),
        (
            "type K = union {\n  A\n}\n\nfunction f(k: K) -> Unit\n{\n  match k {\n    A => {\n    }\n  }\n}\n",
            "MAT005",
        ),
    ];
    for (body, code) in cases {
        let src = format!("module t\n\n{body}");
        assert_eq!(codes(&src), vec![*code], "for:\n{src}");
    }
}

#[test]
fn a_syntax_error_stays_inside_its_definition() {
    let src = "module t\n\nfunction broken() -> I64\n{\n  return (1\n}\n\nfunction typed() -> I64\n{\n  return \"no\"\n}\n\nfunction user() -> I64\n{\n  return broken()\n}\n";
    let found = diags(src);
    let codes: Vec<_> = found.iter().map(|d| d.code).collect();
    assert_eq!(codes, vec!["SYN001", "TYP001"], "{found:#?}");
    assert_eq!(found[1].at.line, 10);
    assert_eq!(found[1].symbol.as_deref(), Some("typed"));
}

#[test]
fn a_body_edit_rechecks_one_body() {
    let files = rift::synth::generate(1000, 3);
    let (mut ws, _) = Workspace::build(files, 1);
    assert_eq!(ws.error_count(), 0);
    let id = ws.lookup("m2", "f10").unwrap();
    let text = rift::bench::bump_multiplier(ws.def_text(id));
    let stats = ws.replace_def(id, text);
    assert_eq!((stats.bodies_checked, stats.ifaces_resolved), (1, 0));
}

fn normalized(ws: &Workspace) -> Vec<String> {
    let mut out: Vec<String> = diags_of(ws)
        .iter()
        .map(|d| {
            format!(
                "{}:{}:{} {} {}",
                d.at.file, d.at.line, d.at.col, d.code, d.message
            )
        })
        .collect();
    out.sort();
    out
}

fn cold_rebuild(ws: &Workspace) -> Workspace {
    let files = (0..ws.files.len() as u32)
        .filter(|&f| ws.files[f as usize].path != PRELUDE_PATH)
        .map(|f| (ws.files[f as usize].path.clone(), ws.file_text(f)))
        .collect();
    Workspace::build(files, 1).0
}

#[test]
fn incremental_results_match_a_cold_rebuild() {
    let files = rift::synth::generate(1800, 5);
    let (mut ws, _) = Workspace::build(files, 2);
    assert_eq!(ws.error_count(), 0);
    let id =
        |ws: &Workspace, m: &str, n: &str| ws.lookup(m, n).unwrap_or_else(|| panic!("{m}.{n}"));

    let step = |ws: &mut Workspace, label: &str, expect_errors: bool| {
        let cold = cold_rebuild(ws);
        assert_eq!(normalized(ws), normalized(&cold), "after: {label}");
        assert_eq!(
            ws.error_count() > 0,
            expect_errors,
            "after: {label}: {:#?}",
            normalized(ws)
        );
    };

    let f10 = id(&ws, "m3", "f10");
    ws.replace_def(f10, rift::bench::bump_multiplier(ws.def_text(f10)));
    step(&mut ws, "body edit", false);

    ws.replace_def(f10, rift::bench::rename_ident(ws.def_text(f10), "y", "w"));
    step(&mut ws, "parameter rename", false);

    let kind2 = id(&ws, "m3", "Kind2");
    ws.replace_def(kind2, rift::synth::union_text(2, true));
    step(&mut ws, "union variant added", true);
    ws.replace_def(kind2, rift::synth::union_text(2, false));
    step(&mut ws, "union variant removed", false);

    let f20 = id(&ws, "m2", "f20");
    let original = ws.def_text(f20).to_string();
    ws.replace_def(f20, original.replace("function f20(", "function f20x("));
    step(&mut ws, "function renamed", true);
    ws.replace_def(f20, original);
    step(&mut ws, "function renamed back", false);

    let h12 = id(&ws, "m4", "h12");
    let h12_text = ws.def_text(h12).to_string();
    ws.remove_def(h12);
    step(&mut ws, "function removed", true);
    let m4 = ws.file_id("m4.rift").unwrap();
    ws.add_def(m4, h12_text);
    step(&mut ws, "function added back", false);

    let g11 = id(&ws, "m5", "g11");
    let g11_text = ws.def_text(g11).to_string();
    ws.replace_def(g11, g11_text.replacen("match r.kind {", "match r.kind", 1));
    step(&mut ws, "syntax error", true);
    ws.replace_def(g11, g11_text);
    step(&mut ws, "syntax error fixed", false);

    let rec2 = id(&ws, "m6", "Rec2");
    let rec2_text = ws.def_text(rec2).to_string();
    ws.replace_def(rec2, rec2_text.replace("size: I64", "size: Text"));
    step(&mut ws, "record field type changed", true);
    ws.replace_def(rec2, rec2_text);
    step(&mut ws, "record field type restored", false);
}

#[test]
fn cli_prints_json_diagnostics() {
    let dir = std::env::temp_dir().join(format!("rift-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("app.rift");
    std::fs::write(
        &file,
        "module app\n\nfunction main() -> Unit\n{\n  print(\"hi\")\n}\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["check", "--json"])
        .arg(&dir)
        .output()
        .unwrap();
    std::fs::remove_file(&file).unwrap();
    std::fs::remove_dir(&dir).unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!out.status.success());
    assert!(
        stdout.starts_with("{\"version\":1,\"ok\":false,\"errors\":1,"),
        "{stdout}"
    );
    assert!(stdout.contains("\"code\":\"EFF001\""), "{stdout}");
    assert!(stdout.contains("\"kind\":\"add_effect\""), "{stdout}");
    assert!(
        stdout.contains("\"text\":\"\\neffects { io }\""),
        "{stdout}"
    );
}
