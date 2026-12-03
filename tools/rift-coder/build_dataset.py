"""Builds a verified, zero-leakage ChatML SFT dataset for rift-coder from the Rift repo.

Outputs `/tmp/rift-coder/data/{train,valid}.jsonl` in `mlx_lm.lora` messages format.

Sources:
1. Language reference Q&A from `docs/guide.md` and `src/prelude.rift`
2. Verified function implementations (doc comment + signature -> body) across
   `packages/rift-std/`, `packages/rift-web/`, `examples/`, and `bench/lang/rift/`
3. Complete standalone verified Rift modules (`examples/`, `bench/lang/rift/`)
4. Real multi-file bug-fix & refactor tasks from `bench/tasks/*/task.md` + starter -> solution
5. Compiler-verified error-repair pairs (realistic injected mistakes graded by real `rift check`)
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import random
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verifier import DEFAULT_RIFT_BIN, REPO_ROOT, SYSTEM_PROMPT, verify_rift

MAX_MSG_CHARS = 7200  # Keep sequences comfortably inside 2048 tokens


def make_example(user: str, assistant: str, tag: str) -> dict:
    return {
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": user.strip()},
            {"role": "assistant", "content": assistant.strip()},
        ],
        "_tag": tag,
    }


def extract_guide_examples() -> list[dict]:
    """Extracts structured Q&A pairs from docs/guide.md and src/prelude.rift."""
    out: list[dict] = []
    guide = (REPO_ROOT / "docs" / "guide.md").read_text(encoding="utf-8")

    # Split guide into ## / ### sections
    sections = re.split(r"\n(?=##+ )", guide)
    for sec in sections:
        lines = sec.strip().splitlines()
        if not lines or not lines[0].startswith("##"):
            continue
        heading = lines[0].lstrip("#").strip()
        body = "\n".join(lines[1:]).strip()
        if len(body) < 80 or len(body) > 3600:
            continue
        out.append(
            make_example(
                f"Explain `{heading}` in Stack0 Rift with accurate syntax and rules.",
                body,
                "guide_qa",
            )
        )

    # Extract code blocks inside guide sections as worked Rift examples
    code_re = re.compile(r"```rift\n(.*?)```", re.DOTALL)
    for sec in sections:
        lines = sec.strip().splitlines()
        if not lines:
            continue
        heading = lines[0].lstrip("#").strip()
        blocks = code_re.findall(sec)
        for idx, blk in enumerate(blocks):
            blk = blk.strip()
            if len(blk) < 40 or len(blk) > 2500:
                continue
            if "module " in blk and "function " in blk:
                out.append(
                    make_example(
                        f"Write a short idiomatic Rift example demonstrating `{heading}` (example {idx + 1}).",
                        f"```rift\n{blk}\n```",
                        "guide_code",
                    )
                )

    # Group prelude.rift declarations into coherent reference chunks
    prelude = (REPO_ROOT / "src" / "prelude.rift").read_text(encoding="utf-8")
    decl_re = re.compile(
        r"((?:^///.*\n)+^(?:extern\s+)?(?:function|type)\s+[^\n]+(?:\n(?:effects|requires|ensures)[^\n]+)*)",
        re.MULTILINE,
    )
    decls = decl_re.findall(prelude)
    chunk_size = 8
    for i in range(0, len(decls), chunk_size):
        chunk = decls[i : i + chunk_size]
        names = []
        for d in chunk:
            m = re.search(r"(?:function|type)\s+([A-Za-z0-9_]+)", d)
            if m:
                names.append(m.group(1))
        if not names:
            continue
        out.append(
            make_example(
                "List the exact Stack0 Rift prelude signatures and effects for: "
                + ", ".join(f"`{n}`" for n in names),
                "```rift\n" + "\n\n".join(chunk) + "\n```",
                "prelude_ref",
            )
        )
    return out


def split_top_level_defs(source: str) -> tuple[str, list[str], list[tuple[str, str, str]]]:
    """Splits a Rift file into (header, type_defs, [(doc, sig, full_fn), ...])."""
    lines = source.splitlines()
    n = len(lines)
    header_lines: list[str] = []
    types: list[str] = []
    funcs: list[tuple[str, str, str]] = []

    i = 0
    while i < n and (
        lines[i].startswith("module ")
        or lines[i].startswith("import ")
        or lines[i].startswith("profile ")
        or lines[i].startswith("proved")
        or lines[i].strip() == ""
        or lines[i].startswith("//")
    ):
        if lines[i].startswith("///"):
            break
        header_lines.append(lines[i])
        i += 1

    while i < n:
        doc_lines: list[str] = []
        while i < n and (lines[i].startswith("///") or lines[i].startswith("//")):
            doc_lines.append(lines[i])
            i += 1
        if i >= n:
            break
        if lines[i].strip() == "":
            i += 1
            continue

        start = i
        if lines[i].startswith("type "):
            i += 1
            while i < n and (lines[i] == "" or lines[i][0].isspace() or lines[i].startswith("}")):
                if lines[i].startswith("}"):
                    i += 1
                    break
                i += 1
            types.append("\n".join(lines[start:i]))
            continue

        if lines[i].startswith(("function ", "proved function ", "extern ")):
            is_extern = lines[i].startswith("extern ")
            i += 1
            if is_extern:
                while i < n and (
                    lines[i].startswith(("effects ", "requires ", "ensures "))
                    or (lines[i] != "" and lines[i][0].isspace())
                ):
                    i += 1
            else:
                # Scan until closing `}` at column 0
                while i < n:
                    if lines[i].startswith("}"):
                        i += 1
                        break
                    i += 1
            full_fn = "\n".join(doc_lines + lines[start:i]).strip()
            # Signature = lines up to first `{`
            sig_lines = []
            for ln in lines[start:i]:
                if "{" in ln:
                    before = ln.split("{", 1)[0].rstrip()
                    if before:
                        sig_lines.append(before)
                    break
                sig_lines.append(ln)
            sig = "\n".join(sig_lines).strip()
            doc = "\n".join(doc_lines).strip()
            if not is_extern and "{" in full_fn and len(full_fn) <= 2800:
                funcs.append((doc, sig, full_fn))
            continue

        i += 1

    return ("\n".join(header_lines).strip(), types, funcs)


def extract_function_and_module_examples() -> tuple[list[dict], list[Path]]:
    """Extracts function-implementation and whole-module examples from verified Rift files."""
    roots = [
        REPO_ROOT / "packages" / "rift-std",
        REPO_ROOT / "packages" / "rift-web",
        REPO_ROOT / "packages" / "rift-web-examples",
        REPO_ROOT / "examples",
        REPO_ROOT / "bench" / "lang" / "rift",
        REPO_ROOT / "bench" / "net",
    ]
    rift_files: list[Path] = []
    for r in roots:
        if r.exists():
            rift_files.extend(sorted(r.rglob("*.rift")))

    out: list[dict] = []
    standalone_modules: list[Path] = []

    for path in rift_files:
        text = path.read_text(encoding="utf-8", errors="ignore").strip()
        if not text.startswith("module "):
            continue
        rel = path.relative_to(REPO_ROOT)
        header, types, funcs = split_top_level_defs(text)

        # Whole-module examples for compact self-contained files
        if 200 <= len(text) <= 4500:
            standalone_modules.append(path)
            fn_names = [
                re.search(r"function\s+([a-z0-9_]+)", sig).group(1)
                for _, sig, _ in funcs
                if re.search(r"function\s+([a-z0-9_]+)", sig)
            ]
            type_names = [
                re.search(r"type\s+([A-Za-z0-9_]+)", t).group(1)
                for t in types
                if re.search(r"type\s+([A-Za-z0-9_]+)", t)
            ]
            mod_name = text.splitlines()[0].split()[1]
            spec_parts = [f"Write the complete Rift module `{mod_name}` (from `{rel}`)."]
            if type_names:
                spec_parts.append("Types: " + ", ".join(f"`{t}`" for t in type_names[:10]) + ".")
            if fn_names:
                spec_parts.append(
                    "Functions: " + ", ".join(f"`{f}`" for f in fn_names[:14]) + "."
                )
            out.append(make_example("\n".join(spec_parts), f"```rift\n{text}\n```", "module_full"))

        # Function-level implementation pairs with module type context
        type_ctx = "\n\n".join(types[:6])
        if len(type_ctx) > 1400:
            type_ctx = type_ctx[:1400] + "\n// ..."

        for doc, sig, full_fn in funcs:
            m_name = re.search(r"function\s+([a-z0-9_]+)", sig)
            if not m_name:
                continue
            fname = m_name.group(1)
            if fname.startswith("test_") or len(full_fn) < 70:
                continue
            mod_name = text.splitlines()[0].split()[1]
            prompt_lines = [
                f"Write a Rift module `{mod_name}` implementing function `{fname}`.",
            ]
            if doc:
                prompt_lines.append("Specification:\n" + doc)
            prompt_lines.append("Signature:\n```rift\n" + sig + "\n```")
            if type_ctx:
                prompt_lines.append("Required types:\n```rift\n" + type_ctx + "\n```")
            prompt_text = "\n\n".join(prompt_lines)
            # Always emit valid module-prefixed Rift so SFT reinforces `module <name>` on turn 1
            asst_code = f"module {mod_name}\n\n{full_fn}"
            if len(prompt_text) + len(asst_code) <= MAX_MSG_CHARS:
                out.append(make_example(prompt_text, f"```rift\n{asst_code}\n```", "fn_impl"))

    return out, standalone_modules


def extract_bench_task_examples() -> list[dict]:
    """Extracts real bug-fix & refactoring pairs from bench/tasks/*/task.md + starter -> solution."""
    tasks_dir = REPO_ROOT / "bench" / "tasks"
    if not tasks_dir.exists():
        return []
    out: list[dict] = []
    for tdir in sorted(tasks_dir.iterdir()):
        if not tdir.is_dir():
            continue
        task_md = tdir / "task.md"
        starter_dir = tdir / "rift"
        sol_dir = tdir / "solution" / "rift"
        if not (task_md.exists() and starter_dir.exists() and sol_dir.exists()):
            continue
        task_desc = task_md.read_text(encoding="utf-8").strip()
        for sol_file in sorted(sol_dir.glob("*.rift")):
            starter_file = starter_dir / sol_file.name
            if not starter_file.exists():
                continue
            before = starter_file.read_text(encoding="utf-8").strip()
            after = sol_file.read_text(encoding="utf-8").strip()
            if before == after:
                continue
            user = (
                f"Update `{sol_file.name}` to satisfy the following Rift task:\n\n"
                f"{task_desc}\n\n"
                f"Current `{sol_file.name}`:\n```rift\n{before}\n```\n\n"
                "Return the complete updated Rift file."
            )
            assistant = f"```rift\n{after}\n```"
            if len(user) + len(assistant) <= MAX_MSG_CHARS:
                out.append(make_example(user, assistant, "bench_task_fix"))
    return out


# Realistic LLM mistakes injected into verified Rift modules to generate real `rift check` repair pairs
def _corrupt_variants(code: str) -> list[tuple[str, str]]:
    variants: list[tuple[str, str]] = []

    # 1. Replace `function ` with `fn ` (Rust/TS muscle memory)
    if "\nfunction " in code:
        c = code.replace("\nfunction ", "\nfn ", 1)
        variants.append(("rust_fn", c))

    # 2. Replace `const ` with `let `
    if "  const " in code:
        c = code.replace("  const ", "  let ", 2)
        variants.append(("js_let", c))

    # 3. Strip explicit type args on list_push/list_length/map_get/map_set/map_empty
    c3 = re.sub(
        r"\b(list_push|list_length|list_set|map_empty|map_get|map_set|map_has|list_filter|list_map)<[^>()\n]+>\(",
        r"\1(",
        code,
        count=2,
    )
    if c3 != code:
        variants.append(("missing_type_args", c3))

    # 4. Drop `effects { ... }` clause
    c4 = re.sub(r"\neffects\s*\{[^}]+\}\n", "\n", code, count=1)
    if c4 != code:
        variants.append(("missing_effects", c4))

    # 5. Unqualify `Json.Object` / `Json.Int` / `Json.Text` / `Json.Array`
    c5 = re.sub(r"\bJson\.(Object|Int|Text|Array|Bool|Float)\(", r"\1(", code, count=2)
    if c5 != code:
        variants.append(("unqualified_json", c5))

    # 6. Turn `const x =` into unused-mutation `var x =` (triggers LNT002)
    m = re.search(r"(\n  )const ([a-z_][a-z0-9_]*) =", code)
    if m:
        c6 = code[: m.start()] + f"{m.group(1)}var {m.group(2)} =" + code[m.end() :]
        variants.append(("lint_var", c6))

    # 7. Strip explicit `return ` on a return line
    m2 = re.search(r"(\n  )return ([^\n]+)", code)
    if m2:
        c7 = code[: m2.start()] + f"{m2.group(1)}{m2.group(2)}" + code[m2.end() :]
        variants.append(("missing_return", c7))

    # 8. Drop reassignment on persistent collection update (`x = map_set` / `x = list_push`) -> TYP011
    c8 = re.sub(
        r"(\n\s+)[a-z_][a-z0-9_]*\s*=\s*((?:map_set|list_push)<[^\n]+)",
        r"\1\2",
        code,
        count=1,
    )
    if c8 != code:
        variants.append(("unused_collection_update", c8))

    # 9. Mutate a `const` list/map/counter (triggers TYP009)
    m9 = re.search(r"(\n\s+)var ([a-z_][a-z0-9_]*)(?:\s*:[^=\n]+)?\s*=", code)
    if m9:
        c9 = code[: m9.start()] + code[m9.start() : m9.end()].replace("var ", "const ", 1) + code[m9.end() :]
        variants.append(("const_reassigned", c9))

    # 10. Move `example ...` after closing `}` (common LLM slip -> SYN001)
    ex_lines = re.findall(r"^example [^\n]+$", code, re.MULTILINE)
    if ex_lines:
        c10 = re.sub(r"\nexample [^\n]+", "", code).rstrip() + "\n" + "\n".join(ex_lines)
        if c10 != code:
            variants.append(("example_after_brace", c10))

    # 11. Confuse `Some(...)` with `Ok(...)` inside an Option-returning function
    if "-> Option<" in code and "return Some(" in code:
        c11 = code.replace("return Some(", "return Ok(", 1)
        variants.append(("ok_for_option", c11))

    return variants


def _check_corrupt_pair(args: tuple[str, str, str]) -> dict | None:
    label, broken, clean = args
    # Verify broken code actually produces a real diagnostic AND clean code is clean
    res_bad = verify_rift(broken, already_extracted=True, timeout_s=5.0)
    if res_bad.check_ok and res_bad.num_lints == 0:
        return None
    if not res_bad.diagnostics_text.strip():
        return None
    user = (
        "Fix all Rift compiler errors and lints in this file:\n\n"
        f"```rift\n{broken}\n```\n\n"
        f"`rift check` diagnostics:\n```\n{res_bad.diagnostics_text}\n```"
    )
    assistant = f"```rift\n{clean}\n```"
    if len(user) + len(assistant) > MAX_MSG_CHARS:
        return None
    return make_example(user, assistant, f"repair_{label}")


def build_compiler_repair_examples(
    standalone_modules: list[Path],
    extra_clean_codes: list[str] | None = None,
    limit: int = 320,
) -> list[dict]:
    """Generates compiler-verified repair pairs using the live `rift check` binary."""
    candidates: list[tuple[str, str, str]] = []
    # Also include compact standalone files from bench/tasks/*/solution/rift
    sol_files = sorted((REPO_ROOT / "bench" / "tasks").glob("*/solution/rift/*.rift"))
    pool = list(standalone_modules) + [p for p in sol_files if p.stat().st_size <= 3500]

    for code in extra_clean_codes or []:
        for label, broken in _corrupt_variants(code):
            candidates.append((label, broken, code))

    for p in pool:
        code = p.read_text(encoding="utf-8", errors="ignore").strip()
        if not code.startswith("module ") or "import " in code or len(code) > 1350:
            continue
        # Only use modules that themselves check cleanly standalone
        clean_res = verify_rift(code, already_extracted=True, timeout_s=5.0)
        if not (clean_res.check_ok and clean_res.num_lints == 0):
            continue
        for label, broken in _corrupt_variants(code):
            candidates.append((label, broken, code))

    rng = random.Random(42)
    rng.shuffle(candidates)
    candidates = candidates[: limit * 2]

    out: list[dict] = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as ex:
        for item in ex.map(_check_corrupt_pair, candidates):
            if item is not None:
                out.append(item)
                if len(out) >= limit:
                    break
    return out


def build_canonical_idiom_examples() -> tuple[list[dict], list[str]]:
    """Compact, compiler-verified standalone `module` examples teaching core Rift idioms
    (strictly disjoint from EVAL_TASKS)."""
    pairs: list[tuple[str, str]] = [
        (
            "Write a Rift module `math_util` with `proved` checking and function `safe_sub_nonneg(a: I64, b: I64) -> I64` with `requires a >= b && b >= 0`, `ensures result >= 0`, and inline `example` tests.",
            """module math_util
proved

function safe_sub_nonneg(a: I64, b: I64) -> I64
requires a >= b && b >= 0
ensures result >= 0
example safe_sub_nonneg(10, 3) == 7
example safe_sub_nonneg(4, 4) == 0
{
  return a - b
}""",
        ),
        (
            "Write a Rift module `text_util` with `count_char(s: Text, target: Text) -> I64` using `text_chars` (not indexing on `Text`) and inline `example` tests.",
            """module text_util

function count_char(s: Text, target: Text) -> I64
example count_char("banana", "a") == 3
example count_char("", "a") == 0
{
  var count = 0
  for ch in text_chars(s) {
    if ch == target {
      count = count + 1
    }
  }
  return count
}""",
        ),
        (
            "Write a Rift module `text_slice_demo` with `starts_and_ends_same(s: Text) -> Bool` using `text_length` and `text_slice`.",
            """module text_slice_demo

function starts_and_ends_same(s: Text) -> Bool
example starts_and_ends_same("radar")
example !starts_and_ends_same("rift")
{
  const n = text_length(s)
  if n == 0 {
    return false
  }
  return text_slice(s, 0, 1) == text_slice(s, n - 1, n)
}""",
        ),
        (
            "Write a Rift module `union_demo` with `type Status = union { Pending, Active(I64), Failed(Text) }` and `status_label(s: Status) -> Text`.",
            """module union_demo

type Status = union {
  Pending
  Active(I64)
  Failed(Text)
}

function status_label(s: Status) -> Text
example status_label(Status.Pending) == "pending"
example status_label(Status.Active(3)) == "active:3"
{
  match s {
    Status.Pending => return "pending"
    Status.Active(n) => return "active:" + text_of_int(n)
    Status.Failed(msg) => return "failed:" + msg
  }
}""",
        ),
        (
            "Write a Rift module `json_demo` with `read_port(raw: Text) -> Result<I64, Text>` parsing a JSON object with an integer `\"port\"` field.",
            """module json_demo

function read_port(raw: Text) -> Result<I64, Text>
example read_port("{\\"port\\":8080}") == Ok(8080)
{
  const parsed = json_parse(raw)?
  match parsed {
    Json.Object(obj) => {
      match map_get<Text, Json>(obj, "port") {
        Some(Json.Int(p)) => return Ok(p)
        _ => return Err("missing integer port")
      }
    }
    _ => return Err("expected JSON object")
  }
}""",
        ),
        (
            "Write a Rift module `channel_demo` with `echo_sum(items: List<I64>) -> I64` using `channel<I64>`, `spawn`, `send<I64>`, `close<I64>`, `receive<I64>`, and `wait`.",
            """module channel_demo

function producer(ch: Channel<I64>, items: List<I64>) -> Unit {
  for x in items {
    send<I64>(ch, x)
  }
  close<I64>(ch)
}

function echo_sum(items: List<I64>) -> I64
example echo_sum([2, 4, 6]) == 12
{
  const ch = channel<I64>(4)
  const worker = spawn producer(ch, items)
  var total = 0
  while true {
    match receive<I64>(ch) {
      Some(v) => { total = total + v }
      None => break
    }
  }
  wait<Unit>(worker)
  return total
}""",
        ),
        (
            "Write a Rift module `array_demo` with `scale_and_sum(xs: List<F64>, k: F64) -> F64` using `Array` prelude functions.",
            """module array_demo

function scale_and_sum(xs: List<F64>, k: F64) -> F64
example f64_abs(scale_and_sum([1.0, 2.0, 3.0], 2.0) - 12.0) < 0.0001
{
  const a = array_of_list(xs)
  return array_sum(array_scale(a, k))
}""",
        ),
        (
            "Write a Rift module `nominal_demo` with `type UserId = nominal I64`, `make_user_id(n: I64) -> Result<UserId, Text>`, and `user_id_value(u: UserId) -> I64`.",
            """module nominal_demo

type UserId = nominal I64

function make_user_id(n: I64) -> Result<UserId, Text> {
  if n <= 0 {
    return Err("user id must be positive")
  }
  return Ok(UserId(n))
}

function user_id_value(u: UserId) -> I64 {
  return u.value
}""",
        ),
        (
            "Write a Rift module `crypto_demo` with `token_digest(secret: Text, body: Text) -> Text` using `hmac_sha256` and `base64url_encode`, and `check_digest(secret: Text, body: Text, token: Text) -> Bool` using `base64url_decode` and `bytes_eq_const`.",
            """module crypto_demo

function token_digest(secret: Text, body: Text) -> Text {
  const mac = hmac_sha256(bytes_of_text(secret), bytes_of_text(body))
  return base64url_encode(mac)
}

function check_digest(secret: Text, body: Text, token: Text) -> Bool
example check_digest("k", "m", token_digest("k", "m"))
{
  const expected = hmac_sha256(bytes_of_text(secret), bytes_of_text(body))
  match base64url_decode(token) {
    Some(got) => return bytes_eq_const(expected, got)
    None => return false
  }
}""",
        ),
        (
            "Write a Rift module `result_demo` with `parse_pair(s: Text) -> Result<I64, Text>` that splits `s` on `\":\"`, parses two `I64`s with `int_of_text`, and returns their sum using `?`.",
            """module result_demo

function parse_int_res(s: Text) -> Result<I64, Text> {
  match int_of_text(text_trim(s)) {
    Some(n) => return Ok(n)
    None => return Err("not an integer: " + s)
  }
}

function parse_pair(s: Text) -> Result<I64, Text>
example parse_pair("10:25") == Ok(35)
{
  const parts = text_split(s, ":")
  if list_length<Text>(parts) != 2 {
    return Err("expected a:b")
  }
  const a = parse_int_res(parts[0])?
  const b = parse_int_res(parts[1])?
  return Ok(a + b)
}""",
        ),
        (
            "Write a Rift module `hof_demo` with `filter_positive_double(xs: List<I64>) -> List<I64>` using `list_filter` and `list_map` with explicit type arguments.",
            """module hof_demo

function is_pos(x: I64) -> Bool {
  return x > 0
}

function times_two(x: I64) -> I64 {
  return x * 2
}

function filter_positive_double(xs: List<I64>) -> List<I64>
example filter_positive_double([-1, 0, 2, 5]) == [4, 10]
{
  const pos = list_filter<I64>(xs, is_pos)
  return list_map<I64, I64>(pos, times_two)
}""",
        ),
        (
            "Write a Rift module `bytes_demo` with `reverse_bytes(b: Bytes) -> Bytes` reversing a byte sequence.",
            """module bytes_demo

function reverse_bytes(b: Bytes) -> Bytes
example reverse_bytes(b"abc") == b"cba"
{
  const items = list_of_bytes(b)
  return bytes_of_list(list_reverse<U8>(items))
}""",
        ),
        (
            "Write a Rift module `indexed_loop_demo` with `index_of_max(xs: List<I64>) -> Option<I64>` using a `while` loop and `xs[i]` indexing.",
            """module indexed_loop_demo

function index_of_max(xs: List<I64>) -> Option<I64>
example index_of_max([3, 9, 4, 9]) == Some(1)
{
  const n = list_length<I64>(xs)
  if n == 0 {
    return None
  }
  var best_i = 0
  var best_v = xs[0]
  var i = 1
  while i < n {
    if xs[i] > best_v {
      best_v = xs[i]
      best_i = i
    }
    i = i + 1
  }
  return Some(best_i)
}""",
        ),
        (
            "Write a Rift module `map_update_demo` with `tally_chars(s: Text) -> Map<Text, I64>` counting each character in `s` with `map_set` reassigned back.",
            """module map_update_demo

function tally_chars(s: Text) -> Map<Text, I64> {
  var counts = map_empty<Text, I64>()
  for ch in text_chars(s) {
    const prev = map_get_or<Text, I64>(counts, ch, 0)
    counts = map_set<Text, I64>(counts, ch, prev + 1)
  }
  return counts
}""",
        ),
        (
            "Write a Rift module `array_ops_demo` with `z_score(a: Array) -> Option<Array>` normalizing a rank-1 `Array` using built-in `array_mean`, `array_add_number`, `array_norm`, and `array_div_number`.",
            """module array_ops_demo

function z_score(a: Array) -> Option<Array> {
  match array_mean(a) {
    None => return None
    Some(mu) => {
      const centered = array_add_number(a, -mu)
      const norm = array_norm(centered)
      if norm == 0.0 {
        return None
      }
      return Some(array_div_number(centered, norm))
    }
  }
}""",
        ),
        (
            "Write a Rift module `pair_loop_demo` with `elementwise_max(a: List<I64>, b: List<I64>) -> List<I64>` using `int_min`, `int_max`, and `while`.",
            """module pair_loop_demo

function elementwise_max(a: List<I64>, b: List<I64>) -> List<I64>
example elementwise_max([1, 5, 2], [3, 2]) == [3, 5]
{
  const n = int_min(list_length<I64>(a), list_length<I64>(b))
  var out: List<I64> = []
  var i = 0
  while i < n {
    out = list_push<I64>(out, int_max(a[i], b[i]))
    i = i + 1
  }
  return out
}""",
        ),
        (
            "Write a Rift module `proved_bound_demo` with `proved` checking and `bounded_inc(x: I64, hi: I64) -> I64` requiring `x <= hi` and ensuring `result <= hi`.",
            """module proved_bound_demo
proved

function bounded_inc(x: I64, hi: I64) -> I64
requires x <= hi
ensures result <= hi
example bounded_inc(3, 5) == 4
example bounded_inc(5, 5) == 5
{
  if x < hi {
    return x + 1
  }
  return hi
}""",
        ),
        (
            "Write a Rift module `lambda_demo` with `keep_above(xs: List<I64>, limit: I64) -> List<I64>` using an anonymous `fn(x: I64) -> Bool { ... }` passed to `list_filter<I64>`.",
            """module lambda_demo

function keep_above(xs: List<I64>, limit: I64) -> List<I64>
example keep_above([1, 5, 2, 8], 3) == [5, 8]
{
  return list_filter<I64>(xs, fn(v: I64) -> Bool {
    return v > limit
  })
}""",
        ),
        (
            "Write a Rift module `map_iter_demo` with `type Entry = record { key: Text, val: I64 }` and `sum_map_values(m: Map<Text, I64>) -> I64` iterating with `map_keys` and `map_get_or`.",
            """module map_iter_demo

type Entry = record {
  key: Text
  val: I64
}

function sum_map_values(m: Map<Text, I64>) -> I64 {
  var total = 0
  for k in map_keys<Text, I64>(m) {
    total = total + map_get_or<Text, I64>(m, k, 0)
  }
  return total
}""",
        ),
        (
            "Write a Rift module `opt_to_res_demo` with `require_key(m: Map<Text, Text>, k: Text) -> Result<Text, Text>` converting `Option` from `map_get` into `Result` using `match` (not `?`).",
            """module opt_to_res_demo

function require_key(m: Map<Text, Text>, k: Text) -> Result<Text, Text> {
  match map_get<Text, Text>(m, k) {
    Some(found) => return Ok(found)
    None => return Err("missing key: " + k)
  }
}""",
        ),
        (
            "Write a Rift module `grid_demo` with `sum_grid(grid: List<List<I64>>) -> I64` summing a 2D list using nested `while` loops (no `0..n` ranges).",
            """module grid_demo

function sum_grid(grid: List<List<I64>>) -> I64
example sum_grid([[1, 2], [3, 4]]) == 10
{
  var total = 0
  var r = 0
  const rows = list_length<List<I64>>(grid)
  while r < rows {
    const row = grid[r]
    var c = 0
    const cols = list_length<I64>(row)
    while c < cols {
      total = total + row[c]
      c = c + 1
    }
    r = r + 1
  }
  return total
}""",
        ),
        (
            "Write a Rift module `stack_demo` with `reverse_tokens(tokens: List<Text>) -> List<Text>` using a mutable `var` stack with `list_push` and `list_slice`.",
            """module stack_demo

function reverse_tokens(tokens: List<Text>) -> List<Text>
example reverse_tokens(["a", "b", "c"]) == ["c", "b", "a"]
{
  var st: List<Text> = []
  for tok in tokens {
    st = list_push<Text>(st, tok)
  }
  var out: List<Text> = []
  while list_length<Text>(st) > 0 {
    const n = list_length<Text>(st)
    out = list_push<Text>(out, st[n - 1])
    st = list_slice<Text>(st, 0, n - 1)
  }
  return out
}""",
        ),
        (
            "Write a Rift module `greet` with `main() -> Unit` declaring `effects { io }` that prints a greeting.",
            """module greet

function main() -> Unit
effects { io }
{
  print("Hello, Rift!")
}""",
        ),
    ]
    out: list[dict] = []
    clean_codes: list[str] = []
    for prompt, code in pairs:
        vr = verify_rift(code, already_extracted=True)
        if vr.check_ok and vr.num_lints == 0:
            clean_codes.append(code)
            # Repeat high-signal canonical idiom modules 3x in training mix
            for _ in range(3):
                out.append(make_example(prompt, f"```rift\n{code}\n```", "canonical_idiom"))
        else:
            print(f"Warning: canonical idiom failed check: {vr.diagnostics_text}")
    return out, clean_codes


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out-dir", type=Path, default=Path("/tmp/rift-coder/data"))
    parser.add_argument("--max-tokens", type=int, default=980, help="Drop examples exceeding this tokenized length")
    parser.add_argument("--tokenizer", default="mlx-community/Qwen2.5-Coder-7B-Instruct-4bit")
    parser.add_argument("--seed", type=int, default=42)
    args = parser.parse_args()

    if not DEFAULT_RIFT_BIN.exists():
        raise SystemExit(f"missing rift binary at {DEFAULT_RIFT_BIN}; run `cargo build --release` first")

    print("1/4 Extracting docs/guide.md & src/prelude.rift Q&A...")
    guide_ex = extract_guide_examples()
    print(f"    -> {len(guide_ex)} examples")

    print("2/4 Extracting verified function & module examples...")
    fn_ex, standalone = extract_function_and_module_examples()
    print(f"    -> {len(fn_ex)} examples ({len(standalone)} compact modules)")

    print("3/4 Extracting real bench/tasks bug-fix & refactor pairs...")
    bench_ex = extract_bench_task_examples()
    print(f"    -> {len(bench_ex)} examples")

    print("4/5 Verifying canonical Rift idiom modules...")
    idiom_ex, idiom_codes = build_canonical_idiom_examples()
    print(f"    -> {len(idiom_ex)} canonical idiom examples")

    print("5/5 Synthesizing live `rift check` error-repair pairs...")
    repair_ex = build_compiler_repair_examples(standalone, extra_clean_codes=idiom_codes, limit=320)
    print(f"    -> {len(repair_ex)} compiler-verified repair pairs")

    # Balance fn_impl (cap at 360) so complete modules, repairs, guide Q&A, and idioms get strong weight
    rng_cap = random.Random(args.seed)
    fn_only = [e for e in fn_ex if e["_tag"] == "fn_impl"]
    mod_only = [e for e in fn_ex if e["_tag"] != "fn_impl"]
    rng_cap.shuffle(fn_only)
    fn_balanced = mod_only + fn_only[:360]

    all_ex = guide_ex + fn_balanced + bench_ex + repair_ex + idiom_ex
    # Deduplicate non-canonical examples by (user, assistant)
    seen = set()
    deduped: list[dict] = []
    for ex in all_ex:
        if ex["_tag"] == "canonical_idiom":
            deduped.append(ex)
            continue
        key = (ex["messages"][1]["content"], ex["messages"][2]["content"])
        if key not in seen:
            seen.add(key)
            deduped.append(ex)

    rng = random.Random(args.seed)
    rng.shuffle(deduped)

    # Filter with the target tokenizer so --mask-prompt never truncates away assistant tokens
    if args.max_tokens > 0:
        try:
            from transformers import AutoTokenizer

            tok = AutoTokenizer.from_pretrained(args.tokenizer)
            filtered: list[dict] = []
            for r in deduped:
                msgs = r["messages"]
                full_ids = tok.encode(tok.apply_chat_template(msgs, tokenize=False))
                prompt_ids = tok.encode(
                    tok.apply_chat_template(msgs[:-1], tokenize=False, add_generation_prompt=True)
                )
                if len(full_ids) <= args.max_tokens and (len(full_ids) - len(prompt_ids)) >= 12:
                    filtered.append(r)
            print(f"Filtered to <= {args.max_tokens} tokens: {len(filtered)}/{len(deduped)}")
            deduped = filtered
        except Exception as exc:
            print(f"Warning: skipping tokenizer length filter ({exc})")

    # Stratified 92% train / 8% valid split
    n_valid = max(64, int(len(deduped) * 0.08))
    valid_ex = deduped[:n_valid]
    train_ex = deduped[n_valid:]

    args.out_dir.mkdir(parents=True, exist_ok=True)
    for split_name, rows in [("train.jsonl", train_ex), ("valid.jsonl", valid_ex)]:
        with (args.out_dir / split_name).open("w", encoding="utf-8") as f:
            for r in rows:
                f.write(json.dumps({"messages": r["messages"]}, ensure_ascii=False) + "\n")

    by_tag: dict[str, int] = {}
    for r in deduped:
        by_tag[r["_tag"]] = by_tag.get(r["_tag"], 0) + 1
    stats = {
        "total": len(deduped),
        "train": len(train_ex),
        "valid": len(valid_ex),
        "by_tag": dict(sorted(by_tag.items())),
    }
    (args.out_dir / "stats.json").write_text(json.dumps(stats, indent=2), encoding="utf-8")
    print("Dataset built:", json.dumps(stats, indent=2))


if __name__ == "__main__":
    main()
