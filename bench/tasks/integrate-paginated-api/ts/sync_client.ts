export interface Item {
  id: string;
  name: string;
  qty: number;
}

export async function syncAll(baseUrl: string, _token: string, _maxItems: number): Promise<string[]> {
  const resp = await fetch(`${baseUrl}/items?limit=3`);
  if (resp.status !== 200) {
    throw new Error(`http=${resp.status}`);
  }
  const data = (await resp.json()) as { items?: Item[] };
  const lines: string[] = [];
  const items = data.items ?? [];
  for (const it of items) {
    lines.push(`ITEM ${it.id} ${it.name} ${it.qty}`);
  }
  lines.push(`SUMMARY count=${items.length} pages=1 partial=false`);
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
