"use client";

import React, { useState } from "react";
import { CopyButton } from "@/components/copy-button";

type MethodId = "unix" | "windows" | "source";

const METHODS: { id: MethodId; label: string; command: string }[] = [
  {
    id: "unix",
    label: "macos / linux",
    command: "curl -fsSL https://raw.githubusercontent.com/stack0dev/rift/main/scripts/install.sh | sh",
  },
  {
    id: "windows",
    label: "windows",
    command: "irm https://raw.githubusercontent.com/stack0dev/rift/main/scripts/install.ps1 | iex",
  },
  {
    id: "source",
    label: "source",
    command: "cargo install --git https://github.com/stack0dev/rift --locked rift",
  },
];

export function InstallBar() {
  const [selected, setSelected] = useState<MethodId>("unix");
  const current = METHODS.find((m) => m.id === selected) ?? METHODS[0];

  return (
    <div className="install">
      <div className="install-tabs" role="group" aria-label="Install method">
        {METHODS.map((m) => (
          <button key={m.id} type="button" aria-pressed={m.id === selected} onClick={() => setSelected(m.id)}>
            {m.label}
          </button>
        ))}
      </div>
      <div className="install-line">
        <span className="prompt">{selected === "windows" ? ">" : "$"}</span>
        <code>{current.command}</code>
        <CopyButton key={selected} text={current.command} />
      </div>
    </div>
  );
}
