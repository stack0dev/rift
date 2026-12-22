// Syntax colors for the Rift UI demo's inspector. Each tokenizer returns
// [className | null, text] pairs, and tokenLines groups them by line for the
// component to render as text nodes.

export type Token = [string | null, string];

const JSON_RE = /("(?:\\.|[^"\\])*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false|null)\b|([{}[\],])/g;

/** JSON text. The value of an `"op"` key gets its own color, so patch operations stand out. */
export function tokenizeJson(src: string): Token[] {
  const out: Token[] = [];
  let last = 0;
  let prevKey: string | null = null;
  for (const m of src.matchAll(JSON_RE)) {
    const at = m.index ?? 0;
    if (at > last) out.push([null, src.slice(last, at)]);
    if (m[1] !== undefined && m[2] !== undefined) {
      out.push(["t-key", m[1]], ["t-punct", m[2]]);
      prevKey = m[1];
    } else {
      if (m[1] !== undefined) out.push([prevKey === '"op"' ? "t-op" : "t-str", m[1]]);
      else if (m[3] !== undefined) out.push(["t-num", m[3]]);
      else if (m[4] !== undefined) out.push(["t-kw", m[4]]);
      else out.push(["t-punct", m[5]]);
      prevKey = null;
    }
    last = at + m[0].length;
  }
  if (last < src.length) out.push([null, src.slice(last)]);
  return out;
}

/** Splits tokens into lines at each "\n". */
export function tokenLines(tokens: Token[]): Token[][] {
  const lines: Token[][] = [[]];
  for (const [cls, text] of tokens) {
    text.split("\n").forEach((part, i) => {
      if (i > 0) lines.push([]);
      if (part !== "") lines[lines.length - 1].push([cls, part]);
    });
  }
  return lines;
}
