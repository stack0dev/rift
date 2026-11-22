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

import { ConfigError, formatValue, parseValue } from "./values.ts";
import type { Value } from "./values.ts";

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

export function parseConfig(text: string): Config {
  const config: Config = { sections: new Map() };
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
        throw new ConfigError("bad_section", lineNumber);
      }
      if (config.sections.has(name)) {
        throw new ConfigError("duplicate_section", lineNumber);
      }
      current = new Map();
      config.sections.set(name, current);
      continue;
    }
    const equals = line.indexOf("=");
    if (equals < 0) {
      throw new ConfigError("missing_equals", lineNumber);
    }
    const key = line.slice(0, equals).trim();
    if (!NAME_PATTERN.test(key)) {
      throw new ConfigError("bad_key", lineNumber);
    }
    if (current === undefined) {
      throw new ConfigError("no_section", lineNumber);
    }
    if (current.has(key)) {
      throw new ConfigError("duplicate_key", lineNumber);
    }
    const value = parseValue(line.slice(equals + 1), lineNumber);
    current.set(key, { value, line: lineNumber });
  }
  return config;
}

// Returns a copy of the configuration with one value replaced or added.
// The override text is "section.key=value", for example "server.port=9090".
// The section is created when it does not exist. Problems are reported on line 0.
export function applyOverride(config: Config, override: string): Config {
  const equals = override.indexOf("=");
  const dot = override.indexOf(".");
  if (equals < 0 || dot < 0 || dot > equals) {
    throw new ConfigError("bad_override", 0);
  }
  const section = override.slice(0, dot).trim();
  const key = override.slice(dot + 1, equals).trim();
  if (!NAME_PATTERN.test(section) || !NAME_PATTERN.test(key)) {
    throw new ConfigError("bad_override", 0);
  }
  const value = parseValue(override.slice(equals + 1), 0);

  const copy: Config = { sections: new Map() };
  for (const [name, entries] of config.sections) {
    copy.sections.set(name, new Map(entries));
  }
  let target = copy.sections.get(section);
  if (target === undefined) {
    target = new Map();
    copy.sections.set(section, target);
  }
  target.set(key, { value, line: 0 });
  return copy;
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
