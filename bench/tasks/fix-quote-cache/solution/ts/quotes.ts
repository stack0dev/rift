// Shipping quotes with a cache in front of the price calculation.
//
// Rules
//
// 1. A location code is 1 to 8 characters, each a letter, a digit or "-".
//    A service is "standard", "express" or "overnight". A weight is a whole
//    number of grams, 1 or more. Anything else is refused with QuoteError.
// 2. The price depends on the origin, the destination, the weight and the
//    service, and on nothing else. Two requests get the same cached price only
//    when all four are equal.
// 3. The cache holds at most `capacity` prices. When a new price must be stored
//    and the cache is full, the entry that was used least recently is removed.
//    Reading an entry is a use, and so is storing or replacing it.
// 4. `quote` returns the cached price when there is one (a hit) and otherwise
//    computes the price and stores it (a miss).
// 5. `refresh` always computes the price again and stores it. It counts as neither
//    a hit nor a miss. Replacing the price of a request that is already in the
//    cache removes no other entry.
// 6. `entries` lists the cached requests from least recently used to most recently
//    used. `has` and `entries` only look at the cache; they are not a use.

export type Service = "standard" | "express" | "overnight";

export interface QuoteRequest {
  origin: string;
  destination: string;
  weightGrams: number;
  service: Service;
}

export interface CacheStats {
  hits: number;
  misses: number;
  evictions: number;
  computations: number;
}

export class QuoteError extends Error {}

interface ServiceRate {
  baseCents: number;
  perZoneCents: number;
  per100gCents: number;
}

const RATES: Record<Service, ServiceRate> = {
  standard: { baseCents: 450, perZoneCents: 120, per100gCents: 15 },
  express: { baseCents: 900, perZoneCents: 200, per100gCents: 25 },
  overnight: { baseCents: 1800, perZoneCents: 350, per100gCents: 40 },
};

const LOCATION_PATTERN = /^[A-Za-z0-9-]{1,8}$/;

function validate(request: QuoteRequest): void {
  if (!LOCATION_PATTERN.test(request.origin) || !LOCATION_PATTERN.test(request.destination)) {
    throw new QuoteError("bad location code");
  }
  if (!Number.isInteger(request.weightGrams) || request.weightGrams < 1) {
    throw new QuoteError("bad weight");
  }
  if (!(request.service in RATES)) {
    throw new QuoteError("bad service");
  }
}

// The zone of a location is derived from its code, so that the example needs no
// location table: the sum of the character codes, modulo 9.
function zoneOf(location: string): number {
  let sum = 0;
  for (let i = 0; i < location.length; i++) {
    sum += location.charCodeAt(i);
  }
  return sum % 9;
}

export function computePrice(request: QuoteRequest): number {
  const rate = RATES[request.service];
  const zones = Math.abs(zoneOf(request.origin) - zoneOf(request.destination));
  const weightSteps = Math.ceil(request.weightGrams / 100);
  const lengthFee = request.origin.length * 3 + request.destination.length * 7;
  return rate.baseCents + rate.perZoneCents * zones + rate.per100gCents * weightSteps + lengthFee;
}

interface Entry {
  request: QuoteRequest;
  priceCents: number;
}

export class QuoteCache {
  private readonly capacity: number;
  // A Map keeps its keys in insertion order. The first key is the oldest.
  private readonly entriesByKey = new Map<string, Entry>();
  private readonly counters: CacheStats = { hits: 0, misses: 0, evictions: 0, computations: 0 };

  constructor(capacity: number) {
    if (!Number.isInteger(capacity) || capacity < 1) {
      throw new QuoteError("capacity must be 1 or more");
    }
    this.capacity = capacity;
  }

  private keyFor(request: QuoteRequest): string {
    // "|" cannot appear in a location code, a weight or a service.
    return [request.origin, request.destination, String(request.weightGrams), request.service].join("|");
  }

  private compute(request: QuoteRequest): number {
    this.counters.computations += 1;
    return computePrice(request);
  }

  private store(key: string, request: QuoteRequest, priceCents: number): void {
    // Deleting first moves a replaced key to the newest position.
    const replaced = this.entriesByKey.delete(key);
    if (!replaced && this.entriesByKey.size >= this.capacity) {
      const oldest = this.entriesByKey.keys().next().value;
      if (oldest !== undefined) {
        this.entriesByKey.delete(oldest);
        this.counters.evictions += 1;
      }
    }
    this.entriesByKey.set(key, { request: { ...request }, priceCents });
  }

  quote(request: QuoteRequest): number {
    validate(request);
    const key = this.keyFor(request);
    const cached = this.entriesByKey.get(key);
    if (cached !== undefined) {
      this.counters.hits += 1;
      this.entriesByKey.delete(key);
      this.entriesByKey.set(key, cached);
      return cached.priceCents;
    }
    this.counters.misses += 1;
    const priceCents = this.compute(request);
    this.store(key, request, priceCents);
    return priceCents;
  }

  refresh(request: QuoteRequest): number {
    validate(request);
    const priceCents = this.compute(request);
    this.store(this.keyFor(request), request, priceCents);
    return priceCents;
  }

  has(request: QuoteRequest): boolean {
    validate(request);
    return this.entriesByKey.has(this.keyFor(request));
  }

  entries(): QuoteRequest[] {
    return [...this.entriesByKey.values()].map((entry) => ({ ...entry.request }));
  }

  size(): number {
    return this.entriesByKey.size;
  }

  stats(): CacheStats {
    return { ...this.counters };
  }
}

export function formatRequest(request: QuoteRequest): string {
  return `${request.origin}>${request.destination} ${request.weightGrams}g ${request.service}`;
}
