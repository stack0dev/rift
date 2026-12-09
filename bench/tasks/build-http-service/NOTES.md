# build-http-service notes

Greenfield multi-file HTTP/1.1 + HMAC-SHA256 webhook + JSON-RPC 2.0 service tested via a black-box Python HTTP client.
- Tests real systems/protocol work: TCP/HTTP framing, Content-Length handling, constant-time HMAC-SHA256 verification, replay window, idempotency vs conflict (200 vs 409), overdraft guard (422), JSON-RPC 2.0 error taxonomy (-32700/-32600/-32601/-32602), and clean shutdown.
