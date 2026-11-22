// A rate limiter, replayed over a recorded stream of requests.
//
// Input, one item per line:
//
//   limit <client> <tokens per minute> <burst>
//   req <time in ms> <client> <cost>
//
// Every number is a whole number. A limit has at least 1 token per minute and a
// burst of at least 1. A cost is at least 1.
//
// Rules
//
// 1. Every client has a bucket of tokens. The bucket holds at most `burst`
//    tokens and is full at the client's first request.
// 2. Tokens flow into the bucket all the time, at the client's rate:
//    `tokens per minute` tokens every 60000 ms, spread evenly. After 1500 ms at
//    60 tokens per minute the bucket has gained exactly 1.5 tokens. Part of a
//    token is never lost while the bucket is not full: it counts towards the
//    next whole token. All the numbers are whole, so this can be worked out
//    exactly.
// 3. A bucket that is full gains nothing. Whatever would flow in while it is
//    full is gone.
// 4. A request is allowed when the bucket holds at least `cost` tokens at the
//    time of the request, and then takes `cost` tokens out. Otherwise it is
//    denied and takes nothing.
// 5. A client without a limit line gets 60 tokens per minute and a burst of 10.
//    A limit line for a client that has already made a request is refused
//    (late_limit); a later limit line for a client that has not made a request
//    yet replaces the earlier one.
// 6. Request times never go down. A request with a time lower than the time
//    of the request before it is refused (time) and is otherwise ignored.
//
// Output
//
//   <line>: refused <bad_line|late_limit|time>     for a line that is refused
//   <line>: denied <client> <cost>                 for every denied request
//   and after the last line, for every client that made a request, in
//   alphabetical order:
//   <client> allowed <count> denied <count> left <whole tokens in the bucket after its last request>
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";

const DEFAULT_PER_MINUTE = 60;
const DEFAULT_BURST = 10;
const MS_PER_MINUTE = 60000;

interface Limit {
  perMinute: number;
  burst: number;
}

interface Bucket {
  limit: Limit;
  // What the bucket holds, counted in 60000ths of a token, so that parts of a
  // token are kept exactly (rule 2).
  parts: number;
  lastRefill: number;
  allowed: number;
  denied: number;
}

class Limiter {
  private readonly limits = new Map<string, Limit>();
  private readonly buckets = new Map<string, Bucket>();

  // Returns false when the client has already made a request.
  setLimit(client: string, perMinute: number, burst: number): boolean {
    if (this.buckets.has(client)) {
      return false;
    }
    this.limits.set(client, { perMinute, burst });
    return true;
  }

  private bucketFor(client: string, now: number): Bucket {
    let bucket = this.buckets.get(client);
    if (bucket === undefined) {
      const limit = this.limits.get(client) ?? { perMinute: DEFAULT_PER_MINUTE, burst: DEFAULT_BURST };
      bucket = { limit, parts: limit.burst * MS_PER_MINUTE, lastRefill: now, allowed: 0, denied: 0 };
      this.buckets.set(client, bucket);
    }
    return bucket;
  }

  private refill(bucket: Bucket, now: number): void {
    const elapsed = now - bucket.lastRefill;
    const full = bucket.limit.burst * MS_PER_MINUTE;
    bucket.parts = Math.min(full, bucket.parts + elapsed * bucket.limit.perMinute);
    bucket.lastRefill = now;
  }

  // Returns true when the request is allowed.
  request(client: string, now: number, cost: number): boolean {
    const bucket = this.bucketFor(client, now);
    this.refill(bucket, now);
    if (bucket.parts >= cost * MS_PER_MINUTE) {
      bucket.parts -= cost * MS_PER_MINUTE;
      bucket.allowed += 1;
      return true;
    }
    bucket.denied += 1;
    return false;
  }

  summary(): string[] {
    return [...this.buckets.keys()].sort().map((client) => {
      const bucket = this.buckets.get(client);
      if (bucket === undefined) {
        return client;
      }
      return `${client} allowed ${bucket.allowed} denied ${bucket.denied} left ${Math.floor(bucket.parts / MS_PER_MINUTE)}`;
    });
  }
}

function wholeNumber(text: string | undefined): number | undefined {
  return text !== undefined && /^\d+$/.test(text) ? Number(text) : undefined;
}

function run(input: string): string[] {
  const limiter = new Limiter();
  const out: string[] = [];
  const lines = input.split("\n");
  let lastTime = 0;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (line === "") {
      continue;
    }
    const lineNumber = i + 1;
    const words = line.split(/\s+/);

    if (words[0] === "limit" && words.length === 4) {
      const perMinute = wholeNumber(words[2]);
      const burst = wholeNumber(words[3]);
      if (perMinute === undefined || burst === undefined || perMinute < 1 || burst < 1) {
        out.push(`${lineNumber}: refused bad_line`);
      } else if (!limiter.setLimit(words[1], perMinute, burst)) {
        out.push(`${lineNumber}: refused late_limit`);
      }
      continue;
    }

    if (words[0] === "req" && words.length === 4) {
      const time = wholeNumber(words[1]);
      const cost = wholeNumber(words[3]);
      if (time === undefined || cost === undefined || cost < 1) {
        out.push(`${lineNumber}: refused bad_line`);
        continue;
      }
      if (time < lastTime) {
        out.push(`${lineNumber}: refused time`);
        continue;
      }
      lastTime = time;
      if (!limiter.request(words[2], time, cost)) {
        out.push(`${lineNumber}: denied ${words[2]} ${cost}`);
      }
      continue;
    }

    out.push(`${lineNumber}: refused bad_line`);
  }

  out.push(...limiter.summary());
  return out;
}

console.log(run(readFileSync(0, "utf8")).join("\n"));
