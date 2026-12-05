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

const VOID = new Set(["input", "hr", "br", "img", "meta", "link"]);

type HtmlPart = { kind: "text" | "open" | "close" | "void"; raw: string; name: string };

function splitHtml(html: string): HtmlPart[] {
  const parts: HtmlPart[] = [];
  let last = 0;
  for (const m of html.matchAll(/<[^>]*>/g)) {
    const at = m.index ?? 0;
    if (at > last) parts.push({ kind: "text", raw: html.slice(last, at), name: "" });
    const raw = m[0];
    const name = (raw.match(/^<\/?\s*([a-zA-Z0-9-]+)/)?.[1] ?? "").toLowerCase();
    let kind: HtmlPart["kind"] = "open";
    if (raw.startsWith("</")) kind = "close";
    else if (VOID.has(name) || raw.endsWith("/>")) kind = "void";
    parts.push({ kind, raw, name });
    last = at + raw.length;
  }
  if (last < html.length) parts.push({ kind: "text", raw: html.slice(last), name: "" });
  return parts;
}

function tokenizeTag(raw: string, out: Token[]): void {
  const head = raw.match(/^(<\/?)([a-zA-Z0-9-]+)/);
  if (!head) {
    out.push(["t-tag", raw]);
    return;
  }
  out.push(["t-punct", head[1]], ["t-tag", head[2]]);
  const end = raw.endsWith("/>") ? "/>" : ">";
  const body = raw.slice(head[0].length, raw.length - end.length);
  let last = 0;
  for (const m of body.matchAll(/([^\s=]+)(?:(=)("[^"]*"|'[^']*'|[^\s"'>]+))?/g)) {
    const at = m.index ?? 0;
    if (at > last) out.push([null, body.slice(last, at)]);
    out.push(["t-attr", m[1]]);
    if (m[2]) out.push(["t-punct", m[2]], ["t-str", m[3]]);
    last = at + m[0].length;
  }
  if (last < body.length) out.push([null, body.slice(last)]);
  out.push(["t-punct", end]);
}

/**
 * The server render arrives as one line. Print one element per line; an
 * element whose only child is text stays on one line.
 */
export function tokenizeHtml(html: string): Token[] {
  const parts = splitHtml(html);
  const out: Token[] = [];
  let depth = 0;
  let first = true;
  const newline = () => {
    if (!first) out.push([null, "\n"]);
    first = false;
    out.push([null, "  ".repeat(Math.max(depth, 0))]);
  };
  for (let i = 0; i < parts.length; i++) {
    const p = parts[i];
    const a = parts[i + 1];
    const b = parts[i + 2];
    if (p.kind === "text") {
      if (p.raw.trim() === "") continue;
      newline();
      out.push(["t-text", p.raw.trim()]);
    } else if (p.kind === "open" && a?.kind === "text" && b?.kind === "close" && b.name === p.name) {
      newline();
      tokenizeTag(p.raw, out);
      out.push(["t-text", a.raw]);
      tokenizeTag(b.raw, out);
      i += 2;
    } else if (p.kind === "open" && a?.kind === "close" && a.name === p.name) {
      newline();
      tokenizeTag(p.raw, out);
      tokenizeTag(a.raw, out);
      i += 1;
    } else if (p.kind === "open") {
      newline();
      tokenizeTag(p.raw, out);
      depth += 1;
    } else if (p.kind === "close") {
      depth -= 1;
      newline();
      tokenizeTag(p.raw, out);
    } else {
      newline();
      tokenizeTag(p.raw, out);
    }
  }
  return out;
}

// One line per node: `  button#add-btn [action=task:add] label="Add" disabled`, or `  "text"`.
const A11Y_RE = /("(?:[^"\\]|\\.)*")|(\[[a-z]+=)([^\]]*)(\])|([a-z-]+)(=)|(#[^\s[]+)|\b(checked|disabled)\b/g;

/** The accessibility tree from `ssr.render_a11y`. */
export function tokenizeA11y(src: string): Token[] {
  const out: Token[] = [];
  src.split("\n").forEach((ln, li) => {
    if (li > 0) out.push([null, "\n"]);
    const indent = ln.match(/^\s*/)?.[0] ?? "";
    out.push([null, indent]);
    let rest = ln.slice(indent.length);
    const tag = rest.startsWith('"') ? null : rest.match(/^[a-z][a-z0-9]*/);
    if (tag) {
      out.push(["t-tag", tag[0]]);
      rest = rest.slice(tag[0].length);
    }
    let last = 0;
    for (const m of rest.matchAll(A11Y_RE)) {
      const at = m.index ?? 0;
      if (at > last) out.push([null, rest.slice(last, at)]);
      if (m[1] !== undefined) out.push([tag ? "t-str" : "t-text", m[1]]);
      else if (m[2] !== undefined) out.push(["t-punct", m[2]], ["t-op", m[3]], ["t-punct", m[4]]);
      else if (m[5] !== undefined) out.push(["t-attr", m[5]], ["t-punct", m[6]]);
      else if (m[7] !== undefined) out.push(["t-id", m[7]]);
      else out.push(["t-flag", m[8]]);
      last = at + m[0].length;
    }
    if (last < rest.length) out.push([null, rest.slice(last)]);
  });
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
