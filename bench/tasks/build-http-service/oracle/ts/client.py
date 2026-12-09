import hashlib
import hmac
import http.client
import json
import os
import queue
import subprocess
import sys
import threading

SECRET = "whsec_bench_v2_9f3a1c"


def sign(ts: int, body: str, secret: str = SECRET) -> str:
    mac = hmac.new(secret.encode("utf-8"), f"{ts}.{body}".encode("utf-8"), hashlib.sha256).hexdigest()
    return f"t={ts},v1={mac}"


def req(port: int, method: str, path: str, body: str = "", headers: dict | None = None) -> tuple[int, dict]:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    hdrs = dict(headers or {})
    data = body.encode("utf-8")
    if data or method == "POST":
        hdrs.setdefault("Content-Type", "application/json")
        hdrs["Content-Length"] = str(len(data))
    conn.request(method, path, body=data, headers=hdrs)
    resp = conn.getresponse()
    raw_bytes = resp.read(1048577)
    conn.close()
    if len(raw_bytes) > 1048576:
        raise RuntimeError("response exceeded 1 MiB cap")
    raw = raw_bytes.decode("utf-8")
    return resp.status, json.loads(raw)


def emit(label: str, status: int, obj: dict) -> None:
    print(f"{label} {status} {json.dumps(obj, sort_keys=True, separators=(',', ':'))}")


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(newline="\n")
    cmd = sys.argv[1:]
    proc = subprocess.Popen(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    def _watchdog() -> None:
        try:
            proc.kill()
            proc.wait(timeout=2.0)
        except Exception:
            pass
        sys.stderr.write("oracle timed out after 45s\n")
        os._exit(1)

    watchdog = threading.Timer(45.0, _watchdog)
    watchdog.daemon = True
    watchdog.start()
    try:
        assert proc.stdout is not None
        ready_q: queue.Queue[str] = queue.Queue(maxsize=1)

        def _read_ready() -> None:
            try:
                assert proc.stdout is not None
                ready_q.put(proc.stdout.readline().strip())
            except Exception:
                ready_q.put("")

        reader = threading.Thread(target=_read_ready, daemon=True)
        reader.start()
        try:
            ready = ready_q.get(timeout=10.0)
        except queue.Empty:
            proc.kill()
            try:
                _, err = proc.communicate(timeout=2.0)
            except subprocess.TimeoutExpired:
                err = ""
            sys.stderr.write(f"timed out waiting for READY <port>; stderr={err}\n")
            return 1
        if not ready.startswith("READY "):
            proc.kill()
            try:
                _, err = proc.communicate(timeout=2.0)
            except subprocess.TimeoutExpired:
                err = ""
            sys.stderr.write(f"expected READY <port>, got {ready!r}; stderr={err}\n")
            return 1
        port = int(ready.split()[1])

        # 1. Initial health
        emit("health_0", *req(port, "GET", "/health"))

        # 2. 404 unknown route
        emit("not_found", *req(port, "GET", "/nope"))

        # 3. Missing signature -> 401
        b1 = json.dumps({"event_id": "e1", "kind": "credit", "account": "alice", "amount": 500})
        emit("wh_nosig", *req(port, "POST", "/webhooks/events", b1, {"X-Now-Epoch": "1000"}))

        # 4. Bad signature -> 401
        emit(
            "wh_badsig",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b1,
                {"X-Signature": sign(1000, b1, "wrong_secret"), "X-Now-Epoch": "1000"},
            ),
        )

        # 5. Stale timestamp (>300s old) -> 401
        emit(
            "wh_stale",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b1,
                {"X-Signature": sign(699, b1), "X-Now-Epoch": "1000"},
            ),
        )

        # 6. Future timestamp (>300s ahead) -> 401
        emit(
            "wh_future",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b1,
                {"X-Signature": sign(1301, b1), "X-Now-Epoch": "1000"},
            ),
        )

        # 7. Valid credit e1 (boundary ts diff == 300 allowed!) -> 201
        emit(
            "wh_credit_e1",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b1,
                {"X-Signature": sign(700, b1), "X-Now-Epoch": "1000"},
            ),
        )

        # 8. Exact duplicate e1 -> 200 duplicate
        emit(
            "wh_dup_e1",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b1,
                {"X-Signature": sign(1000, b1), "X-Now-Epoch": "1000"},
            ),
        )

        # 9. Conflicting duplicate e1 (different amount) -> 409
        b1_conflict = json.dumps({"event_id": "e1", "kind": "credit", "account": "alice", "amount": 600})
        emit(
            "wh_conflict_e1",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b1_conflict,
                {"X-Signature": sign(1000, b1_conflict), "X-Now-Epoch": "1000"},
            ),
        )

        # 10. Invalid payload (negative amount) -> 400
        b_neg = json.dumps({"event_id": "e_neg", "kind": "credit", "account": "alice", "amount": -5})
        emit(
            "wh_bad_amount",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b_neg,
                {"X-Signature": sign(1000, b_neg), "X-Now-Epoch": "1000"},
            ),
        )

        # 11. Invalid JSON body (valid sig!) -> 400
        b_badjson = "{not-json"
        emit(
            "wh_bad_json",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b_badjson,
                {"X-Signature": sign(1000, b_badjson), "X-Now-Epoch": "1000"},
            ),
        )

        # 12. Overdraft debit e2 (alice has 500, tries 600) -> 422 (NOT stored!)
        b_over = json.dumps({"event_id": "e2", "kind": "debit", "account": "alice", "amount": 600})
        emit(
            "wh_overdraft",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b_over,
                {"X-Signature": sign(1000, b_over), "X-Now-Epoch": "1000"},
            ),
        )

        # 13. Reuse e2 with valid debit 150 -> 201 (proves failed overdraft did not poison idempotency!)
        b2 = json.dumps({"event_id": "e2", "kind": "debit", "account": "alice", "amount": 150})
        emit(
            "wh_debit_e2",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b2,
                {"X-Signature": sign(1000, b2), "X-Now-Epoch": "1000"},
            ),
        )

        # 14. Credit bob e3 (300) and credit alice e4 (100)
        b3 = json.dumps({"event_id": "e3", "kind": "credit", "account": "bob", "amount": 300})
        emit(
            "wh_credit_e3",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b3,
                {"X-Signature": sign(1005, b3), "X-Now-Epoch": "1005"},
            ),
        )
        b4 = json.dumps({"event_id": "e4", "kind": "credit", "account": "alice", "amount": 100})
        emit(
            "wh_credit_e4",
            *req(
                port,
                "POST",
                "/webhooks/events",
                b4,
                {"X-Signature": sign(1006, b4), "X-Now-Epoch": "1006"},
            ),
        )

        # 15. JSON-RPC queries & error taxonomy
        emit("rpc_parse", *req(port, "POST", "/rpc", "{broken"))
        emit(
            "rpc_bad_ver",
            *req(port, "POST", "/rpc", json.dumps({"jsonrpc": "1.0", "id": 1, "method": "ledger.summary"})),
        )
        emit(
            "rpc_unknown",
            *req(port, "POST", "/rpc", json.dumps({"jsonrpc": "2.0", "id": "u1", "method": "ledger.nope"})),
        )
        emit(
            "rpc_bad_params",
            *req(port, "POST", "/rpc", json.dumps({"jsonrpc": "2.0", "id": 2, "method": "ledger.balance", "params": {}})),
        )
        emit(
            "rpc_bad_limit",
            *req(
                port,
                "POST",
                "/rpc",
                json.dumps({"jsonrpc": "2.0", "id": 3, "method": "ledger.history", "params": {"account": "alice", "limit": 0}}),
            ),
        )
        emit(
            "rpc_bal_alice",
            *req(
                port,
                "POST",
                "/rpc",
                json.dumps({"jsonrpc": "2.0", "id": 4, "method": "ledger.balance", "params": {"account": "alice"}}),
            ),
        )
        emit(
            "rpc_bal_ghost",
            *req(
                port,
                "POST",
                "/rpc",
                json.dumps({"jsonrpc": "2.0", "id": 5, "method": "ledger.balance", "params": {"account": "ghost"}}),
            ),
        )
        emit(
            "rpc_hist_all",
            *req(
                port,
                "POST",
                "/rpc",
                json.dumps({"jsonrpc": "2.0", "id": 6, "method": "ledger.history", "params": {"account": "alice"}}),
            ),
        )
        emit(
            "rpc_hist_lim2",
            *req(
                port,
                "POST",
                "/rpc",
                json.dumps({"jsonrpc": "2.0", "id": 7, "method": "ledger.history", "params": {"account": "alice", "limit": 2}}),
            ),
        )
        emit(
            "rpc_summary",
            *req(port, "POST", "/rpc", json.dumps({"jsonrpc": "2.0", "id": 8, "method": "ledger.summary"})),
        )

        # 16. Final health & clean shutdown
        emit("health_1", *req(port, "GET", "/health"))
        emit("shutdown", *req(port, "POST", "/shutdown"))

        rc = proc.wait(timeout=5)
        print(f"exit_code {rc}")
        return 0 if rc == 0 else 1
    finally:
        watchdog.cancel()
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)


if __name__ == "__main__":
    sys.exit(main())
