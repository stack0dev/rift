import { QuoteCache, computePrice, formatRequest } from "./quotes.ts";
import type { QuoteRequest, Service } from "./quotes.ts";

function req(origin: string, destination: string, weightGrams: number, service: Service = "standard"): QuoteRequest {
  return { origin, destination, weightGrams, service };
}

function show(cache: QuoteCache): string {
  const stats = cache.stats();
  return `[${cache.entries().map(formatRequest).join(" | ")}] size=${cache.size()} hits=${stats.hits} ` +
    `misses=${stats.misses} evictions=${stats.evictions} computations=${stats.computations}`;
}

console.log("== prices equal the uncached price");
const big = new QuoteCache(200);
const tricky: QuoteRequest[] = [
  req("N1", "12", 500), req("N11", "2", 500), req("N", "112", 500),
  req("A", "B1", 2), req("A", "B", 12), req("AB", "1", 2),
  req("A-", "B", 100), req("A", "-B", 100), req("A--", "B", 100), req("A", "--B", 100), req("A-", "-B", 100),
  req("A", "B", 100, "express"), req("A", "B", 100, "overnight"), req("A", "B", 100),
  req("X1", "Y", 10), req("X", "1Y", 10), req("X", "Y", 110), req("X", "Y1", 10), req("X1", "Y1", 10),
  req("a", "b", 100), req("b", "a", 100), req("ab", "ab", 1), req("a", "bab", 1), req("aba", "b", 1),
  req("9", "9", 99), req("99", "9", 9), req("9", "99", 9), req("9", "9", 999),
  req("A-1", "B", 5), req("A", "1-B", 5), req("A-", "1B", 5), req("A", "-1B", 5),
  req("P", "Q", 1, "express"), req("P", "Q", 1), req("Q", "P", 1, "express"),
  req("LONGCODE", "LONGCODE", 123456, "overnight"), req("LONGCOD", "ELONGCOD", 123456, "overnight"),
  req("0", "0", 1), req("0", "01", 1), req("00", "1", 1), req("0", "0", 11), req("00", "0", 1), req("0", "00", 1),
  req("A|B".replace("|", "-"), "C", 7), req("A", "B-C", 7),
];
let wrong = 0;
for (let round = 0; round < 2; round++) {
  for (const request of tricky) {
    const got = big.quote(request);
    const want = computePrice(request);
    if (got !== want) {
      wrong += 1;
      console.log(`WRONG ${formatRequest(request)}: got ${got}, want ${want}`);
    }
  }
}
console.log(`wrong prices: ${wrong}`);
const bigStats = big.stats();
console.log(`size=${big.size()} hits=${bigStats.hits} misses=${bigStats.misses} computations=${bigStats.computations}`);
console.log(`distinct requests: ${new Set(tricky.map(formatRequest)).size}`);

console.log("== least recently used");
const cache = new QuoteCache(3);
const a = req("A", "B", 100), b = req("B", "C", 100), c = req("C", "D", 100), d = req("D", "E", 100), e = req("E", "F", 100);
cache.quote(a); cache.quote(b); cache.quote(c);
console.log(show(cache));
cache.quote(a);
console.log(show(cache));
cache.quote(d);
console.log(show(cache));
console.log(`has a=${cache.has(a)} b=${cache.has(b)} c=${cache.has(c)} d=${cache.has(d)}`);
cache.quote(c); cache.quote(a); cache.quote(e);
console.log(show(cache));
cache.quote(d);
console.log(show(cache));
cache.quote(b); cache.quote(b); cache.quote(a);
console.log(show(cache));

console.log("== refresh");
const r = new QuoteCache(3);
r.quote(a); r.quote(b); r.quote(c);
console.log(`refresh a: ${r.refresh(a) === computePrice(a)}`);
console.log(show(r));
r.refresh(b);
console.log(show(r));
r.refresh(d);
console.log(show(r));
r.quote(a);
console.log(show(r));
r.refresh(e); r.refresh(e); r.refresh(e);
console.log(show(r));

console.log("== capacity 1");
const one = new QuoteCache(1);
one.quote(a); one.quote(a); one.quote(b); one.refresh(b); one.quote(a); one.refresh(a); one.quote(a);
console.log(show(one));

console.log("== has does not change the order");
const h = new QuoteCache(2);
h.quote(a); h.quote(b);
h.has(a);
h.quote(c);
console.log(show(h));

console.log("== returned entries are copies");
const copyCache = new QuoteCache(2);
const mine = req("M", "N", 300);
copyCache.quote(mine);
mine.weightGrams = 999;
copyCache.entries()[0].origin = "ZZ";
console.log(show(copyCache));
console.log(`has original: ${copyCache.has(req("M", "N", 300))}`);

console.log("== invalid");
const invalid: Array<() => unknown> = [
  () => new QuoteCache(0),
  () => big.quote(req("", "B", 1)),
  () => big.quote(req("A", "TOOLONGCODE", 1)),
  () => big.quote(req("A B", "C", 1)),
  () => big.quote(req("A|B", "C", 1)),
  () => big.quote(req("A", "B", 0)),
  () => big.quote(req("A", "B", 1.5)),
  () => big.quote({ origin: "A", destination: "B", weightGrams: 1, service: "slow" as Service }),
  () => big.refresh(req("A", "B:", 1)),
];
invalid.forEach((run, index) => {
  try {
    run();
    console.log(`${index + 1}: accepted`);
  } catch {
    console.log(`${index + 1}: refused`);
  }
});
