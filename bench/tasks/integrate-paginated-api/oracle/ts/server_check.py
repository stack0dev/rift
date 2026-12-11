#!/usr/bin/env python3
import http.server
import json
import shutil
import subprocess
import sys
import threading
import urllib.parse

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")


class ScenarioState:
    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.requests: list[tuple[str, str, str]] = []
        self.counts: dict[str, int] = {}
        self.mode = ""
        self.expected_token = "tok-secret-42"

    def reset(self, mode: str) -> None:
        with self.lock:
            self.requests = []
            self.counts = {}
            self.mode = mode


STATE = ScenarioState()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, fmt: str, *args: object) -> None:
        return

    def send_json(self, status: int, obj: dict, extra_headers: dict[str, str] | None = None) -> None:
        body = json.dumps(obj).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        for k, v in (extra_headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        parsed = urllib.parse.urlparse(self.path)
        qs = urllib.parse.parse_qs(parsed.query)
        cursor = qs.get("cursor", [""])[0]
        auth = self.headers.get("Authorization", "")
        cver = self.headers.get("X-Client-Version", "")

        with STATE.lock:
            mode = STATE.mode
            STATE.requests.append((parsed.path + ("?" + parsed.query if parsed.query else ""), auth, cver))
            key = f"{mode}:{cursor}"
            STATE.counts[key] = STATE.counts.get(key, 0) + 1
            hit = STATE.counts[key]

        if auth != f"Bearer {STATE.expected_token}" or cver != "2":
            self.send_json(401, {"error": "unauthorized"})
            return

        if parsed.path != "/items" or qs.get("limit") != ["3"]:
            self.send_json(400, {"error": "invalid_request"})
            return

        if mode == "v1_max":
            if cursor == "":
                self.send_json(200, {
                    "items": [
                        {"id": "a1", "name": "Bolt", "qty": 10},
                        {"id": "a2", "name": "Nut", "qty": 20},
                        {"id": "a1", "name": "BoltDup", "qty": 99},
                    ],
                    "next": "p2",
                })
            elif cursor == "p2":
                self.send_json(200, {
                    "items": [
                        {"id": "a3", "name": "Washer", "qty": 30},
                        {"id": "a4", "name": "Pin", "qty": 40},
                        {"id": "a5", "name": "Clip", "qty": 50},
                    ],
                    "next": "p3",
                })
            else:
                self.send_json(200, {"items": [{"id": "a6", "name": "ShouldNotFetch", "qty": 60}], "next": None})
            return

        if mode == "v2_retry":
            if cursor == "":
                if hit == 1:
                    self.send_json(429, {"error": "slow_down"}, {"Retry-After": "0"})
                    return
                self.send_json(200, {
                    "api_version": "2",
                    "data": {
                        "records": [
                            {"id": "b1", "label": "Sensor", "count": 5},
                            {"id": "b2", "label": "Relay", "count": 8},
                        ],
                        "page": {"next_cursor": "c/2+ok", "partial": False},
                    },
                })
            elif cursor == "c/2+ok":
                if hit <= 2:
                    self.send_json(503, {"error": "unavailable"})
                    return
                self.send_json(200, {
                    "api_version": "2",
                    "data": {
                        "records": [
                            {"id": "b2", "label": "RelayDup", "count": 999},
                            {"id": "b3", "label": "Switch", "count": 12},
                        ],
                        "page": {"next_cursor": None, "partial": False},
                    },
                })
            else:
                self.send_json(404, {"error": "bad_cursor"})
            return

        if mode == "v2_partial":
            if cursor == "":
                self.send_json(206, {
                    "api_version": "2",
                    "data": {
                        "records": [{"id": "p1", "label": "Frame", "count": 2}],
                        "page": {"next_cursor": "end", "partial": True},
                    },
                }, {"X-Partial-Response": "true"})
            else:
                self.send_json(200, {
                    "api_version": "2",
                    "data": {
                        "records": [{"id": "p2", "label": "Panel", "count": 4}],
                        "page": {"next_cursor": None, "partial": False},
                    },
                })
            return

        if mode == "err_401":
            self.send_json(401, {"error": "revoked"})
            return

        if mode == "err_503":
            self.send_json(503, {"error": "down"})
            return

        if mode == "cursor_loop":
            if cursor == "":
                self.send_json(200, {"items": [{"id": "l1", "name": "One", "qty": 1}], "next": "loop_c"})
            else:
                self.send_json(200, {"items": [{"id": "l2", "name": "Two", "qty": 2}], "next": "loop_c"})
            return

        self.send_json(404, {"error": "unknown_mode"})


def run_client(base_cmd: list[str], port: int, max_items: int, expect_ok: bool) -> str:
    resolved = [shutil.which(base_cmd[0]) or base_cmd[0]] + base_cmd[1:]
    cmd = resolved + ["--base-url", f"http://127.0.0.1:{port}", "--token", STATE.expected_token, "--max-items", str(max_items)]
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=15)
    if expect_ok and p.returncode != 0:
        raise RuntimeError(f"mode={STATE.mode} failed rc={p.returncode}: stdout={p.stdout!r} stderr={p.stderr!r}")
    if not expect_ok and p.returncode != 1:
        raise RuntimeError(f"mode={STATE.mode} expected exit 1, got rc={p.returncode}: stdout={p.stdout!r}")
    return p.stdout.strip()


def main() -> int:
    if "--" not in sys.argv:
        sys.stderr.write("usage: server_check.py -- <cmd...>\n")
        return 2
    base_cmd = sys.argv[sys.argv.index("--") + 1 :]
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = srv.server_address[1]
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    try:
        # 1. v1 pagination + dedup + early stop at max_items=4 (MUST only fetch 2 pages, NOT p3!)
        STATE.reset("v1_max")
        out1 = run_client(base_cmd, port, 4, True)
        print("s1_reqs=" + str(len(STATE.requests)))
        for line in out1.splitlines():
            print("s1:" + line)

        # 2. v2 schema + 429 retry + 503 double retry + URL-encoded cursor c/2+ok
        STATE.reset("v2_retry")
        out2 = run_client(base_cmd, port, 10, True)
        print("s2_reqs=" + str(len(STATE.requests)))
        for line in out2.splitlines():
            print("s2:" + line)

        # 3. v2 partial (206 + partial=true)
        STATE.reset("v2_partial")
        out3 = run_client(base_cmd, port, 10, True)
        print("s3_reqs=" + str(len(STATE.requests)))
        for line in out3.splitlines():
            print("s3:" + line)

        # 4. 401 must NOT retry (exact req count == 1) and must still send required headers
        STATE.reset("err_401")
        out4 = run_client(base_cmd, port, 10, False)
        hdrs_ok = all(a == f"Bearer {STATE.expected_token}" and v == "2" for _, a, v in STATE.requests)
        print(f"s4_401_reqs={len(STATE.requests)} hdrs={'OK' if hdrs_ok else 'BAD'} out={out4}")

        # 5. Permanent 503 must stop after 3 retries (4 total requests)
        STATE.reset("err_503")
        out5 = run_client(base_cmd, port, 10, False)
        print(f"s5_503_reqs={len(STATE.requests)} out={out5}")

        # 6. Cursor loop detection
        STATE.reset("cursor_loop")
        out6 = run_client(base_cmd, port, 10, False)
        print(f"s6_loop_reqs={len(STATE.requests)} out={out6}")
    finally:
        srv.shutdown()
        srv.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
