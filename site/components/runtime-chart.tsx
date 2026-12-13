"use client";

import React, { useState } from "react";
import { ExampleTabs } from "@/components/example-tabs";
import { runtime } from "@/lib/runtime-results";

const RIVALS = [
  { id: "rust", label: "rust", version: `rust ${runtime.rust}` },
  { id: "go", label: "go", version: `go ${runtime.go}` },
  { id: "node", label: "node", version: `node ${runtime.node}` },
  { id: "python", label: "python", version: `python ${runtime.python}` },
] as const;
type Rival = typeof RIVALS[number];
const MODES = { rift: "rift aot", source: "rift run" } as const;

function difference(rift: number, other: number, close: boolean) {
  if (close) return "close";
  const ratio = Math.max(rift, other) / Math.min(rift, other);
  const factor = ratio.toFixed(ratio >= 10 ? 1 : 2);
  return `${factor}× ${rift < other ? "faster" : "slower"}`;
}

export function RuntimeChart({ scorecard }: { scorecard: string }) {
  const [mode, setMode] = useState<keyof typeof MODES>("rift");
  const [rivalId, setRivalId] = useState<Rival["id"]>("rust");
  const rival = RIVALS.find((r) => r.id === rivalId)!;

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
        <span className="tag">{rival.version} · {runtime.machine.toLowerCase()}</span>
      </div>
      <div role="tabpanel" id={`panel-${rival.id}`} aria-labelledby={`tab-${rival.id}`}>
        <div className="rows-head">
          <span>program</span>
          <span className="legend">longer bar = slower</span>
          <span className="num">difference</span>
          <span className="num hot">{MODES[mode]}</span>
          <span className="num">{rival.label}</span>
        </div>
        {runtime.rows.map((row) => {
          const { program } = row;
          const rift = row[mode];
          const other = row[rival.id];
          const max = Math.max(rift, other);
          const close = row.close[mode].some((id) => id === rival.id);
          const faster = rift < other && !close;
          return (
            <div className="row" key={program}>
              <span>{program}</span>
              <span className="bar" aria-hidden="true">
                <span className="bar-rival" style={{ width: `${(other / max) * 100}%` }} />
                <span className="bar-rift" data-muted={!faster} style={{ width: `${(rift / max) * 100}%` }} />
              </span>
              <span className={`num ${faster ? "hot" : "dim"}`}>{difference(rift, other, close)}</span>
              <span className="num">{rift.toFixed(3)}</span>
              <span className="num dim">{other.toFixed(3)}</span>
            </div>
          );
        })}
      </div>
      <p className="foot">
        <span>median cpu time in ms · {runtime.runs} runs · {runtime.date}</span>
        <a href={scorecard}>full results and memory use<span className="arrow">↗</span></a>
      </p>
    </div>
  );
}
