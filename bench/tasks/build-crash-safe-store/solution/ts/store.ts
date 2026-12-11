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

function normalizeTags(raw: unknown): string[] {
  let parts: string[] = [];
  if (typeof raw === "string") {
    parts = raw.split(",");
  } else if (Array.isArray(raw)) {
    parts = raw.filter((x): x is string => typeof x === "string");
  }
  return Array.from(new Set(parts.map((s) => s.trim()).filter((s) => s.length > 0))).sort();
}

function isValidWalObj(x: unknown): x is {
  seq: number;
  op: "put" | "archive" | "delete";
  id: string;
  title?: string;
  tags?: unknown;
  archived?: boolean;
} {
  if (!x || typeof x !== "object" || Array.isArray(x)) return false;
  const o = x as Record<string, unknown>;
  if (typeof o.seq !== "number" || !Number.isInteger(o.seq) || o.seq <= 0) return false;
  if (o.op !== "put" && o.op !== "archive" && o.op !== "delete") return false;
  if (typeof o.id !== "string" || o.id.length === 0) return false;
  return true;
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
        docs.set(r.id, {
          id: r.id,
          title: typeof r.title === "string" ? r.title : "",
          tags: normalizeTags(r.tags),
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
      if (!isValidWalObj(parsed)) {
        if (isLast) {
          hadCorruptTail = true;
          break;
        }
        throw new Error("corrupt_wal");
      }
      if (parsed.seq > maxSeq) maxSeq = parsed.seq;
      if (parsed.seq > snapSeq) {
        if (parsed.op === "put") {
          docs.set(parsed.id, {
            id: parsed.id,
            title: typeof parsed.title === "string" ? parsed.title : "",
            tags: normalizeTags(parsed.tags),
            archived: Boolean(parsed.archived),
          });
        } else if (parsed.op === "archive") {
          const prev = docs.get(parsed.id);
          if (prev) docs.set(parsed.id, { ...prev, archived: true });
        } else if (parsed.op === "delete") {
          docs.delete(parsed.id);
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
  const keys = Array.from(st.docs.keys()).sort();
  const records = keys.map((k) => docObj(st.docs.get(k)!));
  const snap = { records, schema_version: 2, seq: st.seq };
  fs.writeFileSync(path.join(dir, "snapshot.json"), JSON.stringify(snap) + "\n", "utf8");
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
    const nextSeq = st.seq + 1;
    const tags = normalizeTags(args[3]);
    appendWal(dir, st, { seq: nextSeq, op: "put", v: 2, id: args[1], title: args[2], tags, archived: false });
    return { ok: true, lines: [`OK seq=${nextSeq}`] };
  }
  if (cmd === "archive" && args.length >= 2) {
    if (!st.docs.has(args[1])) return { ok: false, error: "not_found" };
    const nextSeq = st.seq + 1;
    appendWal(dir, st, { seq: nextSeq, op: "archive", v: 2, id: args[1] });
    return { ok: true, lines: [`OK seq=${nextSeq}`] };
  }
  if (cmd === "delete" && args.length >= 2) {
    const nextSeq = st.seq + 1;
    appendWal(dir, st, { seq: nextSeq, op: "delete", v: 2, id: args[1] });
    return { ok: true, lines: [`OK seq=${nextSeq}`] };
  }
  if (cmd === "get" && args.length >= 2) {
    const d = st.docs.get(args[1]);
    return { ok: true, lines: [d ? JSON.stringify(docObj(d)) : "NOT_FOUND"] };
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
