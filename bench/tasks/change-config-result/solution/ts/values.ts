// Values in a configuration file.
//
//   "text"          a string; the escapes \" \\ and \n are allowed
//   42  -7          a whole number
//   true  false     a boolean
//   [1, 2, 3]       a list of strings, numbers and booleans (no lists inside lists)

export type Scalar = string | number | boolean;
export type Value = Scalar | Scalar[];

export type ErrorCode =
  | "bad_value" | "unterminated_string" | "bad_escape"
  | "bad_section" | "duplicate_section" | "no_section"
  | "missing_equals" | "bad_key" | "duplicate_key"
  | "bad_override" | "missing" | "wrong_type" | "out_of_range";

// One problem in the input. `line` is the line of the configuration text the
// problem is on, or 0 when the problem is not on a line of that text.
export interface Issue {
  line: number;
  code: ErrorCode;
}

export type Result<T> = { ok: true; value: T } | { ok: false; issues: Issue[] };

export function ok<T>(value: T): Result<T> {
  return { ok: true, value };
}

export function fail<T>(code: ErrorCode, line: number): Result<T> {
  return { ok: false, issues: [{ line, code }] };
}

function parseString(text: string, line: number): Result<Scalar> {
  let result = "";
  let i = 1;
  while (i < text.length) {
    const ch = text[i];
    if (ch === '"') {
      if (i !== text.length - 1) {
        return fail("bad_value", line);
      }
      return ok(result);
    }
    if (ch === "\\") {
      const next = text[i + 1];
      if (next === '"' || next === "\\") {
        result += next;
      } else if (next === "n") {
        result += "\n";
      } else if (next === undefined) {
        return fail("unterminated_string", line);
      } else {
        return fail("bad_escape", line);
      }
      i += 2;
      continue;
    }
    result += ch;
    i += 1;
  }
  return fail("unterminated_string", line);
}

// Splits the inside of a list at the commas that are not inside a string.
function splitListItems(inner: string): string[] {
  const items: string[] = [];
  let current = "";
  let inString = false;
  for (let i = 0; i < inner.length; i++) {
    const ch = inner[i];
    if (inString && ch === "\\") {
      current += ch + (inner[i + 1] ?? "");
      i += 1;
      continue;
    }
    if (ch === '"') {
      inString = !inString;
    }
    if (ch === "," && !inString) {
      items.push(current.trim());
      current = "";
    } else {
      current += ch;
    }
  }
  items.push(current.trim());
  return items;
}

function parseScalar(text: string, line: number): Result<Scalar> {
  if (text.startsWith('"')) {
    return parseString(text, line);
  }
  if (text === "true") {
    return ok(true);
  }
  if (text === "false") {
    return ok(false);
  }
  if (/^-?\d+$/.test(text)) {
    return ok(Number(text));
  }
  return fail("bad_value", line);
}

export function parseValue(text: string, line: number): Result<Value> {
  const trimmed = text.trim();
  if (trimmed.startsWith("[")) {
    if (!trimmed.endsWith("]")) {
      return fail("bad_value", line);
    }
    const inner = trimmed.slice(1, -1).trim();
    if (inner === "") {
      return ok([]);
    }
    const items: Scalar[] = [];
    for (const itemText of splitListItems(inner)) {
      const item = parseScalar(itemText, line);
      if (!item.ok) {
        return item;
      }
      items.push(item.value);
    }
    return ok(items);
  }
  return parseScalar(trimmed, line);
}

function formatScalar(value: Scalar): string {
  if (typeof value === "string") {
    const escaped = value.replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/\n/g, "\\n");
    return `"${escaped}"`;
  }
  return String(value);
}

export function formatValue(value: Value): string {
  if (Array.isArray(value)) {
    return `[${value.map(formatScalar).join(", ")}]`;
  }
  return formatScalar(value);
}
