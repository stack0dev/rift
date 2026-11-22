import { QuoteCache, formatRequest } from "./quotes.ts";
import type { QuoteRequest } from "./quotes.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const cache = new QuoteCache(3);
const requests: QuoteRequest[] = [
  { origin: "N1", destination: "12", weightGrams: 500, service: "standard" },
  { origin: "N11", destination: "2", weightGrams: 500, service: "standard" },
  { origin: "N1", destination: "12", weightGrams: 500, service: "standard" },
  { origin: "S4", destination: "W9", weightGrams: 1200, service: "express" },
];
for (const request of requests) {
  console.log(`${formatRequest(request)}: ${cache.quote(request)}`);
}
console.log(cache.entries().map(formatRequest).join(" | "));
console.log(JSON.stringify(cache.stats()));
