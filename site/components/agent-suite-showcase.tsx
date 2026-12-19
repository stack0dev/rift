"use client";

import React, { useState } from "react";
import { ExampleTabs, tabId } from "@/components/example-tabs";

const REPO = "https://github.com/stack0dev/rift";

const SUITES = [
  {
    id: "suite-browser",
    label: "rift-browser",
    tag: "m3 · quickjs-ng + mcp",
    image: "/showcases/browser-audit.png",
    alt: "Side-by-side Desktop 800x620 and Mobile 390x620 page renders produced by rift-browser with red OVERFLOW and OVERLAP and amber TAP, CONTRAST, and CLIPPED overlays",
    summary:
      "Headless agent browser in pure Rift with an Arena DOM, CSS cascade, Flexbox/Grid layout engine, WCAG 2.1 contrast checks, zero-Chromium PNG overlays, parallel external CSS/JS loading, cooperative QuickJS-NG fetch() hydration, and a 10-tool MCP server.",
    command: "rift run packages/rift-browser -- mcp",
    href: `${REPO}/tree/main/packages/rift-browser`,
  },
  {
    id: "suite-engine",
    label: "rift-engine",
    tag: "m2 · 2d/3d + soft-lock prover",
    image: "/showcases/engine-showcase.png",
    alt: "Four-panel 2D and 3D showcase rendered by rift-engine showing a 3D platformer, wireframe collider raycast verification, and a 2D dungeon tilemap solved by A* pathfinding",
    summary:
      "Deterministic 2D and 3D game engine with immutable ECS, JSON scenes, Wavefront .obj mesh import, 3D slab raycasting, A* pathfinding, 2D tilemaps, procedural 16-bit WAV audio, a macOS Metal host, and an autonomous playtester that proves beatability and catches soft-locks.",
    command: "rift run packages/rift-engine --entry verify.demo_m2_main -- showcase.png victory.wav",
    href: `${REPO}/tree/main/packages/rift-engine`,
  },
  {
    id: "suite-ui",
    label: "rift-ui",
    tag: "m2 · retina diff + mcp",
    image: "/showcases/ui-diff.png",
    alt: "Three-panel Before, After, and Diff visual regression sheet rendered by rift-ui highlighting 24,337 changed pixels (8.53%) in magenta inside a cyan bounding box",
    summary:
      "Deterministic UI framework compiling to constant-memory WebAssembly (DOM + Expo) plus a native TrueType Retina & macOS Metal renderer, composable widgets (tables, charts, cursor-edited inputs), pixel-level visual regression diffs, BFS state-space auditing, and a 7-tool MCP server.",
    command: "rift run packages/rift-ui --entry mcp.run_demo_mcp",
    href: `${REPO}/tree/main/packages/rift-ui`,
  },
] as const;

type SuiteId = (typeof SUITES)[number]["id"];

export function AgentSuiteShowcase() {
  const [active, setActive] = useState<SuiteId>("suite-browser");
  const current = SUITES.find((s) => s.id === active) ?? SUITES[0];

  return (
    <div className="suite-showcase">
      <div className="tabs-head">
        <ExampleTabs
          label="Agent tooling and engines"
          tabs={SUITES}
          active={active}
          onSelect={(id) => setActive(id as SuiteId)}
        />
        <span className="tag">{current.tag}</span>
      </div>
      <div
        id={"panel-" + current.id}
        role="tabpanel"
        aria-labelledby={tabId(current.id)}
        className="suite-panel"
      >
        <div className="suite-frame">
          <img
            src={current.image}
            alt={current.alt}
            loading="lazy"
            decoding="async"
          />
        </div>
        <p className="suite-summary">{current.summary}</p>
        <div className="suite-foot">
          <code>{current.command}</code>
          <a href={current.href}>
            source<span className="arrow">↗</span>
          </a>
        </div>
      </div>
    </div>
  );
}
