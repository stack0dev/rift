import React from "react";

export function RiftLogo({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 32 32" aria-hidden="true" className={className} fill="var(--color-signal)">
      <path d="M6 1H20L7 31H6A5 5 0 0 1 1 26V6A5 5 0 0 1 6 1Z" />
      <path d="M26 31H12L25 1H26A5 5 0 0 1 31 6V26A5 5 0 0 1 26 31Z" />
    </svg>
  );
}

export function SiteHeader({ repo, ml = false }: { repo: string; ml?: boolean }) {
  return (
    <nav className="topbar" aria-label="Main">
      {ml ? <a href="/">← rift</a> : <a href="#demos">demos</a>}
      {ml ? <a href="#start">quickstart</a> : <a href="/ml">rift ml</a>}
      <a href={ml ? "/#install" : "#install"}>install</a>
      <a href={repo + "/blob/main/docs/guide.md"}>guide<span className="arrow">↗</span></a>
      <a href={repo}>github<span className="arrow">↗</span></a>
    </nav>
  );
}
