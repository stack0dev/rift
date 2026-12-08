"""Modal vLLM OpenAI-compatible server for open-source coding models in Rift.

Defaults to `Qwen/Qwen3-Coder-30B-A3B-Instruct` on a single H100 (fast MoE: ~3.3B active
params, native tool calling, 64k+ context, scale-to-zero between jobs). Override any setting
with environment variables before `modal deploy`:

    USE_VLLM_API_KEY_SECRET=1 \
    MODEL_ID=Qwen/Qwen3-Coder-30B-A3B-Instruct \
    GPU_TYPE=H100 \
    modal deploy bench/modal/vllm_server.py

Authentication: when `USE_VLLM_API_KEY_SECRET=1` is set and the Modal secret `rift-vllm-key`
provides `VLLM_API_KEY`, vLLM binds only to loopback (`127.0.0.1:8001`) behind an ASGI
front-door proxy on port `8000` that enforces constant-time `Authorization: Bearer` checks on
every route and rejects non-`/v1/*` paths (including vLLM's unauthenticated `/invocations`).
"""

import hmac
import json
import os
import subprocess
import time
import urllib.error
import urllib.parse
import urllib.request

import modal

APP_NAME = os.environ.get("MODAL_APP_NAME", "rift-vllm")
MODEL_ID = os.environ.get("MODEL_ID", "Qwen/Qwen3-Coder-30B-A3B-Instruct")
MODEL_REVISION = os.environ.get("MODEL_REVISION", "")
SERVED_MODEL_NAME = os.environ.get("SERVED_MODEL_NAME", MODEL_ID)
GPU_TYPE = os.environ.get("GPU_TYPE", "H100")
MAX_MODEL_LEN = int(os.environ.get("MAX_MODEL_LEN", "65536"))
TOOL_CALL_PARSER = os.environ.get("TOOL_CALL_PARSER", "qwen3_coder")
SCALEDOWN_WINDOW = int(os.environ.get("SCALEDOWN_WINDOW", "300"))
MAX_CONCURRENT_INPUTS = int(os.environ.get("MAX_CONCURRENT_INPUTS", "16"))
PUBLIC_PORT = 8000
VLLM_INTERNAL_PORT = 8001

HF_CACHE_VOL = modal.Volume.from_name("rift-hf-cache", create_if_missing=True)
VLLM_CACHE_VOL = modal.Volume.from_name("rift-vllm-cache", create_if_missing=True)

vllm_image = (
    modal.Image.from_registry(
        "nvidia/cuda:12.8.0-devel-ubuntu22.04",
        add_python="3.12",
    )
    .entrypoint([])
    .uv_pip_install(
        "vllm>=0.11.0",
        "huggingface-hub>=0.30.0",
        "hf-transfer>=0.1.9",
        "httpx>=0.27.0",
        "starlette>=0.40.0",
        "uvicorn>=0.30.0",
    )
    .env(
        {
            "HF_HUB_ENABLE_HF_TRANSFER": "1",
            "HF_HOME": "/root/.cache/huggingface",
            "VLLM_CACHE_ROOT": "/root/.cache/vllm",
            "MODEL_ID": MODEL_ID,
            "MODEL_REVISION": MODEL_REVISION,
            "SERVED_MODEL_NAME": SERVED_MODEL_NAME,
            "MAX_MODEL_LEN": str(MAX_MODEL_LEN),
            "TOOL_CALL_PARSER": TOOL_CALL_PARSER,
        }
    )
)

app = modal.App(APP_NAME)


def _optional_secrets() -> list:
    secrets = []
    if os.environ.get("USE_VLLM_API_KEY_SECRET", "0") == "1":
        secrets.append(modal.Secret.from_name("rift-vllm-key"))
    if os.environ.get("USE_HF_TOKEN_SECRET", "0") == "1":
        secrets.append(modal.Secret.from_name("huggingface-secret"))
    return secrets


def _build_auth_proxy_app(api_key: str, upstream_base: str):
    """Builds a minimal ASGI proxy requiring Bearer auth on every route and allowing only /v1/*."""
    import contextlib
    import httpx
    from starlette.applications import Starlette
    from starlette.requests import Request
    from starlette.responses import JSONResponse, StreamingResponse
    from starlette.routing import Route

    expected_auth = f"Bearer {api_key}"
    hop_by_hop = {
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailers",
        "transfer-encoding",
        "upgrade",
        "host",
        "content-length",
    }
    client = httpx.AsyncClient(base_url=upstream_base, timeout=None)

    async def proxy(request: Request):
        auth = request.headers.get("authorization", "")
        if not hmac.compare_digest(auth, expected_auth):
            return JSONResponse({"error": "unauthorized"}, status_code=401)
        path = request.url.path
        if not path.startswith("/v1/"):
            return JSONResponse({"error": "not found"}, status_code=404)
        target = path + (f"?{request.url.query}" if request.url.query else "")
        fwd_headers = {
            k: v for k, v in request.headers.items() if k.lower() not in hop_by_hop
        }
        body = await request.body()
        req = client.build_request(
            request.method, target, headers=fwd_headers, content=body
        )
        upstream = await client.send(req, stream=True)
        resp_headers = {
            k: v
            for k, v in upstream.headers.items()
            if k.lower() not in hop_by_hop
        }

        async def iter_body():
            try:
                async for chunk in upstream.aiter_raw():
                    yield chunk
            finally:
                await upstream.aclose()

        return StreamingResponse(
            iter_body(), status_code=upstream.status_code, headers=resp_headers
        )

    @contextlib.asynccontextmanager
    async def lifespan(_app):
        try:
            yield
        finally:
            await client.aclose()

    return Starlette(
        routes=[
            Route("/{path:path}", proxy, methods=["GET", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "HEAD"]),
            Route("/", proxy, methods=["GET", "POST", "OPTIONS", "HEAD"]),
        ],
        lifespan=lifespan,
    )


@app.function(
    image=vllm_image,
    gpu=GPU_TYPE,
    scaledown_window=SCALEDOWN_WINDOW,
    timeout=30 * 60,
    volumes={
        "/root/.cache/huggingface": HF_CACHE_VOL,
        "/root/.cache/vllm": VLLM_CACHE_VOL,
    },
    secrets=_optional_secrets(),
)
@modal.concurrent(max_inputs=MAX_CONCURRENT_INPUTS)
@modal.web_server(port=PUBLIC_PORT, startup_timeout=15 * 60)
def serve():
    api_key = os.environ.get("VLLM_API_KEY", "").strip()
    vllm_host = "127.0.0.1" if api_key else "0.0.0.0"
    vllm_port = VLLM_INTERNAL_PORT if api_key else PUBLIC_PORT

    cmd = [
        "vllm",
        "serve",
        os.environ.get("MODEL_ID", MODEL_ID),
        "--host",
        vllm_host,
        "--port",
        str(vllm_port),
        "--served-model-name",
        os.environ.get("SERVED_MODEL_NAME", SERVED_MODEL_NAME),
        "--max-model-len",
        os.environ.get("MAX_MODEL_LEN", str(MAX_MODEL_LEN)),
        "--enable-prefix-caching",
        "--enable-auto-tool-choice",
        "--tool-call-parser",
        os.environ.get("TOOL_CALL_PARSER", TOOL_CALL_PARSER),
        "--gpu-memory-utilization",
        "0.92",
    ]
    rev = os.environ.get("MODEL_REVISION", MODEL_REVISION).strip()
    if rev:
        cmd.extend(["--revision", rev])
    if api_key:
        cmd.extend(["--api-key", api_key])
    proc = subprocess.Popen(cmd)

    if api_key:
        # Wait until local vLLM accepts requests before opening the public auth proxy port.
        upstream = f"http://127.0.0.1:{vllm_port}"
        wait_deadline = time.monotonic() + 14 * 60
        ready = False
        while time.monotonic() < wait_deadline:
            exit_code = proc.poll()
            if exit_code is not None:
                raise RuntimeError(f"vllm serve exited early with status {exit_code}")
            try:
                req = urllib.request.Request(
                    f"{upstream}/v1/models",
                    headers={"Authorization": f"Bearer {api_key}"},
                    method="GET",
                )
                with urllib.request.urlopen(req, timeout=5):
                    ready = True
                    break
            except Exception:
                time.sleep(2)
        if not ready:
            proc.terminate()
            raise RuntimeError("vllm serve failed to become ready before startup deadline")
        import threading
        import uvicorn

        proxy_app = _build_auth_proxy_app(api_key, upstream)
        server = uvicorn.Server(
            uvicorn.Config(proxy_app, host="0.0.0.0", port=PUBLIC_PORT, log_level="warning")
        )
        threading.Thread(target=server.run, daemon=True).start()


class _NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise urllib.error.HTTPError(
            req.full_url,
            code,
            f"refusing redirect to {newurl} for credential-bearing request",
            headers,
            fp,
        )


def _is_loopback_host(host: str) -> bool:
    h = (host or "").strip().lower()
    return h in ("127.0.0.1", "localhost", "::1", "[::1]")


def _opener_for(url: str, api_key: str) -> urllib.request.OpenerDirector:
    parsed = urllib.parse.urlparse(url)
    if api_key:
        if parsed.scheme != "https" and not _is_loopback_host(parsed.hostname or ""):
            raise SystemExit(
                f"Refusing to send API key over plaintext {parsed.scheme}:// to non-loopback host {parsed.hostname!r}"
            )
        return urllib.request.build_opener(_NoRedirectHandler())
    return urllib.request.build_opener()


@app.local_entrypoint()
def smoke(
    base_url: str = "",
    api_key_env: str = "VLLM_API_KEY",
    model: str = "",
    wait_seconds: int = 900,
):
    """Verify the deployed endpoint serves /v1/models, auth isolation, and OpenAI tool calling.

    Retries `/v1/models` up to `wait_seconds` (default 900s, matching startup_timeout) so a
    cold-starting Modal container can finish loading weights before running the tool probe.
    """
    url = (base_url or serve.get_web_url() or "").rstrip("/")
    if not url:
        raise SystemExit("Pass --base-url https://<workspace>--rift-vllm-serve.modal.run")
    api_key = os.environ.get(api_key_env, "").strip() if api_key_env else ""
    opener = _opener_for(url, api_key)
    headers = {"Content-Type": "application/json"}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"

    deadline = time.monotonic() + max(10, wait_seconds)
    models = None
    last_err = None
    while time.monotonic() < deadline:
        req = urllib.request.Request(f"{url}/v1/models", headers=headers, method="GET")
        try:
            with opener.open(req, timeout=30) as resp:
                models = json.loads(resp.read().decode("utf-8"))
                break
        except urllib.error.HTTPError as exc:
            if exc.code in (401, 403):
                raise SystemExit(
                    f"Authentication failed ({exc.code}); set {api_key_env} before running smoke."
                ) from exc
            last_err = f"HTTP {exc.code}"
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            last_err = str(exc)
        time.sleep(5)
    if models is None:
        raise SystemExit(f"Timed out waiting for {url}/v1/models (last error: {last_err})")
    print("models:", json.dumps(models, indent=2))

    # When Bearer auth is configured, verify unauthenticated `/invocations` is rejected.
    if api_key:
        unauth_req = urllib.request.Request(
            f"{url}/invocations",
            data=b"{}",
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        try:
            with opener.open(unauth_req, timeout=15) as unauth_resp:
                raise SystemExit(
                    f"Security check failed: unauthenticated /invocations returned HTTP {unauth_resp.status}"
                )
        except urllib.error.HTTPError as exc:
            if exc.code not in (401, 403, 404):
                raise SystemExit(
                    f"Unexpected status {exc.code} from unauthenticated /invocations probe"
                ) from exc

    advertised = [m.get("id") for m in (models.get("data") or []) if isinstance(m, dict) and m.get("id")]
    target_model = model.strip() or (advertised[0] if advertised else SERVED_MODEL_NAME)

    payload = {
        "model": target_model,
        "temperature": 0.0,
        "messages": [
            {"role": "user", "content": "Call the `rift_verify` tool on the current workspace."}
        ],
        "tools": [
            {
                "type": "function",
                "function": {
                    "name": "rift_verify",
                    "description": "Verify the Rift project in one call.",
                    "parameters": {"type": "object", "properties": {}},
                },
            }
        ],
        "tool_choice": "auto",
    }
    req2 = urllib.request.Request(
        f"{url}/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    with opener.open(req2, timeout=120) as resp2:
        reply = json.loads(resp2.read().decode("utf-8"))
    msg = (reply.get("choices") or [{}])[0].get("message") or {}
    tool_calls = msg.get("tool_calls") or []
    print("tool_calls:", json.dumps(tool_calls, indent=2))

    matched = False
    for tc in tool_calls:
        fn = (tc or {}).get("function") or {}
        if fn.get("name") == "rift_verify":
            raw_args = fn.get("arguments", "{}")
            try:
                parsed_args = json.loads(raw_args) if isinstance(raw_args, str) else raw_args
            except json.JSONDecodeError as exc:
                raise SystemExit(f"rift_verify tool call had invalid JSON arguments: {raw_args!r}") from exc
            if not isinstance(parsed_args, dict):
                raise SystemExit(f"rift_verify tool call arguments must be a JSON object: {parsed_args!r}")
            matched = True
            break
    if not matched:
        raise SystemExit("Smoke test failed: model did not emit a valid `rift_verify` tool call.")
