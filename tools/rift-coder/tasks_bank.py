"""Disjoint verifiable Rift task banks:
- EVAL_TASKS: 24 held-out evaluation tasks (NEVER used in SFT or GRPO training).
- RLVR_TRAIN_TASKS: 48 diverse verifiable coding tasks for GRPO/RLVR training.

Every harness is strictly typed Rift (no untyped `[]` or `== None`/`== Ok` comparisons).
"""

from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True)
class CodingTask:
    id: str
    category: str
    prompt: str
    harness: str
    module_name: str = "solution"


# ============================================================================
# 24 STRICTLY HELD-OUT EVALUATION TASKS (NEVER SEEN IN SFT OR GRPO)
# ============================================================================

EVAL_TASKS: list[CodingTask] = [
    CodingTask(
        id="eval_gcd_lcm",
        category="arithmetic",
        prompt=(
            "Write a Rift module `solution` with two pure functions:\n"
            "- `gcd(a: I64, b: I64) -> I64` returning the non-negative greatest common divisor of `a` and `b`.\n"
            "- `lcm(a: I64, b: I64) -> I64` returning the non-negative least common multiple (0 if either input is 0).\n"
            "Include at least one `example` test."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const ok = solution.gcd(48, 18) == 6 &&
    solution.gcd(-48, 18) == 6 &&
    solution.gcd(0, 7) == 7 &&
    solution.lcm(12, 18) == 36 &&
    solution.lcm(0, 5) == 0 &&
    solution.lcm(-4, 6) == 12
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_run_length_encode",
        category="text",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `rle_encode(s: Text) -> Text` that run-length encodes consecutive identical characters as `<count><char>` "
            '(for example `"aaabbc"` -> `"3a2b1c"`, `""` -> `""`).'
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const ok = solution.rle_encode("") == "" &&
    solution.rle_encode("a") == "1a" &&
    solution.rle_encode("aaabbc") == "3a2b1c" &&
    solution.rle_encode("abcd") == "1a1b1c1d" &&
    solution.rle_encode("zzzzzz") == "6z"
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_word_freq",
        category="maps",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `word_counts(text: Text) -> Map<Text, I64>` that splits `text` by spaces, converts each non-empty word "
            "to lowercase (`text_lower`), and returns a map of word frequencies."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const m = solution.word_counts("Rift is fast and RIFT is safe")
  const ok = map_get_or<Text, I64>(m, "rift", 0) == 2 &&
    map_get_or<Text, I64>(m, "is", 0) == 2 &&
    map_get_or<Text, I64>(m, "fast", 0) == 1 &&
    map_get_or<Text, I64>(m, "safe", 0) == 1 &&
    map_size<Text, I64>(m) == 5
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_binary_search",
        category="lists",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `binary_search(items: List<I64>, target: I64) -> Option<I64>` that searches a sorted ascending list "
            "and returns `Some(index)` if found or `None` otherwise."
        ),
        harness="""module harness
import solution

function is_some_eq(opt: Option<I64>, want: I64) -> Bool {
  match opt {
    Some(v) => return v == want
    None => return false
  }
}

function is_none(opt: Option<I64>) -> Bool {
  match opt {
    Some(_) => return false
    None => return true
  }
}

function main() -> Unit
effects { io }
{
  const xs: List<I64> = [1, 3, 5, 7, 9, 11, 15]
  const empty: List<I64> = []
  const ok = is_some_eq(solution.binary_search(xs, 1), 0) &&
    is_some_eq(solution.binary_search(xs, 9), 4) &&
    is_some_eq(solution.binary_search(xs, 15), 6) &&
    is_none(solution.binary_search(xs, 4)) &&
    is_none(solution.binary_search(empty, 1))
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_shape_union",
        category="unions",
        prompt=(
            "Write a Rift module `solution` defining a tagged union:\n"
            "`type Shape = union { Circle(F64), Rect(F64, F64), Square(F64) }`\n"
            "and a function `area(s: Shape) -> F64` returning the area (use `3.141592653589793` for pi)."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const a1 = solution.area(solution.Shape.Circle(2.0))
  const a2 = solution.area(solution.Shape.Rect(3.0, 4.0))
  const a3 = solution.area(solution.Shape.Square(5.0))
  const ok = f64_abs(a1 - 12.566370614359172) < 0.0001 &&
    f64_abs(a2 - 12.0) < 0.0001 &&
    f64_abs(a3 - 25.0) < 0.0001
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_result_chain",
        category="result",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `parse_positive(s: Text) -> Result<I64, Text>` returning `Ok(n)` if `s` parses as an integer > 0, else `Err(...)`.\n"
            "- `sum_positive_csv(line: Text) -> Result<I64, Text>` that splits `line` on `\",\"`, trims each item, "
            "uses `parse_positive` with `?`, and returns the sum."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const r1 = solution.sum_positive_csv("10, 20, 5")
  const r2 = solution.sum_positive_csv("10, -2, 5")
  const r3 = solution.sum_positive_csv("10, abc")
  const ok = match r1 { Ok(v) => v == 35 Err(_) => false } &&
    match r2 { Ok(_) => false Err(_) => true } &&
    match r3 { Ok(_) => false Err(_) => true }
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_json_extract",
        category="json",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `total_prices(json_str: Text) -> Result<I64, Text>` that parses a JSON object containing an `\"items\"` array, "
            "where each element is an object with an integer `\"price\"` field, and returns the sum of all prices "
            "(returning `Err` on invalid JSON or wrong structure)."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const ok1 = match solution.total_prices("{\\"items\\":[{\\"price\\":10},{\\"price\\":25},{\\"price\\":5}]}") {
    Ok(v) => v == 40
    Err(_) => false
  }
  const ok2 = match solution.total_prices("{\\"items\\":[]}") {
    Ok(v) => v == 0
    Err(_) => false
  }
  const ok3 = match solution.total_prices("not json") {
    Ok(_) => false
    Err(_) => true
  }
  print(if ok1 && ok2 && ok3 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_balanced_parens",
        category="stacks",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `is_balanced(s: Text) -> Bool` that checks whether all `()`, `[]`, and `{}` brackets in `s` are properly balanced "
            "(ignoring all non-bracket characters)."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const ok = solution.is_balanced("([{}])") &&
    solution.is_balanced("fn(a[0], {x: 1})") &&
    !solution.is_balanced("([)]") &&
    !solution.is_balanced("(((") &&
    !solution.is_balanced("]") &&
    solution.is_balanced("")
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_record_stats",
        category="records",
        prompt=(
            "Write a Rift module `solution` defining:\n"
            "`type Stats = record { count: I64, sum: I64, min_val: I64, max_val: I64 }`\n"
            "and `compute_stats(nums: List<I64>) -> Option<Stats>` returning `None` for an empty list or `Some(Stats)`."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const empty: List<I64> = []
  const ok1 = match solution.compute_stats(empty) {
    None => true
    Some(_) => false
  }
  const ok2 = match solution.compute_stats([4, -2, 9, 1]) {
    Some(s) => s.count == 4 && s.sum == 12 && s.min_val == -2 && s.max_val == 9
    None => false
  }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_array_cosine",
        category="arrays",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `cosine_similarity(a: Array, b: Array) -> Option<F64>` returning `None` if either vector has zero L2 norm "
            "or shapes differ, otherwise `Some(array_dot(a, b) / (array_norm(a) * array_norm(b)))`."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const a = array_of_list([1.0, 0.0, 0.0])
  const b = array_of_list([1.0, 0.0, 0.0])
  const c = array_of_list([0.0, 1.0, 0.0])
  const z = array_of_list([0.0, 0.0, 0.0])
  const ok1 = match solution.cosine_similarity(a, b) { Some(v) => f64_abs(v - 1.0) < 0.0001 None => false }
  const ok2 = match solution.cosine_similarity(a, c) { Some(v) => f64_abs(v) < 0.0001 None => false }
  const ok3 = match solution.cosine_similarity(a, z) { Some(_) => false None => true }
  print(if ok1 && ok2 && ok3 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_channel_pipeline",
        category="concurrency",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `parallel_square_sum(nums: List<I64>) -> I64` that uses `spawn`, `channel<I64>`, `send<I64>`, `receive<I64>`, "
            "`close<I64>`, and `wait` so a worker task squares each number in `nums` and sends it on a channel, "
            "while the caller receives and sums them."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const empty: List<I64> = []
  const ok = solution.parallel_square_sum([1, 2, 3, 4]) == 30 &&
    solution.parallel_square_sum(empty) == 0 &&
    solution.parallel_square_sum([-3, 5]) == 34
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_hmac_token",
        category="crypto",
        prompt=(
            "Write a Rift module `solution` using Rift's built-in crypto/codec prelude functions:\n"
            "- `sign_message(secret: Text, msg: Text) -> Text` returning `base64url_encode(hmac_sha256(bytes_of_text(secret), bytes_of_text(msg)))`.\n"
            "- `verify_message(secret: Text, msg: Text, sig: Text) -> Bool` using `base64url_decode` and constant-time `bytes_eq_const`."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const sig = solution.sign_message("top-secret", "hello-rift")
  const ok = solution.verify_message("top-secret", "hello-rift", sig) &&
    !solution.verify_message("wrong-key", "hello-rift", sig) &&
    !solution.verify_message("top-secret", "tampered", sig) &&
    !solution.verify_message("top-secret", "hello-rift", "!!!bad!!!")
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_proved_clamp",
        category="prover",
        prompt=(
            "Write a Rift module `solution` with a `proved` function:\n"
            "- `clamp(x: I64, lo: I64, hi: I64) -> I64` with `requires lo <= hi` and `ensures result >= lo && result <= hi` "
            "that clamps `x` into `[lo, hi]`."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const ok = solution.clamp(5, 0, 10) == 5 &&
    solution.clamp(-3, 0, 10) == 0 &&
    solution.clamp(99, 0, 10) == 10 &&
    solution.clamp(7, 7, 7) == 7
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_dedup_preserve",
        category="lists",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `dedup_preserve(items: List<Text>) -> List<Text>` that removes duplicate strings while preserving "
            "the order of first appearance (use a `Map<Text, Bool>` for O(n) lookup)."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const empty: List<Text> = []
  const r = solution.dedup_preserve(["b", "a", "b", "c", "a", "d"])
  const ok = r == ["b", "a", "c", "d"] && list_length<Text>(solution.dedup_preserve(empty)) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_group_by_first_char",
        category="maps",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `group_by_first(words: List<Text>) -> Map<Text, List<Text>>` that groups non-empty words by their "
            "first character (`text_slice(w, 0, 1)`), preserving input order within each group."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const g = solution.group_by_first(["apple", "ant", "banana", "", "berry"])
  const ok1 = match map_get<Text, List<Text>>(g, "a") { Some(xs) => xs == ["apple", "ant"] None => false }
  const ok2 = match map_get<Text, List<Text>>(g, "b") { Some(xs) => xs == ["banana", "berry"] None => false }
  const ok = ok1 && ok2 && map_size<Text, List<Text>>(g) == 2
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_expr_tree",
        category="unions",
        prompt=(
            "Write a Rift module `solution` defining a recursive expression union:\n"
            "`type Expr = union { Num(I64), Add(Expr, Expr), Mul(Expr, Expr), Neg(Expr) }`\n"
            "and `eval_expr(e: Expr) -> I64` that evaluates it."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const e = solution.Expr.Add(
    solution.Expr.Mul(solution.Expr.Num(3), solution.Expr.Num(4)),
    solution.Expr.Neg(solution.Expr.Num(2))
  )
  const ok = solution.eval_expr(e) == 10 &&
    solution.eval_expr(solution.Expr.Num(7)) == 7
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_merge_sorted",
        category="lists",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `merge_sorted(a: List<I64>, b: List<I64>) -> List<I64>` that merges two sorted ascending integer lists "
            "into one sorted ascending list in O(n + m) time."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const empty: List<I64> = []
  const ok = solution.merge_sorted([1, 4, 7], [2, 3, 7, 9]) == [1, 2, 3, 4, 7, 7, 9] &&
    solution.merge_sorted(empty, [1, 2]) == [1, 2] &&
    solution.merge_sorted([5], empty) == [5]
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_hex_xor",
        category="bytes",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `xor_hex(a_hex: Text, b_hex: Text) -> Result<Text, Text>` that decodes two equal-length hex strings "
            "with `bytes_of_hex`, XORs them byte-by-byte, and returns lowercase hex via `hex_of_bytes` "
            "(or `Err` if either hex string is invalid or lengths differ)."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const ok1 = match solution.xor_hex("0f10ff", "f0100f") {
    Ok(h) => h == "ff00f0"
    Err(_) => false
  }
  const ok2 = match solution.xor_hex("0f", "0f0f") { Ok(_) => false Err(_) => true }
  const ok3 = match solution.xor_hex("zz", "00") { Ok(_) => false Err(_) => true }
  print(if ok1 && ok2 && ok3 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_higher_order_partition",
        category="closures",
        prompt=(
            "Write a Rift module `solution` defining:\n"
            "`type Partition = record { yes: List<I64>, no: List<I64> }`\n"
            "and `partition_ints(items: List<I64>, pred: fn(I64) -> Bool) -> Partition` "
            "that splits `items` into those matching `pred` and those not matching, preserving order."
        ),
        harness="""module harness
import solution

function is_even(n: I64) -> Bool {
  return n % 2 == 0
}

function main() -> Unit
effects { io }
{
  const p = solution.partition_ints([1, 2, 3, 4, 5, 6], is_even)
  const ok = p.yes == [2, 4, 6] && p.no == [1, 3, 5]
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_nominal_cents",
        category="nominal",
        prompt=(
            "Write a Rift module `solution` with a nominal type `type Cents = nominal I64` and functions:\n"
            "- `cents(n: I64) -> Cents`\n"
            "- `add_cents(a: Cents, b: Cents) -> Cents`\n"
            "- `format_dollars(c: Cents) -> Text` formatting e.g. `cents(1205)` as `\"$12.05\"`, `cents(50)` as `\"$0.50\"`, and `cents(-75)` as `\"-$0.75\"`."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const a = solution.cents(1205)
  const b = solution.cents(50)
  const sum = solution.add_cents(a, b)
  const ok = solution.format_dollars(a) == "$12.05" &&
    solution.format_dollars(b) == "$0.50" &&
    solution.format_dollars(sum) == "$12.55" &&
    solution.format_dollars(solution.cents(-75)) == "-$0.75"
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_matrix_trace",
        category="arrays",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `matrix_trace(m: Array) -> Option<F64>` that checks `m` is rank-2 square (`shape[0] == shape[1]`) "
            "and returns `Some(sum of diagonal elements)` or `None` if not a square 2D matrix."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const m = array_of_rows([[1.0, 2.0], [3.0, 4.0]])
  const rect = array_of_rows([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]])
  const ok1 = match solution.matrix_trace(m) { Some(v) => f64_abs(v - 5.0) < 0.0001 None => false }
  const ok2 = match solution.matrix_trace(rect) { Some(_) => false None => true }
  const ok3 = match solution.matrix_trace(array_of_list([1.0, 2.0])) { Some(_) => false None => true }
  print(if ok1 && ok2 && ok3 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_kv_query_parser",
        category="text",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `parse_env_lines(text: Text) -> Map<Text, Text>` that parses newline-separated `KEY=VALUE` lines, "
            "ignoring blank lines and lines starting with `#` (after trimming), splitting on the first `=` only."
        ),
        harness="""module harness
import solution

function opt_text_eq(o: Option<Text>, want: Text) -> Bool {
  match o {
    Some(s) => return s == want
    None => return false
  }
}

function main() -> Unit
effects { io }
{
  const src = "# comment\\n\\nHOST=localhost\\nURL=https://a.com?x=1&y=2\\n  PORT = 8080 \\n"
  const m = solution.parse_env_lines(src)
  const ok = opt_text_eq(map_get<Text, Text>(m, "HOST"), "localhost") &&
    opt_text_eq(map_get<Text, Text>(m, "URL"), "https://a.com?x=1&y=2") &&
    opt_text_eq(map_get<Text, Text>(m, "PORT"), "8080") &&
    map_size<Text, Text>(m) == 3
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_fanout_spawn",
        category="concurrency",
        prompt=(
            "Write a Rift module `solution` with:\n"
            "- `count_primes_in_range(lo: I64, hi: I64) -> I64` counting primes `p` with `lo <= p < hi`.\n"
            "- `parallel_count_primes(limit: I64) -> I64` that splits `[2, limit)` into two halves, "
            "runs `count_primes_in_range` concurrently using `spawn` and `wait`, and returns the total."
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const ok = solution.parallel_count_primes(10) == 4 &&
    solution.parallel_count_primes(100) == 25 &&
    solution.parallel_count_primes(2) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="eval_bugfix_refactor",
        category="bugfix",
        prompt=(
            "Fix all Rift syntax, type, and logic bugs in this module so `top_k_sum(xs: List<I64>, k: I64) -> I64` "
            "returns the sum of the `k` largest integers in `xs` (returning 0 when `k <= 0` or `xs` is empty, "
            "and summing all elements when `k >= len(xs)`):\n\n"
            "```rift\n"
            "module solution\n\n"
            "fn top_k_sum(xs: List<I64>, k: I64) -> I64 {\n"
            "  let n = list_length(xs)\n"
            "  if k <= 0 || n == 0 { return 0 }\n"
            "  let sorted = list_sort(xs)\n"
            "  var total = 0\n"
            "  var i = 0\n"
            "  while i < k {\n"
            "    total = total + sorted[i]\n"
            "    i = i + 1\n"
            "  }\n"
            "  total\n"
            "}\n"
            "```"
        ),
        harness="""module harness
import solution

function main() -> Unit
effects { io }
{
  const empty: List<I64> = []
  const ok = solution.top_k_sum([3, 1, 9, 4, 7], 2) == 16 &&
    solution.top_k_sum([3, 1, 9], 10) == 13 &&
    solution.top_k_sum([5, 2], 0) == 0 &&
    solution.top_k_sum(empty, 3) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
]


# ============================================================================
# 48 DISJOINT RLVR / GRPO TRAINING TASKS (ZERO OVERLAP WITH EVAL_TASKS)
# ============================================================================

RLVR_TRAIN_TASKS: list[CodingTask] = [
    CodingTask(
        id="rl_factorial",
        category="arithmetic",
        prompt="Write a Rift module `solution` with `factorial(n: I64) -> Option<I64>` returning `None` if `n < 0` or `n > 20`, otherwise `Some(n!)`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.factorial(0) { Some(v) => v == 1 None => false }
  const ok2 = match solution.factorial(5) { Some(v) => v == 120 None => false }
  const ok3 = match solution.factorial(-1) { None => true Some(_) => false }
  const ok4 = match solution.factorial(21) { None => true Some(_) => false }
  print(if ok1 && ok2 && ok3 && ok4 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_is_palindrome",
        category="text",
        prompt="Write a Rift module `solution` with `is_palindrome(s: Text) -> Bool` checking if `s` reads the same forwards and backwards (case-insensitive using `text_lower`).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.is_palindrome("Racecar") && solution.is_palindrome("") && !solution.is_palindrome("rift")
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_fibonacci",
        category="arithmetic",
        prompt="Write a Rift module `solution` with iterative `fib(n: I64) -> I64` returning the `n`-th Fibonacci number (`fib(0) == 0`, `fib(1) == 1`, returning 0 for `n <= 0`).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.fib(0) == 0 && solution.fib(1) == 1 && solution.fib(10) == 55 && solution.fib(-3) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_reverse_words",
        category="text",
        prompt="Write a Rift module `solution` with `reverse_words(s: Text) -> Text` that reverses the order of space-separated non-empty words in `s`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.reverse_words("hello   world from rift") == "rift from world hello" && solution.reverse_words("") == ""
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_two_sum",
        category="maps",
        prompt="Write a Rift module `solution` with `two_sum(nums: List<I64>, target: I64) -> Option<List<I64>>` returning `Some([i, j])` with `i < j` and `nums[i] + nums[j] == target`, or `None`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.two_sum([2, 7, 11, 15], 9) { Some(p) => p == [0, 1] None => false }
  const ok2 = match solution.two_sum([3, 2, 4], 6) { Some(p) => p == [1, 2] None => false }
  const ok3 = match solution.two_sum([1, 2], 9) { None => true Some(_) => false }
  print(if ok1 && ok2 && ok3 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_flatten_ints",
        category="lists",
        prompt="Write a Rift module `solution` with `flatten(lists: List<List<I64>>) -> List<I64>` flattening a list of integer lists into one list.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const empty_inner: List<I64> = []
  const empty_outer: List<List<I64>> = []
  const ok = solution.flatten([[1, 2], empty_inner, [3, 4, 5]]) == [1, 2, 3, 4, 5] &&
    list_length<I64>(solution.flatten(empty_outer)) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_chunk_list",
        category="lists",
        prompt="Write a Rift module `solution` with `chunk(items: List<I64>, size: I64) -> List<List<I64>>` splitting `items` into chunks of length `size` (returning `[]` if `size <= 0`).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const empty: List<I64> = []
  const ok = solution.chunk([1, 2, 3, 4, 5], 2) == [[1, 2], [3, 4], [5]] &&
    list_length<List<I64>>(solution.chunk([1, 2], 0)) == 0 &&
    list_length<List<I64>>(solution.chunk(empty, 3)) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_invert_map",
        category="maps",
        prompt="Write a Rift module `solution` with `invert_map(m: Map<Text, I64>) -> Map<I64, Text>` swapping keys and values.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "a", 1)
  m = map_set<Text, I64>(m, "b", 2)
  const inv = solution.invert_map(m)
  const ok1 = match map_get<I64, Text>(inv, 1) { Some(v) => v == "a" None => false }
  const ok2 = match map_get<I64, Text>(inv, 2) { Some(v) => v == "b" None => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_sum_squares_even",
        category="lists",
        prompt="Write a Rift module `solution` with `sum_even_squares(xs: List<I64>) -> I64` returning the sum of squares of all even integers in `xs`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.sum_even_squares([1, 2, 3, 4, 5]) == 20 && solution.sum_even_squares([1, 3]) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_count_vowels",
        category="text",
        prompt="Write a Rift module `solution` with `count_vowels(s: Text) -> I64` counting ASCII vowels `a, e, i, o, u` (case-insensitive).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.count_vowels("Hello World") == 3 && solution.count_vowels("AEIOU") == 5 && solution.count_vowels("xyz") == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_caesar_cipher",
        category="text",
        prompt="Write a Rift module `solution` with `caesar(s: Text, shift: I64) -> Text` shifting lowercase ASCII letters `a..z` by `shift` mod 26 (handling negative shifts) and leaving all other characters unchanged.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.caesar("abc xyz!", 3) == "def abc!" && solution.caesar("def", -3) == "abc"
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_zip_add",
        category="lists",
        prompt="Write a Rift module `solution` with `zip_add(a: List<I64>, b: List<I64>) -> List<I64>` adding corresponding elements up to the shorter list's length.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const empty: List<I64> = []
  const ok = solution.zip_add([1, 2, 3], [10, 20]) == [11, 22] &&
    list_length<I64>(solution.zip_add(empty, [1])) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_safe_div",
        category="result",
        prompt="Write a Rift module `solution` with `safe_div(a: I64, b: I64) -> Result<I64, Text>` returning `Err(\"division by zero\")` when `b == 0` and using `int_div_checked` for overflow safety.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.safe_div(10, 2) { Ok(v) => v == 5 Err(_) => false }
  const ok2 = match solution.safe_div(10, 0) { Err(_) => true Ok(_) => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_option_unwrap_or",
        category="option",
        prompt="Write a Rift module `solution` with `first_positive(xs: List<I64>) -> Option<I64>` returning the first element `> 0` or `None`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.first_positive([-5, 0, 3, 9]) { Some(v) => v == 3 None => false }
  const ok2 = match solution.first_positive([-1, 0]) { None => true Some(_) => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_point_dist",
        category="records",
        prompt="Write a Rift module `solution` defining `type Point = record { x: F64, y: F64 }` and `distance(a: Point, b: Point) -> F64` returning Euclidean distance.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const d = solution.distance(solution.Point { x: 0.0, y: 0.0 }, solution.Point { x: 3.0, y: 4.0 })
  print(if f64_abs(d - 5.0) < 0.0001 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_color_union",
        category="unions",
        prompt="Write a Rift module `solution` defining `type Color = union { Red, Green, Blue, Rgb(I64, I64, I64) }` and `to_hex(c: Color) -> Text` returning `\"#ff0000\"`, `\"#00ff00\"`, `\"#0000ff\"`, or `#rrggbb` for `Rgb` (clamping channels to 0..255).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.to_hex(solution.Color.Red) == "#ff0000" &&
    solution.to_hex(solution.Color.Blue) == "#0000ff" &&
    solution.to_hex(solution.Color.Rgb(15, 16, 255)) == "#0f10ff"
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_json_keys_count",
        category="json",
        prompt="Write a Rift module `solution` with `count_json_keys(text: Text) -> Result<I64, Text>` parsing a JSON object and returning the number of top-level keys (or `Err` if not valid JSON or not an object).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.count_json_keys("{\\"a\\":1,\\"b\\":2}") { Ok(n) => n == 2 Err(_) => false }
  const ok2 = match solution.count_json_keys("[1,2]") { Err(_) => true Ok(_) => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_json_build_user",
        category="json",
        prompt="Write a Rift module `solution` with `user_json(name: Text, age: I64) -> Text` constructing a `Json.Object` with keys `\"name\"` and `\"age\"` and serializing it with `json_text`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const s = solution.user_json("ada", 36)
  const ok = match json_parse(s) {
    Ok(Json.Object(m)) =>
      match map_get<Text, Json>(m, "name") { Some(Json.Text(n)) => n == "ada" _ => false } &&
      match map_get<Text, Json>(m, "age") { Some(Json.Int(a)) => a == 36 _ => false }
    _ => false
  }
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_sha256_hex",
        category="crypto",
        prompt="Write a Rift module `solution` with `sha256_hex(text: Text) -> Text` returning the lowercase hex SHA-256 digest of `text` using `sha256`, `bytes_of_text`, and `hex_of_bytes`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.sha256_hex("abc") == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_b64_roundtrip",
        category="bytes",
        prompt="Write a Rift module `solution` with `encode_text_b64(s: Text) -> Text` and `decode_text_b64(b64: Text) -> Option<Text>` using `base64_encode`, `base64_decode`, `bytes_of_text`, and `text_of_bytes`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const e = solution.encode_text_b64("hello rift")
  const ok1 = e == "aGVsbG8gcmlmdA=="
  const ok2 = match solution.decode_text_b64(e) { Some(v) => v == "hello rift" None => false }
  const ok3 = match solution.decode_text_b64("!!!") { None => true Some(_) => false }
  print(if ok1 && ok2 && ok3 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_array_normalize",
        category="arrays",
        prompt="Write a Rift module `solution` with `l2_normalize(a: Array) -> Option<Array>` returning `None` if `array_norm(a) == 0.0`, otherwise `Some(array_div_number(a, array_norm(a)))`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.l2_normalize(array_of_list([3.0, 4.0])) {
    Some(v) => f64_abs(array_norm(v) - 1.0) < 0.0001 && f64_abs(array_at1(v, 0) - 0.6) < 0.0001
    None => false
  }
  const ok2 = match solution.l2_normalize(array_of_list([0.0, 0.0])) { None => true Some(_) => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_array_softmax",
        category="arrays",
        prompt="Write a Rift module `solution` with `softmax(a: Array) -> Array` computing numerically stable softmax over a non-empty rank-1 `Array` using `array_max`, `array_add_number`, `array_exp`, `array_sum`, and `array_div_number`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const p = solution.softmax(array_of_list([1.0, 2.0, 3.0]))
  const ok = f64_abs(array_sum(p) - 1.0) < 0.0001 && array_at1(p, 2) > array_at1(p, 1) && array_at1(p, 1) > array_at1(p, 0)
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_channel_sum",
        category="concurrency",
        prompt="Write a Rift module `solution` with `send_range_sum(n: I64) -> I64` that spawns a task sending integers `1..=n` into a `Channel<I64>`, closes the channel, and sums all received values in the caller.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.send_range_sum(10) == 55 && solution.send_range_sum(0) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_spawn_both",
        category="concurrency",
        prompt="Write a Rift module `solution` with `sum_list(xs: List<I64>) -> I64` and `parallel_sum_two(a: List<I64>, b: List<I64>) -> I64` that spawns two tasks to sum `a` and `b` concurrently and returns their sum via `wait`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const empty: List<I64> = []
  const ok = solution.parallel_sum_two([1, 2, 3], [4, 5, 6]) == 21 && solution.parallel_sum_two(empty, [7]) == 7
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_proved_abs_diff",
        category="prover",
        prompt="Write a Rift module `solution` with a `proved` function `abs_diff(a: I64, b: I64) -> I64` with `requires a >= 0 && b >= 0` and `ensures result >= 0` returning `|a - b|`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.abs_diff(10, 3) == 7 && solution.abs_diff(3, 10) == 7 && solution.abs_diff(5, 5) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_proved_safe_index",
        category="prover",
        prompt="Write a Rift module `solution` with a `proved` function `get_or(xs: List<I64>, i: I64, fallback: I64) -> I64` returning `xs[i]` when `0 <= i && i < list_length<I64>(xs)`, otherwise `fallback`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.get_or([10, 20, 30], 1, -1) == 20 && solution.get_or([10, 20], 5, -1) == -1 && solution.get_or([10], -1, 99) == 99
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_anagram",
        category="text",
        prompt="Write a Rift module `solution` with `is_anagram(a: Text, b: Text) -> Bool` returning true if `a` and `b` have the exact same sorted lowercase characters.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.is_anagram("Listen", "Silent") && !solution.is_anagram("rat", "car") && solution.is_anagram("", "")
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_running_sum",
        category="lists",
        prompt="Write a Rift module `solution` with `prefix_sums(xs: List<I64>) -> List<I64>` returning the running cumulative sum of `xs`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const empty: List<I64> = []
  const ok = solution.prefix_sums([1, 2, 3, 4]) == [1, 3, 6, 10] && list_length<I64>(solution.prefix_sums(empty)) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_list_rotate",
        category="lists",
        prompt="Write a Rift module `solution` with `rotate_left(xs: List<I64>, k: I64) -> List<I64>` rotating `xs` left by `k` positions (handling `k >= len` and negative `k`, and empty list).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const empty: List<I64> = []
  const ok = solution.rotate_left([1, 2, 3, 4, 5], 2) == [3, 4, 5, 1, 2] &&
    solution.rotate_left([1, 2, 3], 4) == [2, 3, 1] &&
    list_length<I64>(solution.rotate_left(empty, 3)) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_histogram_max",
        category="maps",
        prompt="Write a Rift module `solution` with `most_frequent(xs: List<Text>) -> Option<Text>` returning the string that occurs most frequently (first seen on ties), or `None` for empty input.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const empty: List<Text> = []
  const ok1 = match solution.most_frequent(["a", "b", "a", "c", "b", "a"]) { Some(v) => v == "a" None => false }
  const ok2 = match solution.most_frequent(empty) { None => true Some(_) => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_csv_split_ints",
        category="result",
        prompt="Write a Rift module `solution` with `parse_int_list(csv: Text) -> Result<List<I64>, Text>` parsing comma-separated integers (empty/whitespace-only string returns `Ok([])`, invalid token returns `Err`).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.parse_int_list("1, 2, -3") { Ok(xs) => xs == [1, 2, -3] Err(_) => false }
  const ok2 = match solution.parse_int_list("  ") { Ok(xs) => list_length<I64>(xs) == 0 Err(_) => false }
  const ok3 = match solution.parse_int_list("1, x") { Err(_) => true Ok(_) => false }
  print(if ok1 && ok2 && ok3 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_slugify",
        category="text",
        prompt="Write a Rift module `solution` with `slugify(s: Text) -> Text` converting `s` to lowercase, keeping ASCII letters and digits, replacing runs of other characters with a single `\"-\"`, and trimming leading/trailing `\"-\"`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.slugify("  Hello, World! 2026  ") == "hello-world-2026" && solution.slugify("---") == ""
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_tree_sum",
        category="unions",
        prompt="Write a Rift module `solution` defining `type Tree = union { Leaf(I64), Node(Tree, Tree) }` and `tree_sum(t: Tree) -> I64` plus `tree_depth(t: Tree) -> I64` (Leaf has depth 1).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const t = solution.Tree.Node(solution.Tree.Leaf(3), solution.Tree.Node(solution.Tree.Leaf(4), solution.Tree.Leaf(5)))
  const ok = solution.tree_sum(t) == 12 && solution.tree_depth(t) == 3
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_nominal_email",
        category="nominal",
        prompt="Write a Rift module `solution` defining `type Email = nominal Text` and `make_email(s: Text) -> Result<Email, Text>` (valid if trimmed string contains `@` with non-empty local and domain parts containing `.`) and `email_domain(e: Email) -> Text`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.make_email("ada@stack0.dev") { Ok(e) => solution.email_domain(e) == "stack0.dev" Err(_) => false }
  const ok2 = match solution.make_email("invalid") { Err(_) => true Ok(_) => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_map_merge_sum",
        category="maps",
        prompt="Write a Rift module `solution` with `merge_counts(a: Map<Text, I64>, b: Map<Text, I64>) -> Map<Text, I64>` summing values for shared keys.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  var a = map_set<Text, I64>(map_empty<Text, I64>(), "x", 2)
  a = map_set<Text, I64>(a, "y", 3)
  var b = map_set<Text, I64>(map_empty<Text, I64>(), "y", 4)
  b = map_set<Text, I64>(b, "z", 5)
  const m = solution.merge_counts(a, b)
  const ok = map_get_or<Text, I64>(m, "x", 0) == 2 && map_get_or<Text, I64>(m, "y", 0) == 7 && map_get_or<Text, I64>(m, "z", 0) == 5
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_apply_twice",
        category="closures",
        prompt="Write a Rift module `solution` with `apply_n(x: I64, n: I64, f: fn(I64) -> I64) -> I64` applying `f` to `x` `n` times (returning `x` if `n <= 0`).",
        harness="""module harness
import solution
function dbl(x: I64) -> I64 { return x * 2 }
function main() -> Unit effects { io } {
  const ok = solution.apply_n(3, 4, dbl) == 48 && solution.apply_n(5, 0, dbl) == 5
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_bytes_checksum",
        category="bytes",
        prompt="Write a Rift module `solution` with `xor_checksum(data: Bytes) -> U8` returning the XOR of all bytes in `data` (0 for empty bytes).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok = solution.xor_checksum(b"\\x01\\x02\\x04") == u8_wrap(7) && solution.xor_checksum(b"") == u8_wrap(0)
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_array_dot_relu",
        category="arrays",
        prompt="Write a Rift module `solution` with `relu(a: Array) -> Array` replacing negative elements with `0.0` using `array_max_of` and `array_zeros(array_shape(a))`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const r = solution.relu(array_of_list([-2.0, 0.0, 3.5, -0.5]))
  const ok = array_equal(r, array_of_list([0.0, 0.0, 3.5, 0.0]))
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_matrix_vec_add",
        category="arrays",
        prompt="Write a Rift module `solution` with `linear_layer(w: Array, x: Array, b: Array) -> Array` computing `array_add(array_matmul(w, x), b)`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const w = array_of_rows([[1.0, 2.0], [3.0, 4.0]])
  const x = array_of_list([2.0, 1.0])
  const b = array_of_list([0.5, -1.0])
  const y = solution.linear_layer(w, x, b)
  const ok = array_close(y, array_of_list([4.5, 9.0]), 0.0001)
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_bugfix_missing_generics",
        category="bugfix",
        prompt="Fix all Rift compiler errors and lints in this module:\n```rift\nmodule solution\n\nfn double_all(xs: List<I64>) -> List<I64> {\n  var out: List<I64> = []\n  var factor = 2\n  for x in xs {\n    out = list_push(out, x * factor)\n  }\n  out\n}\n```",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  print(if solution.double_all([1, 2, 3]) == [2, 4, 6] { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_bugfix_json_match",
        category="bugfix",
        prompt="Fix all Rift compiler errors so `extract_name(s: Text) -> Option<Text>` parses a JSON object and returns its `\"name\"` string field:\n```rift\nmodule solution\n\nfunction extract_name(s: Text) -> Option<Text> {\n  match json_parse(s) {\n    Ok(Object(m)) => {\n      match map_get(m, \"name\") {\n        Some(Text(name)) => return Some(name)\n        _ => return None\n      }\n    }\n    _ => return None\n  }\n}\n```",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.extract_name("{\\"name\\":\\"rift\\"}") { Some(v) => v == "rift" None => false }
  const ok2 = match solution.extract_name("{}") { None => true Some(_) => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_bugfix_effects",
        category="bugfix",
        prompt="Fix all Rift errors in this module so `greet_all(names: List<Text>) -> I64` prints `\"hi <name>\"` for each name and returns the count:\n```rift\nmodule solution\n\nfunction greet_all(names: List<Text>) -> I64 {\n  var c = 0\n  for n in names {\n    print(\"hi \" + n)\n    c = c + 1\n  }\n  return c\n}\n```",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const empty: List<Text> = []
  const n = solution.greet_all(empty)
  print(if n == 0 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_collatz_steps",
        category="arithmetic",
        prompt="Write a Rift module `solution` with `collatz_steps(n: I64) -> Option<I64>` returning `None` if `n <= 0`, otherwise `Some(steps to reach 1)`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.collatz_steps(1) { Some(v) => v == 0 None => false }
  const ok2 = match solution.collatz_steps(6) { Some(v) => v == 8 None => false }
  const ok3 = match solution.collatz_steps(0) { None => true Some(_) => false }
  print(if ok1 && ok2 && ok3 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_dot_list",
        category="lists",
        prompt="Write a Rift module `solution` with `dot_product(a: List<I64>, b: List<I64>) -> Result<I64, Text>` returning `Err` if lengths differ, otherwise `Ok(sum of a[i] * b[i])`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.dot_product([1, 2, 3], [4, 5, 6]) { Ok(v) => v == 32 Err(_) => false }
  const ok2 = match solution.dot_product([1], [1, 2]) { Err(_) => true Ok(_) => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_range_filter",
        category="lists",
        prompt="Write a Rift module `solution` with `fizzbuzz(n: I64) -> List<Text>` returning the FizzBuzz strings for `1..=n` (`[]` when `n <= 0`).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const fb15 = solution.fizzbuzz(15)
  const ok = solution.fizzbuzz(5) == ["1", "2", "Fizz", "4", "Buzz"] &&
    list_length<Text>(fb15) == 15 &&
    fb15[14] == "FizzBuzz" &&
    list_length<Text>(solution.fizzbuzz(0)) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_record_update",
        category="records",
        prompt="Write a Rift module `solution` defining `type Counter = record { label: Text, value: I64 }` and functions `new_counter(label: Text) -> Counter`, `inc(c: Counter, by: I64) -> Counter`, and `reset(c: Counter) -> Counter`.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const c0 = solution.new_counter("hits")
  const c1 = solution.inc(c0, 5)
  const c2 = solution.reset(c1)
  const ok = c0.value == 0 && c1.value == 5 && c1.label == "hits" && c2.value == 0 && c2.label == "hits"
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_hex_roundtrip",
        category="bytes",
        prompt="Write a Rift module `solution` with `normalize_hex(s: Text) -> Option<Text>` that parses `s` with `bytes_of_hex` and returns lowercase hex via `hex_of_bytes` (or `None` if invalid).",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const ok1 = match solution.normalize_hex("DEADBEEF") { Some(v) => v == "deadbeef" None => false }
  const ok2 = match solution.normalize_hex("xyz") { None => true Some(_) => false }
  print(if ok1 && ok2 { "PASS" } else { "FAIL" })
}
""",
    ),
    CodingTask(
        id="rl_unique_sorted",
        category="lists",
        prompt="Write a Rift module `solution` with `unique_sorted(xs: List<I64>) -> List<I64>` returning all distinct integers from `xs` in ascending sorted order.",
        harness="""module harness
import solution
function main() -> Unit effects { io } {
  const empty: List<I64> = []
  const ok = solution.unique_sorted([5, 1, 3, 1, 5, 2]) == [1, 2, 3, 5] &&
    list_length<I64>(solution.unique_sorted(empty)) == 0
  print(if ok { "PASS" } else { "FAIL" })
}
""",
    ),
]
