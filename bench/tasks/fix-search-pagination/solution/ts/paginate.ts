// Pages of search results.
//
// Rules
//
// 1. Results are ordered by score, highest first. Results with the same score are
//    ordered by id, lowest first.
// 2. Pages are numbered from 1. pageSize is between 1 and 100.
// 3. totalPages is the number of pages needed to show every result. A search with
//    no results has 1 page, and that page is empty.
// 4. A requested page below 1 is an error. A requested page above totalPages
//    returns the last page; the page number in the result is the page returned.
// 5. first and last are the 1-based positions of the first and last result on the
//    page. On an empty page both are 0.
// 6. hasPrevious is true when a page comes before this one, hasNext when a page
//    comes after it.
// 7. The summary reads "11-20 of 45". For one result on the page it reads
//    "41 of 41". For no results it reads "0 of 0".
// 8. pageLinks returns the page numbers to show as links around the current page.
//    It returns `width` consecutive page numbers (width is odd) with the current
//    page in the middle. Near the first or last page the run is moved so that it
//    stays inside 1..totalPages and still has `width` numbers. When totalPages is
//    less than width it returns every page.

export interface SearchResult {
  id: number;
  title: string;
  score: number;
}

export interface Page {
  items: SearchResult[];
  page: number;
  pageSize: number;
  totalItems: number;
  totalPages: number;
  first: number;
  last: number;
  hasPrevious: boolean;
  hasNext: boolean;
}

export class PageError extends Error {}

export const MAX_PAGE_SIZE = 100;

export function orderResults(results: SearchResult[]): SearchResult[] {
  return [...results].sort((a, b) => {
    if (a.score !== b.score) {
      return b.score - a.score;
    }
    return a.id - b.id;
  });
}

export function countPages(totalItems: number, pageSize: number): number {
  return Math.max(1, Math.ceil(totalItems / pageSize));
}

export function paginate(results: SearchResult[], requestedPage: number, pageSize: number): Page {
  if (!Number.isInteger(pageSize) || pageSize < 1 || pageSize > MAX_PAGE_SIZE) {
    throw new PageError(`page size must be between 1 and ${MAX_PAGE_SIZE}`);
  }
  if (!Number.isInteger(requestedPage) || requestedPage < 1) {
    throw new PageError("page must be 1 or more");
  }
  const ordered = orderResults(results);
  const totalItems = ordered.length;
  const totalPages = countPages(totalItems, pageSize);
  const page = Math.min(requestedPage, totalPages);

  const offset = (page - 1) * pageSize;
  const items = ordered.slice(offset, offset + pageSize);

  return {
    items,
    page,
    pageSize,
    totalItems,
    totalPages,
    first: totalItems === 0 ? 0 : offset + 1,
    last: totalItems === 0 ? 0 : offset + items.length,
    hasPrevious: page > 1,
    hasNext: page < totalPages,
  };
}

export function summary(page: Page): string {
  if (page.first === page.last) {
    return `${page.first} of ${page.totalItems}`;
  }
  return `${page.first}-${page.last} of ${page.totalItems}`;
}

export function pageLinks(current: number, totalPages: number, width: number): number[] {
  if (!Number.isInteger(width) || width < 1 || width % 2 === 0) {
    throw new PageError("width must be an odd number, 1 or more");
  }
  if (current < 1 || current > totalPages) {
    throw new PageError("current page is out of range");
  }
  const half = (width - 1) / 2;
  let start = Math.max(1, current - half);
  let end = start + width - 1;
  if (end > totalPages) {
    end = totalPages;
    start = Math.max(1, end - width + 1);
  }
  const links: number[] = [];
  for (let n = start; n <= end; n++) {
    links.push(n);
  }
  return links;
}

export function renderPage(page: Page, linkWidth: number): string {
  const out: string[] = [];
  out.push(`Page ${page.page} of ${page.totalPages} (${summary(page)})`);
  for (const item of page.items) {
    out.push(`  ${item.id} ${item.title} [${item.score}]`);
  }
  const links = pageLinks(page.page, page.totalPages, linkWidth)
    .map((n) => (n === page.page ? `[${n}]` : String(n)))
    .join(" ");
  const previous = page.hasPrevious ? "< " : "";
  const next = page.hasNext ? " >" : "";
  out.push(`  ${previous}${links}${next}`);
  return out.join("\n");
}
