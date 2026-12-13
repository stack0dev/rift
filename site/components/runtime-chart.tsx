"use client";

import React, { useState } from "react";
import { ExampleTabs } from "@/components/example-tabs";

// CPU seconds, best of five. Source: docs/scorecard.md, "Run speed and memory use".
// Columns: program, Rift, then one value per rival in RIVALS order.
const BENCH: [string, number, number, number, number, number][] = [
  ["fib", 0.01, 0.02, 0.0, 0.0, 0.19],
  ["loop", 0.3, 0.31, 0.27, 0.27, 8.6],
  ["sieve", 0.02, 0.08, 0.01, 0.01, 1.34],
  ["wordfreq", 0.11, 0.28, 0.08, 0.05, 0.4],
  ["sort", 0.01, 0.41, 0.1, 0.01, 0.27],
  ["json", 0.09, 0.09, 0.53, 0.05, 0.23],
  ["strings", 0.31, 0.54, 1.53, 1.01, 0.63],
  ["trees", 0.13, 0.1, 0.72, 0.08, 0.62],
  ["nbody", 0.03, 0.03, 0.01, 0.0, 1.32],
  ["records", 0.06, 0.07, 0.02, 0.01, 0.44],
];

const RIVALS = [
  { id: "node", label: "node", version: "node 22.19.0" },
  { id: "go", label: "go", version: "go 1.25.4" },
  { id: "rust", label: "rust", version: "rust 1.98.1" },
  { id: "python", label: "python", version: "python 3.13.7" },
] as const;
type RivalId = typeof RIVALS[number]["id"];

type Outcome = "faster" | "slower" | "same";

function compare(rift: number, rival: number): { outcome: Outcome; text: string } {
  if (rift === rival) return { outcome: "same", text: "same" };
  const outcome = rift > rival ? "slower" : "faster";
  // Times are rounded to 0.01 s, so a zero has no ratio.
  if (rift === 0 || rival === 0) return { outcome, text: outcome };
  const r = outcome === "slower" ? rift / rival : rival / rift;
  return { outcome, text: `${r >= 10 ? r.toFixed(0) : r.toFixed(2)}× ${outcome}` };
}

function seconds(t: number) {
  return t === 0 ? "<0.01 s" : `${t.toFixed(2)} s`;
}

export function RuntimeChart({ scorecard }: { scorecard: string }) {
  const [rivalId, setRivalId] = useState<RivalId>("node");
  const index = RIVALS.findIndex((r) => r.id === rivalId);
  const rival = RIVALS[index];

  return (
    <div className="chart rows">
      <div className="tabs-head">
        <ExampleTabs label="Compare with" tabs={RIVALS} active={rivalId} onSelect={setRivalId} />
        <span className="tag">{rival.version} · apple m3 ultra</span>
      </div>
      <div role="tabpanel" id={`panel-${rival.id}`} aria-labelledby={`tab-${rival.id}`}>
        <div className="rows-head" aria-hidden="true">
          <span>program</span>
          <span><span className="hot">rift</span> vs {rival.label} (longer bar = slower)</span>
          <span className="num">difference</span>
          <span className="num">rift</span>
          <span className="num">{rival.label}</span>
        </div>
        {BENCH.map(([program, rift, ...rest]) => {
          const other = rest[index];
          const max = Math.max(rift, other) || 1;
          const { outcome, text } = compare(rift, other);
          return (
            <div className="row" key={program}>
              <span>{program}</span>
              <span className="bar" aria-hidden="true">
                <span className="bar-rival" style={{ width: `${(other / max) * 100}%` }} />
                <span className="bar-rift" data-slower={outcome === "slower"} style={{ width: `${(rift / max) * 100}%` }} />
              </span>
              <span className={`num ${outcome === "faster" ? "hot" : "dim"}`}>{text}</span>
              <span className="num">{seconds(rift)}</span>
              <span className="num dim">{seconds(other)}</span>
            </div>
          );
        })}
      </div>
      <p className="foot">
        <span>cpu seconds, best of five runs. lower is faster.</span>
        <a href={scorecard}>full results and memory use<span className="arrow">↗</span></a>
      </p>
    </div>
  );
}
