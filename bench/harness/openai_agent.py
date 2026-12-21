#!/usr/bin/env python3
"""Zero-dependency OpenAI-compatible coding agent for Rift Phase 4 benchmarks.

Works with local Ollama (http://127.0.0.1:11434/v1), vLLM, OpenRouter, Together,
Fireworks, Groq, or OpenAI. Emits the same stream-json JSONL event format that
`bench/harness/harness.rift` and `bench/analysis/analysis.rift` expect.

Supports both:
  1. Standard 6-tool CLI mode (apples-to-apples across Rift and TypeScript)
  2. Rift MCP mode (--rift-mcp), speaking JSON-RPC 2.0 to `rift mcp <work>`
"""

import argparse
import http.client
import json
import os
import pathlib
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request


SHELL_META = ("&&", "||", ";", "|", "`", "$(", ">", "<", "\n", "\r")


def emit(event: dict) -> None:
    sys.stdout.write(json.dumps(event, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def safe_path(root: pathlib.Path, rel: str) -> pathlib.Path:
    if not rel or rel.startswith("/") or "\\" in rel or "\x00" in rel:
        raise ValueError(f"path `{rel}` must stay relative inside the workspace")
    cleaned = rel
    while cleaned.startswith("./"):
        cleaned = cleaned[2:]
    if not cleaned or cleaned == ".":
        raise ValueError(f"path `{rel}` must name a file inside the workspace")
    cur = root
    for part in cleaned.split("/"):
        if part in ("", ".", ".."):
            raise ValueError(f"path `{rel}` escapes workspace")
        cur = cur / part
        if cur.is_symlink():
            raise ValueError(f"path `{rel}` traverses a symlink")
    resolved = cur.resolve()
    root_resolved = root.resolve()
    if resolved != root_resolved and root_resolved not in resolved.parents:
        raise ValueError(f"path `{rel}` resolves outside workspace")
    return cur


def safe_path_or_dot(root: pathlib.Path, rel: str) -> pathlib.Path:
    if rel in (".", "./"):
        return root.resolve()
    return safe_path(root, rel)


def detect_node_permission_flag(node_exe: str | None, env: dict) -> str | None:
    if not node_exe:
        return None
    for flag in ("--permission", "--experimental-permission"):
        try:
            proc = subprocess.run(
                [node_exe, flag, "--version"],
                env=env,
                capture_output=True,
                text=True,
                timeout=5,
            )
            if proc.returncode == 0:
                return flag
        except (OSError, subprocess.TimeoutExpired):
            return None
    return None


def sanitize_path_env(
    raw_path: str, rift_abs: pathlib.Path | None, priv_bin: str | None, *, strip_rift_dir: bool = True
) -> str:
    entries = []
    if priv_bin:
        entries.append(priv_bin)
    rift_parent = rift_abs.parent if (strip_rift_dir and rift_abs is not None) else None
    for part in raw_path.split(os.pathsep):
        if not part or not os.path.isabs(part):
            continue
        norm = part.replace("\\", "/")
        if "/target/release" in norm or "/target/debug" in norm or norm.endswith(
            ("target/release", "target/debug")
        ):
            continue
        try:
            if rift_parent is not None and pathlib.Path(part).resolve() == rift_parent:
                continue
        except OSError:
            pass
        entries.append(part)
    return os.pathsep.join(entries)


def _strip_jsonc_trailing_commas(text: str) -> str:
    out: list[str] = []
    i = 0
    n = len(text)
    in_str = False
    while i < n:
        ch = text[i]
        if in_str:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(text[i + 1])
                i += 2
                continue
            if ch == '"':
                in_str = False
            i += 1
            continue
        if ch == '"':
            in_str = True
            out.append(ch)
            i += 1
            continue
        if ch == ",":
            j = i + 1
            while j < n and text[j] in (" ", "\t", "\r", "\n"):
                j += 1
            if j < n and text[j] in ("]", "}"):
                i += 1
                continue
        out.append(ch)
        i += 1
    return "".join(out)


def _strip_jsonc_comments(text: str) -> str:
    out: list[str] = []
    i = 0
    n = len(text)
    in_str = False
    while i < n:
        ch = text[i]
        if in_str:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(text[i + 1])
                i += 2
                continue
            if ch == '"':
                in_str = False
            i += 1
            continue
        if ch == '"':
            in_str = True
            out.append(ch)
            i += 1
            continue
        if ch == "/" and i + 1 < n and text[i + 1] == "/":
            i += 2
            while i < n and text[i] not in ("\n", "\r"):
                i += 1
            continue
        if ch == "/" and i + 1 < n and text[i + 1] == "*":
            i += 2
            while i + 1 < n and not (text[i] == "*" and text[i + 1] == "/"):
                i += 1
            i = min(n, i + 2)
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _validate_tsconfig_confined(work: pathlib.Path, project_target: pathlib.Path) -> str | None:
    cfg_path = project_target / "tsconfig.json" if project_target.is_dir() else project_target
    if not cfg_path.exists():
        return None
    if cfg_path.is_symlink():
        return "error: `tsconfig.json` must not be a symlink"
    try:
        raw = cfg_path.read_text(encoding="utf-8")
        data = json.loads(_strip_jsonc_trailing_commas(_strip_jsonc_comments(raw)))
    except (OSError, json.JSONDecodeError) as exc:
        return f"error: invalid tsconfig `{cfg_path.name}`: {exc}"
    if not isinstance(data, dict):
        return "error: tsconfig root must be a JSON object"

    def check_rel(val: str, field: str) -> str | None:
        if not isinstance(val, str):
            return f"error: tsconfig `{field}` must be a string"
        cleaned = val.replace("\\", "/")
        if cleaned.startswith("/") or (len(cleaned) >= 2 and cleaned[1] == ":"):
            return f"error: tsconfig `{field}` path `{val}` escapes workspace"
        for seg in cleaned.split("/"):
            if seg == "..":
                return f"error: tsconfig `{field}` path `{val}` escapes workspace"
        return None

    if "extends" in data:
        return "error: tsconfig `extends` is not allowed in benchmark sandbox"
    if "references" in data:
        return "error: tsconfig `references` is not allowed in benchmark sandbox"
    for key in ("files", "include", "exclude"):
        vals = data.get(key)
        if isinstance(vals, list):
            for item in vals:
                err = check_rel(item, key)
                if err:
                    return err
    opts = data.get("compilerOptions")
    if isinstance(opts, dict):
        for key in (
            "outDir",
            "outFile",
            "declarationDir",
            "tsBuildInfoFile",
            "rootDir",
            "baseUrl",
            "mapRoot",
            "sourceRoot",
        ):
            if key in opts and opts[key] is not None:
                err = check_rel(opts[key], f"compilerOptions.{key}")
                if err:
                    return err
        for key in ("rootDirs", "typeRoots"):
            vals = opts.get(key)
            if isinstance(vals, list):
                for item in vals:
                    err = check_rel(item, f"compilerOptions.{key}")
                    if err:
                        return err
        paths_map = opts.get("paths")
        if isinstance(paths_map, dict):
            for targets in paths_map.values():
                if isinstance(targets, list):
                    for item in targets:
                        err = check_rel(item, "compilerOptions.paths")
                        if err:
                            return err
    return None


_RIFT_ALLOWED_SUBCOMMANDS = frozenset(
    {"check", "run", "verify", "fix", "stops", "trace", "fmt", "guide", "version"}
)
_RIFT_FORBIDDEN_FLAGS = frozenset(
    {
        "--fs-root",
        "--net-allow",
        "--net-deny-private",
        "--deny-listen",
        "--env-allow",
        "--deny-effect",
        "--sandbox-json",
        "--timeout-ms",
    }
)
_RIFT_PATH_VALUE_FLAGS = frozenset({"--record", "--replay"})
_RIFT_NONPATH_VALUE_FLAGS = frozenset(
    {
        "-e",
        "--eval",
        "--section",
        "--entry",
        "--max-steps",
        "--tasks",
        "--native",
        "--fn",
        "--kind",
        "--format",
        "--limit",
        "--threads",
        "--task",
        "--channel",
        "--effect",
        "--from",
        "--to",
        "--grep",
        "--around",
        "--context",
        "--value-bytes",
    }
)
_NODE_SAFE_FLAGS = frozenset(
    {"--experimental-strip-types", "--no-warnings", "--test", "--enable-source-maps"}
)
_TSC_FORBIDDEN_FLAGS = frozenset(
    {
        "-b",
        "--build",
        "-w",
        "--watch",
        "--init",
        "--generateTrace",
        "--outDir",
        "--outFile",
        "--declaration",
        "-d",
        "--declarationMap",
        "--emitDeclarationOnly",
        "--declarationDir",
        "--incremental",
        "-i",
        "--composite",
        "--tsBuildInfoFile",
        "--rootDir",
        "--baseUrl",
        "--typeRoots",
        "--mapRoot",
        "--sourceRoot",
    }
)
_MYPY_FORBIDDEN_FLAGS = frozenset(
    {
        "--config-file",
        "--custom-typeshed-dir",
        "--python-executable",
        "--cache-dir",
        "--sqlite-cache",
        "--any-exprs-report",
        "--cobertura-xml-report",
        "--html-report",
        "--junit-xml",
        "--linecount-report",
        "--linecoverage-report",
        "--lineprecision-report",
        "--txt-report",
        "--xslt-html-report",
        "--xslt-txt-report",
        "--xml-report",
        "-c",
        "--command",
        "-m",
        "--module",
        "-p",
        "--package",
        "--shadow-file",
        "--junit-format",
    }
)
_PYTHON_SAFE_FLAGS = frozenset({"-u", "-B"})
_TSC_VALUE_FLAGS = frozenset(
    {
        "--target",
        "-t",
        "--module",
        "-m",
        "--moduleResolution",
        "--lib",
        "--types",
        "--jsx",
    }
)


def prepare_command(
    argv: list[str],
    work: pathlib.Path,
    allowed_bins: set,
    node_perm_flag: str | None,
    resolved_bins: dict[str, str] | None = None,
) -> tuple[list[str] | None, str | None]:
    prog = argv[0]
    if prog not in allowed_bins:
        if prog.startswith("rift_"):
            return None, (
                f"error: `{prog}` is an MCP tool, not a shell command — "
                f"invoke the `{prog}` tool directly instead of `run_command`."
            )
        allowed_list = ", ".join(sorted(allowed_bins))
        return None, (
            f"error: command `{prog}` is not allowed (allowed: {allowed_list}); "
            "use `read_file`/`grep_files`/`list_files` instead of shell utilities"
        )

    if resolved_bins is not None:
        exe = resolved_bins.get(prog)
        if not exe or not os.path.isabs(exe):
            return None, f"error: trusted executable for `{prog}` was not found on PATH"
    else:
        exe = prog
    work_resolved = str(work.resolve())

    if prog == "node":
        if not node_perm_flag:
            return None, (
                "error: `node` does not support `--permission`; refusing unsandboxed execution"
            )
        safe_flags: list[str] = []
        idx = 1
        while idx < len(argv):
            tok = argv[idx]
            if tok == "--":
                idx += 1
                break
            if tok.startswith("-"):
                if tok in _NODE_SAFE_FLAGS or tok.startswith("--disable-warning="):
                    safe_flags.append(tok)
                    idx += 1
                    continue
                return None, f"error: flag `{tok}` is not allowed for `node`"
            break
        if idx >= len(argv):
            return None, "error: `node` requires a workspace script file"
        script_arg = argv[idx]
        try:
            safe_path(work, script_arg)
        except ValueError as exc:
            return None, f"error: {exc}"
        prog_args = argv[idx + 1 :]
        return [
            exe,
            node_perm_flag,
            f"--allow-fs-read={work_resolved}",
            f"--allow-fs-write={work_resolved}",
            *safe_flags,
            "--",
            script_arg,
            *prog_args,
        ], None

    if prog == "tsc":
        for raw_tok in argv[1:]:
            if raw_tok.startswith("@"):
                return None, "error: response files (`@...`) are not allowed for `tsc`"
            raw_flag = raw_tok.split("=", 1)[0]
            if raw_flag in _TSC_FORBIDDEN_FLAGS:
                return None, f"error: flag `{raw_flag}` is not allowed for `tsc`"
        project_target = work.resolve()
        has_no_emit = False
        idx = 1
        while idx < len(argv):
            tok = argv[idx]
            if tok == "--noEmit":
                has_no_emit = True
                idx += 1
                continue
            if tok in ("-p", "--project"):
                if idx + 1 >= len(argv):
                    return None, f"error: `{tok}` needs a workspace path"
                try:
                    project_target = safe_path_or_dot(work, argv[idx + 1])
                except ValueError as exc:
                    return None, f"error: {exc}"
                idx += 2
                continue
            if tok.startswith("--project="):
                try:
                    project_target = safe_path_or_dot(work, tok.split("=", 1)[1])
                except ValueError as exc:
                    return None, f"error: {exc}"
                idx += 1
                continue
            if tok == "--pretty":
                if idx + 1 < len(argv) and argv[idx + 1] in ("true", "false"):
                    idx += 2
                else:
                    idx += 1
                continue
            if tok in _TSC_VALUE_FLAGS:
                if idx + 1 >= len(argv):
                    return None, f"error: `{tok}` needs a value"
                idx += 2
                continue
            if tok.startswith("-"):
                idx += 1
                continue
            try:
                safe_path_or_dot(work, tok)
            except ValueError as exc:
                return None, f"error: {exc}"
            idx += 1
        cfg_err = _validate_tsconfig_confined(work, project_target)
        if cfg_err is not None:
            return None, cfg_err
        out_argv = [exe, *argv[1:]]
        if not has_no_emit:
            out_argv.append("--noEmit")
        return out_argv, None

    if prog == "mypy":
        for raw_tok in argv[1:]:
            if raw_tok.startswith("@"):
                return None, "error: response files (`@...`) are not allowed for `mypy`"
            raw_flag = raw_tok.split("=", 1)[0]
            if raw_flag in _MYPY_FORBIDDEN_FLAGS:
                return None, f"error: flag `{raw_flag}` is not allowed for `mypy`"
        has_strict = False
        has_no_inc = False
        idx = 1
        while idx < len(argv):
            tok = argv[idx]
            if tok == "--strict":
                has_strict = True
                idx += 1
                continue
            if tok == "--no-incremental":
                has_no_inc = True
                idx += 1
                continue
            if tok.startswith("-"):
                idx += 1
                continue
            try:
                safe_path_or_dot(work, tok)
            except ValueError as exc:
                return None, f"error: {exc}"
            idx += 1
        out_argv = [exe, *argv[1:]]
        if not has_strict:
            out_argv.append("--strict")
        if not has_no_inc:
            out_argv.append("--no-incremental")
        return out_argv, None

    if prog == "python3":
        safe_flags = []
        idx = 1
        while idx < len(argv):
            tok = argv[idx]
            if tok == "--":
                idx += 1
                break
            if tok.startswith("-"):
                if tok in _PYTHON_SAFE_FLAGS:
                    safe_flags.append(tok)
                    idx += 1
                    continue
                return None, f"error: flag `{tok}` is not allowed for `python3`"
            break
        if idx >= len(argv):
            return None, "error: `python3` requires a workspace script file"
        script_arg = argv[idx]
        try:
            safe_path(work, script_arg)
        except ValueError as exc:
            return None, f"error: {exc}"
        prog_args = argv[idx + 1 :]
        return [exe, "-s", "-E", *safe_flags, script_arg, *prog_args], None

    if prog == "rift":
        if len(argv) < 2 or argv[1] not in _RIFT_ALLOWED_SUBCOMMANDS:
            allowed_subs = ", ".join(sorted(_RIFT_ALLOWED_SUBCOMMANDS))
            return None, f"error: `rift` subcommand not allowed (allowed: {allowed_subs})"
        sub = argv[1]
        idx = 2
        while idx < len(argv):
            tok = argv[idx]
            if tok == "--":
                break
            flag_name = tok.split("=", 1)[0]
            if flag_name in _RIFT_FORBIDDEN_FLAGS:
                return None, f"error: flag `{flag_name}` is managed by the benchmark sandbox"
            if tok in _RIFT_PATH_VALUE_FLAGS:
                if idx + 1 >= len(argv):
                    return None, f"error: `{tok}` needs a workspace path"
                try:
                    safe_path(work, argv[idx + 1])
                except ValueError as exc:
                    return None, f"error: {exc}"
                idx += 2
                continue
            if flag_name in _RIFT_PATH_VALUE_FLAGS and "=" in tok:
                try:
                    safe_path(work, tok.split("=", 1)[1])
                except ValueError as exc:
                    return None, f"error: {exc}"
                idx += 1
                continue
            if tok in _RIFT_NONPATH_VALUE_FLAGS:
                idx += 2
                continue
            if tok.startswith("-"):
                idx += 1
                continue
            try:
                safe_path_or_dot(work, tok)
            except ValueError as exc:
                return None, f"error: {exc}"
            idx += 1
        if sub == "run":
            sandbox_flags = [
                "--fs-root",
                work_resolved,
                "--net-allow",
                "127.0.0.1,localhost,::1",
                "--deny-effect",
                "process,ffi",
            ]
            return [exe, "run", *sandbox_flags, *argv[2:]], None
        return [exe, *argv[1:]], None

    return [exe, *argv[1:]], None


class McpClient:
    """Minimal stdio JSON-RPC 2.0 client for `rift mcp` or `ts_mcp.py`."""

    def __init__(
        self,
        cmd: list[str],
        work: pathlib.Path,
        env: dict,
        label: str = "mcp",
        rift_bin: str | None = None,
    ):
        self._id = 0
        self.cmd = cmd
        self.label = label
        self.rift_bin = rift_bin
        self.work = work
        self.env = dict(env)
        # Keep Unix domain socket paths well under macOS's 104-byte sun_path limit.
        if len(self.env.get("TMPDIR", "")) > 40 and not self.env.get("XDG_RUNTIME_DIR"):
            self.env["XDG_RUNTIME_DIR"] = "/tmp"
        self.proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=str(work),
            env=self.env,
            text=True,
            bufsize=1,
        )
        self.request(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "rift-bench-openai", "version": "0.1"},
            },
        )
        self.notify("notifications/initialized", {})
        listed = self.request("tools/list", {})
        self.tools = listed.get("tools", [])

    def notify(self, method: str, params: dict) -> None:
        msg = {"jsonrpc": "2.0", "method": method, "params": params}
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def request(self, method: str, params: dict) -> dict:
        self._id += 1
        req_id = self._id
        msg = {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()
        while True:
            line = self.proc.stdout.readline()
            if not line:
                err = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"{self.label} closed unexpectedly: {err[:400]}")
            line = line.strip()
            if not line:
                continue
            resp = json.loads(line)
            if resp.get("id") != req_id:
                continue
            if "error" in resp:
                raise RuntimeError(str(resp["error"]))
            return resp.get("result", {})

    def call_tool(self, name: str, arguments: dict) -> str:
        res = self.request("tools/call", {"name": name, "arguments": arguments})
        parts = []
        for item in res.get("content", []):
            if item.get("type") == "text":
                parts.append(item.get("text", ""))
        return "\n".join(parts) if parts else json.dumps(res)

    def close(self) -> None:
        try:
            if self.proc.stdin:
                self.proc.stdin.close()
            self.proc.wait(timeout=5)
        except Exception:
            try:
                self.proc.kill()
            except Exception:
                pass
        if self.rift_bin:
            try:
                subprocess.run(
                    [self.rift_bin, "daemon", "--stop", str(self.work)],
                    env=self.env,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    timeout=5,
                )
            except Exception:
                pass


def base_tools() -> list:
    return [
        {
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "List files inside the workspace (relative paths).",
                "parameters": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": False,
                },
            },
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a UTF-8 file inside the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Relative file path."}
                    },
                    "required": ["path"],
                    "additionalProperties": False,
                },
            },
        },
        {
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Replace exact text `target` with `replacement` in a workspace file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "target": {"type": "string"},
                        "replacement": {"type": "string"},
                    },
                    "required": ["path", "target", "replacement"],
                    "additionalProperties": False,
                },
            },
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Write full content to a workspace file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "content": {"type": "string"},
                    },
                    "required": ["path", "content"],
                    "additionalProperties": False,
                },
            },
        },
        {
            "type": "function",
            "function": {
                "name": "grep_files",
                "description": "Search workspace files for a plain substring.",
                "parameters": {
                    "type": "object",
                    "properties": {"query": {"type": "string"}},
                    "required": ["query"],
                    "additionalProperties": False,
                },
            },
        },
        {
            "type": "function",
            "function": {
                "name": "run_command",
                "description": (
                    "Run one allowed language tool command (e.g. `rift check .`, "
                    "`rift run . --entry main.main`, `rift run . --replay failing.trace`, "
                    "or `tsc -p .`). Do not use shell operators or grep here—use `grep_files` "
                    "to search files, and pass `stdin_file` instead of `< file`."
                ),
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {"type": "string"},
                        "stdin_file": {
                            "type": "string",
                            "description": "Optional relative workspace file to feed to stdin.",
                        },
                    },
                    "required": ["command"],
                    "additionalProperties": False,
                },
            },
        },
    ]


def execute_base_tool(
    name: str,
    args: dict,
    work: pathlib.Path,
    allowed_bins: set,
    env: dict,
    deadline: float,
    node_perm_flag: str | None = None,
    resolved_bins: dict[str, str] | None = None,
) -> str:
    if name == "list_files":
        files = []
        for dirpath, dirnames, filenames in os.walk(work, followlinks=False):
            dirnames[:] = sorted(
                d
                for d in dirnames
                if not d.startswith(".") and not os.path.islink(os.path.join(dirpath, d))
            )
            for fn in sorted(filenames):
                if fn.startswith("."):
                    continue
                fp = pathlib.Path(dirpath, fn)
                if fp.is_symlink():
                    continue
                rel = fp.relative_to(work).as_posix()
                files.append(rel)
        return "\n".join(files)

    if name == "read_file":
        p = safe_path(work, args["path"])
        text = p.read_text(encoding="utf-8", errors="replace")
        if len(text) > 120_000:
            text = text[:120_000] + "\n... [truncated]"
        return text

    if name == "edit_file":
        p = safe_path(work, args["path"])
        text = p.read_text(encoding="utf-8")
        target = args["target"]
        if target not in text:
            return f"error: target text not found in {args['path']}"
        updated = text.replace(target, args["replacement"], 1)
        p.write_text(updated, encoding="utf-8")
        return f"edited {args['path']}"

    if name == "write_file":
        p = safe_path(work, args["path"])
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(args["content"], encoding="utf-8")
        return f"wrote {args['path']}"

    if name == "grep_files":
        query = args["query"]
        hits = []
        for dirpath, dirnames, filenames in os.walk(work, followlinks=False):
            dirnames[:] = sorted(
                d
                for d in dirnames
                if not d.startswith(".") and not os.path.islink(os.path.join(dirpath, d))
            )
            for fn in sorted(filenames):
                if fn.startswith("."):
                    continue
                fp = pathlib.Path(dirpath, fn)
                if fp.is_symlink():
                    continue
                rel = fp.relative_to(work).as_posix()
                try:
                    checked = safe_path(work, rel)
                    for idx, line in enumerate(
                        checked.read_text(encoding="utf-8", errors="replace").splitlines(), 1
                    ):
                        if query in line:
                            hits.append(f"{rel}:{idx}: {line[:200]}")
                            if len(hits) >= 100:
                                return "\n".join(hits)
                except (OSError, ValueError):
                    pass
        return "\n".join(hits) if hits else "(no matches)"

    if name == "run_command":
        cmd_str = args["command"].strip()
        if any(m in cmd_str for m in SHELL_META):
            return (
                "error: shell chaining, pipes, and redirections are not allowed; "
                "run one command at a time, use `grep_files` to search files, and "
                "pass `stdin_file` to feed a file on stdin"
            )
        try:
            argv = shlex.split(cmd_str)
        except ValueError as exc:
            return f"error: invalid command syntax: {exc}"
        if not argv:
            return "error: empty command"
        prepared, err = prepare_command(
            argv, work, allowed_bins, node_perm_flag, resolved_bins=resolved_bins
        )
        if err is not None or prepared is None:
            return err or "error: command rejected"
        stdin_text = None
        if args.get("stdin_file"):
            stdin_text = safe_path(work, args["stdin_file"]).read_text(
                encoding="utf-8", errors="replace"
            )
        remaining = max(1.0, min(60.0, deadline - time.monotonic()))
        try:
            proc = subprocess.run(
                prepared,
                cwd=str(work.resolve()),
                env=env,
                input=stdin_text,
                capture_output=True,
                text=True,
                timeout=remaining,
            )
            out = (proc.stdout or "") + (
                ("\n[stderr]\n" + proc.stderr) if proc.stderr else ""
            )
            if len(out) > 24_000:
                out = out[:24_000] + "\n... [truncated]"
            return f"[exit {proc.returncode}]\n{out}"
        except subprocess.TimeoutExpired:
            return "error: command timed out"

    return f"error: unknown tool `{name}`"


def chat_completion(
    api_base: str,
    api_key: str,
    model: str,
    messages: list,
    tools: list,
    timeout_s: float,
    num_ctx: int,
    think: str,
    temperature: float = 0.2,
) -> dict:
    base = api_base.rstrip("/")
    # Native Ollama `/api` endpoint honors `options.num_ctx` (whereas Ollama's
    # `/v1/chat/completions` silently ignores `num_ctx` and defaults to 4096/8192).
    if base.endswith("/api"):
        url = base + "/chat"
        ollama_msgs = []
        for m in messages:
            msg = {"role": m["role"], "content": m.get("content") or ""}
            if m.get("thinking"):
                msg["thinking"] = m["thinking"]
            if m.get("tool_calls"):
                tc_out = []
                for tc in m["tool_calls"]:
                    fn = tc.get("function") or {}
                    raw_a = fn.get("arguments")
                    parsed_a = (
                        json.loads(raw_a)
                        if isinstance(raw_a, str)
                        else (raw_a or {})
                    )
                    tc_out.append(
                        {"function": {"name": fn.get("name", ""), "arguments": parsed_a}}
                    )
                msg["tool_calls"] = tc_out
            if m["role"] == "tool" and m.get("name"):
                msg["tool_name"] = m["name"]
            ollama_msgs.append(msg)
        payload = {
            "model": model,
            "messages": ollama_msgs,
            "tools": tools,
            "stream": False,
            "options": {"temperature": temperature, "num_ctx": num_ctx, "num_predict": 12288},
        }
        if think == "false" or think == "off":
            payload["think"] = False
        elif think in ("low", "medium", "high"):
            payload["think"] = think
        elif think == "true":
            payload["think"] = True
        req = urllib.request.Request(
            url,
            data=json.dumps(payload).encode("utf-8"),
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=max(0.5, timeout_s)) as resp:
            raw = json.loads(resp.read().decode("utf-8"))
        m = raw.get("message") or {}
        norm_tcs = []
        for idx, tc in enumerate(m.get("tool_calls") or []):
            fn = tc.get("function") or {}
            a = fn.get("arguments")
            a_str = a if isinstance(a, str) else json.dumps(a or {})
            norm_tcs.append(
                {
                    "id": f"call_{idx}",
                    "type": "function",
                    "function": {"name": fn.get("name", ""), "arguments": a_str},
                }
            )
        norm_msg = {"role": "assistant", "content": m.get("content") or None}
        if m.get("thinking"):
            norm_msg["thinking"] = m["thinking"]
        if norm_tcs:
            norm_msg["tool_calls"] = norm_tcs
        cached = int(raw.get("prompt_eval_cached_count") or 0)
        prompt_eval = int(raw.get("prompt_eval_count") or 0)
        return {
            "id": f"ollama-{raw.get('created_at', '')}",
            "choices": [
                {
                    "message": norm_msg,
                    "finish_reason": raw.get("done_reason") or "stop",
                }
            ],
            "usage": {
                "prompt_tokens": max(prompt_eval, cached),
                "prompt_tokens_details": {"cached_tokens": cached},
                "completion_tokens": int(raw.get("eval_count") or 0),
            },
        }

    url = base + "/chat/completions"
    payload = {
        "model": model,
        "messages": messages,
        "tools": tools,
        "tool_choice": "auto",
    }
    lower = model.lower()
    if not any(lower.startswith(p) for p in ("gpt-5", "o1", "o3", "o4")):
        payload["temperature"] = max(0.0, round(temperature - 0.2, 2))
    data = json.dumps(payload).encode("utf-8")
    headers = {"Content-Type": "application/json"}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"
    req = urllib.request.Request(url, data=data, headers=headers, method="POST")
    with urllib.request.urlopen(req, timeout=max(0.5, timeout_s)) as resp:
        return json.loads(resp.read().decode("utf-8"))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", required=True)
    ap.add_argument("--lang", required=True)
    ap.add_argument("--model", required=True)
    ap.add_argument("--api-base", required=True)
    ap.add_argument("--api-key-env", default="OPENAI_API_KEY")
    ap.add_argument("--prompt-file", required=True)
    ap.add_argument("--max-turns", type=int, default=40)
    ap.add_argument("--timeout", type=int, default=900)
    ap.add_argument("--request-timeout", type=float, default=120.0)
    ap.add_argument("--rift-bin", default="rift")
    ap.add_argument("--rift-mcp", action="store_true")
    ap.add_argument("--rift-mcp-compact", action="store_true")
    ap.add_argument("--ts-mcp", action="store_true")
    ap.add_argument("--ts-mcp-script", default=str(pathlib.Path(__file__).with_name("ts_mcp.py")))
    ap.add_argument("--price-in", type=float, default=0.0)
    ap.add_argument("--price-cache", type=float, default=-1.0)
    ap.add_argument("--price-out", type=float, default=0.0)
    ap.add_argument("--guide-file", default="")
    ap.add_argument("--num-ctx", type=int, default=65536)
    ap.add_argument("--think", default="")
    args = ap.parse_args()

    work = pathlib.Path(args.work)
    prompt = pathlib.Path(args.prompt_file).read_text(encoding="utf-8")
    api_key = os.environ.get(args.api_key_env, "") if args.api_key_env else ""
    allowed_bins = (
        {"rift"}
        if args.lang == "rift"
        else ({"mypy", "python3"} if args.lang == "py" else {"tsc", "node"})
    )

    clean_env = {
        k: v
        for k, v in os.environ.items()
        if k in ("PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "TERM", "TMPDIR")
    }
    priv_bin_dir: tempfile.TemporaryDirectory | None = None
    rift_resolved: pathlib.Path | None = None
    if args.rift_bin:
        candidate = pathlib.Path(args.rift_bin)
        if candidate.exists():
            rift_resolved = candidate.resolve()
        else:
            found = shutil.which(args.rift_bin, path=clean_env.get("PATH"))
            if found:
                rift_resolved = pathlib.Path(found).resolve()
    if args.lang == "rift" and rift_resolved is not None:
        priv_bin_dir = tempfile.TemporaryDirectory(prefix="rift-bench-bin-")
        dst_name = "rift.exe" if os.name == "nt" else "rift"
        dst = pathlib.Path(priv_bin_dir.name) / dst_name
        try:
            os.symlink(rift_resolved, dst)
        except OSError:
            shutil.copy2(rift_resolved, dst)
    # Keep co-installed tools (e.g., node/tsc in /usr/local/bin alongside rift)
    # resolvable while still stripping Cargo target/{release,debug} directories
    # and hiding Rift's build directory in Rift runs where priv_bin_dir exposes it.
    tool_lookup_path = sanitize_path_env(
        clean_env.get("PATH", ""),
        rift_resolved,
        priv_bin_dir.name if priv_bin_dir is not None else None,
        strip_rift_dir=(args.lang == "rift"),
    )
    clean_env["PATH"] = tool_lookup_path
    resolved_bins: dict[str, str] = {}
    for b in allowed_bins:
        found_bin = shutil.which(b, path=tool_lookup_path)
        if found_bin and os.path.isabs(found_bin):
            resolved_bins[b] = found_bin
    node_perm_flag = (
        detect_node_permission_flag(resolved_bins.get("node"), clean_env)
        if "node" in allowed_bins
        else None
    )

    mcp = None
    mcp_name = ""
    mcp_tool_names = set()
    tools = base_tools()
    mcp_cmd: list[str] | None = None
    if args.rift_mcp and args.lang == "rift":
        mcp_cmd = [args.rift_bin, "mcp"]
        if args.rift_mcp_compact:
            mcp_cmd.append("--compact")
        mcp_cmd.append(str(work))
        mcp_name = "rift"
    elif args.ts_mcp and args.lang == "ts":
        mcp_cmd = [sys.executable, str(pathlib.Path(args.ts_mcp_script).resolve()), str(work)]
        mcp_name = "ts"

    if mcp_cmd is not None:
        try:
            mcp = McpClient(
                mcp_cmd,
                work,
                clean_env,
                label=f"{mcp_name} mcp",
                rift_bin=args.rift_bin if mcp_name == "rift" else None,
            )
            for t in mcp.tools:
                tname = t["name"]
                mcp_tool_names.add(tname)
                tools.append(
                    {
                        "type": "function",
                        "function": {
                            "name": tname,
                            "description": t.get("description", ""),
                            "parameters": t.get("inputSchema", {"type": "object"}),
                        },
                    }
                )
        except Exception as exc:
            emit(
                {
                    "type": "result",
                    "subtype": "error",
                    "is_error": True,
                    "duration_ms": 0,
                    "duration_api_ms": 0,
                    "num_turns": 0,
                    "result": f"failed to start {mcp_name} mcp: {exc}",
                    "total_cost_usd": 0.0,
                    "usage": {"input_tokens": 0, "output_tokens": 0},
                }
            )
            return 1

    tool_names = [t["function"]["name"] for t in tools]
    emit(
        {
            "type": "system",
            "subtype": "init",
            "cwd": str(work),
            "model": args.model,
            "api_base": args.api_base,
            "tools": tool_names,
            "mcp_servers": [mcp_name] if mcp is not None else [],
            "skills": [],
            "plugins": [],
            "slash_commands": [],
        }
    )

    system_prompt = (
        "You are a focused software engineering agent working inside a single "
        "project directory. Use the provided tools to inspect files, make edits, "
        "and verify your work with the language's checker and runner before finishing. "
        "Stop with a brief summary once the task is solved and passes all checks."
    )
    if args.guide_file:
        guide_text = pathlib.Path(args.guide_file).read_text(encoding="utf-8")
        if guide_text:
            system_prompt += "\n\n## Language Reference\n\n" + guide_text

    messages = [
        {
            "role": "system",
            "content": system_prompt,
        },
        {"role": "user", "content": prompt},
    ]

    started = time.monotonic()
    deadline = started + args.timeout
    api_ms = 0.0
    total_in = 0
    total_cache_read = 0
    total_out = 0
    turns = 0
    empty_retries = 0
    length_retries = 0
    final_text = ""
    is_error = False
    subtype = "success"

    try:
        while turns < args.max_turns:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                is_error = False
                subtype = "timeout"
                final_text = "timed out"
                return_code = 124
                break
            turns += 1
            t0 = time.monotonic()
            try:
                resp = None
                last_exc = None
                req_limit = max(0.5, args.request_timeout)
                retry_sleep = 0.2 if req_limit < 5.0 else 2.0
                for attempt in range(4):
                    req_remaining = deadline - time.monotonic()
                    if req_remaining <= 0.5:
                        raise TimeoutError("task deadline reached")
                    try:
                        resp = chat_completion(
                            args.api_base,
                            api_key,
                            args.model,
                            messages,
                            tools,
                            min(req_limit, req_remaining),
                            args.num_ctx,
                            args.think,
                            temperature=0.2 + attempt * 0.2,
                        )
                        break
                    except urllib.error.HTTPError as exc:
                        body = ""
                        try:
                            body = exc.read().decode("utf-8", errors="replace")[:300]
                        except Exception:
                            pass
                        last_exc = f"{exc}: {body}" if body else str(exc)
                        retryable = exc.code >= 500 or exc.code == 429
                        if retryable and attempt < 3 and deadline - time.monotonic() > retry_sleep + 1.0:
                            sys.stderr.write(
                                f"[openai_agent] turn {turns} attempt {attempt + 1} HTTP {exc.code}; retrying...\n"
                            )
                            sys.stderr.flush()
                            time.sleep(retry_sleep)
                            continue
                        raise RuntimeError(last_exc)
                    except (
                        TimeoutError,
                        socket.timeout,
                        urllib.error.URLError,
                        http.client.HTTPException,
                        ConnectionResetError,
                        BrokenPipeError,
                    ) as exc:
                        last_exc = str(exc)
                        if deadline - time.monotonic() <= 1.0:
                            raise TimeoutError("task deadline reached") from exc
                        if attempt < 3 and deadline - time.monotonic() > retry_sleep + 1.0:
                            sys.stderr.write(
                                f"[openai_agent] turn {turns} attempt {attempt + 1} failed ({exc}); retrying...\n"
                            )
                            sys.stderr.flush()
                            time.sleep(retry_sleep)
                            continue
                        raise RuntimeError(
                            f"request failed after {attempt + 1} attempts: {last_exc}"
                        ) from exc
                assert resp is not None
            except TimeoutError:
                is_error = False
                subtype = "timeout"
                final_text = "timed out"
                return_code = 124
                break
            except (urllib.error.URLError, OSError, json.JSONDecodeError, RuntimeError) as exc:
                if time.monotonic() >= deadline - 1.0:
                    is_error = False
                    subtype = "timeout"
                    final_text = "timed out"
                    return_code = 124
                    break
                is_error = True
                subtype = "api_error"
                final_text = f"API request failed: {exc}"
                return_code = 1
                break
            api_ms += (time.monotonic() - t0) * 1000.0

            usage = resp.get("usage") or {}
            raw_in = int(usage.get("prompt_tokens") or usage.get("input_tokens") or 0)
            details = usage.get("prompt_tokens_details") or {}
            cache_read = int(details.get("cached_tokens") or 0)
            in_tok = max(0, raw_in - cache_read)
            out_tok = int(
                usage.get("completion_tokens") or usage.get("output_tokens") or 0
            )
            total_in += in_tok
            total_cache_read += cache_read
            total_out += out_tok

            choices = resp.get("choices") or []
            if not choices:
                is_error = True
                subtype = "empty_response"
                final_text = f"API returned no choices: {json.dumps(resp)[:200]}"
                return_code = 1
                break

            msg = choices[0].get("message") or {}
            messages.append(msg)
            emit(
                {
                    "type": "assistant",
                    "message": {
                        "id": resp.get("id") or f"turn-{turns}",
                        "content": msg.get("content"),
                        "tool_calls": msg.get("tool_calls") or [],
                        "usage": {
                            "input_tokens": in_tok,
                            "cache_creation_input_tokens": 0,
                            "cache_read_input_tokens": cache_read,
                            "output_tokens": out_tok,
                        },
                    },
                }
            )

            tool_calls = msg.get("tool_calls") or []
            finish_reason = choices[0].get("finish_reason") or ""
            if not tool_calls:
                text_body = (msg.get("content") or "").strip()
                if (
                    not text_body
                    and empty_retries < 2
                    and turns < args.max_turns
                ):
                    empty_retries += 1
                    if not msg.get("thinking"):
                        messages.pop()
                    messages.append(
                        {
                            "role": "user",
                            "content": "Your last response had empty content and no tool calls. Continue with your next tool call to complete the task, or reply with a brief final summary if done.",
                        }
                    )
                    continue
                if (
                    finish_reason == "length"
                    and length_retries < 2
                    and turns < args.max_turns
                ):
                    length_retries += 1
                    messages.append(
                        {
                            "role": "user",
                            "content": (
                                "Your previous response hit the output length limit before "
                                "emitting a tool call. Make smaller, incremental edits "
                                "(one file or a few definitions per tool call) and continue."
                            ),
                        }
                    )
                    continue
                final_text = msg.get("content") or ""
                return_code = 0
                break

            for tc in tool_calls:
                fn = tc.get("function") or {}
                tname = fn.get("name", "")
                raw_args = fn.get("arguments") or "{}"
                try:
                    parsed_args = (
                        json.loads(raw_args)
                        if isinstance(raw_args, str)
                        else dict(raw_args)
                    )
                except json.JSONDecodeError as exc:
                    result_text = f"error: invalid JSON arguments: {exc}"
                else:
                    try:
                        if tname in mcp_tool_names and mcp is not None:
                            result_text = mcp.call_tool(tname, parsed_args)
                        else:
                            result_text = execute_base_tool(
                                tname,
                                parsed_args,
                                work,
                                allowed_bins,
                                clean_env,
                                deadline,
                                node_perm_flag=node_perm_flag,
                                resolved_bins=resolved_bins,
                            )
                    except Exception as exc:
                        result_text = f"error: {exc}"

                messages.append(
                    {
                        "role": "tool",
                        "tool_call_id": tc.get("id") or f"call-{turns}",
                        "name": tname,
                        "content": result_text,
                    }
                )
        else:
            subtype = "max_turns"
            final_text = f"reached max turns ({args.max_turns})"
            return_code = 0
    finally:
        if mcp is not None:
            mcp.close()
        if priv_bin_dir is not None:
            priv_bin_dir.cleanup()

    cache_price = (
        args.price_cache if args.price_cache >= 0.0 else (args.price_in * 0.25)
    )
    cost_usd = (
        (total_in / 1_000_000.0) * args.price_in
        + (total_cache_read / 1_000_000.0) * cache_price
        + (total_out / 1_000_000.0) * args.price_out
    )
    elapsed_ms = int((time.monotonic() - started) * 1000.0)
    emit(
        {
            "type": "result",
            "subtype": subtype,
            "is_error": is_error,
            "duration_ms": elapsed_ms,
            "duration_api_ms": int(api_ms),
            "num_turns": turns,
            "result": final_text[:500],
            "total_cost_usd": cost_usd,
            "usage": {
                "input_tokens": total_in,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": total_cache_read,
                "output_tokens": total_out,
            },
        }
    )
    return return_code


if __name__ == "__main__":
    sys.exit(main())
