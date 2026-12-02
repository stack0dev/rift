import { err, ok, type RiftHttpError, type RiftResult } from "./result.js";

export interface ClientOptions {
  baseUrl: string | URL;
  headers?: HeadersInit;
  getToken?: () => string | null | undefined | Promise<string | null | undefined>;
  fetch?: typeof fetch;
}

export interface SseEvent {
  event: string;
  data: string;
  id: string;
}

export interface SseOptions {
  onEvent(event: SseEvent): void;
  onOpen?(): void;
  onError?(error: RiftHttpError): void;
  signal?: AbortSignal;
  headers?: HeadersInit;
}

export function transportError(cause: unknown): RiftHttpError {
  return { status: 0, message: cause instanceof Error ? cause.message : String(cause) };
}

async function readBody(response: Response) {
  const text = await response.text();
  if (!text) return undefined;
  if (/\bjson\b/i.test(response.headers.get("content-type") ?? "")) {
    try { return JSON.parse(text) as unknown; }
    catch (cause) { if (response.ok) throw cause; }
  }
  return text;
}

function responseError(response: Response, body: unknown): RiftHttpError {
  const detail = body && typeof body === "object" && "message" in body ? body.message : body;
  return { status: response.status, message: typeof detail === "string" ? detail : response.statusText, body };
}

// A CR ends a line immediately. Ignore the LF of a CRLF pair across chunks.
async function readEvents(body: ReadableStream<Uint8Array>, emit: SseOptions["onEvent"]) {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let line = "", event = "", id = "", afterCR = false;
  let data: string[] = [];
  function endLine() {
    if (!line) {
      if (data.length) emit({ event: event || "message", data: data.join("\n"), id });
      data = [];
      event = "";
    } else {
      const colon = line.indexOf(":");
      const field = colon < 0 ? line : line.slice(0, colon);
      const value = colon < 0 ? "" : line.slice(colon + 1).replace(/^ /, "");
      if (field === "event") event = value;
      if (field === "data") data.push(value);
      if (field === "id" && !value.includes("\0")) id = value;
    }
    line = "";
  }

  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      for (const char of decoder.decode(value, { stream: true })) {
        if (char === "\r" || (char === "\n" && !afterCR)) endLine();
        else if (char !== "\n") line += char;
        afterCR = char === "\r";
      }
    }
  } finally {
    try { await reader.cancel(); } finally { reader.releaseLock(); }
  }
}

export function createRiftClient(options: ClientOptions) {
  const base = new URL(options.baseUrl);
  async function send(path: string, init: RequestInit) {
    const url = new URL(path, base);
    if (url.origin !== base.origin) throw new Error("Request origin differs from baseUrl.");
    const headers = new Headers(options.headers);
    new Headers(init.headers).forEach((value, key) => headers.set(key, value));
    if (!headers.has("authorization")) {
      const token = await options.getToken?.();
      if (token) headers.set("authorization", "Bearer " + token);
    }
    return (options.fetch ?? globalThis.fetch)(url, { ...init, headers });
  }

  async function request<T>(path: string, init: RequestInit = {}): Promise<RiftResult<T, RiftHttpError>> {
    try {
      const response = await send(path, init);
      const body = await readBody(response);
      return response.ok ? ok(body as T) : err(responseError(response, body));
    } catch (cause) {
      return err(transportError(cause));
    }
  }

  function write(method: string) {
    return async <T>(path: string, value?: unknown, init: RequestInit = {}) => {
      try {
        const headers = new Headers(init.headers);
        if (!headers.has("content-type")) headers.set("content-type", "application/json");
        return await request<T>(path, { ...init, method, headers, body: JSON.stringify(value) });
      } catch (cause) {
        return err(transportError(cause));
      }
    };
  }

  async function subscribeSse(path: string, opts: SseOptions) {
    const headers = new Headers(opts.headers);
    headers.set("accept", "text/event-stream");
    try {
      const response = await send(path, { headers, signal: opts.signal });
      if (!response.ok) {
        opts.onError?.(responseError(response, await readBody(response)));
        return;
      }
      if (!response.body || response.headers.get("content-type")?.split(";")[0].trim().toLowerCase() !== "text/event-stream") {
        await response.body?.cancel();
        throw new Error("Expected an event stream.");
      }
      opts.onOpen?.();
      await readEvents(response.body, opts.onEvent);
    } catch (cause) {
      if (!opts.signal?.aborted) opts.onError?.(transportError(cause));
    }
  }

  return {
    request, subscribeSse,
    get: <T>(path: string, init?: RequestInit) => request<T>(path, { ...init, method: "GET" }),
    post: write("POST"), put: write("PUT"), patch: write("PATCH"),
    del: <T>(path: string, init?: RequestInit) => request<T>(path, { ...init, method: "DELETE" }),
  };
}

export type RiftClient = ReturnType<typeof createRiftClient>;
