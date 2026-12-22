"use client";

import React, { useState } from "react";
import { ExampleTabs, tabId } from "@/components/example-tabs";
import type { PackageShot } from "@/lib/packages";

type Showcase = PackageShot & { id: string; label: string };

/** One image for each package that draws its own output. */
export function AgentSuiteShowcase({ packages }: { packages: readonly Showcase[] }) {
  const [active, setActive] = useState(packages[0].id);
  const { id, label, src, width, height, alt, text, command } =
    packages.find((item) => item.id === active) ?? packages[0];

  return (
    <div>
      <ExampleTabs label="Agent tooling" tabs={packages} active={active} onSelect={setActive} />
      <div id={"panel-" + id} role="tabpanel" aria-labelledby={tabId(id)} className="suite-panel">
        <img className="shot" src={src} width={width} height={height} alt={alt} loading="lazy" decoding="async" />
        <p>{text}</p>
        <div className="foot">
          <code>{command}</code>
          <a href={"/packages/" + id}>{label}<span className="arrow">→</span></a>
        </div>
      </div>
    </div>
  );
}
