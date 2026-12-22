"use client";

import React, { useState } from "react";
import { workerMs } from "@/lib/runtime-results";

const labels: Record<keyof typeof workerMs, string> = {
  compute: "Independent calculations",
  "independent-unbuffered": "4 channels · no buffer",
  "shared-unbuffered": "1 channel · no buffer",
  "independent-buffered": "4 channels · 64 slots each",
  "shared-buffered": "1 channel · 64 slots",
};

export function WorkerScaling({ scorecard }: { scorecard: string }) {
  const [test, setTest] = useState<keyof typeof workerMs>("compute");
  const channels = test !== "compute";
  const messages = test.endsWith("-unbuffered") ? "40,000" : "400,000";
  return (
    <table className="runtime-sample worker-scaling">
      <caption>
        <a href={scorecard + "#worker-scaling"}>Worker scaling<span className="arrow">↗</span></a>
        <select
          aria-label="Worker scaling workload"
          value={test}
          onChange={e => setTest(e.currentTarget.value as keyof typeof workerMs)}
        >
          {Object.entries(labels).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
        </select>
        <span>
          {channels
            ? `Four senders and four receivers pass ${messages} messages. Rust uses eight native threads.`
            : "Workers split 28 million arithmetic steps."}
          {" "}Median elapsed ms over nine runs. Rift includes compilation.
          {channels && (
            <>
              {" "}
              {test.startsWith("independent-") ? (
                <a href={scorecard + "#independent-channels-over-101-runs"}>Compare 101 Rift runs<span className="arrow">↗</span></a>
              ) : (
                <a href={scorecard + "#longer-channel-transfers"}>See longer transfers<span className="arrow">↗</span></a>
              )}
            </>
          )}
        </span>
      </caption>
      <thead>
        <tr><th scope="col">Workers</th><th scope="col">Rift</th><th scope="col">Go</th><th scope="col">Rust</th></tr>
      </thead>
      <tbody aria-live="polite">
        {workerMs[test].map(({ workers, rift, go, rust }) => (
          <tr key={workers}>
            <th scope="row">{workers}</th><td>{rift}</td><td>{go}</td>
            <td>{rust ?? <span aria-label="Not measured">—</span>}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}
