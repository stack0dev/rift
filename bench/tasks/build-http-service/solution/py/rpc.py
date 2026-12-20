from __future__ import annotations

import json
from typing import TypeGuard

from ledger import Ledger

RpcId = str | int | None


def _is_int(val: object) -> TypeGuard[int]:
    return isinstance(val, int) and not isinstance(val, bool)


def _rpc_ok(req_id: RpcId, result: dict[str, object]) -> str:
    return json.dumps(
        {"jsonrpc": "2.0", "id": req_id, "result": result},
        separators=(",", ":"),
        ensure_ascii=False,
    )


def _rpc_err(req_id: RpcId, code: int, message: str) -> str:
    return json.dumps(
        {"jsonrpc": "2.0", "id": req_id, "error": {"code": code, "message": message}},
        separators=(",", ":"),
        ensure_ascii=False,
    )


def _extract_id(obj: dict[object, object]) -> RpcId:
    raw = obj.get("id")
    if isinstance(raw, str):
        return raw
    if _is_int(raw):
        return raw
    return None


def handle_rpc(ledger: Ledger, raw_body: bytes) -> str:
    try:
        parsed: object = json.loads(raw_body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return _rpc_err(None, -32700, "parse_error")

    if not isinstance(parsed, dict):
        return _rpc_err(None, -32600, "invalid_request")

    req_id = _extract_id(parsed)
    method = parsed.get("method")
    if parsed.get("jsonrpc") != "2.0" or not isinstance(method, str):
        return _rpc_err(req_id, -32600, "invalid_request")

    if method == "ledger.balance":
        params = parsed.get("params")
        if not isinstance(params, dict):
            return _rpc_err(req_id, -32602, "invalid_params")
        account = params.get("account")
        if not isinstance(account, str) or len(account) == 0:
            return _rpc_err(req_id, -32602, "invalid_params")
        return _rpc_ok(req_id, {"account": account, "balance": ledger.get_balance(account)})

    if method == "ledger.history":
        params = parsed.get("params")
        if not isinstance(params, dict):
            return _rpc_err(req_id, -32602, "invalid_params")
        account = params.get("account")
        if not isinstance(account, str) or len(account) == 0:
            return _rpc_err(req_id, -32602, "invalid_params")
        limit: int | None = None
        if "limit" in params:
            raw_limit = params["limit"]
            if not _is_int(raw_limit) or raw_limit <= 0:
                return _rpc_err(req_id, -32602, "invalid_params")
            limit = raw_limit
        events: list[dict[str, object]] = [
            {"event_id": ev.event_id, "kind": ev.kind, "amount": ev.amount}
            for ev in ledger.account_history(account, limit)
        ]
        return _rpc_ok(req_id, {"account": account, "events": events})

    if method == "ledger.summary":
        if "params" in parsed:
            params = parsed["params"]
            if params is not None and (not isinstance(params, dict) or len(params) != 0):
                return _rpc_err(req_id, -32602, "invalid_params")
        accounts, events_count, total_balance = ledger.summary()
        return _rpc_ok(
            req_id,
            {
                "accounts": accounts,
                "events": events_count,
                "total_balance": total_balance,
            },
        )

    return _rpc_err(req_id, -32601, "method_not_found")
