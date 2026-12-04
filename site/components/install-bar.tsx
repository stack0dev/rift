"use client";

import React, { useState } from "react";
import { CopyButton } from "@/components/copy-button";

type MethodId = "unix" | "windows" | "source";

const METHODS: { id: MethodId; label: string; command: string }[] = [
  {
    id: "unix",
    label: "macOS / Linux",
    command: "curl -fsSL https://raw.githubusercontent.com/stack0dev/rift/main/scripts/install.sh | sh",
  },
  {
    id: "windows",
    label: "Windows",
    command: "irm https://raw.githubusercontent.com/stack0dev/rift/main/scripts/install.ps1 | iex",
  },
  {
    id: "source",
    label: "Source",
    command: "git clone https://github.com/stack0dev/rift && cd rift && cargo build --release",
  },
];

export function InstallBar() {
  const [selected, setSelected] = useState<MethodId>("unix");
  const current = METHODS.find((m) => m.id === selected) ?? METHODS[0];

  return (
    <div>
      <div className="mb-2 flex items-center gap-1" role="tablist" aria-label="Install method">
        {METHODS.map((m) => {
          const active = m.id === selected;
          return (
            <button
              key={m.id}
              type="button"
              role="tab"
              aria-selected={active}
              onClick={() => setSelected(m.id)}
              className={`cursor-pointer rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                active ? "bg-panel text-fg shadow-[0_0_0_1px_var(--color-rule)]" : "text-faint hover:text-muted"
              }`}
            >
              {m.label}
            </button>
          );
        })}
      </div>
      <div className="panel flex items-center gap-3 rounded-[12px] py-1.5 pr-1.5 pl-4">
        <code className="min-w-0 flex-1 overflow-x-auto py-2 font-mono text-[13.5px] whitespace-nowrap [scrollbar-width:none]">
          <span className="text-signal select-none">{selected === "windows" ? "> " : "$ "}</span>
          {current.command}
        </code>
        <CopyButton text={current.command} />
      </div>
    </div>
  );
}
