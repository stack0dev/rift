"use client";

import React, { useEffect } from "react";

type Tab = { id: string; label: string };

export function tabId(id: string) {
  // The task board had its own section before the demos shared a tab list.
  return id === "ui" ? "ui" : "tab-" + id;
}

export function ExampleTabs<T extends Tab>({
  label, tabs, active, onSelect,
}: {
  label: string;
  tabs: readonly T[];
  active: string;
  onSelect: (id: T["id"]) => void;
}) {
  useEffect(() => {
    const followLink = () => {
      const tab = tabs.find((item) => location.hash === "#" + tabId(item.id));
      if (tab) onSelect(tab.id);
    };
    followLink();
    window.addEventListener("hashchange", followLink);
    return () => window.removeEventListener("hashchange", followLink);
  }, [tabs, onSelect]);

  function select(id: T["id"]) {
    if (id === active) return;
    onSelect(id);
    // Keep direct links current without a new history entry for each arrow key.
    if (location.hash === "#" + tabId(active)) {
      history.replaceState(history.state, "", "#" + tabId(id));
    }
  }

  function move(event: React.KeyboardEvent) {
    const index = tabs.findIndex((item) => item.id === active);
    const last = tabs.length - 1;
    let next: number;
    switch (event.key) {
      case "ArrowRight": next = index === last ? 0 : index + 1; break;
      case "ArrowLeft": next = index === 0 ? last : index - 1; break;
      case "Home": next = 0; break;
      case "End": next = last; break;
      default: return;
    }
    event.preventDefault();
    document.getElementById(tabId(tabs[next].id))?.focus();
  }

  return (
    <div className="example-tabs" role="tablist" aria-label={label} onKeyDown={move}>
      {tabs.map(({ id, label }) => (
        <button
          key={id}
          id={tabId(id)}
          type="button"
          role="tab"
          aria-selected={active === id}
          aria-controls={"panel-" + id}
          tabIndex={active === id ? 0 : -1}
          onFocus={() => select(id)}
          onClick={() => select(id)}
        >
          {label}
        </button>
      ))}
    </div>
  );
}
