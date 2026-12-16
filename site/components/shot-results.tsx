import React from "react";
import results from "@/lib/bank-results.json";

// Each column holds the eight targets for one start. Draw only the exceptions.
function Grid({ trained }: { trained: boolean }) {
  const trials = trained ? results.misses.map(([trial]) => trial) : results.initialHits;
  const id = trained ? "trained-hits" : "initial-hits";
  const hit = "var(--color-signal)";
  const miss = "var(--color-rule-strong)";
  return (
    <figure>
      <figcaption>
        <span>{trained ? "Trained" : "Untrained"}</span>
        <strong>{trained ? results.trained : results.untrained} / 512 hits</strong>
      </figcaption>
      <svg viewBox="0 0 383 47" aria-hidden="true">
        <defs>
          <pattern id={id} width="6" height="6" patternUnits="userSpaceOnUse">
            <rect width="5" height="5" fill={trained ? hit : miss} />
          </pattern>
        </defs>
        <rect width="383" height="47" fill={`url(#${id})`} />
        {trials.map(i => (
          <rect key={i} x={Math.floor(i / 8) * 6} y={i % 8 * 6}
            width="5" height="5" fill={trained ? miss : hit} />
        ))}
      </svg>
    </figure>
  );
}

export function ShotResults() {
  return <div className="ml-results"><Grid trained={false} /><Grid trained /></div>;
}
