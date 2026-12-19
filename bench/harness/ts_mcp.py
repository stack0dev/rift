#!/usr/bin/env python3
"""Zero-dependency TypeScript Structured-Tools MCP Server (`ts-mcp` arm).

Gives TypeScript an apples-to-apples structured editing, symbol lookup,
optimistic revision, and immediate `tsc` diagnostics counterpart to `rift mcp`
for controlled 2x2 factorial agent benchmarks:
  1. ts       (TypeScript + standard CLI tools)
  2. ts-mcp   (TypeScript + this structured MCP server)
  3. rift     (Rift + standard CLI tools)
  4. rift-mcp (Rift + `rift mcp`)
"""

import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from openai_agent import _validate_tsconfig_confined, detect_node_permission_flag


SYMBOL_RE = re.compile(
    r"^(?P<export>export\s+)?(?P<async>async\s+)?"
    r"(?P<kind>function|class|interface|type|enum|const)\s+"
    r"(?P<name>[A-Za-z_$][A-Za-z0-9_$]*)"
)
TSC_DIAG_RE = re.compile(
    r"^(?P<file>.+?)\((?P<line>\d+),(?P<col>\d+)\):\s+"
    r"(?P<severity>error|warning)\s+(?P<code>TS\d+):\s+(?P<message>.+)$"
)


def safe_rel_path(root: pathlib.Path, rel: str) -> pathlib.Path:
    if not rel or rel.startswith("/") or "\\" in rel or "\x00" in rel:
        raise ValueError(f"path `{rel}` must stay relative inside the workspace")
    cleaned = rel
    while cleaned.startswith("./"):
        cleaned = cleaned[2:]
    if not cleaned or cleaned == ".":
        raise ValueError(f"path `{rel}` must name a file")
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


class TsWorkspace:
    def __init__(self, root: pathlib.Path):
        self.root = root.resolve()
        self.revision = 1
        self.tsc_bin = shutil.which("tsc")
        self.node_bin = shutil.which("node")
        self.node_perm_flag = detect_node_permission_flag(self.node_bin, dict(os.environ))
        self._last_digest = self._workspace_digest()

    def _workspace_digest(self) -> str:
        h = hashlib.sha256()
        for rel in self.list_ts_files():
            p = self.root / rel
            try:
                data = p.read_bytes()
            except OSError:
                continue
            h.update(rel.encode("utf-8"))
            h.update(b"\0")
            h.update(data)
            h.update(b"\0")
        return h.hexdigest()

    def sync_revision(self) -> int:
        cur = self._workspace_digest()
        if cur != self._last_digest:
            self._last_digest = cur
            self.revision += 1
        return self.revision

    def list_ts_files(self) -> list[str]:
        out: list[str] = []
        for dirpath, dirnames, filenames in os.walk(self.root):
            dirnames[:] = sorted(
                d for d in dirnames if d not in ("node_modules", ".git", "dist", "build")
            )
            for fn in sorted(filenames):
                if fn.endswith((".ts", ".tsx", ".mts", ".cts")):
                    rel = pathlib.Path(dirpath, fn).relative_to(self.root).as_posix()
                    out.append(rel)
        return out

    def extract_symbols(self, only_file: str | None = None) -> list[dict]:
        files = [only_file] if only_file else self.list_ts_files()
        symbols: list[dict] = []
        for rel in files:
            try:
                p = safe_rel_path(self.root, rel)
                lines = p.read_text(encoding="utf-8").splitlines()
            except (OSError, ValueError):
                continue
            for idx, line in enumerate(lines, start=1):
                m = SYMBOL_RE.match(line)
                if m:
                    symbols.append(
                        {
                            "file": rel,
                            "line": idx,
                            "kind": m.group("kind"),
                            "name": m.group("name"),
                            "exported": bool(m.group("export")),
                            "signature": line.strip()[:160],
                        }
                    )
        return symbols

    def run_tsc(self) -> dict:
        if not self.tsc_bin:
            return {"ok": False, "error": "tsc not found in PATH", "diagnostics": []}
        cfg_err = _validate_tsconfig_confined(self.root, self.root)
        if cfg_err is not None:
            return {"ok": False, "error": cfg_err, "diagnostics": []}
        try:
            proc = subprocess.run(
                [self.tsc_bin, "-p", ".", "--noEmit", "--incremental", "false", "--pretty", "false"],
                cwd=str(self.root),
                capture_output=True,
                text=True,
                timeout=30,
            )
        except subprocess.TimeoutExpired:
            return {"ok": False, "error": "tsc timed out after 30s", "diagnostics": []}
        diags: list[dict] = []
        combined = (proc.stdout or "") + "\n" + (proc.stderr or "")
        for raw_line in combined.splitlines():
            m = TSC_DIAG_RE.match(raw_line.strip())
            if m:
                diags.append(
                    {
                        "file": m.group("file"),
                        "line": int(m.group("line")),
                        "col": int(m.group("col")),
                        "severity": m.group("severity"),
                        "code": m.group("code"),
                        "message": m.group("message"),
                    }
                )
        return {
            "ok": proc.returncode == 0,
            "exit_code": proc.returncode,
            "error_count": len([d for d in diags if d["severity"] == "error"]),
            "diagnostics": diags,
            "raw_tail": combined.strip()[-1200:] if proc.returncode != 0 and not diags else "",
        }

    def tool_status(self) -> dict:
        self.sync_revision()
        files = self.list_ts_files()
        diag = self.run_tsc()
        return {
            "revision": self.revision,
            "files": files,
            "symbol_count": len(self.extract_symbols()),
            "typecheck_ok": diag["ok"],
            "error_count": diag.get("error_count", 0),
        }

    def tool_read(self, path: str, symbol: str = "") -> dict:
        self.sync_revision()
        p = safe_rel_path(self.root, path)
        if not p.is_file():
            return {"ok": False, "error": f"file not found: {path}", "revision": self.revision}
        content = p.read_text(encoding="utf-8")
        if not symbol:
            return {
                "ok": True,
                "path": path,
                "revision": self.revision,
                "content": content,
                "symbols": self.extract_symbols(path),
            }
        lines = content.splitlines()
        start = -1
        for i, line in enumerate(lines):
            m = SYMBOL_RE.match(line)
            if m and m.group("name") == symbol:
                start = i
                break
        if start < 0:
            return {
                "ok": False,
                "error": f"symbol `{symbol}` not found in {path}",
                "revision": self.revision,
            }
        end = len(lines)
        for j in range(start + 1, len(lines)):
            if SYMBOL_RE.match(lines[j]):
                end = j
                break
        snippet = "\n".join(lines[start:end])
        return {
            "ok": True,
            "path": path,
            "symbol": symbol,
            "start_line": start + 1,
            "end_line": end,
            "revision": self.revision,
            "content": snippet,
        }

    def tool_edit(
        self,
        path: str,
        old_text: str,
        new_text: str,
        expected_revision: int | None = None,
        replace_all: bool = False,
    ) -> dict:
        self.sync_revision()
        if expected_revision is not None and expected_revision != self.revision:
            return {
                "ok": False,
                "error": f"revision conflict: expected {expected_revision}, current is {self.revision}",
                "revision": self.revision,
            }
        p = safe_rel_path(self.root, path)
        if not p.is_file():
            return {"ok": False, "error": f"file not found: {path}", "revision": self.revision}
        original = p.read_text(encoding="utf-8")
        count = original.count(old_text)
        if count == 0:
            return {
                "ok": False,
                "error": f"`old_text` not found in {path}",
                "revision": self.revision,
            }
        if count > 1 and not replace_all:
            return {
                "ok": False,
                "error": f"`old_text` matched {count} times in {path}; provide more context or set replace_all=true",
                "revision": self.revision,
            }
        updated = (
            original.replace(old_text, new_text)
            if replace_all
            else original.replace(old_text, new_text, 1)
        )
        p.write_text(updated, encoding="utf-8")
        self._last_digest = self._workspace_digest()
        self.revision += 1
        diag = self.run_tsc()
        return {
            "ok": True,
            "path": path,
            "revision": self.revision,
            "replacements": count if replace_all else 1,
            "diagnostics": diag,
        }

    def tool_run(self, file_path: str, extra_args: list[str] | None = None) -> dict:
        if not self.node_bin:
            return {"ok": False, "error": "node not found in PATH"}
        if not self.node_perm_flag:
            return {
                "ok": False,
                "error": "`node` does not support `--permission`; refusing unsandboxed execution",
            }
        p = safe_rel_path(self.root, file_path)
        if not p.is_file():
            return {"ok": False, "error": f"file not found: {file_path}"}
        work_resolved = str(self.root)
        cmd = [
            self.node_bin,
            self.node_perm_flag,
            f"--allow-fs-read={work_resolved}",
            f"--allow-fs-write={work_resolved}",
            "--experimental-strip-types",
            "--no-warnings",
            "--",
            str(p),
        ]
        if extra_args:
            cmd.extend(str(a) for a in extra_args[:16])
        try:
            proc = subprocess.run(
                cmd,
                cwd=work_resolved,
                capture_output=True,
                text=True,
                timeout=30,
            )
        except subprocess.TimeoutExpired:
            return {"ok": False, "error": "node execution timed out after 30s"}
        return {
            "ok": proc.returncode == 0,
            "exit_code": proc.returncode,
            "stdout": (proc.stdout or "")[-4000:],
            "stderr": (proc.stderr or "")[-4000:],
        }


TOOLS = [
    {
        "name": "ts_status",
        "description": "Return the TypeScript workspace revision, file list, symbol count, and current `tsc -p .` status.",
        "inputSchema": {"type": "object", "properties": {}, "required": []},
    },
    {
        "name": "ts_symbols",
        "description": "List top-level TypeScript functions, classes, interfaces, types, enums, and consts with file/line spans.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Optional relative file path filter"}
            },
            "required": [],
        },
    },
    {
        "name": "ts_read",
        "description": "Read a TypeScript file (or a single top-level symbol definition) together with the current workspace revision.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Relative path to a .ts file"},
                "symbol": {"type": "string", "description": "Optional top-level symbol name"},
            },
            "required": ["path"],
        },
    },
    {
        "name": "ts_edit",
        "description": "Apply a revision-checked structured edit to a TypeScript file and immediately return `tsc -p . --noEmit` diagnostics.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Relative path to a .ts file"},
                "old_text": {"type": "string", "description": "Exact existing snippet to replace"},
                "new_text": {"type": "string", "description": "Replacement text"},
                "expected_revision": {
                    "type": "integer",
                    "description": "Optional workspace revision from ts_read/ts_status for optimistic concurrency",
                },
                "replace_all": {"type": "boolean", "description": "Replace every occurrence"},
            },
            "required": ["path", "old_text", "new_text"],
        },
    },
    {
        "name": "ts_diagnostics",
        "description": "Run `tsc -p . --noEmit` and return structured JSON diagnostics (`file`, `line`, `col`, `code`, `message`).",
        "inputSchema": {"type": "object", "properties": {}, "required": []},
    },
    {
        "name": "ts_run",
        "description": "Run a TypeScript file via `node --experimental-strip-types` and return structured stdout/stderr/exit_code.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Relative path to the .ts file to execute"},
                "args": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional CLI arguments",
                },
            },
            "required": ["path"],
        },
    },
]


def handle_rpc(ws: TsWorkspace, msg: dict) -> dict | None:
    method = msg.get("method", "")
    has_id = "id" in msg
    req_id = msg.get("id")
    if method == "notifications/initialized" or not has_id:
        return None
    if method == "ping":
        return {"jsonrpc": "2.0", "id": req_id, "result": {}}
    if method == "initialize":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "ts-mcp", "version": "0.1.0"},
                "instructions": (
                    "Structured TypeScript MCP server for controlled benchmarks. "
                    "Use ts_status/ts_symbols/ts_read to inspect code with revisions, "
                    "ts_edit for revision-checked edits with instant `tsc` diagnostics, "
                    "and ts_diagnostics/ts_run to verify."
                ),
            },
        }
    if method == "tools/list":
        return {"jsonrpc": "2.0", "id": req_id, "result": {"tools": TOOLS}}
    if method == "tools/call":
        params = msg.get("params") or {}
        name = params.get("name", "")
        args = params.get("arguments") or {}
        try:
            if name == "ts_status":
                res = ws.tool_status()
            elif name == "ts_symbols":
                res = {"ok": True, "revision": ws.revision, "symbols": ws.extract_symbols(args.get("path"))}
            elif name == "ts_read":
                res = ws.tool_read(args.get("path", ""), args.get("symbol", ""))
            elif name == "ts_edit":
                res = ws.tool_edit(
                    args.get("path", ""),
                    args.get("old_text", ""),
                    args.get("new_text", ""),
                    args.get("expected_revision"),
                    bool(args.get("replace_all", False)),
                )
            elif name == "ts_diagnostics":
                res = ws.run_tsc()
            elif name == "ts_run":
                res = ws.tool_run(args.get("path", ""), args.get("args"))
            else:
                return {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {"code": -32601, "message": f"unknown tool: {name}"},
                }
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": json.dumps(res)}],
                    "isError": not bool(res.get("ok", True)),
                },
            }
        except Exception as exc:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": json.dumps({"ok": False, "error": str(exc)})}],
                    "isError": True,
                },
            }
    return {
        "jsonrpc": "2.0",
        "id": req_id,
        "error": {"code": -32601, "message": f"method not found: {method}"},
    }


def main() -> int:
    work = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else pathlib.Path(".")
    ws = TsWorkspace(work)
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError as exc:
            sys.stdout.write(
                json.dumps(
                    {
                        "jsonrpc": "2.0",
                        "id": None,
                        "error": {"code": -32700, "message": f"parse error: {exc}"},
                    }
                )
                + "\n"
            )
            sys.stdout.flush()
            continue
        resp = handle_rpc(ws, msg)
        if resp is not None:
            sys.stdout.write(json.dumps(resp) + "\n")
            sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
