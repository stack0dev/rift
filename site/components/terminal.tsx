import React from "react";

/** A bordered block of shell commands and their output. */
export function Terminal({
  children,
  className = "my-6",
}: {
  children: React.ReactNode;
  className?: string;
}) {
  return (
    <pre
      className={`border-rule text-code-fg overflow-x-auto rounded-[10px] border px-4 py-4 font-mono text-[12.5px] leading-[1.6] sm:px-5 sm:py-[18px] sm:text-[13px] ${className}`}
    >
      {children}
    </pre>
  );
}

/** One command line. The prompt is not selectable, so a copy gets the command only. */
export function Cmd({ children }: { children: React.ReactNode }) {
  return (
    <span className="block">
      <span className="text-faint select-none">$ </span>
      {children}
    </span>
  );
}

const tones = {
  dim: "text-faint",
  ok: "text-ok",
  warn: "text-warn",
  err: "text-err",
} as const;

export function Tone({ tone, children }: { tone: keyof typeof tones; children: React.ReactNode }) {
  return <span className={tones[tone]}>{children}</span>;
}
