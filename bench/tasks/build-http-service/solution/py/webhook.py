from __future__ import annotations

from dataclasses import dataclass
import hashlib
import hmac
import json
import re
from typing import Literal, TypeGuard

from ledger import Ledger, LedgerEvent

_INT_RE = re.compile(r"^-?\d+$")
_HEX64_RE = re.compile(r"^[0-9a-fA-F]{64}$")


@dataclass(frozen=True)
class HttpReply:
    status: int
    body: str


@dataclass(frozen=True)
class _ParsedSig:
    ts: int
    sig_bytes: bytes


def _is_int(val: object) -> TypeGuard[int]:
    return isinstance(val, int) and not isinstance(val, bool)


def _json_str(obj: dict[str, object]) -> str:
    return json.dumps(obj, separators=(",", ":"), ensure_ascii=False)


def _parse_strict_int(raw: str) -> int | None:
    s = raw.strip()
    if not _INT_RE.fullmatch(s):
        return None
    try:
        return int(s, 10)
    except ValueError:
        return None


def _parse_sig_header(raw: str) -> _ParsedSig | None:
    ts: int | None = None
    v1: str | None = None
    for part in raw.split(","):
        item = part.strip()
        if item.startswith("t="):
            ts = _parse_strict_int(item[2:])
            if ts is None:
                return None
        elif item.startswith("v1="):
            v1 = item[3:]
    if ts is None or v1 is None or not _HEX64_RE.fullmatch(v1):
        return None
    sig_bytes = bytes.fromhex(v1)
    if len(sig_bytes) != 32:
        return None
    return _ParsedSig(ts=ts, sig_bytes=sig_bytes)


def handle_webhook(
    ledger: Ledger,
    secret: str,
    headers: dict[str, str],
    raw_body: bytes,
) -> HttpReply:
    sig_raw = headers.get("x-signature")
    now_raw = headers.get("x-now-epoch")
    if sig_raw is None or now_raw is None:
        return HttpReply(status=401, body=_json_str({"error": "invalid_signature"}))

    now_epoch = _parse_strict_int(now_raw)
    parsed_sig = _parse_sig_header(sig_raw)
    if now_epoch is None or parsed_sig is None:
        return HttpReply(status=401, body=_json_str({"error": "invalid_signature"}))

    if abs(now_epoch - parsed_sig.ts) > 300:
        return HttpReply(status=401, body=_json_str({"error": "timestamp_out_of_range"}))

    signed_payload = f"{parsed_sig.ts}.".encode("utf-8") + raw_body
    expected = hmac.new(secret.encode("utf-8"), signed_payload, hashlib.sha256).digest()
    if not hmac.compare_digest(expected, parsed_sig.sig_bytes):
        return HttpReply(status=401, body=_json_str({"error": "invalid_signature"}))

    try:
        body_text = raw_body.decode("utf-8")
        parsed_body: object = json.loads(body_text)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return HttpReply(status=400, body=_json_str({"error": "invalid_payload"}))

    if not isinstance(parsed_body, dict):
        return HttpReply(status=400, body=_json_str({"error": "invalid_payload"}))

    event_id = parsed_body.get("event_id")
    kind_raw = parsed_body.get("kind")
    account = parsed_body.get("account")
    amount = parsed_body.get("amount")

    if (
        not isinstance(event_id, str)
        or len(event_id) == 0
        or (kind_raw != "credit" and kind_raw != "debit")
        or not isinstance(account, str)
        or len(account) == 0
        or not _is_int(amount)
        or amount <= 0
    ):
        return HttpReply(status=400, body=_json_str({"error": "invalid_payload"}))

    kind: Literal["credit", "debit"] = kind_raw
    outcome = ledger.apply_event(
        LedgerEvent(event_id=event_id, kind=kind, account=account, amount=amount)
    )
    if outcome.tag == "accepted":
        return HttpReply(
            status=201,
            body=_json_str({"status": "accepted", "event_id": event_id, "balance": outcome.balance}),
        )
    if outcome.tag == "duplicate":
        return HttpReply(
            status=200,
            body=_json_str({"status": "duplicate", "event_id": event_id, "balance": outcome.balance}),
        )
    if outcome.tag == "conflict":
        return HttpReply(
            status=409,
            body=_json_str({"error": "idempotency_conflict", "event_id": event_id}),
        )
    return HttpReply(
        status=422,
        body=_json_str({"error": "insufficient_funds", "balance": outcome.balance}),
    )
