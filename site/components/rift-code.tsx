import React from "react";

const KEYWORDS = new Set([
  "module", "import", "proved", "profile", "type", "record", "union", "function", "law",
  "lemma", "extern", "requires", "ensures", "example", "effects", "replaced_by", "return",
  "const", "var", "if", "else", "while", "for", "in", "break", "continue", "match", "spawn",
  "select", "after", "as", "fn", "linear", "consume", "nominal", "refined", "handle", "inout", "repr", "true",
  "false",
]);

const TOKEN =
  /(\/\/[^\n]*)|(f"(?:[^"\\]|\\.)*"|b"(?:[^"\\]|\\.)*"|b'(?:[^'\\]|\\.)*'|"(?:[^"\\]|\\.)*")|(\b\d+(?:\.\d+)?\b)|([A-Za-z_][A-Za-z0-9_]*)|([\s\S])/g;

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
    <figure className={`panel relative overflow-hidden ${className}`}>
      <figcaption className="border-rule text-faint flex h-9 items-center border-b px-4 text-xs sm:px-[18px]">
        {name}
      </figcaption>
      <pre className="text-code-fg overflow-x-auto px-4 py-4 text-[12.5px] leading-[1.7] sm:px-[18px]">
        <code>{parts}</code>
      </pre>
    </figure>
  );
}
