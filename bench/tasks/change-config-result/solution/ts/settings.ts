// The settings of the server, read from configuration text.
//
// Settings table (checked in this order):
//
//   server.host             string, default "localhost"
//   server.port             number 1 to 65535, required
//   server.tls              boolean, default false
//   server.workers          number 1 to 64, default 4
//   limits.max_body_kb      number 1 to 1048576, default 1024
//   limits.allowed_origins  list of strings, default empty
//   log.level               one of "debug", "info", "warn", "error", default "info"
//   log.file                string, required
//
// A required setting that is not present is "missing" (line 0). A setting with a
// value of the wrong kind is "wrong_type", and a number or level outside what is
// allowed is "out_of_range"; both are reported on the line that set the value.

import type { ErrorCode, Issue, Result } from "./values.ts";
import { applyOverride, lookup, parseConfig } from "./parser.ts";
import type { Config } from "./parser.ts";

export interface ServerSettings {
  host: string;
  port: number;
  tls: boolean;
  workers: number;
  maxBodyKb: number;
  allowedOrigins: string[];
  logLevel: string;
  logFile: string;
}

const LOG_LEVELS = ["debug", "info", "warn", "error"];

// Reads settings one by one and collects the issues. A getter that finds a
// problem records it and returns a placeholder that is never used, because
// readSettings returns the issues instead of the settings.
class Reader {
  readonly issues: Issue[] = [];
  private readonly config: Config;

  constructor(config: Config) {
    this.config = config;
  }

  private problem<T>(code: ErrorCode, line: number, placeholder: T): T {
    this.issues.push({ line, code });
    return placeholder;
  }

  string(section: string, key: string, fallback: string | undefined): string {
    const entry = lookup(this.config, section, key);
    if (entry === undefined) {
      return fallback === undefined ? this.problem("missing", 0, "") : fallback;
    }
    if (typeof entry.value !== "string") {
      return this.problem("wrong_type", entry.line, "");
    }
    return entry.value;
  }

  number(section: string, key: string, fallback: number | undefined, min: number, max: number): number {
    const entry = lookup(this.config, section, key);
    if (entry === undefined) {
      return fallback === undefined ? this.problem("missing", 0, 0) : fallback;
    }
    if (typeof entry.value !== "number") {
      return this.problem("wrong_type", entry.line, 0);
    }
    if (entry.value < min || entry.value > max) {
      return this.problem("out_of_range", entry.line, 0);
    }
    return entry.value;
  }

  boolean(section: string, key: string, fallback: boolean): boolean {
    const entry = lookup(this.config, section, key);
    if (entry === undefined) {
      return fallback;
    }
    if (typeof entry.value !== "boolean") {
      return this.problem("wrong_type", entry.line, false);
    }
    return entry.value;
  }

  stringList(section: string, key: string): string[] {
    const entry = lookup(this.config, section, key);
    if (entry === undefined) {
      return [];
    }
    if (!Array.isArray(entry.value)) {
      return this.problem("wrong_type", entry.line, []);
    }
    const result: string[] = [];
    for (const item of entry.value) {
      if (typeof item !== "string") {
        return this.problem("wrong_type", entry.line, []);
      }
      result.push(item);
    }
    return result;
  }

  level(): string {
    const entry = lookup(this.config, "log", "level");
    if (entry === undefined) {
      return "info";
    }
    if (typeof entry.value !== "string") {
      return this.problem("wrong_type", entry.line, "");
    }
    if (!LOG_LEVELS.includes(entry.value)) {
      return this.problem("out_of_range", entry.line, "");
    }
    return entry.value;
  }
}

// Checks every setting, in the order of the settings table, and reports every
// issue found.
export function readSettings(config: Config): Result<ServerSettings> {
  const reader = new Reader(config);
  const settings: ServerSettings = {
    host: reader.string("server", "host", "localhost"),
    port: reader.number("server", "port", undefined, 1, 65535),
    tls: reader.boolean("server", "tls", false),
    workers: reader.number("server", "workers", 4, 1, 64),
    maxBodyKb: reader.number("limits", "max_body_kb", 1024, 1, 1048576),
    allowedOrigins: reader.stringList("limits", "allowed_origins"),
    logLevel: reader.level(),
    logFile: reader.string("log", "file", undefined),
  };
  return reader.issues.length > 0 ? { ok: false, issues: reader.issues } : { ok: true, value: settings };
}

// Reads the configuration text, applies the overrides in order, and reads the
// settings from the result. Problems in the text are returned alone. Otherwise
// the issues of all overrides come first, then the issues of the settings; an
// override with a problem is left out.
export function loadServerSettings(text: string, overrides: string[]): Result<ServerSettings> {
  const parsed = parseConfig(text);
  if (!parsed.ok) {
    return parsed;
  }
  let config = parsed.value;
  const issues: Issue[] = [];
  for (const override of overrides) {
    const applied = applyOverride(config, override);
    if (applied.ok) {
      config = applied.value;
    } else {
      issues.push(...applied.issues);
    }
  }
  const settings = readSettings(config);
  if (!settings.ok) {
    issues.push(...settings.issues);
  }
  if (issues.length > 0) {
    return { ok: false, issues };
  }
  return settings;
}

export function describeSettings(settings: ServerSettings): string {
  const scheme = settings.tls ? "https" : "http";
  const origins = settings.allowedOrigins.length === 0 ? "any" : settings.allowedOrigins.join(",");
  return `${scheme}://${settings.host}:${settings.port} workers=${settings.workers} ` +
    `max_body_kb=${settings.maxBodyKb} origins=${origins} log=${settings.logLevel}:${settings.logFile}`;
}
