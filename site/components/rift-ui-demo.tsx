"use client";

import React, { useEffect, useMemo, useRef, useState } from "react";
import { tokenizeA11y, tokenizeHtml, tokenizeJson, tokenLines, type Token } from "@/components/rift-ui-inspect";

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
  memory: WebAssembly.Memory;
};

type App = {
  dispatch(kind: string, targetId: string, payload?: string): unknown;
  unmount(): void;
};

type Cmd = { op?: string; target?: string; commands?: Cmd[] };
type Patch = { op: string; patches?: Patch[] };

type Snapshot = {
  state: unknown;
  patches: Patch[];
  cmd: Cmd;
  html: string;
  a11y: string;
  audit_count: number;
  initial: boolean;
};

type Telemetry = {
  steps: number;
  totalMs: number;
  lastMs: number | null;
  lastLabel: string;
  memBytes: number;
  memDelta: number;
  event: string;
  patches: string;
  took: string;
};

type Tab = "patches" | "a11y" | "html" | "state";

const TABS: { id: Tab; label: string }[] = [
  { id: "patches", label: "Patches" },
  { id: "a11y", label: "A11y Tree" },
  { id: "html", label: "SSR HTML" },
  { id: "state", label: "State" },
];

const STAGES = ["update", "view", "diff", "audit", "ssr"];

type Status = "loading" | "running" | "error";

const STATUS_DOT: Record<Status, string> = {
  loading: "bg-faint",
  running: "bg-ok shadow-[0_0_0_3px_color-mix(in_srgb,var(--color-ok)_15%,transparent)]",
  error: "bg-err",
};

const STATUS_TEXT: Record<Status, string> = {
  loading: "loading",
  running: "running",
  error: "did not load",
};

type CopyState = "" | "ok" | "fail";

const COPY_TEXT: Record<CopyState, string> = { "": "Copy", ok: "Copied", fail: "Copy failed" };

const nf = new Intl.NumberFormat("en-US");

function fmtMs(ms: number): string {
  return ms < 10 ? ms.toFixed(2) : ms.toFixed(1);
}

function fmtMiB(bytes: number): string {
  return (bytes / (1024 * 1024)).toFixed(2);
}

function plural(n: number, word: string, many = `${word}s`): string {
  return `${n} ${n === 1 ? word : many}`;
}

function signed(n: number): string {
  return `${n > 0 ? "+" : ""}${nf.format(n)}`;
}

function cmdLabel(cmd: Cmd | undefined): string {
  if (!cmd?.op) return "cmd: noop";
  if (cmd.op === "batch") return `cmd: batch(${(cmd.commands ?? []).length})`;
  return `cmd: ${cmd.op}${cmd.target ? `(${cmd.target})` : ""}`;
}

/** Leaf patches. A patch_child only addresses a child, so count what it carries. */
function countPatches(patches: Patch[] | undefined): number {
  let n = 0;
  for (const p of patches ?? []) n += p.op === "patch_child" ? countPatches(p.patches) : 1;
  return n;
}

/** Restarts a one-shot CSS class, so the same animation plays again on every step. */
function replay(el: HTMLElement | null, cls: string, ms?: number): void {
  if (!el) return;
  el.classList.remove(cls);
  void el.offsetWidth;
  el.classList.add(cls);
  if (ms !== undefined) setTimeout(() => el.classList.remove(cls), ms);
}

function inspectorTokens(snap: Snapshot | null, tab: Tab): { raw: string; tokens: Token[] } {
  if (!snap) return { raw: "", tokens: [["t-comment", "Loading demo.wasm…"]] };
  if (tab === "patches") {
    if (snap.initial) {
      const raw =
        "// Initial mount: wasm_init() returned the whole tree, so there are no patches yet.\n// Use the app to see the patches that wasm_step() returns.";
      return { raw, tokens: [["t-comment", raw]] };
    }
    const raw = JSON.stringify(snap.patches, null, 2);
    return { raw, tokens: tokenizeJson(raw) };
  }
  if (tab === "a11y") return { raw: snap.a11y, tokens: tokenizeA11y(snap.a11y) };
  if (tab === "html") return { raw: snap.html, tokens: tokenizeHtml(snap.html) };
  const raw = JSON.stringify(snap.state, null, 2);
  return { raw, tokens: tokenizeJson(raw) };
}

export function RiftUiDemo() {
  const mountRef = useRef<HTMLDivElement>(null);
  const pipelineRef = useRef<HTMLDivElement>(null);
  const stepsRef = useRef<HTMLDivElement>(null);
  const msRef = useRef<HTMLDivElement>(null);
  const memRef = useRef<HTMLDivElement>(null);
  const eventChipRef = useRef<HTMLSpanElement>(null);
  const codeRef = useRef<HTMLPreElement>(null);
  const appRef = useRef<App | null>(null);
  const sdkRef = useRef<Sdk | null>(null);
  const burstRef = useRef(false);
  const lastRef = useRef<Omit<Snapshot, "initial"> | null>(null);
  const statsRef = useRef({ steps: 0, totalMs: 0, baseline: 0, lastStepMs: null as number | null, lastStepLabel: "" });

  const [status, setStatus] = useState<Status>("loading");
  const [error, setError] = useState("");
  const [wasmBytes, setWasmBytes] = useState<number | null>(null);
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [tele, setTele] = useState<Telemetry | null>(null);
  const [stress, setStress] = useState<{ ran: number; ms: number; delta: number } | null>(null);
  const [tab, setTab] = useState<Tab>("patches");
  const [copied, setCopied] = useState<CopyState>("");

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
      sdkRef.current = sdk;

      const entry = performance.getEntriesByName(new URL(DEMO_WASM, window.location.href).href)[0] as
        | PerformanceResourceTiming
        | undefined;
      if (entry?.decodedBodySize) setWasmBytes(entry.decodedBodySize);

      const memNow = () => {
        const bytes = sdk.memory.buffer.byteLength;
        return { memBytes: bytes, memDelta: bytes - statsRef.current.baseline };
      };

      const wrapped = {
        wasm_init() {
          const t0 = performance.now();
          const raw = sdk.wasm_init();
          const dt = performance.now() - t0;
          const parsed = JSON.parse(raw);
          statsRef.current.baseline = sdk.memory.buffer.byteLength;
          setSnap({ ...parsed, patches: [], cmd: { op: "noop" }, initial: true });
          setTele({
            steps: 0,
            totalMs: 0,
            lastMs: null,
            lastLabel: "waiting for first step",
            ...memNow(),
            event: "event: wasm_init()",
            patches: "initial mount",
            took: `wasm_init() ${fmtMs(dt)} ms`,
          });
          return raw;
        },
        wasm_step(stateJson: string, kind: string, targetId: string, payload: string) {
          const t0 = performance.now();
          const raw = sdk.wasm_step(stateJson, kind, targetId, payload);
          const dt = performance.now() - t0;
          const s = statsRef.current;
          s.steps += 1;
          s.totalMs += dt;
          s.lastStepMs = dt;
          s.lastStepLabel = `${kind}(${targetId})`;
          const parsed = JSON.parse(raw);
          lastRef.current = parsed;
          // During the stress test the readouts update once, at the end.
          if (burstRef.current) return raw;
          const n = countPatches(parsed.patches);
          setSnap({ ...parsed, initial: false });
          setTele({
            steps: s.steps,
            totalMs: s.totalMs,
            lastMs: dt,
            lastLabel: `${kind}(${targetId})`,
            ...memNow(),
            event: `event: ${kind}(${targetId}${payload ? `, ${JSON.stringify(payload)}` : ""})`,
            patches: `patches: ${n}`,
            took: `wasm_step() ${fmtMs(dt)} ms · ${plural(n, "patch", "patches")}`,
          });
          replay(stepsRef.current, "flash", 120);
          replay(msRef.current, "flash", 120);
          replay(eventChipRef.current, "hot", 120);
          replay(pipelineRef.current, "run");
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

  const runStress = () => {
    const app = appRef.current;
    const sdk = sdkRef.current;
    if (!app || !sdk) return;
    const s = statsRef.current;
    const memBefore = sdk.memory.buffer.byteLength;
    const stepsBefore = s.steps;
    const filters = ["filter:active", "filter:done", "filter:all"];
    burstRef.current = true;
    const t0 = performance.now();
    try {
      for (let i = 0; i < 200; i++) app.dispatch("click", filters[i % filters.length], "");
    } finally {
      burstRef.current = false;
    }
    const ms = performance.now() - t0;
    const bytes = sdk.memory.buffer.byteLength;
    const delta = bytes - memBefore;
    const ran = s.steps - stepsBefore;
    const last = lastRef.current;
    if (last) setSnap({ ...last, initial: false });
    setStress({ ran, ms, delta });
    setTele({
      steps: s.steps,
      totalMs: s.totalMs,
      lastMs: s.lastStepMs,
      lastLabel: s.lastStepLabel || "wasm_step()",
      memBytes: bytes,
      memDelta: bytes - s.baseline,
      event: `${ran} steps in ${ms.toFixed(1)} ms (Δmem = ${delta} B)`,
      patches: `patches: ${countPatches(last?.patches)}`,
      took: `${ran} × wasm_step() in ${ms.toFixed(1)} ms`,
    });
    replay(stepsRef.current, "flash", 120);
    replay(msRef.current, "flash", 120);
    replay(memRef.current, "flash", 120);
    replay(eventChipRef.current, "hot", 120);
    replay(pipelineRef.current, "run");
  };

  const { raw, lines } = useMemo(() => {
    const { raw, tokens } = inspectorTokens(snap, tab);
    return { raw, lines: tokenLines(tokens) };
  }, [snap, tab]);

  const selectTab = (next: Tab) => {
    setTab(next);
    if (codeRef.current) codeRef.current.scrollTop = 0;
  };

  const onTabKey = (ev: React.KeyboardEvent<HTMLButtonElement>, i: number) => {
    if (ev.key !== "ArrowRight" && ev.key !== "ArrowLeft") return;
    ev.preventDefault();
    const next = (i + (ev.key === "ArrowRight" ? 1 : TABS.length - 1)) % TABS.length;
    selectTab(TABS[next].id);
    const buttons = ev.currentTarget.parentElement?.querySelectorAll("button");
    (buttons?.[next] as HTMLButtonElement | undefined)?.focus();
  };

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(raw);
      setCopied("ok");
    } catch {
      setCopied("fail");
    }
    setTimeout(() => setCopied(""), 1400);
  };

  const audit = snap?.audit_count ?? 0;
  const auditClean = audit === 0;

  return (
    <div>
      <dl className="panel grid grid-cols-1 overflow-hidden rounded-[14px] sm:grid-cols-[1fr_0.7fr_1.55fr]">
        <div className="border-rule min-w-0 px-4 py-3.5 sm:px-[18px]">
          <dt className="text-muted text-xs">Binary</dt>
          <dd className="truncate font-mono text-sm font-medium tracking-[-0.02em]">
            demo.wasm · {wasmBytes ? `${nf.format(wasmBytes)} B` : "66 KB"}
          </dd>
        </div>
        <div className="border-rule min-w-0 border-t px-4 py-3.5 sm:border-t-0 sm:border-l sm:px-[18px]">
          <dt className="text-muted text-xs">JS dependencies</dt>
          <dd className="font-mono text-sm font-medium">0</dd>
        </div>
        <div className="border-rule min-w-0 border-t px-4 py-3.5 sm:border-t-0 sm:border-l sm:px-[18px]">
          <dt className="text-muted text-xs">Runs in the binary on every event</dt>
          <dd className="font-mono text-sm font-medium tracking-[-0.02em]">update → view → diff → audit → SSR</dd>
        </div>
      </dl>

      <section className="screen mt-3 overflow-hidden rounded-[14px]" aria-label="Live telemetry">
        <div className="grid grid-cols-2 sm:grid-cols-4">
          <Readout ref={stepsRef} label="Steps" foot={tele && tele.steps > 0 ? `avg ${fmtMs(tele.totalMs / tele.steps)} ms per step` : "wasm_step() calls"}>
            {nf.format(tele?.steps ?? 0)}
          </Readout>
          <Readout ref={msRef} label="Last step" foot={tele?.lastLabel ?? "waiting for first step"} border>
            {tele?.lastMs != null ? (
              <>
                {fmtMs(tele.lastMs)}
                <small>ms</small>
              </>
            ) : (
              "—"
            )}
          </Readout>
          <Readout
            ref={memRef}
            label="Wasm memory"
            foot={
              tele ? (
                <>
                  {nf.format(tele.memBytes)} B ·{" "}
                  <span className={tele.memDelta === 0 ? "text-screen-ok" : "text-screen-err"}>
                    Δ {signed(tele.memDelta)} B
                  </span>
                </>
              ) : (
                "memory.buffer.byteLength"
              )
            }
            border
            top
          >
            {tele ? fmtMiB(tele.memBytes) : "—"}
            <small>MiB</small>
          </Readout>
          <Readout label="A11y issues" foot="audit_tree() on every step" border top tone={auditClean ? "ok" : "err"}>
            {audit}
          </Readout>
        </div>
        <div
          ref={pipelineRef}
          className="rui-pipeline border-screen-rule bg-screen-2 flex items-center overflow-x-auto border-t px-3.5 py-2.5 [scrollbar-width:none]"
          aria-hidden="true"
        >
          <span className="text-screen-faint px-1.5 font-mono text-[11.5px] whitespace-nowrap">event</span>
          {STAGES.map((stage, i) => (
            <React.Fragment key={stage}>
              <span className="bg-screen-rule mx-1 h-px w-[18px] flex-none" />
              <span className="rui-stage" style={{ "--d": `${i * 60}ms` } as React.CSSProperties}>
                {stage}
              </span>
            </React.Fragment>
          ))}
          <span className="bg-screen-rule mx-1 h-px w-[18px] flex-none" />
          <span className="text-screen-faint px-1.5 font-mono text-[11.5px] whitespace-nowrap">patches → DOM</span>
          <span className="text-screen-dim ml-auto hidden pl-4 font-mono text-[11.5px] whitespace-nowrap tabular-nums md:inline">
            {tele?.took ?? "one wasm_step() call"}
          </span>
        </div>
      </section>

      <div className="mt-3 grid grid-cols-1 items-stretch gap-3 lg:grid-cols-[1fr_1.05fr]">
        <section className="panel flex min-w-0 flex-col rounded-[14px]">
          <div className="border-rule flex min-h-[52px] items-center justify-between gap-3 border-b py-2.5 pr-3 pl-[18px]">
            <h3 className="text-sm font-semibold tracking-[-0.01em]">
              Live app <span className="text-muted ml-2 font-mono text-xs font-normal">demo.wasm</span>
            </h3>
            <span className="text-muted inline-flex items-center gap-2 font-mono text-xs whitespace-nowrap">
              <span
                className={`size-[7px] rounded-full ${STATUS_DOT[status]}`}
              />
              {STATUS_TEXT[status]}
            </span>
          </div>
          <div className="flex-1 p-4 sm:p-5">
            {status !== "running" && (
              <div className="text-muted grid min-h-[300px] place-items-center font-mono text-[13px]">
                {status === "error" ? `demo.wasm did not load: ${error}` : "Loading demo.wasm…"}
              </div>
            )}
            <div ref={mountRef} className="rui-mount" />
            <p className="text-muted mt-[18px] text-[12.5px] leading-[1.55]">
              Type a task and press{" "}
              <kbd className="border-rule-strong bg-panel text-fg-2 rounded border border-b-2 px-[5px] py-px font-mono text-[11px]">
                Enter
              </kbd>
              . The input keeps focus because the binary returns a <code className="text-fg-2 font-mono">focus</code>{" "}
              command.
            </p>
          </div>
          <div className="border-rule bg-panel-2 flex flex-wrap items-center justify-between gap-3 rounded-b-[14px] border-t py-3 pr-3.5 pl-[18px]">
            <button
              type="button"
              onClick={runStress}
              disabled={status !== "running"}
              className="border-rule-strong bg-panel hover:bg-bg inline-flex h-8 cursor-pointer items-center gap-2 rounded-lg border px-3 text-[13px] font-semibold whitespace-nowrap shadow-[0_1px_1px_rgb(23_23_22/0.06)] transition-colors active:translate-y-px disabled:cursor-not-allowed disabled:opacity-50"
            >
              <span className="bg-signal size-2 rounded-[2px] shadow-[0_0_0_2px_color-mix(in_srgb,var(--color-signal)_15%,transparent)]" />
              Run 200x Wasm Steps
            </button>
            <span className="text-muted font-mono text-[12.5px] tabular-nums">
              {stress ? (
                <>
                  <strong className="text-fg font-semibold">{stress.ran} steps</strong> in {stress.ms.toFixed(1)} ms ·
                  Δmem{" "}
                  <span className={`font-semibold ${stress.delta === 0 ? "text-ok" : "text-err"}`}>
                    {signed(stress.delta)} B
                  </span>
                </>
              ) : (
                "Cycles the filters 200 times and measures memory growth."
              )}
            </span>
          </div>
        </section>

        <section className="screen flex min-w-0 flex-col rounded-[14px]">
          <div className="border-screen-rule flex min-h-[52px] flex-wrap items-center justify-between gap-3 border-b py-2.5 pr-3 pl-[18px]">
            <h3 className="text-screen-fg text-sm font-semibold">Inspector</h3>
            <div
              role="tablist"
              aria-label="Inspector view"
              className="border-screen-rule inline-flex max-w-full gap-0.5 overflow-x-auto rounded-[10px] border bg-black/40 p-[3px] [scrollbar-width:none]"
            >
              {TABS.map((t, i) => {
                const on = t.id === tab;
                return (
                  <button
                    key={t.id}
                    id={`rui-tab-${t.id}`}
                    type="button"
                    role="tab"
                    aria-selected={on}
                    aria-controls="rui-inspector-panel"
                    tabIndex={on ? 0 : -1}
                    onClick={() => selectTab(t.id)}
                    onKeyDown={(ev) => onTabKey(ev, i)}
                    className={`h-[26px] cursor-pointer rounded-[7px] border px-[11px] text-[12.5px] font-medium whitespace-nowrap transition-colors ${
                      on
                        ? "bg-screen-2 border-[#33332f] text-screen-fg"
                        : "text-screen-dim hover:text-screen-fg border-transparent"
                    }`}
                  >
                    {t.label}
                  </button>
                );
              })}
            </div>
          </div>
          <pre
            id="rui-inspector-panel"
            ref={codeRef}
            role="tabpanel"
            aria-labelledby={`rui-tab-${tab}`}
            tabIndex={0}
            className="rui-code text-screen-fg h-[380px] min-w-0 flex-1 overflow-auto py-3.5 font-mono text-[12.5px] leading-[1.65] lg:h-[440px]"
          >
            {lines.map((line, i) => (
              <span key={i} className="line">
                {line.map(([cls, text], j) => (cls ? <span key={j} className={cls}>{text}</span> : text))}
              </span>
            ))}
          </pre>
          <div className="border-screen-rule flex items-start gap-2.5 rounded-b-[14px] border-t bg-black/25 px-3 py-2.5">
            <div className="flex min-w-0 flex-1 flex-wrap gap-1.5">
              <span ref={eventChipRef} className="rui-chip">
                {tele?.event ?? "event: init"}
              </span>
              <span className="rui-chip">{tele?.patches ?? "patches: 0"}</span>
              <span className="rui-chip">{cmdLabel(snap?.cmd)}</span>
              <span className={`rui-chip ${auditClean ? "ok" : "bad"}`}>audit: {plural(audit, "issue")}</span>
            </div>
            <button
              type="button"
              onClick={copy}
              className={`h-6 flex-none cursor-pointer rounded-md border px-2.5 font-mono text-[11.5px] transition-colors ${
                copied === "ok"
                  ? "text-screen-ok border-[#2f4b33]"
                  : "border-screen-rule text-screen-dim hover:text-screen-fg"
              }`}
            >
              {COPY_TEXT[copied]}
            </button>
          </div>
        </section>
      </div>
    </div>
  );
}

const READOUT_TONE = { ok: "text-screen-ok", err: "text-screen-err" } as const;

const Readout = React.forwardRef<
  HTMLDivElement,
  {
    label: string;
    foot: React.ReactNode;
    children: React.ReactNode;
    border?: boolean;
    top?: boolean;
    tone?: "ok" | "err";
  }
>(function Readout({ label, foot, children, border, top, tone }, ref) {
  const toneClass = tone ? READOUT_TONE[tone] : "";
  return (
    <div
      ref={ref}
      className={`border-screen-rule min-w-0 px-4 pt-4 pb-3.5 sm:px-5 ${border ? "border-l" : ""} ${
        top ? "border-t sm:border-t-0" : ""
      } [&:nth-child(3)]:border-l-0 sm:[&:nth-child(3)]:border-l`}
    >
      <div className="text-screen-dim text-xs">{label}</div>
      <div className={`readout-value mt-1.5 text-[clamp(26px,3.4vw,34px)] ${toneClass}`}>{children}</div>
      <div className="text-screen-dim mt-1 truncate font-mono text-[11.5px] tabular-nums">{foot}</div>
    </div>
  );
});
