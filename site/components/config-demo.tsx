"use client";

import React, { useEffect, useRef, useState } from "react";
import type { RiftWasmExports } from "@/public/wasm/service";

// rift build examples/config --wasm --js -o site/public/wasm/service.wasm
const LIMIT = 2048;
const EXAMPLE = `[service]
name = "orders-api"
port = 8443
tls = true`;

const CASES = [
  ["Reset", EXAMPLE],
  ["Invalid port", EXAMPLE.replace("8443", "70000")],
  ["Duplicate key", EXAMPLE + "\nport = 8080"],
] as const;

type Result = ReturnType<RiftWasmExports["validate"]>;

function Output({ result }: { result: Result | null }) {
  if (!result) return <span className="text-muted">Checking…</span>;
  if (!result.ok) return (
    <span className="text-err">Err{"(\n  "}{JSON.stringify(result.error)}{"\n)"}</span>
  );
  const { name, port, tls } = result.value;
  return (
    <>
      <span className="text-ok">Ok</span>{"(Service {\n  name: "}
      <span className="text-str">{JSON.stringify(name)}</span>{",\n  port: "}
      <span className="text-num">{String(port)}</span>{",\n  tls: "}
      <span className="text-kw">{String(tls)}</span>{"\n})"}
    </>
  );
}

export function ConfigDemo({ active }: { active: boolean }) {
  const [input, setInput] = useState(EXAMPLE);
  const sdk = useRef<Promise<RiftWasmExports> | null>(null);
  const [result, setResult] = useState<Result | null>(null);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!active || input.length > LIMIT) return;
    let cancelled = false;
    const timeout = window.setTimeout(async () => {
      try {
        const url = new URL("/wasm/service.mjs", window.location.href).href;
        sdk.current ??= import(/* webpackIgnore: true */ url)
          .then(({ instantiate }) => instantiate());
        const service = await sdk.current;
        if (!cancelled) setResult(service.validate(input));
      } catch {
        sdk.current = null;
        if (!cancelled) setFailed(true);
      }
    }, 120);
    return () => {
      cancelled = true;
      window.clearTimeout(timeout);
    };
  }, [active, input, attempt]);

  function edit(value: string) {
    if (value !== input) {
      setInput(value);
      setFailed(false);
      setResult(null);
    }
  }

  function retry() {
    setFailed(false);
    setAttempt((n) => n + 1);
  }

  return (
    <>
      <p className="text-muted mb-5">
        Edit the service name, port or TLS setting. Rift checks the TOML in your browser.
      </p>
      <div className="grid gap-4 md:grid-cols-2">
        <div className="border-rule-strong bg-code min-w-0 border">
          <label htmlFor="service-config" className="border-rule text-muted block border-b px-4 py-3 text-xs">
            service.toml
          </label>
          <textarea
            id="service-config"
            aria-describedby="service-check"
            className="text-code-fg block min-h-44 w-full resize-y bg-transparent px-4 py-3 text-base leading-7 md:text-sm"
            value={input}
            spellCheck={false}
            autoCapitalize="off"
            autoCorrect="off"
            onChange={(event) => edit(event.currentTarget.value)}
          />
        </div>
        <div className="border-rule-strong bg-code min-w-0 border" role="status" id="service-check">
          <div className="border-rule text-muted border-b px-4 py-3 text-xs">
            Result&lt;Service, Text&gt;
          </div>
          {input.length > LIMIT ? (
            <p className="text-err px-4 py-3">Use up to {LIMIT} characters in this demo.</p>
          ) : failed ? (
            <p className="text-err px-4 py-3">
              The WebAssembly demo could not run.{" "}
              <button onClick={retry} className="cursor-pointer underline">Retry</button>
            </p>
          ) : (
            <pre className="text-code-fg min-h-44 px-4 py-3 text-sm leading-7 wrap-anywhere whitespace-pre-wrap">
              <Output result={result} />
            </pre>
          )}
        </div>
      </div>
      <div className="mt-4 flex flex-wrap items-baseline gap-x-5 gap-y-3 text-[13px]">
        {CASES.map(([label, text]) => (
          <button key={label} onClick={() => edit(text)} className="text-fg-2 hover:text-signal cursor-pointer underline underline-offset-4">
            {label}
          </button>
        ))}
        <a href="https://github.com/stack0dev/rift/blob/main/examples/config/service.rift"
           className="text-muted hover:text-fg underline underline-offset-4 md:ml-auto">
          View Rift source ↗
        </a>
      </div>
    </>
  );
}
