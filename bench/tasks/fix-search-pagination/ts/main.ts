import { paginate, renderPage } from "./paginate.ts";
import type { SearchResult } from "./paginate.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const results: SearchResult[] = [];
for (let id = 1; id <= 23; id++) {
  results.push({ id, title: `Document ${id}`, score: (id * 7) % 10 });
}

console.log(renderPage(paginate(results, 1, 10), 5));
console.log(renderPage(paginate(results, 3, 10), 5));
