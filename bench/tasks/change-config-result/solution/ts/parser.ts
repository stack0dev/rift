// Reads configuration text into sections of keys.
//
//   # a comment
//   [server]
//   host = "example.org"
//   port = 8080
//
// Section and key names start with a lower-case letter and continue with
// lower-case letters, digits and "_". Every key belongs to the section whose
// header comes before it. Empty lines and lines that start with # are skipped.

import { fail, formatValue, ok, parseValue } from "./values.ts";
import type { Issue, Result, Value } from "./values.ts";

export interface Entry {
  value: Value;
  // The line of the configuration text that set the value, or 0 for a value
  // that came from an override.
  line: number;
}

export interface Config {
  sections: Map<string, Map<string, Entry>>;
}

const NAME_PATTERN = /^[a-z][a-z0-9_]*$/;

// Reports every line that has a problem. Such a line is otherwise ignored.
export function parseConfig(text: string): Result<Config> {
  const config: Config = { sections: new Map() };
  const issues: Issue[] = [];
  let current: Map<string, Entry> | undefined;
  const lines = text.split("\n");

  for (let i = 0; i < lines.length; i++) {
    const lineNumber = i + 1;
    const line = lines[i].trim();
    if (line === "" || line.startsWith("#")) {
      continue;
    }
    if (line.startsWith("[")) {
      const name = line.endsWith("]") ? line.slice(1, -1).trim() : "";
      if (!NAME_PATTERN.test(name)) {
        issues.push({ line: lineNumber, code: "bad_section" });
        continue;
      }
      if (config.sections.has(name)) {
        issues.push({ line: lineNumber, code: "duplicate_section" });
        continue;
      }
      current = new Map();
      config.sections.set(name, current);
      continue;
    }
    const equals = line.indexOf("=");
    if (equals < 0) {
      issues.push({ line: lineNumber, code: "missing_equals" });
      continue;
    }
    const key = line.slice(0, equals).trim();
    if (!NAME_PATTERN.test(key)) {
      issues.push({ line: lineNumber, code: "bad_key" });
      continue;
    }
    if (current === undefined) {
      issues.push({ line: lineNumber, code: "no_section" });
      continue;
    }
    if (current.has(key)) {
      issues.push({ line: lineNumber, code: "duplicate_key" });
      continue;
    }
    const value = parseValue(line.slice(equals + 1), lineNumber);
    if (!value.ok) {
      issues.push(...value.issues);
      continue;
    }
    current.set(key, { value: value.value, line: lineNumber });
  }
  return issues.length > 0 ? { ok: false, issues } : ok(config);
}

// Returns a copy of the configuration with one value replaced or added.
// The override text is "section.key=value", for example "server.port=9090".
// The section is created when it does not exist. Problems are reported on line 0.
export function applyOverride(config: Config, override: string): Result<Config> {
  const equals = override.indexOf("=");
  const dot = override.indexOf(".");
  if (equals < 0 || dot < 0 || dot > equals) {
    return fail("bad_override", 0);
  }
  const section = override.slice(0, dot).trim();
  const key = override.slice(dot + 1, equals).trim();
  if (!NAME_PATTERN.test(section) || !NAME_PATTERN.test(key)) {
    return fail("bad_override", 0);
  }
  const value = parseValue(override.slice(equals + 1), 0);
  if (!value.ok) {
    return value;
  }

  const copy: Config = { sections: new Map() };
  for (const [name, entries] of config.sections) {
    copy.sections.set(name, new Map(entries));
  }
  let target = copy.sections.get(section);
  if (target === undefined) {
    target = new Map();
    copy.sections.set(section, target);
  }
  target.set(key, { value: value.value, line: 0 });
  return ok(copy);
}

export function lookup(config: Config, section: string, key: string): Entry | undefined {
  return config.sections.get(section)?.get(key);
}

// Writes the configuration back as text, sections and keys in the order they
// were first set.
export function renderConfig(config: Config): string {
  const out: string[] = [];
  for (const [name, entries] of config.sections) {
    out.push(`[${name}]`);
    for (const [key, entry] of entries) {
      out.push(`${key} = ${formatValue(entry.value)}`);
    }
  }
  return out.join("\n");
}
