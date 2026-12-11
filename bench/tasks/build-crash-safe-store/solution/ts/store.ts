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
  hadCorruptTail: boolean;
}

function cmpCodePoints(a: string, b: string): number {
  const ia = Array.from(a);
  const ib = Array.from(b);
  const n = Math.min(ia.length, ib.length);
  for (let i = 0; i < n; i++) {
    const ca = ia[i].codePointAt(0)!;
    const cb = ib[i].codePointAt(0)!;
    if (ca !== cb) return ca - cb;
  }
  return ia.length - ib.length;
}

function parseTagsStrict(raw: unknown): string[] | null {
  let parts: string[] = [];
  if (raw === undefined) {
    return [];
  } else if (typeof raw === "string") {
    parts = raw.split(",");
  } else if (Array.isArray(raw)) {
    for (const x of raw) {
      if (typeof x !== "string") return null;
      parts.push(x);
    }
  } else {
    return null;
  }
  return Array.from(new Set(parts.map((s) => s.trim()).filter((s) => s.length > 0))).sort(cmpCodePoints);
}

interface WalEntry {
  seq: number;
  op: "put" | "archive" | "delete";
  id: string;
  title: string;
  tags: string[];
  archived: boolean;
}

function parseWalEntry(x: unknown): WalEntry | null {
  if (!x || typeof x !== "object" || Array.isArray(x)) return null;
  const o = x as Record<string, unknown>;
  if (typeof o.seq !== "number" || !Number.isInteger(o.seq) || o.seq <= 0) return null;
  if (o.op !== "put" && o.op !== "archive" && o.op !== "delete") return null;
  if (typeof o.id !== "string" || o.id.length === 0) return null;
  if (o.op === "put") {
    if (typeof o.title !== "string") return null;
    const tags = parseTagsStrict(o.tags);
    if (tags === null) return null;
    if (o.archived !== undefined && typeof o.archived !== "boolean") return null;
    return { seq: o.seq, op: "put", id: o.id, title: o.title, tags, archived: Boolean(o.archived) };
  }
  return { seq: o.seq, op: o.op, id: o.id, title: "", tags: [], archived: false };
}

function loadState(dir: string): State {
  const docs = new Map<string, Doc>();
  let snapSeq = 0;
  let maxSeq = 0;
  let hadCorruptTail = false;
  const snapPath = path.join(dir, "snapshot.json");
  if (fs.existsSync(snapPath)) {
    const obj = JSON.parse(fs.readFileSync(snapPath, "utf8")) as Record<string, unknown>;
    if (typeof obj.seq !== "number" || !Number.isInteger(obj.seq)) throw new Error("bad_snapshot");
    snapSeq = obj.seq;
    maxSeq = obj.seq;
    if (Array.isArray(obj.records)) {
      for (const item of obj.records) {
        if (!item || typeof item !== "object" || Array.isArray(item)) throw new Error("bad_snapshot");
        const r = item as Record<string, unknown>;
        if (typeof r.id !== "string" || r.id.length === 0) throw new Error("bad_snapshot");
        const tags = parseTagsStrict(r.tags);
        if (tags === null) throw new Error("bad_snapshot");
        if (r.archived !== undefined && typeof r.archived !== "boolean") throw new Error("bad_snapshot");
        docs.set(r.id, {
          id: r.id,
          title: typeof r.title === "string" ? r.title : "",
          tags,
          archived: Boolean(r.archived),
        });
      }
    }
  }
  const walPath = path.join(dir, "wal.log");
  if (fs.existsSync(walPath)) {
    const lines = fs
      .readFileSync(walPath, "utf8")
      .split("\n")
      .map((l) => l.trim())
      .filter((l) => l.length > 0);
    for (let i = 0; i < lines.length; i++) {
      const isLast = i === lines.length - 1;
      let parsed: unknown;
      try {
        parsed = JSON.parse(lines[i]);
      } catch {
        if (isLast) {
          hadCorruptTail = true;
          break;
        }
        throw new Error("corrupt_wal");
      }
      const entry = parseWalEntry(parsed);
      if (!entry) {
        if (isLast) {
          hadCorruptTail = true;
          break;
        }
        throw new Error("corrupt_wal");
      }
      if (entry.seq > maxSeq) maxSeq = entry.seq;
      if (entry.seq > snapSeq) {
        if (entry.op === "put") {
          docs.set(entry.id, {
            id: entry.id,
            title: entry.title,
            tags: entry.tags,
            archived: entry.archived,
          });
        } else if (entry.op === "archive") {
          const prev = docs.get(entry.id);
          if (prev) docs.set(entry.id, { ...prev, archived: true });
        } else if (entry.op === "delete") {
          docs.delete(entry.id);
        }
      }
    }
  }
  return { seq: maxSeq, docs, hadCorruptTail };
}

function docObj(d: Doc) {
  return { archived: d.archived, id: d.id, tags: d.tags, title: d.title, v: 2 };
}

function writeSnapshot(dir: string, st: State): number {
  const keys = Array.from(st.docs.keys()).sort(cmpCodePoints);
  const records = keys.map((k) => docObj(st.docs.get(k)!));
  const snap = { records, schema_version: 2, seq: st.seq };
  const tmpPath = path.join(dir, "snapshot.json.tmp");
  const snapPath = path.join(dir, "snapshot.json");
  fs.writeFileSync(tmpPath, JSON.stringify(snap) + "\n", "utf8");
  fs.renameSync(tmpPath, snapPath);
  fs.writeFileSync(path.join(dir, "wal.log"), "", "utf8");
  return keys.length;
}

function appendWal(dir: string, st: State, payload: Record<string, unknown>): void {
  if (st.hadCorruptTail) {
    writeSnapshot(dir, st);
  }
  const walPath = path.join(dir, "wal.log");
  let prefix = "";
  if (fs.existsSync(walPath)) {
    const existing = fs.readFileSync(walPath, "utf8");
    if (existing.length > 0 && !existing.endsWith("\n")) prefix = "\n";
  }
  fs.appendFileSync(walPath, prefix + JSON.stringify(payload) + "\n", "utf8");
}

export function runCmd(dir: string, args: string[]): { ok: true; lines: string[] } | { ok: false; error: string } {
  if (args.length === 0) return { ok: false, error: "missing command" };
  fs.mkdirSync(dir, { recursive: true });
  let st: State;
  try {
    st = loadState(dir);
  } catch (e) {
    return { ok: false, error: e instanceof Error ? e.message : String(e) };
  }
  const cmd = args[0];
  if (cmd === "put" && args.length >= 4) {
    if (args[1].length === 0) return { ok: false, error: "invalid_id" };
    const nextSeq = st.seq + 1;
    const tags = parseTagsStrict(args[3]) ?? [];
    appendWal(dir, st, { seq: nextSeq, op: "put", v: 2, id: args[1], title: args[2], tags, archived: false });
    return { ok: true, lines: [`OK seq=${nextSeq}`] };
  }
  if (cmd === "archive" && args.length >= 2) {
    if (!args[1] || !st.docs.has(args[1])) return { ok: false, error: "not_found" };
    const nextSeq = st.seq + 1;
    appendWal(dir, st, { seq: nextSeq, op: "archive", v: 2, id: args[1] });
    return { ok: true, lines: [`OK seq=${nextSeq}`] };
  }
  if (cmd === "delete" && args.length >= 2) {
    if (args[1].length === 0) return { ok: false, error: "invalid_id" };
    const nextSeq = st.seq + 1;
    appendWal(dir, st, { seq: nextSeq, op: "delete", v: 2, id: args[1] });
    return { ok: true, lines: [`OK seq=${nextSeq}`] };
  }
  if (cmd === "get" && args.length >= 2) {
    const d = st.docs.get(args[1]);
    return { ok: true, lines: [d ? JSON.stringify(docObj(d)) : "NOT_FOUND"] };
  }
  if (cmd === "list") {
    const keys = Array.from(st.docs.keys()).sort(cmpCodePoints);
    if (keys.length === 0) return { ok: true, lines: ["EMPTY"] };
    return {
      ok: true,
      lines: keys.map((k) => {
        const d = st.docs.get(k)!;
        return `${d.id}|${d.title}|${d.tags.join(",")}|archived=${d.archived}|v=2`;
      }),
    };
  }
  if (cmd === "migrate") {
    const count = writeSnapshot(dir, st);
    return { ok: true, lines: [`MIGRATED ${count} seq=${st.seq}`] };
  }
  if (cmd === "compact") {
    const count = writeSnapshot(dir, st);
    return { ok: true, lines: [`COMPACTED ${count} seq=${st.seq}`] };
  }
  return { ok: false, error: `unsupported command: ${cmd}` };
}
