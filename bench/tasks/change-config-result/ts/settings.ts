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

import { ConfigError } from "./values.ts";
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

function getString(config: Config, section: string, key: string, fallback: string | undefined): string {
  const entry = lookup(config, section, key);
  if (entry === undefined) {
    if (fallback === undefined) {
      throw new ConfigError("missing", 0);
    }
    return fallback;
  }
  if (typeof entry.value !== "string") {
    throw new ConfigError("wrong_type", entry.line);
  }
  return entry.value;
}

function getNumber(config: Config, section: string, key: string, fallback: number | undefined,
                   min: number, max: number): number {
  const entry = lookup(config, section, key);
  if (entry === undefined) {
    if (fallback === undefined) {
      throw new ConfigError("missing", 0);
    }
    return fallback;
  }
  if (typeof entry.value !== "number") {
    throw new ConfigError("wrong_type", entry.line);
  }
  if (entry.value < min || entry.value > max) {
    throw new ConfigError("out_of_range", entry.line);
  }
  return entry.value;
}

function getBoolean(config: Config, section: string, key: string, fallback: boolean): boolean {
  const entry = lookup(config, section, key);
  if (entry === undefined) {
    return fallback;
  }
  if (typeof entry.value !== "boolean") {
    throw new ConfigError("wrong_type", entry.line);
  }
  return entry.value;
}

function getStringList(config: Config, section: string, key: string): string[] {
  const entry = lookup(config, section, key);
  if (entry === undefined) {
    return [];
  }
  if (!Array.isArray(entry.value)) {
    throw new ConfigError("wrong_type", entry.line);
  }
  const result: string[] = [];
  for (const item of entry.value) {
    if (typeof item !== "string") {
      throw new ConfigError("wrong_type", entry.line);
    }
    result.push(item);
  }
  return result;
}

function getLevel(config: Config): string {
  const level = getString(config, "log", "level", "info");
  if (!LOG_LEVELS.includes(level)) {
    const entry = lookup(config, "log", "level");
    throw new ConfigError("out_of_range", entry === undefined ? 0 : entry.line);
  }
  return level;
}

export function readSettings(config: Config): ServerSettings {
  return {
    host: getString(config, "server", "host", "localhost"),
    port: getNumber(config, "server", "port", undefined, 1, 65535),
    tls: getBoolean(config, "server", "tls", false),
    workers: getNumber(config, "server", "workers", 4, 1, 64),
    maxBodyKb: getNumber(config, "limits", "max_body_kb", 1024, 1, 1048576),
    allowedOrigins: getStringList(config, "limits", "allowed_origins"),
    logLevel: getLevel(config),
    logFile: getString(config, "log", "file", undefined),
  };
}

// Reads the configuration text, applies the overrides in order, and reads the
// settings from the result.
export function loadServerSettings(text: string, overrides: string[]): ServerSettings {
  let config = parseConfig(text);
  for (const override of overrides) {
    config = applyOverride(config, override);
  }
  return readSettings(config);
}

export function describeSettings(settings: ServerSettings): string {
  const scheme = settings.tls ? "https" : "http";
  const origins = settings.allowedOrigins.length === 0 ? "any" : settings.allowedOrigins.join(",");
  return `${scheme}://${settings.host}:${settings.port} workers=${settings.workers} ` +
    `max_body_kb=${settings.maxBodyKb} origins=${origins} log=${settings.logLevel}:${settings.logFile}`;
}
