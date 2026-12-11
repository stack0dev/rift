export interface Item {
  id: string;
  name: string;
  qty: number;
}

interface PageData {
  items: Item[];
  nextCursor: string | null;
  partial: boolean;
}

function parsePage(raw: unknown): PageData {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("bad_json");
  }
  const root = raw as Record<string, unknown>;
  if (root.data && typeof root.data === "object" && !Array.isArray(root.data)) {
    const data = root.data as Record<string, unknown>;
    if (!Array.isArray(data.records)) throw new Error("bad_v2_records");
    const items: Item[] = data.records.map((entry) => {
      const o = entry as Record<string, unknown>;
      return {
        id: String(o.id ?? ""),
        name: String(o.label ?? ""),
        qty: Number(o.count ?? 0),
      };
    });
    const pg = (data.page && typeof data.page === "object" ? data.page : {}) as Record<string, unknown>;
    const nc = typeof pg.next_cursor === "string" && pg.next_cursor.length > 0 ? pg.next_cursor : null;
    return { items, nextCursor: nc, partial: Boolean(pg.partial) };
  }
  if (!Array.isArray(root.items)) throw new Error("bad_v1_items");
  const items: Item[] = root.items.map((entry) => {
    const o = entry as Record<string, unknown>;
    return {
      id: String(o.id ?? ""),
      name: String(o.name ?? ""),
      qty: Number(o.qty ?? 0),
    };
  });
  const nc = typeof root.next === "string" && root.next.length > 0 ? root.next : null;
  return { items, nextCursor: nc, partial: false };
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function fetchPage(url: string, token: string): Promise<Response> {
  for (let attempt = 0; attempt <= 3; attempt++) {
    const resp = await fetch(url, {
      method: "GET",
      headers: {
        Authorization: `Bearer ${token}`,
        "X-Client-Version": "2",
      },
    });
    if (resp.status === 200 || resp.status === 206) return resp;
    if (resp.status === 429 || resp.status === 503) {
      if (attempt === 3) throw new Error(`retries_exhausted status=${resp.status}`);
      const ra = resp.headers.get("retry-after");
      let delay = 20;
      if (ra !== null && /^\d+$/.test(ra.trim())) {
        delay = Math.min(Number.parseInt(ra.trim(), 10) * 1000, 1000);
      }
      if (delay > 0) await sleep(delay);
      continue;
    }
    throw new Error(`http=${resp.status}`);
  }
  throw new Error("retries_exhausted status=503");
}

export async function syncAll(baseUrl: string, token: string, maxItems: number): Promise<string[]> {
  if (maxItems <= 0) return ["SUMMARY count=0 pages=0 partial=false"];
  const seenIds = new Set<string>();
  const seenCursors = new Set<string>();
  const items: Item[] = [];
  let cursor: string | null = null;
  let pages = 0;
  let partial = false;

  while (true) {
    const url =
      cursor === null
        ? `${baseUrl}/items?limit=3`
        : `${baseUrl}/items?limit=3&cursor=${encodeURIComponent(cursor)}`;
    const resp = await fetchPage(url, token);
    pages += 1;
    if (resp.status === 206) partial = true;
    if ((resp.headers.get("x-partial-response") ?? "").trim().toLowerCase() === "true") {
      partial = true;
    }
    const pg = parsePage(await resp.json());
    if (pg.partial) partial = true;
    for (const it of pg.items) {
      if (items.length >= maxItems) break;
      if (!seenIds.has(it.id)) {
        seenIds.add(it.id);
        items.push(it);
      }
    }
    if (items.length >= maxItems) break;
    if (pg.nextCursor === null) break;
    if (seenCursors.has(pg.nextCursor)) throw new Error("cursor_loop");
    seenCursors.add(pg.nextCursor);
    cursor = pg.nextCursor;
  }

  const lines = items.map((it) => `ITEM ${it.id} ${it.name} ${it.qty}`);
  lines.push(`SUMMARY count=${items.length} pages=${pages} partial=${partial}`);
  return lines;
}

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  let baseUrl = "";
  let token = "";
  let maxItems = 100;
  for (let i = 0; i + 1 < args.length; i += 2) {
    if (args[i] === "--base-url") baseUrl = args[i + 1];
    else if (args[i] === "--token") token = args[i + 1];
    else if (args[i] === "--max-items") maxItems = Number.parseInt(args[i + 1], 10);
  }
  if (!baseUrl) {
    console.log("ERR usage");
    process.exit(1);
  }
  try {
    const lines = await syncAll(baseUrl, token, maxItems);
    for (const line of lines) console.log(line);
  } catch (e) {
    console.log("ERR " + (e instanceof Error ? e.message : String(e)));
    process.exit(1);
  }
}

main();
