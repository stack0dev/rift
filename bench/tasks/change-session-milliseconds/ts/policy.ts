// Session policy: how long a login session lives.
//
// Every duration is a whole number of seconds.
//
// Policy text is a list of key=value pairs separated by spaces, for example
//
//   ttl=30m idle=10m renew=5m max=3 remember=48
//
// A duration is a whole number followed by an optional unit: s (seconds, the
// default), m (minutes), h (hours) or d (days). Keys that are left out keep their
// default value.

export interface SessionPolicy {
  // How long a session lives after it is created or renewed.
  ttlSeconds: number;
  // A session that is not used for longer than this is idle.
  idleSeconds: number;
  // A session used when it has this long or less left to live is renewed.
  renewWindowSeconds: number;
  // Most sessions one user may have.
  maxPerUser: number;
  // A remembered session lives this many times longer than a normal one.
  rememberFactor: number;
}

export class PolicyError extends Error {}

export const DEFAULT_POLICY: SessionPolicy = {
  ttlSeconds: 1800,
  idleSeconds: 600,
  renewWindowSeconds: 300,
  maxPerUser: 3,
  rememberFactor: 48,
};

const UNIT_SECONDS: Record<string, number> = { s: 1, m: 60, h: 3600, d: 86400 };

export function parseDuration(text: string): number {
  const match = /^(\d+)([smhd]?)$/.exec(text);
  if (match === null) {
    throw new PolicyError(`cannot read duration "${text}"`);
  }
  const unit = match[2] === "" ? "s" : match[2];
  return Number(match[1]) * UNIT_SECONDS[unit];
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
        policy.ttlSeconds = parseDuration(value);
        break;
      case "idle":
        policy.idleSeconds = parseDuration(value);
        break;
      case "renew":
        policy.renewWindowSeconds = parseDuration(value);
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
  if (policy.ttlSeconds < 1) {
    throw new PolicyError("ttl must be at least one second");
  }
  if (policy.renewWindowSeconds >= policy.ttlSeconds) {
    throw new PolicyError("renew must be shorter than ttl");
  }
  return policy;
}

export function describePolicy(policy: SessionPolicy): string {
  return `ttl=${policy.ttlSeconds}s idle=${policy.idleSeconds}s renew=${policy.renewWindowSeconds}s ` +
    `max=${policy.maxPerUser} remember=${policy.rememberFactor}`;
}
