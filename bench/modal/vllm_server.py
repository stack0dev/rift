"""Modal vLLM OpenAI-compatible server for open-source coding models in Rift.

Defaults to `Qwen/Qwen3-Coder-30B-A3B-Instruct` on a single H100 (fast MoE: ~3.3B active
params, native tool calling, 64k+ context, scale-to-zero between jobs). Override any setting
with environment variables before `modal deploy`:

    MODEL_ID=Qwen/Qwen3-Coder-30B-A3B-Instruct \
    GPU_TYPE=H100 \
    modal deploy bench/modal/vllm_server.py

Optional Bearer auth: create a Modal secret named `rift-vllm-key` containing `VLLM_API_KEY`:

    modal secret create rift-vllm-key VLLM_API_KEY="sk-rift-$(openssl rand -hex 16)"

Then pass `--api-key-env VLLM_API_KEY` to `packages/rift-agent` or `bench/harness`.
"""

import json
import os
import subprocess
import time
import urllib.error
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
VLLM_PORT = 8000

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
@modal.web_server(port=VLLM_PORT, startup_timeout=15 * 60)
def serve():
    cmd = [
        "vllm",
        "serve",
        MODEL_ID,
        "--host",
        "0.0.0.0",
        "--port",
        str(VLLM_PORT),
        "--served-model-name",
        SERVED_MODEL_NAME,
        "--max-model-len",
        str(MAX_MODEL_LEN),
        "--enable-prefix-caching",
        "--enable-auto-tool-choice",
        "--tool-call-parser",
        TOOL_CALL_PARSER,
        "--gpu-memory-utilization",
        "0.92",
    ]
    if MODEL_REVISION:
        cmd.extend(["--revision", MODEL_REVISION])
    api_key = os.environ.get("VLLM_API_KEY", "").strip()
    if api_key:
        cmd.extend(["--api-key", api_key])
    subprocess.Popen(cmd)


@app.local_entrypoint()
def smoke(base_url: str = "", api_key_env: str = "VLLM_API_KEY", wait_seconds: int = 900):
    """Verify the deployed endpoint serves /v1/models and OpenAI tool calling.

    Retries `/v1/models` up to `wait_seconds` (default 900s, matching startup_timeout) so a
    cold-starting Modal container can finish loading weights before running the tool probe.
    """
    url = (base_url or serve.get_web_url() or "").rstrip("/")
    if not url:
        raise SystemExit("Pass --base-url https://<workspace>--rift-vllm-serve.modal.run")
    api_key = os.environ.get(api_key_env, "").strip() if api_key_env else ""
    headers = {"Content-Type": "application/json"}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"

    deadline = time.monotonic() + max(10, wait_seconds)
    models = None
    last_err = None
    while time.monotonic() < deadline:
        req = urllib.request.Request(f"{url}/v1/models", headers=headers, method="GET")
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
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

    payload = {
        "model": SERVED_MODEL_NAME,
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
    with urllib.request.urlopen(req2, timeout=120) as resp2:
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
