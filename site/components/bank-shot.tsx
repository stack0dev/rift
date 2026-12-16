"use client";

import React, { useEffect, useMemo, useRef, useState } from "react";
import { distance, makePlanner, missDistance, path, radius, start, target, type Model, type Point } from "@/lib/bank";
import results from "@/lib/bank-results.json";

async function loadPlanner() {
  const base = new URL("/wasm/rift-ml/", window.location.href);
  const url = new URL("bank.mjs", base).href;
  const [net, response] = await Promise.all([
    import(/* webpackIgnore: true */ url).then(({ instantiate }) => instantiate()),
    fetch(new URL("weights.bin", base)),
  ]);
  if (!response.ok) throw new Error("Cannot load model weights");
  return makePlanner(net, new Uint8Array(await response.arrayBuffer()));
}

function clamp(v: number) {
  return Math.min(0.5, Math.max(-0.5, v));
}

function screen([x, y]: Point) {
  return `${(250 + x * 222).toFixed(1)},${(250 - y * 222).toFixed(1)}`;
}

function Table() {
  return (
    <>
      <defs>
        <radialGradient id="felt" cx="50%" cy="42%" r="70%">
          <stop stopColor="#193b33" />
          <stop offset="1" stopColor="#0e2520" />
        </radialGradient>
        <radialGradient id="ball" cx="33%" cy="25%" r="74%">
          <stop stopColor="#fff" />
          <stop offset=".7" stopColor="#f6f4e9" />
          <stop offset="1" stopColor="#acaea3" />
        </radialGradient>
        <pattern id="grid" width="55.5" height="55.5" x="28" y="28" patternUnits="userSpaceOnUse">
          <path d="M55.5 0H0V55.5" fill="none" stroke="#73978b" strokeOpacity=".34" />
        </pattern>
        <clipPath id="surface"><rect x="28" y="28" width="444" height="444" /></clipPath>
      </defs>
      <rect x="1" y="1" width="498" height="498" rx="14" fill="#161917" stroke="#363c38" />
      <rect x="16" y="16" width="468" height="468" rx="5" fill="#10231d" stroke="#080e0b" strokeWidth="3" />
      <rect x="28" y="28" width="444" height="444" fill="url(#felt)" stroke="#497463" strokeWidth="1.5" />
      <rect x="28" y="28" width="444" height="444" fill="url(#grid)" />
      {[0, 90, 180, 270].map(angle => (
        <g key={angle} transform={`rotate(${angle} 250 250)`}>
          <path d="M17 17l11 11" stroke="#3a5448" />
          {Array.from({ length: 7 }, (_, i) => (
            <path key={i} transform={`translate(${83.5 + i * 55.5} 9)`}
              fill={i === 3 ? "#eceae0" : "#828881"} d="M-2 0l2-3 2 3-2 3Z" />
          ))}
        </g>
      ))}
      <rect x="139" y="139" width="222" height="222" fill="none" stroke="#adccbe" strokeOpacity=".46" strokeDasharray="3 5" />
    </>
  );
}

export function BankShot({ children }: { children: React.ReactNode }) {
  const [planner, setPlanner] = useState<ReturnType<typeof makePlanner>>();
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [model, setModel] = useState<Model>("Trained");
  const [origin, setOrigin] = useState(start);
  const [goal, setGoal] = useState(target);
  const [dots, setDots] = useState(true);
  const [progress, setProgress] = useState(0);
  const [miss, setMiss] = useState(-1);
  const frame = useRef(0);
  const moving = progress > 0 && progress < 1;
  const finished = progress === 1;

  useEffect(() => {
    let active = true;
    loadPlanner().then(p => {
      if (active) setPlanner(() => p);
    }).catch(() => {
      if (active) setFailed(true);
    });
    return () => { active = false; cancelAnimationFrame(frame.current); };
  }, [attempt]);

  const choices = useMemo(() => planner?.(model, origin), [planner, model, origin]);
  const plan = useMemo(() => choices?.choose(goal), [choices, goal]);
  const cloud = useMemo(() => choices?.stops.map(p => `M${screen(p)}h.1`).join(""), [choices]);
  const trail = plan && progress ? path(origin, plan.travel, progress) : [origin];
  const ball = trail[trail.length - 1];
  const angle = plan ? Math.atan2(plan.travel[1], plan.travel[0]) * 180 / Math.PI : 0;
  const error = distance(goal, ball);
  const trial = results.misses[miss];
  const replay = trial && goal[0] === trial[3] && goal[1] === trial[4];

  function shoot() {
    if (!plan || moving) return;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      setProgress(1);
      return;
    }
    const startTime = performance.now();
    const duration = 700 * Math.hypot(...plan.travel);
    function tick(now: number) {
      const t = Math.max(0, Math.min(1, (now - startTime) / duration));
      setProgress(t * (2 - t));
      if (t < 1) frame.current = requestAnimationFrame(tick);
    }
    setProgress(Number.EPSILON);
    frame.current = requestAnimationFrame(tick);
  }

  function move(next: Point) {
    setProgress(0);
    setGoal(next);
  }

  function drag(e: React.PointerEvent<SVGSVGElement>) {
    if (moving || !e.isPrimary) return;
    if (e.type === "pointerdown") {
      e.currentTarget.setPointerCapture(e.pointerId);
    } else if (!e.currentTarget.hasPointerCapture(e.pointerId)) return;
    const matrix = e.currentTarget.getScreenCTM();
    if (!matrix) return;
    const { x, y } = new DOMPoint(e.clientX, e.clientY).matrixTransform(matrix.inverse());
    move([clamp((x - 250) / 222), clamp((250 - y) / 222)]);
  }

  function keys(e: React.KeyboardEvent) {
    if (moving) return;
    const steps: Record<string, Point> = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, 1], ArrowDown: [0, -1] };
    const direction = steps[e.key];
    if (!direction) return;
    e.preventDefault();
    move([clamp(goal[0] + direction[0] * .03), clamp(goal[1] + direction[1] * .03)]);
  }

  function loadMiss() {
    const index = (miss + 1) % results.misses.length;
    const [, x, y, tx, ty] = results.misses[index];
    setMiss(index);
    setOrigin([x, y]);
    move([tx, ty]);
    setModel("Trained");
  }

  return (
    <div className="bank">
      <div className="bank-copy">
        {children}
        <div className="bank-panel">
          <h2>Bank shot</h2>
          <p>Each dot shows where the model expects one of 1,408 shots to stop.
            Drag the orange ring inside the dashed square. Take the shot to test the closest prediction.</p>
          <div className="bank-modes" role="group" aria-label="Shot planner">
            {(["Trained", "Untrained", "Physics"] as const).map(name => (
              <button key={name} disabled={moving} aria-pressed={model === name}
                onClick={() => { setModel(name); setProgress(0); }}>{name}</button>
            ))}
          </div>
          <p className="bank-note">{model === "Physics" ? "The solver calculates each bounce exactly."
            : model === "Untrained" ? "The network still has its initial random weights."
            : replay ? `Test ${trial[0] + 1} of 512. The model missed this target.`
            : "The network learned from 2,048 simulated shots."}</p>
          <div className="bank-actions">
            {failed ? <button className="bank-primary" onClick={() => { setFailed(false); setAttempt(n => n + 1); }}>Retry loading</button>
              : <button className="bank-primary" disabled={!plan || moving} onClick={shoot}>
                {!plan ? "Loading…" : moving ? "In motion…" : finished ? "Shoot again" : "Take the shot"}
              </button>}
            {results.misses.length > 0 &&
              <button disabled={moving} onClick={loadMiss}>Try a miss</button>}
            <button disabled={moving} onClick={() => { setOrigin(start); move(target); setMiss(-1); setModel("Trained"); setDots(true); }}>Reset</button>
          </div>
          <div className="bank-readout" role="status">
            {failed ? "Could not load the model." : !plan ? "Loading WebAssembly…" : finished ?
              <><b>{error <= radius ? "Hit" : "Miss"}</b> · Distance to target {missDistance(error)} of table width.</> :
              <>Predicted <b>{distance(plan.prediction, goal) <= radius ? "hit" : "miss"}</b> · Aim {((angle + 360) % 360).toFixed(1)}° · Travel {(Math.hypot(...plan.travel) * 50).toFixed(0)}% of width</>}
          </div>
        </div>
      </div>
      <figure className="bank-figure">
        <svg viewBox="0 0 500 500" className="bank-table" tabIndex={0} role="group"
          aria-label="Bank shot table. Use arrow keys to move the target inside the dashed square."
          onPointerDown={drag} onPointerMove={drag} onKeyDown={keys}>
          <Table />
          {dots && !moving && cloud && <path d={cloud} clipPath="url(#surface)" stroke="#b6e4cf"
            opacity=".45" strokeWidth="2.6" strokeLinecap="round" />}
          {progress > 0 && <polyline points={trail.map(screen).join(" ")} fill="none" stroke="#fff" strokeWidth="1.8" strokeLinejoin="round" />}
          <g transform={`translate(${screen(goal)})`} stroke="var(--color-signal)">
            <circle r={radius * 222} fill="#ff602b" fillOpacity=".17" strokeWidth="3" />
            <path d="M0 -30v12M0 30v-12M-30 0h12M30 0h-12" strokeWidth="2" />
          </g>
          {plan && !progress && <path transform={`translate(${screen(origin)}) rotate(${-angle})`}
            d="M18 0H65M57 -6L65 0 57 6" fill="none" stroke="#fff" strokeWidth="2" />}
          <g transform={`translate(${screen(ball)})`}>
            <ellipse cy="5" rx="13" ry="12" fill="black" opacity=".42" />
            <circle r="12" fill="url(#ball)" />
          </g>
          {plan && <path d="M-5 -5L5 5M-5 5L5 -5" transform={`translate(${screen(plan.prediction)})`}
            stroke="#fff" strokeWidth="2.5" paintOrder="stroke" style={{ filter: "drop-shadow(0 1px 2px #000)" }} />}
        </svg>
        <figcaption>
          <span><b>◯</b> Target</span><span>× Predicted stop</span>
          <label><input type="checkbox" checked={dots} onChange={e => setDots(e.target.checked)} /> All stops</label>
        </figcaption>
      </figure>
    </div>
  );
}
