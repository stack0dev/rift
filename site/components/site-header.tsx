"use client";

import React, { useRef, useState } from "react";
import IconArrowUpRight from "@tabler/icons-react/icons/IconArrowUpRight";
import IconBrandGithubFilled from "@tabler/icons-react/icons/IconBrandGithubFilled";
import IconMenu2 from "@tabler/icons-react/icons/IconMenu2";
import IconX from "@tabler/icons-react/icons/IconX";

const links = [
  ["Language", "#features"],
  ["Performance", "#speed"],
  ["Live demos", "#playground"],
  ["Targets", "#targets"],
  ["Ecosystem", "#ecosystem"],
  ["Install", "#start"],
];

export function SiteHeader({ repo }: { repo: string }) {
  const [open, setOpen] = useState(false);
  const toggle = useRef<HTMLButtonElement>(null);

  return (
    <header
      className="masthead"
      onKeyDown={(event) => {
        if (event.key === "Escape" && open) {
          setOpen(false);
          toggle.current?.focus();
        }
      }}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
      }}
    >
      <div className="wrap masthead-inner">
        <a href="#" className="wordmark" onClick={() => setOpen(false)}>
          <svg viewBox="0 0 32 32" aria-hidden="true" width="30" height="30" fill="var(--color-signal)">
            <path d="M6 1H20L7 31H6A5 5 0 0 1 1 26V6A5 5 0 0 1 6 1Z" />
            <path d="M26 31H12L25 1H26A5 5 0 0 1 31 6V26A5 5 0 0 1 26 31Z" />
          </svg>
          Rift
        </a>
        <button
          className="menu-toggle"
          ref={toggle}
          type="button"
          aria-expanded={open}
          aria-label={open ? "Close menu" : "Open menu"}
          aria-controls="navigation"
          onClick={() => setOpen(!open)}
        >
          {open ? <IconX /> : <IconMenu2 />}
        </button>
        <nav id="navigation" aria-label="Main" data-open={open} onClick={() => setOpen(false)}>
          {links.map(([label, href]) => <a key={href} href={href}>{label}</a>)}
          <a href={repo + "/blob/main/docs/guide.md"}>Guide <IconArrowUpRight size={15} aria-hidden /></a>
        </nav>
        <a className="source-link" href={repo}>
          <IconBrandGithubFilled size={19} aria-hidden /> Source
        </a>
      </div>
    </header>
  );
}
