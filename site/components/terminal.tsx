import React from "react";

/** Shell commands and their output, on a dark screen. */
export function Terminal({
  children,
  className = "my-6",
}: {
  children: React.ReactNode;
  className?: string;
}) {
  return (
    <pre
      className={`screen content-pre px-4 py-4 text-[12.5px] leading-[1.7] sm:px-[18px] ${className}`}
    >
      {children}
    </pre>
  );
}

/** One command line. The prompt is not selectable, so a copy gets the command only. */
export function Cmd({ children }: { children: React.ReactNode }) {
  return (
    <span className="block">
      <span className="text-signal select-none">$ </span>
      {children}
    </span>
  );
}

const tones = {
  dim: "text-screen-dim",
  ok: "text-screen-ok",
  warn: "text-screen-warn",
  err: "text-screen-err",
} as const;

export function Tone({ tone, children }: { tone: keyof typeof tones; children: React.ReactNode }) {
  return <span className={tones[tone]}>{children}</span>;
}
