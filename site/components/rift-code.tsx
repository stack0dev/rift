import React from "react";

const KEYWORDS = new Set([
  "module", "import", "proved", "profile", "type", "record", "union", "function", "law",
  "extern", "requires", "ensures", "example", "effects", "replaced_by", "return", "const",
  "var", "if", "else", "while", "for", "in", "break", "continue", "match", "spawn",
  "select", "after", "as", "fn", "linear", "nominal", "inout", "repr", "true", "false",
]);

const TOKEN =
  /(\/\/[^\n]*)|(b"(?:[^"\\]|\\.)*"|b'(?:[^'\\]|\\.)*'|"(?:[^"\\]|\\.)*")|(\b\d+(?:\.\d+)?\b)|([A-Za-z_][A-Za-z0-9_]*)|([\s\S])/g;

function tokenClass(m: RegExpMatchArray): string | null {
  if (m[1]) return "text-faint italic";
  if (m[2]) return "text-str";
  if (m[3]) return "text-num";
  if (m[4] && KEYWORDS.has(m[4])) return "text-kw";
  if (m[4] && /^[A-Z]/.test(m[4])) return "text-ty";
  return null;
}

/** Rift source with syntax colors. */
export function RiftCode({
  name,
  source,
  className = "my-6",
}: {
  name: string;
  source: string;
  className?: string;
}) {
  const parts = [...source.matchAll(TOKEN)].map((m, i) => {
    const cls = tokenClass(m);
    return cls ? <span key={i} className={cls}>{m[0]}</span> : m[0];
  });
  return (
    <figure className={`panel relative overflow-hidden rounded-[14px] ${className}`}>
      <figcaption className="border-rule text-muted flex h-10 items-center gap-2 border-b px-4 font-mono text-xs sm:px-5">
        <span className="bg-signal size-1.5 rounded-full" aria-hidden="true" />
        {name}
      </figcaption>
      <pre className="text-code-fg overflow-x-auto px-4 py-4 font-mono text-[12.5px] leading-[1.65] sm:px-5 sm:py-[18px] sm:text-[13px]">
        <code>{parts}</code>
      </pre>
    </figure>
  );
}
