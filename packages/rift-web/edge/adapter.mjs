// Zero-dependency Web Fetch API adapter for `rift-web` modules compiled with `rift build --wasm --js`.
// Works identically on Stack0, Vercel Functions / Next.js Route Handlers, Cloudflare Workers, Deno Deploy, Bun, and Node 20+.

function decodeBase64(b64) {
  if (!b64) return new Uint8Array(0);
  if (typeof Buffer !== "undefined") {
    const buf = Buffer.from(b64, "base64");
    return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
  }
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

/**
 * Wraps a compiled `rift-web` WASM loader into a standard Web Fetch `(Request) => Promise<Response>` handler.
 *
 * @param {() => Promise<Record<string, Function>>} loadWasm - Async loader returning the instantiated Rift WASM exports.
 * @param {object} [options]
 * @param {string} [options.entry="demo_fetch"] - Exported Rift function name `(envelopeJson, bodyBytes) => responseJson`.
 * @param {number} [options.maxBodyBytes=4194304] - Maximum request body size in bytes (default 4 MiB).
 * @param {() => number} [options.now] - Trusted host clock returning epoch milliseconds (defaults to `Date.now`).
 */
export function createFetchHandler(loadWasm, options = {}) {
  const entry = options.entry ?? "demo_fetch";
  const maxBodyBytes = options.maxBodyBytes ?? 4 * 1024 * 1024;
  const now = typeof options.now === "function" ? options.now : () => Date.now();
  let modPromise = null;

  function getMod() {
    if (!modPromise) {
      modPromise = Promise.resolve().then(() => loadWasm()).catch((err) => {
        modPromise = null;
        throw err;
      });
    }
    return modPromise;
  }

  return async function fetchHandler(request) {
    const headersObj = Object.create(null);
    request.headers.forEach((value, key) => {
      headersObj[key.toLowerCase()] = value;
    });

    let bodyBytes = new Uint8Array(0);
    if (request.method !== "GET" && request.method !== "HEAD" && request.body != null) {
      const contentLength = Number(headersObj["content-length"] ?? "0");
      if (Number.isFinite(contentLength) && contentLength > maxBodyBytes) {
        return new Response(JSON.stringify({ error: "payload too large" }), {
          status: 413,
          headers: { "content-type": "application/json; charset=utf-8" },
        });
      }
      const chunks = [];
      let total = 0;
      const reader = request.body.getReader();
      try {
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          total += value.byteLength;
          if (total > maxBodyBytes) {
            reader.cancel().catch(() => {});
            return new Response(JSON.stringify({ error: "payload too large" }), {
              status: 413,
              headers: { "content-type": "application/json; charset=utf-8" },
            });
          }
          chunks.push(value);
        }
      } finally {
        reader.releaseLock();
      }
      bodyBytes = new Uint8Array(total);
      let off = 0;
      for (const chunk of chunks) {
        bodyBytes.set(chunk, off);
        off += chunk.byteLength;
      }
    }

    const mod = await getMod();
    const fn = mod[entry];
    if (typeof fn !== "function") {
      throw new Error(`rift-web WASM export \`${entry}\` not found`);
    }

    const envelope = JSON.stringify({
      method: request.method,
      url: request.url,
      headers: headersObj,
      now_ms: Math.max(0, Math.trunc(Number(now()) || 0)),
    });
    const rawResp = fn(envelope, bodyBytes);
    const parsed = JSON.parse(rawResp);
    const rawStatus = Number(parsed.status);
    const status = Number.isInteger(rawStatus) && rawStatus >= 200 && rawStatus <= 599 ? rawStatus : 500;

    const outHeaders = new Headers();
    if (parsed.headers && typeof parsed.headers === "object") {
      for (const [k, v] of Object.entries(parsed.headers)) {
        outHeaders.set(k, String(v));
      }
    }
    if (Array.isArray(parsed.set_cookies)) {
      for (const cookie of parsed.set_cookies) {
        outHeaders.append("set-cookie", String(cookie));
      }
    }

    const noBody =
      request.method === "HEAD" ||
      status === 204 ||
      status === 205 ||
      status === 304 ||
      (status >= 100 && status < 200);
    const respBody = noBody ? null : decodeBase64(parsed.body_b64 || "");
    return new Response(respBody, { status, headers: outHeaders });
  };
}
