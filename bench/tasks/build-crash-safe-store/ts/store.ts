import fs from "node:fs";
import path from "node:path";

export interface Doc {
  id: string;
  title: string;
  tags: string[];
  archived: boolean;
}

interface State {
  seq: number;
  docs: Map<string, Doc>;
}

function normalizeTagsCsv(raw: string): string[] {
  return raw.split(",").map((s) => s.trim()).filter((s) => s.length > 0);
}

function loadState(dir: string): State {
  const docs = new Map<string, Doc>();
  let seq = 0;
  const snapPath = path.join(dir, "snapshot.json");
  if (fs.existsSync(snapPath)) {
    const obj = JSON.parse(fs.readFileSync(snapPath, "utf8")) as {
      seq: number;
      records?: Array<{ id: string; title: string; tags: string[]; archived?: boolean }>;
    };
    seq = obj.seq ?? 0;
    for (const r of obj.records ?? []) {
      if (!Array.isArray(r.tags)) throw new Error("expected tags array");
      docs.set(r.id, { id: r.id, title: r.title, tags: r.tags, archived: Boolean(r.archived) });
    }
  }
  const walPath = path.join(dir, "wal.log");
  if (fs.existsSync(walPath)) {
    for (const line of fs.readFileSync(walPath, "utf8").split("\n")) {
      const trimmed = line.trim();
      if (!trimmed) continue;
      const entry = JSON.parse(trimmed) as {
        seq: number;
        op: string;
        id: string;
        title?: string;
        tags?: string[];
        archived?: boolean;
      };
      if (entry.seq > seq) seq = entry.seq;
      if (entry.op === "put") {
        docs.set(entry.id, {
          id: entry.id,
          title: entry.title ?? "",
          tags: Array.isArray(entry.tags) ? entry.tags : [],
          archived: Boolean(entry.archived),
        });
      } else if (entry.op === "delete") {
        docs.delete(entry.id);
      }
    }
  }
  return { seq, docs };
}

function docJson(d: Doc): string {
  return JSON.stringify({ archived: d.archived, id: d.id, tags: d.tags, title: d.title, v: 2 });
}

export function runCmd(dir: string, args: string[]): { ok: true; lines: string[] } | { ok: false; error: string } {
  if (args.length === 0) return { ok: false, error: "missing command" };
  let st: State;
  try {
    st = loadState(dir);
  } catch (e) {
    return { ok: false, error: e instanceof Error ? e.message : String(e) };
  }
  const cmd = args[0];
  if (cmd === "put" && args.length >= 4) {
    const nextSeq = st.seq + 1;
    const tags = normalizeTagsCsv(args[3]);
    try {
      fs.appendFileSync(
        path.join(dir, "wal.log"),
        JSON.stringify({ seq: nextSeq, op: "put", v: 2, id: args[1], title: args[2], tags, archived: false }) + "\n",
      );
    } catch (e) {
      return { ok: false, error: e instanceof Error ? e.message : String(e) };
    }
    return { ok: true, lines: [`OK seq=${nextSeq}`] };
  }
  if (cmd === "get" && args.length >= 2) {
    const d = st.docs.get(args[1]);
    return { ok: true, lines: [d ? docJson(d) : "NOT_FOUND"] };
  }
  if (cmd === "list") {
    const keys = Array.from(st.docs.keys()).sort();
    if (keys.length === 0) return { ok: true, lines: ["EMPTY"] };
    return {
      ok: true,
      lines: keys.map((k) => {
        const d = st.docs.get(k)!;
        return `${d.id}|${d.title}|${d.tags.join(",")}|archived=${d.archived}|v=2`;
      }),
    };
  }
  return { ok: false, error: `unsupported command: ${cmd}` };
}
