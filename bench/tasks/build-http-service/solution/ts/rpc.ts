import { Ledger } from "./ledger.ts";

function rpcOk(id: string | number | null, result: unknown): string {
  return JSON.stringify({ jsonrpc: "2.0", id, result });
}

function rpcErr(id: string | number | null, code: number, message: string): string {
  return JSON.stringify({ jsonrpc: "2.0", id, error: { code, message } });
}

function extractId(obj: Record<string, unknown>): string | number | null {
  const raw = obj["id"];
  if (typeof raw === "string") return raw;
  if (typeof raw === "number" && Number.isInteger(raw)) return raw;
  return null;
}

export function handleRpc(ledger: Ledger, rawBody: string): string {
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawBody);
  } catch {
    return rpcErr(null, -32700, "parse_error");
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return rpcErr(null, -32600, "invalid_request");
  }
  const obj = parsed as Record<string, unknown>;
  const id = extractId(obj);
  if (obj["jsonrpc"] !== "2.0" || typeof obj["method"] !== "string") {
    return rpcErr(id, -32600, "invalid_request");
  }
  const method = obj["method"];

  if (method === "ledger.balance") {
    const params = obj["params"];
    if (typeof params !== "object" || params === null || Array.isArray(params)) {
      return rpcErr(id, -32602, "invalid_params");
    }
    const account = (params as Record<string, unknown>)["account"];
    if (typeof account !== "string" || account.length === 0) {
      return rpcErr(id, -32602, "invalid_params");
    }
    return rpcOk(id, { account, balance: ledger.getBalance(account) });
  }

  if (method === "ledger.history") {
    const params = obj["params"];
    if (typeof params !== "object" || params === null || Array.isArray(params)) {
      return rpcErr(id, -32602, "invalid_params");
    }
    const pm = params as Record<string, unknown>;
    const account = pm["account"];
    if (typeof account !== "string" || account.length === 0) {
      return rpcErr(id, -32602, "invalid_params");
    }
    let limit: number | undefined = undefined;
    if ("limit" in pm && pm["limit"] !== undefined) {
      const lim = pm["limit"];
      if (typeof lim !== "number" || !Number.isInteger(lim) || lim <= 0) {
        return rpcErr(id, -32602, "invalid_params");
      }
      limit = lim;
    }
    const events = ledger.accountHistory(account, limit).map((e) => ({
      event_id: e.event_id,
      kind: e.kind,
      amount: e.amount,
    }));
    return rpcOk(id, { account, events });
  }

  if (method === "ledger.summary") {
    const params = obj["params"];
    if (
      params !== undefined &&
      params !== null &&
      (typeof params !== "object" ||
        Array.isArray(params) ||
        Object.keys(params as Record<string, unknown>).length !== 0)
    ) {
      return rpcErr(id, -32602, "invalid_params");
    }
    return rpcOk(id, {
      accounts: ledger.accountCount(),
      events: ledger.acceptedCount,
      total_balance: ledger.totalBalance(),
    });
  }

  return rpcErr(id, -32601, "method_not_found");
}
