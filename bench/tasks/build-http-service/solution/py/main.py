from __future__ import annotations

from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import sys
import threading

from ledger import Ledger
from rpc import handle_rpc
from webhook import handle_webhook

MAX_BODY_BYTES = 1048576


@dataclass(frozen=True)
class _Options:
    port: int
    secret: str


def _parse_args(argv: list[str]) -> _Options:
    port = 0
    secret = ""
    i = 0
    while i < len(argv):
        if argv[i] == "--port" and i + 1 < len(argv):
            try:
                port = int(argv[i + 1], 10)
            except ValueError:
                sys.exit(1)
            i += 2
        elif argv[i] == "--secret" and i + 1 < len(argv):
            secret = argv[i + 1]
            i += 2
        else:
            i += 1
    if not secret or port < 0 or port > 65535:
        sys.exit(1)
    return _Options(port=port, secret=secret)


class _LedgerServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(
        self,
        server_address: tuple[str, int],
        handler_cls: type[BaseHTTPRequestHandler],
        ledger: Ledger,
        secret: str,
    ) -> None:
        self.ledger = ledger
        self.secret = secret
        super().__init__(server_address, handler_cls)


class _Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format: str, *args: object) -> None:
        return

    def _srv(self) -> _LedgerServer:
        assert isinstance(self.server, _LedgerServer)
        return self.server

    def _send_json(self, status: int, body: str) -> None:
        data = body.encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(data)
        self.wfile.flush()
        self.close_connection = True

    def _read_body(self) -> bytes | None:
        raw_len = self.headers.get("Content-Length")
        if raw_len is None:
            return b""
        try:
            length = int(raw_len.strip(), 10)
        except ValueError:
            self._send_json(400, json.dumps({"error": "invalid_payload"}, separators=(",", ":")))
            return None
        if length < 0:
            self._send_json(400, json.dumps({"error": "invalid_payload"}, separators=(",", ":")))
            return None
        if length > MAX_BODY_BYTES:
            self._send_json(413, json.dumps({"error": "payload_too_large"}, separators=(",", ":")))
            return None
        if length == 0:
            return b""
        return self.rfile.read(length)

    def _headers_lower(self) -> dict[str, str]:
        out: dict[str, str] = {}
        for k, v in self.headers.items():
            kl = k.lower()
            if kl not in out:
                out[kl] = v
        return out

    def _not_found(self) -> None:
        self._send_json(404, json.dumps({"error": "not_found"}, separators=(",", ":")))

    def do_GET(self) -> None:
        srv = self._srv()
        if self.path == "/health":
            body = json.dumps(
                {"ok": True, "events": srv.ledger.accepted_count()},
                separators=(",", ":"),
            )
            self._send_json(200, body)
            return
        self._not_found()

    def do_POST(self) -> None:
        srv = self._srv()
        body = self._read_body()
        if body is None:
            return
        if self.path == "/webhooks/events":
            reply = handle_webhook(srv.ledger, srv.secret, self._headers_lower(), body)
            self._send_json(reply.status, reply.body)
            return
        if self.path == "/rpc":
            self._send_json(200, handle_rpc(srv.ledger, body))
            return
        if self.path == "/shutdown":
            self._send_json(200, json.dumps({"ok": True}, separators=(",", ":")))
            threading.Thread(target=srv.shutdown, daemon=True).start()
            return
        self._not_found()

    def do_PUT(self) -> None:
        self._not_found()

    def do_DELETE(self) -> None:
        self._not_found()

    def do_PATCH(self) -> None:
        self._not_found()

    def do_HEAD(self) -> None:
        self._not_found()

    def do_OPTIONS(self) -> None:
        self._not_found()


def main() -> None:
    opts = _parse_args(sys.argv[1:])
    ledger = Ledger()
    server = _LedgerServer(("127.0.0.1", opts.port), _Handler, ledger=ledger, secret=opts.secret)
    bound_port = server.server_address[1]
    sys.stdout.write(f"READY {bound_port}\n")
    sys.stdout.flush()
    try:
        server.serve_forever(poll_interval=0.05)
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
