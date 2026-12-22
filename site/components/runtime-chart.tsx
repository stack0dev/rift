"use client";

import React, { useState } from "react";
import { ExampleTabs } from "@/components/example-tabs";
import { core, extra, runtime, type Metric, type Range, type Results } from "@/lib/runtime-results";

const RIVALS = [
  { id: "rust", label: "rust", version: `rust ${runtime.rust}` },
  { id: "go", label: "go", version: `go ${runtime.go}` },
  { id: "node", label: "node", version: `node ${runtime.node}` },
  { id: "python", label: "python", version: `python ${runtime.python}` },
  { id: "c", label: "c", version: runtime.cc.toLowerCase() },
  { id: "java", label: "java", version: `java ${runtime.java}` },
  { id: "modes", label: "rift", version: `rift ${runtime.revision}` },
] as const;
const MODES = { rift: "rift aot", source: "rift run" } as const;
type Tab = typeof RIVALS[number];
type Rival = { id: Exclude<Tab["id"], "modes"> | keyof typeof MODES; label: string };

// The C suite repeats three core programs. Count each once when
// comparing the two Rift modes on the same source.
const additional = Object.fromEntries(Object.entries(extra).filter(([name]) => !(name in core)));

const METRICS = [
  ["cpu_ms", "cpu ms"], ["wall_ms", "elapsed ms"], ["peak_bytes", "peak MB"],
] as const;
const NAMES: Record<string, string> = {
  stations: "100k rows", stationsWide: "1m rows", events: "jsonl", csv_rows: "csv", sha: "sha256",
};

function Measurement({ range, metric, dim }: { range: Range; metric: Metric; dim?: boolean }) {
  const [q1, median, q3] = range.map((n) => (n / (metric === "peak_bytes" ? 1e6 : 1)).toFixed(3));
  return <span className={dim ? "num dim" : "num"} title={`Middle 50%: ${q1} – ${q3}`}>{median}</span>;
}

function Workloads({ data, label, rival, mode, metric, tuned, folded, children }: {
  data: Results; label: string; rival: Rival; mode: keyof typeof MODES; metric: Metric; tuned: boolean;
  folded?: boolean; children?: React.ReactNode;
}) {
  const rows = Object.entries(data).filter(([, row]) => row[rival.id]).map(([name, row]) => {
    const alternate = tuned && row[rival.id + "Tuned"];
    const a = row[mode][metric];
    const b = (alternate || row[rival.id])[metric];
    const close = a[0] <= b[2] && b[0] <= a[2];
    return { name, alternate, a, b, close, lower: !close && a[1] < b[1] };
  });
  if (!rows.length) return null;
  const lowerCount = rows.filter((r) => r.lower).length;
  const closeCount = rows.filter((r) => r.close).length;
  const summary = (
    <>
      <span>{label}</span>
      <span>{lowerCount} lower · {closeCount} close · {rows.length - lowerCount - closeCount} higher</span>
    </>
  );
  const table = (
    <>
      <div className="rows-head">
        <span>program</span>
        <span className="legend">lower is better</span>
        <span className="num">difference</span>
        <span className="num hot">{MODES[mode]}</span>
        <span className="num">{rival.label}</span>
      </div>
      {rows.map(({ name, alternate, a, b, close, lower }) => {
        const max = Math.max(a[1], b[1]);
        const ratio = max / Math.min(a[1], b[1]);
        const percent = Math.abs(100 * (a[1] / b[1] - 1));
        const difference = metric === "peak_bytes"
          ? `${percent.toFixed(percent < 100 ? 1 : 0)}% ${lower ? "less" : "more"}`
          : `${ratio.toFixed(ratio >= 10 ? 1 : 2)}× ${lower ? "faster" : "slower"}`;
        return (
          <div className="row" key={name}>
            <span>{NAMES[name] ?? name}{alternate && "*"}</span>
            <span className="bar" aria-hidden="true">
              <span className="bar-rival" style={{ width: `${(b[1] / max) * 100}%` }} />
              <span className="bar-rift" data-muted={!lower} style={{ width: `${(a[1] / max) * 100}%` }} />
            </span>
            <span className={`num ${lower ? "hot" : "dim"}`}>
              {close ? "close" : difference}
            </span>
            <Measurement range={a} metric={metric} />
            <Measurement range={b} metric={metric} dim />
          </div>
        );
      })}
      {children}
    </>
  );
  return folded ? (
    <details className="chart-more">
      <summary className="chart-summary">{summary}</summary>
      {table}
    </details>
  ) : (
    <>
      <div className="chart-summary" aria-live="polite">{summary}</div>
      {table}
    </>
  );
}

export function RuntimeChart({ scorecard }: { scorecard: string }) {
  const [mode, setMode] = useState<keyof typeof MODES>("rift");
  const [rivalId, setRivalId] = useState<Tab["id"]>("rust");
  const tab = RIVALS.find((r) => r.id === rivalId)!;
  const other = mode === "rift" ? "source" : "rift";
  const rival: Rival = tab.id === "modes" ? { id: other, label: MODES[other] } : tab;

  const [metric, setMetric] = useState<Metric>("cpu_ms");
  const [tuned, setTuned] = useState(true);
  const hasTuning = rivalId === "rust" || rivalId === "go";
  const selection = { rival, mode, metric, tuned };
  const foldedRust = rivalId === "rust" && tuned;
  const includesRun = mode === "source" || tab.id === "modes";

  return (
    <div className="chart rows">
      <div className="tabs-head">
        <div className="chart-modes" role="group" aria-label="Rift execution mode">
          {(["rift", "source"] as const).map((id) => (
            <button key={id} aria-pressed={mode === id} onClick={() => setMode(id)}>
              {MODES[id]}
            </button>
          ))}
        </div>
        <ExampleTabs label={`Compare ${MODES[mode]} with`} tabs={RIVALS} active={rivalId} onSelect={setRivalId} />
        <span className="tag">{tab.version} · {runtime.machine.toLowerCase()}</span>
      </div>
      <div role="tabpanel" id={`panel-${tab.id}`} aria-labelledby={`tab-${tab.id}`}>
        <div className="chart-options">
          <div className="chart-modes" role="group" aria-label="Measurement">
            {METRICS.map(([id, label]) => (
              <button key={id} aria-pressed={metric === id} onClick={() => setMetric(id)}>{label}</button>
            ))}
          </div>
          {hasTuning && (
            <div className="chart-modes" role="group" aria-label={`${rival.label} implementation`}>
              <button aria-pressed={tuned} onClick={() => setTuned(true)}>tuned*</button>
              <button aria-pressed={!tuned} onClick={() => setTuned(false)}>original</button>
            </div>
          )}
        </div>
        {hasTuning && tuned && <p className="chart-note">* tuned {rival.label} code. all other rows use the original code.</p>}
        {tab.id === "modes" && (
          <p className="chart-note">
            <code>rift run</code> compiles at startup. Rift AOT runs a prebuilt binary.
            {" "}Their generated code also differs.
          </p>
        )}
        <Workloads data={core} label="core" {...selection} />
        {(core.loop?.[rival.id] || extra.loop?.[rival.id]) && (
          <p className="chart-note">
            {tab.id === "modes" ? "Both Rift modes" : MODES[mode]}{foldedRust && " and tuned Rust"} computed the fixed sum at compile time.
            {includesRun && " The rift run timer includes compilation and step counting."}
            {extra.weighted?.[rival.id] && " The weighted test reads 8 MiB from a file at runtime."}
          </p>
        )}
        {core.strings?.[rival.id] && (
          <p className="chart-note">
            The strings test includes 1,000 searches. Rift builds and reuses an index during the run.
            {hasTuning && ` ${rivalId === "rust" ? "Rust" : "Go"} searches the text for each query.`}
          </p>
        )}
        {includesRun && core.trees?.[rival.id] && (
          <p className="chart-note">
            The trees test repeats identical branches. <code>rift run</code> visits every node and shares storage for matching branches.
          </p>
        )}
        <Workloads data={tab.id === "modes" ? additional : extra} label="additional programs" folded {...selection}>
          {extra.stations?.[rival.id] && extra.stationsWide?.[rival.id] && (
            <p className="chart-note">
              The 100k and 1m row tests group temperatures by station name.
              {includesRun && " The native runner reads each file into memory. It parses temperatures directly from the input and copies a name only when it adds a station."}
            </p>
          )}
        </Workloads>
      </div>
      <p className="foot">
        <span>median of {runtime.runs} runs · {runtime.date}</span>
        <a href={scorecard}>method and full results<span className="arrow">↗</span></a>
      </p>
    </div>
  );
}
