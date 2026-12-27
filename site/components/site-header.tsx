import React from "react";

export function RiftLogo({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 32 32" aria-hidden="true" className={className} fill="var(--color-signal)">
      <path d="M6 1H20L7 31H6A5 5 0 0 1 1 26V6A5 5 0 0 1 6 1Z" />
      <path d="M26 31H12L25 1H26A5 5 0 0 1 31 6V26A5 5 0 0 1 26 31Z" />
    </svg>
  );
}

export function SiteHeader({ repo, page = "home" }: { repo: string; page?: "home" | "ml" | "packages" | "world" }) {
  return (
    <header className="topbar">
      <a className="brand" href="/" aria-label="Rift home"><RiftLogo />Rift</a>
      <nav aria-label="Main">
        {page === "ml" && <a href="#start">quickstart</a>}
        {page !== "packages" && <a href="/packages">packages</a>}
        {page !== "ml" && <a href="/ml">rift ml</a>}
        <a href={page === "home" ? "#install" : "/#install"}>install</a>
        <a href={repo + "/blob/main/docs/guide.md"}>guide<span className="arrow">↗</span></a>
        <a href={repo}>github<span className="arrow">↗</span></a>
      </nav>
    </header>
  );
}

const REPO = "https://github.com/stack0dev/rift";

export function SiteFooter() {
  return (
    <footer className="site-foot">
      <RiftLogo />
      <nav aria-label="Footer">
        <a href="/packages">packages</a>
        <a href={REPO + "/blob/main/docs/guide.md"}>guide</a>
        <a href={REPO + "/blob/main/docs/scorecard.md"}>scorecard</a>
        <a href={REPO + "/blob/main/docs/showcase.md"}>showcase</a>
        <a href={REPO}>github</a>
      </nav>
      <span>rift v0.3.0 · stack0</span>
    </footer>
  );
}
