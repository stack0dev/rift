"use client";

import React, { useEffect, useMemo, useRef, useState } from "react";
import { tokenizeJson, tokenLines, type Token } from "@/components/rift-ui-inspect";

// Built from packages/rift-ui with:
//   rift build --wasm --js packages/rift-ui --entry demo.wasm_entry -o site/public/wasm/rift-ui/demo.wasm
// The memory stays flat only with the reference-counted free-list allocator in the Wasm backend.
// dom.mjs is a copy of packages/rift-ui/runtime/dom.mjs.
const DEMO_MJS = "/wasm/rift-ui/demo.mjs";
const DOM_MJS = "/wasm/rift-ui/dom.mjs";
const DEMO_WASM = "/wasm/rift-ui/demo.wasm";

type Sdk = {
  wasm_init(): string;
  wasm_step(stateJson: string, kind: string, targetId: string, payload: string): string;
};

type App = {
  dispatch(kind: string, targetId: string, payload?: string): unknown;
  unmount(): void;
};

type Patch = { op: string; patches?: Patch[] };

type Snapshot = { patches: Patch[]; initial: boolean };

type LastStep = { ms: number; changes: number };

type Status = "loading" | "running" | "error";

const STATUS_DOT: Record<Status, string> = {
  loading: "bg-faint",
  running: "bg-ok",
  error: "bg-err",
};

const STATUS_TEXT: Record<Status, string> = {
  loading: "loading",
  running: "running",
  error: "did not load",
};

const FIRST_LOAD = "// Rift drew the whole board on the first load.\n// Add a task or complete one to see the changes.";

/** The changes themselves. A patch_child only addresses a child, so list what it carries. */
function leafPatches(patches: Patch[] | undefined): Patch[] {
  return (patches ?? []).flatMap((p) => (p.op === "patch_child" ? leafPatches(p.patches) : [p]));
}

function changeTokens(snap: Snapshot | null): Token[] {
  if (!snap) return [["t-comment", "Loading demo.wasm…"]];
  if (snap.initial) return [["t-comment", FIRST_LOAD]];
  // One change on each line. JSON escapes a newline inside a string, so each real newline is formatting.
  return tokenizeJson(snap.patches.map((p) => JSON.stringify(p, null, 1).replace(/\n\s*/g, " ")).join("\n"));
}

export function RiftUiDemo() {
  const mountRef = useRef<HTMLDivElement>(null);
  const codeRef = useRef<HTMLPreElement>(null);
  const appRef = useRef<App | null>(null);

  const [status, setStatus] = useState<Status>("loading");
  const [error, setError] = useState("");
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [last, setLast] = useState<LastStep | null>(null);

  useEffect(() => {
    let cancelled = false;

    (async () => {
      // Runtime URLs, so the bundler leaves these imports for the browser.
      const demoUrl = DEMO_MJS;
      const domUrl = DOM_MJS;
      const [{ instantiate }, { mountRiftUi }] = await Promise.all([
        import(/* webpackIgnore: true */ demoUrl),
        import(/* webpackIgnore: true */ domUrl),
      ]);
      const sdk: Sdk = await instantiate(new URL(DEMO_WASM, window.location.href));
      if (cancelled || !mountRef.current) return;

      const wrapped = {
        wasm_init() {
          setSnap({ patches: [], initial: true });
          return sdk.wasm_init();
        },
        wasm_step(stateJson: string, kind: string, targetId: string, payload: string) {
          const t0 = performance.now();
          const raw = sdk.wasm_step(stateJson, kind, targetId, payload);
          const ms = performance.now() - t0;
          const patches = leafPatches(JSON.parse(raw).patches);
          setSnap({ patches, initial: false });
          setLast({ ms, changes: patches.length });
          if (codeRef.current) codeRef.current.scrollTop = 0;
          return raw;
        },
      };

      appRef.current = mountRiftUi(wrapped, mountRef.current);
      setStatus("running");
    })().catch((err: unknown) => {
      if (cancelled) return;
      setError(err instanceof Error ? err.message : String(err));
      setStatus("error");
    });

    return () => {
      cancelled = true;
      appRef.current?.unmount();
      appRef.current = null;
    };
  }, []);

  const lines = useMemo(() => tokenLines(changeTokens(snap)), [snap]);

  return (
    <div className="grid grid-cols-1 items-stretch gap-5 lg:grid-cols-2">
      <section className="panel flex min-w-0 flex-col">
        <div className="border-rule flex min-h-[48px] items-center justify-between gap-3 border-b px-[18px] py-2.5">
          <h3 className="text-sm font-medium">Task board</h3>
          <span className="text-muted inline-flex items-center gap-2 text-xs whitespace-nowrap">
            <span className={`size-[7px] rounded-full ${STATUS_DOT[status]}`} />
            {STATUS_TEXT[status]}
          </span>
        </div>
        <div className="flex-1 p-4 sm:p-5">
          {status !== "running" && (
            <div className="text-muted grid min-h-[300px] place-items-center text-[13px]">
              {status === "error" ? `demo.wasm did not load: ${error}` : "Loading demo.wasm…"}
            </div>
          )}
          <div ref={mountRef} className="rui-mount" />
        </div>
      </section>

      <section className="screen flex min-w-0 flex-col">
        <div className="border-screen-rule flex min-h-[48px] items-center justify-between gap-3 border-b px-[18px] py-2.5">
          <h3 className="text-screen-fg text-sm font-medium">Changes sent to the page</h3>
          <span className="text-screen-dim text-xs whitespace-nowrap tabular-nums" aria-live="polite">
            {last
              ? `${last.changes} ${last.changes === 1 ? "change" : "changes"} in ${last.ms.toFixed(2)} ms`
              : "no changes yet"}
          </span>
        </div>
        <pre
          ref={codeRef}
          tabIndex={0}
          aria-label="Changes from the last update"
          className="rui-code text-screen-fg h-[340px] min-w-0 flex-1 overflow-auto py-3.5 font-mono text-[12.5px] leading-[1.65]"
        >
          {lines.map((line, i) => (
            <span key={i} className="line">
              {line.map(([cls, text], j) => (cls ? <span key={j} className={cls}>{text}</span> : text))}
            </span>
          ))}
        </pre>
      </section>
    </div>
  );
}
