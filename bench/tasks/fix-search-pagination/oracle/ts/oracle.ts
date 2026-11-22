import { paginate, pageLinks, countPages, summary, renderPage, orderResults } from "./paginate.ts";
import type { SearchResult } from "./paginate.ts";

function makeResults(count: number): SearchResult[] {
  const results: SearchResult[] = [];
  for (let i = 0; i < count; i++) {
    const id = ((i * 37) % count) + 1;
    results.push({ id, title: `T${id}`, score: (id * 3) % 5 });
  }
  return results;
}

console.log("countPages");
for (const [total, size] of [[0, 10], [1, 10], [9, 10], [10, 10], [11, 10], [40, 10], [41, 10], [100, 100], [101, 100], [7, 1], [0, 1], [99, 100]]) {
  console.log(`${total}/${size}: ${countPages(total, size)}`);
}

console.log("pages");
const requests: Array<[number, number, number]> = [
  [0, 1, 10], [0, 3, 10], [1, 1, 10], [1, 2, 1], [10, 1, 10], [10, 2, 10], [11, 2, 10], [40, 4, 10], [40, 5, 10],
  [45, 5, 10], [45, 4, 10], [45, 99, 10], [41, 5, 10], [23, 3, 10], [7, 7, 1], [7, 8, 1], [100, 1, 100], [100, 2, 100],
  [30, 2, 15], [31, 3, 15], [5, 1, 100],
];
for (const [count, requested, size] of requests) {
  const input = makeResults(count);
  const before = JSON.stringify(input);
  const page = paginate(input, requested, size);
  const ids = page.items.map((item) => item.id).join(",");
  const changed = JSON.stringify(input) === before ? "" : " (input changed)";
  console.log(`${count} results, page ${requested}, size ${size}: page ${page.page}/${page.totalPages} ` +
    `first ${page.first} last ${page.last} prev ${page.hasPrevious} next ${page.hasNext} ` +
    `"${summary(page)}" ids [${ids}]${changed}`);
}

console.log("links");
const linkCases: Array<[number, number, number]> = [
  [1, 1, 5], [1, 20, 5], [2, 20, 5], [3, 20, 5], [4, 20, 5], [10, 20, 5], [18, 20, 5], [19, 20, 5], [20, 20, 5],
  [1, 3, 5], [3, 3, 5], [2, 3, 5], [5, 5, 5], [4, 5, 5], [6, 6, 5], [5, 6, 5], [1, 6, 5], [7, 9, 1], [9, 9, 3],
  [8, 9, 3], [50, 100, 9], [98, 100, 9], [100, 100, 9], [3, 4, 7],
];
for (const [current, total, width] of linkCases) {
  console.log(`current ${current} of ${total}, width ${width}: ${pageLinks(current, total, width).join(" ")}`);
}

console.log("render");
console.log(renderPage(paginate(makeResults(12), 2, 5), 3));
console.log(renderPage(paginate(makeResults(12), 3, 5), 3));
console.log(renderPage(paginate(makeResults(12), 3, 4), 3));
console.log(renderPage(paginate([], 1, 5), 3));
console.log(orderResults([{ id: 3, title: "c", score: 1 }, { id: 1, title: "a", score: 1 }, { id: 2, title: "b", score: 2 }])
  .map((r) => r.id).join(","));

console.log("invalid");
const invalid: Array<() => unknown> = [
  () => paginate([], 0, 10),
  () => paginate([], 1, 0),
  () => paginate([], 1, 101),
  () => paginate([], 1.5, 10),
  () => pageLinks(1, 5, 4),
  () => pageLinks(6, 5, 3),
  () => pageLinks(0, 5, 3),
];
invalid.forEach((run, index) => {
  try {
    run();
    console.log(`${index + 1}: accepted`);
  } catch {
    console.log(`${index + 1}: refused`);
  }
});
