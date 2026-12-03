"""Live Rift compiler, static prover, and runtime verifier for rift-coder.

Used across dataset synthesis, held-out evaluation, GRPO/RLVR reward grading,
and interactive self-repair.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_RIFT_BIN = REPO_ROOT / "target" / "release" / "rift"

SYSTEM_PROMPT = """You are rift-coder, an expert Stack0 Rift programmer.
Write clean, idiomatic, warning-free Rift code.

Core Rift rules:
- Every file begins with `module <name>` at column 0.
- All top-level definitions (`type`, `function`, `extern`, `law`) start at column 0. No top-level `const` or `var` (use 0-arg functions for module constants).
- Local bindings use `const` (immutable) or `var` (only when reassigned). Variable and function names use `lower_snake_case`.
- Functions require explicit parameter and return types, and explicit `return` statements.
- Generic calls require explicit type arguments: `list_push<I64>(xs, x)`, `list_length<T>(xs)`, `list_set<T>(xs, i, v)`, `map_empty<Text, I64>()`, `map_get<Text, I64>(m, k)`, `map_set<Text, I64>(m, k, v)`, `channel<I64>(4)`, `send<I64>(ch, 1)`, `receive<I64>(ch)`, `wait<T>(task)`.
- `Text` cannot be indexed with `s[i]`; use `text_chars(s)`, `text_slice(s, start, end)`, and `text_length(s)`.
- `List<T>` is indexed with `xs[i]` (there is no `list_get`, `list_of`, `list_enumerate`, or `list_zip`). Create an empty typed list with `var out: List<I64> = []` and grow it with `out = list_push<I64>(out, v)`. Always assign immutable collection updates back: `m = map_set<K, V>(m, k, v)`.
- Rift has no tuples, no `0..n` range syntax, and no `=>` arrow lambdas: use records instead of tuples, `var i = 0` + `while i < n` for indexed loops, `fn(x: I64) -> Bool { return ... }` for anonymous functions, and `int_min`/`int_max`/`int_abs` for integers.
- Local names cannot shadow an existing parameter or local in the same function (`NAM006`); pick distinct binding names in `match` arms. Nominal types unwrap with `.value` (never `.0`).
- Common builtins: `int_of_text`, `text_of_int`, `array_len`, `map_get_or`, `map_has`, `map_keys`. Use `?` only on `Option` inside an `Option`-returning function and on `Result` inside a `Result`-returning function (otherwise use `match`).
- Never redefine prelude `array_*` functions (`array_max`, `array_dot`, `array_norm`, `array_scale`, `array_add`, `array_exp`, `array_sum`, `array_shape`, `array_at2`, `array_len`) — call them directly.
- For proved modules, place `proved` on its own line right after `module <name>` (not `proved function`).
- Side effects must be declared after the return type: `effects { io }`, `effects { fs }`, `effects { clock }`, `effects { random }`, `effects { net }`, `effects { env }`, `effects { process }`, `effects { ffi }`.
- Pattern matching on non-prelude/Json unions qualifies variants with the type name: `Json.Int(n)`, `Json.Text(s)`, `Json.Object(m)`, `Shape.Circle(r)`. Prelude `Option`/`Result` use `Some(x)`, `None`, `Ok(x)`, `Err(e)`.
- Use `example <expr>` before `{` in function signatures for inline unit tests (no `== true` on Bool expressions).
- Output ONLY the complete Rift module inside a ```rift code block unless asked for an explanation."""


@dataclass
class VerifyResult:
    extracted_code: str
    has_module: bool
    check_ok: bool
    num_errors: int
    num_lints: int
    examples_failed: int
    stops_proved: int
    stops_open: int
    stops_fail: int
    run_ok: Optional[bool]
    run_stdout: str
    diagnostics_text: str
    reward: float


_FENCE_RE = re.compile(r"```(?:rift)?\s*\n(.*?)```", re.DOTALL | re.IGNORECASE)


def extract_rift_code(response: str) -> str:
    """Extracts the primary Rift module from a model response."""
    blocks = _FENCE_RE.findall(response)
    if blocks:
        # Prefer the first block containing `module `, otherwise the longest block
        for b in blocks:
            if re.search(r"^\s*module\s+[a-z_][a-z0-9_]*", b, re.MULTILINE):
                return b.strip() + "\n"
        return max(blocks, key=len).strip() + "\n"
    # Fallback: if the model emitted raw Rift without fences
    m = re.search(r"^module\s+[a-z_][a-z0-9_]*", response, re.MULTILINE)
    if m:
        return response[m.start() :].strip() + "\n"
    return response.strip() + ("\n" if response.strip() else "")


def _parse_check_json(stdout: str, stderr: str) -> tuple[int, int, int, int, int, int, str]:
    """Parses `rift check --json` output into counts + compact diagnostic summary."""
    raw = stdout.strip()
    if not raw:
        return (1, 0, 0, 0, 0, 0, stderr.strip() or "empty check output")
    try:
        data = json.loads(raw)
    except json.JSONDecodeError:
        return (1, 0, 0, 0, 0, 0, (stderr or stdout).strip()[:800])

    diags = data.get("diagnostics", [])
    errors = []
    lints = []
    examples_failed = 0
    for d in diags:
        code = str(d.get("code", ""))
        sev = str(d.get("severity", ""))
        msg = str(d.get("message", ""))
        file_ = d.get("file", "")
        line = d.get("line", 0)
        col = d.get("column", 0)
        entry = f"{Path(file_).name}:{line}:{col}: {code}: {msg}"
        if code.startswith("LNT") or sev == "lint":
            lints.append(entry)
        elif code.startswith("EXA"):
            examples_failed += 1
            errors.append(entry)
        else:
            errors.append(entry)

    stops = data.get("stops") or {}
    if isinstance(stops, dict):
        proved = int(stops.get("proved", 0))
        opened = int(stops.get("open", 0))
        failed = int(stops.get("fail", 0))
    else:
        proved = opened = failed = 0

    diag_lines = (errors + lints)[:12]
    return (
        len(errors),
        len(lints),
        examples_failed,
        proved,
        opened,
        failed,
        "\n".join(diag_lines),
    )


def verify_rift(
    response_or_code: str,
    *,
    module_name: str = "solution",
    harness_code: Optional[str] = None,
    expected_stdout: Optional[str] = "PASS",
    rift_bin: Path = DEFAULT_RIFT_BIN,
    max_steps: int = 500_000,
    timeout_s: float = 8.0,
    already_extracted: bool = False,
) -> VerifyResult:
    """Verifies generated Rift code with `rift check --json` and optional harness `rift run`."""
    code = response_or_code if already_extracted else extract_rift_code(response_or_code)
    has_module = bool(re.match(r"^\s*module\s+[a-z_][a-z0-9_]*", code))
    if not code.strip():
        return VerifyResult(
            extracted_code="",
            has_module=False,
            check_ok=False,
            num_errors=1,
            num_lints=0,
            examples_failed=0,
            stops_proved=0,
            stops_open=0,
            stops_fail=0,
            run_ok=False if harness_code else None,
            run_stdout="",
            diagnostics_text="empty output",
            reward=0.0,
        )

    # Normalize module header if the model used a different module name than expected by harness
    if harness_code and has_module:
        code = re.sub(
            r"^\s*module\s+[a-z_][a-z0-9_]*",
            f"module {module_name}",
            code,
            count=1,
        )

    with tempfile.TemporaryDirectory(prefix="rift-verify-") as td:
        tdir = Path(td)
        sol_path = tdir / f"{module_name}.rift"
        sol_path.write_text(code, encoding="utf-8")
        if harness_code:
            (tdir / "harness.rift").write_text(harness_code, encoding="utf-8")

        try:
            chk = subprocess.run(
                [str(rift_bin), "check", "--json", str(tdir)],
                capture_output=True,
                text=True,
                timeout=timeout_s,
            )
        except subprocess.TimeoutExpired:
            return VerifyResult(
                extracted_code=code,
                has_module=has_module,
                check_ok=False,
                num_errors=1,
                num_lints=0,
                examples_failed=0,
                stops_proved=0,
                stops_open=0,
                stops_fail=0,
                run_ok=False if harness_code else None,
                run_stdout="",
                diagnostics_text="rift check timed out",
                reward=0.05 if has_module else 0.0,
            )

        num_err, num_lint, ex_fail, proved, opened, sfail, diag_text = _parse_check_json(
            chk.stdout, chk.stderr
        )
        check_ok = chk.returncode == 0 and num_err == 0 and ex_fail == 0

        run_ok: Optional[bool] = None
        run_stdout = ""
        if harness_code is not None:
            if check_ok:
                try:
                    run = subprocess.run(
                        [
                            str(rift_bin),
                            "run",
                            "--max-steps",
                            str(max_steps),
                            "--entry",
                            "harness.main",
                            str(tdir),
                        ],
                        capture_output=True,
                        text=True,
                        timeout=timeout_s,
                    )
                    run_stdout = run.stdout.strip()
                    if run.returncode == 0:
                        if expected_stdout is None:
                            run_ok = True
                        else:
                            run_ok = run_stdout == expected_stdout.strip()
                    else:
                        run_ok = False
                        err_tail = (run.stderr or run.stdout).strip()[:400]
                        diag_text = (diag_text + "\n" + err_tail).strip()
                except subprocess.TimeoutExpired:
                    run_ok = False
                    diag_text = (diag_text + "\nrift run timed out").strip()
            else:
                run_ok = False

    # Compute pure staged verifiable reward in [0.0, 1.0].
    # Intentionally gives 0.0 on any failed `rift check` (no error-count shaping) so RLVR
    # cannot reward-hack early parser aborts (`SYN001`, which always report num_errors == 1).
    reward = 0.0
    if check_ok:
        reward = 0.40  # clean syntax, types, names, effects, and inline examples
        if num_lint == 0:
            reward += 0.10  # 0.50 total for zero lints
        if harness_code is None:
            # No external harness: scale remaining 0.40 on clean check
            reward += 0.40
        elif run_ok:
            reward += 0.40  # 0.90 total for passing functional tests
        if sfail == 0 and (proved > 0 or opened == 0):
            reward += 0.10  # 1.00 total with clean static prover

    return VerifyResult(
        extracted_code=code,
        has_module=has_module,
        check_ok=check_ok,
        num_errors=num_err,
        num_lints=num_lint,
        examples_failed=ex_fail,
        stops_proved=proved,
        stops_open=opened,
        stops_fail=sfail,
        run_ok=run_ok,
        run_stdout=run_stdout,
        diagnostics_text=diag_text,
        reward=round(reward, 4),
    )


def format_rift(code: str, rift_bin: Path = DEFAULT_RIFT_BIN) -> str:
    """Formats valid Rift source using `rift fmt`."""
    with tempfile.TemporaryDirectory(prefix="rift-fmt-") as td:
        p = Path(td) / "mod.rift"
        p.write_text(code, encoding="utf-8")
        res = subprocess.run(
            [str(rift_bin), "fmt", str(p)],
            capture_output=True,
            text=True,
            timeout=5.0,
        )
        if res.returncode == 0:
            return p.read_text(encoding="utf-8")
    return code
