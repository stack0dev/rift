import { createHmac, timingSafeEqual } from "node:crypto";
import { Ledger } from "./ledger.ts";

export interface HttpReply {
  status: number;
  body: string;
}

function parseStrictInt(raw: string): number | null {
  const s = raw.trim();
  if (!/^-?\d+$/.test(s)) return null;
  const n = Number(s);
  if (!Number.isSafeInteger(n)) return null;
  return n;
}

function parseSigHeader(raw: string): { ts: number; sigBytes: Uint8Array } | null {
  const parts = raw.split(",");
  let ts: number | null = null;
  let v1: string | null = null;
  for (const p of parts) {
    const item = p.trim();
    if (item.startsWith("t=")) {
      ts = parseStrictInt(item.slice(2));
      if (ts === null) return null;
    } else if (item.startsWith("v1=")) {
      v1 = item.slice(3);
    }
  }
  if (ts === null || v1 === null || !/^[0-9a-fA-F]{64}$/.test(v1)) {
    return null;
  }
  const sigBytes = Buffer.from(v1, "hex");
  if (sigBytes.length !== 32) return null;
  return { ts, sigBytes };
}

function getHeader(headers: Record<string, string | string[] | undefined>, name: string): string | null {
  const v = headers[name.toLowerCase()];
  if (typeof v === "string") return v;
  if (Array.isArray(v) && v.length > 0) return v[0] ?? null;
  return null;
}

export function handleWebhook(
  ledger: Ledger,
  secret: string,
  headers: Record<string, string | string[] | undefined>,
  rawBody: string
): HttpReply {
  const sigRaw = getHeader(headers, "x-signature");
  const nowRaw = getHeader(headers, "x-now-epoch");
  if (sigRaw === null || nowRaw === null) {
    return { status: 401, body: JSON.stringify({ error: "invalid_signature" }) };
  }
  const nowEpoch = parseStrictInt(nowRaw);
  const parsed = parseSigHeader(sigRaw);
  if (nowEpoch === null || parsed === null) {
    return { status: 401, body: JSON.stringify({ error: "invalid_signature" }) };
  }
  if (Math.abs(nowEpoch - parsed.ts) > 300) {
    return { status: 401, body: JSON.stringify({ error: "timestamp_out_of_range" }) };
  }
  const expected = createHmac("sha256", secret)
    .update(`${parsed.ts}.${rawBody}`)
    .digest();
  if (expected.length !== parsed.sigBytes.length || !timingSafeEqual(expected, parsed.sigBytes)) {
    return { status: 401, body: JSON.stringify({ error: "invalid_signature" }) };
  }

  let parsedBody: unknown;
  try {
    parsedBody = JSON.parse(rawBody);
  } catch {
    return { status: 400, body: JSON.stringify({ error: "invalid_payload" }) };
  }
  if (typeof parsedBody !== "object" || parsedBody === null || Array.isArray(parsedBody)) {
    return { status: 400, body: JSON.stringify({ error: "invalid_payload" }) };
  }
  const obj = parsedBody as Record<string, unknown>;
  const eventId = obj["event_id"];
  const kind = obj["kind"];
  const account = obj["account"];
  const amount = obj["amount"];
  if (
    typeof eventId !== "string" || eventId.length === 0 ||
    (kind !== "credit" && kind !== "debit") ||
    typeof account !== "string" || account.length === 0 ||
    typeof amount !== "number" || !Number.isSafeInteger(amount) || amount <= 0
  ) {
    return { status: 400, body: JSON.stringify({ error: "invalid_payload" }) };
  }

  const res = ledger.applyEvent({ event_id: eventId, kind, account, amount });
  if (res.tag === "accepted") {
    return { status: 201, body: JSON.stringify({ status: "accepted", event_id: eventId, balance: res.balance }) };
  }
  if (res.tag === "duplicate") {
    return { status: 200, body: JSON.stringify({ status: "duplicate", event_id: eventId, balance: res.balance }) };
  }
  if (res.tag === "conflict") {
    return { status: 409, body: JSON.stringify({ error: "idempotency_conflict", event_id: eventId }) };
  }
  if (res.tag === "overflow") {
    return { status: 422, body: JSON.stringify({ error: "balance_overflow" }) };
  }
  return { status: 422, body: JSON.stringify({ error: "insufficient_funds", balance: res.balance }) };
}
