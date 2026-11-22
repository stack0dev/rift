// Session policy: how long a login session lives.
//
// Every duration is a whole number of milliseconds.
//
// Policy text is a list of key=value pairs separated by spaces, for example
//
//   ttl=30m idle=10m renew=5m max=3 remember=48
//
// A duration is a whole number followed by an optional unit: ms (milliseconds),
// s (seconds, the default), m (minutes), h (hours) or d (days). Keys that are
// left out keep their default value.

export interface SessionPolicy {
  // How long a session lives after it is created or renewed.
  ttlMs: number;
  // A session that is not used for longer than this is idle.
  idleMs: number;
  // A session used when it has this long or less left to live is renewed.
  renewWindowMs: number;
  // Most sessions one user may have.
  maxPerUser: number;
  // A remembered session lives this many times longer than a normal one.
  rememberFactor: number;
}

export class PolicyError extends Error {}

export const DEFAULT_POLICY: SessionPolicy = {
  ttlMs: 1800000,
  idleMs: 600000,
  renewWindowMs: 300000,
  maxPerUser: 3,
  rememberFactor: 48,
};

const UNIT_MS: Record<string, number> = { ms: 1, s: 1000, m: 60000, h: 3600000, d: 86400000 };

export function parseDuration(text: string): number {
  const match = /^(\d+)(ms|s|m|h|d)?$/.exec(text);
  if (match === null) {
    throw new PolicyError(`cannot read duration "${text}"`);
  }
  const unit = match[2] ?? "s";
  return Number(match[1]) * UNIT_MS[unit];
}

function parseCount(text: string): number {
  if (!/^\d+$/.test(text) || Number(text) < 1) {
    throw new PolicyError(`cannot read count "${text}"`);
  }
  return Number(text);
}

export function parsePolicy(text: string): SessionPolicy {
  const policy: SessionPolicy = { ...DEFAULT_POLICY };
  for (const pair of text.split(" ")) {
    if (pair === "") {
      continue;
    }
    const equals = pair.indexOf("=");
    if (equals < 0) {
      throw new PolicyError(`expected key=value, found "${pair}"`);
    }
    const key = pair.slice(0, equals);
    const value = pair.slice(equals + 1);
    switch (key) {
      case "ttl":
        policy.ttlMs = parseDuration(value);
        break;
      case "idle":
        policy.idleMs = parseDuration(value);
        break;
      case "renew":
        policy.renewWindowMs = parseDuration(value);
        break;
      case "max":
        policy.maxPerUser = parseCount(value);
        break;
      case "remember":
        policy.rememberFactor = parseCount(value);
        break;
      default:
        throw new PolicyError(`unknown key "${key}"`);
    }
  }
  if (policy.ttlMs < 1000) {
    throw new PolicyError("ttl must be at least one second");
  }
  if (policy.renewWindowMs >= policy.ttlMs) {
    throw new PolicyError("renew must be shorter than ttl");
  }
  return policy;
}

export function describePolicy(policy: SessionPolicy): string {
  const seconds = (ms: number): number => Math.floor(ms / 1000);
  return `ttl=${seconds(policy.ttlMs)}s idle=${seconds(policy.idleMs)}s renew=${seconds(policy.renewWindowMs)}s ` +
    `max=${policy.maxPerUser} remember=${policy.rememberFactor}`;
}
