import { createServer } from "node:http";
import { Ledger } from "./ledger.ts";
import { handleWebhook } from "./webhook.ts";
import { handleRpc } from "./rpc.ts";

function parseArgs(argv: string[]): { port: number; secret: string } {
  let port = 0;
  let secret = "";
  for (let i = 2; i < argv.length; i++) {
    if (argv[i] === "--port" && i + 1 < argv.length) {
      port = Number(argv[i + 1]);
      i += 1;
    } else if (argv[i] === "--secret" && i + 1 < argv.length) {
      secret = argv[i + 1] ?? "";
      i += 1;
    }
  }
  if (!secret) {
    process.exit(1);
  }
  return { port, secret };
}

const opts = parseArgs(process.argv);
const ledger = new Ledger();

const MAX_BODY_BYTES = 1048576;

const server = createServer((req, res) => {
  const chunks: Uint8Array[] = [];
  let totalBytes = 0;
  let tooLarge = false;
  req.on("data", (c) => {
    if (tooLarge) return;
    totalBytes += c.length;
    if (totalBytes > MAX_BODY_BYTES) {
      tooLarge = true;
      res.writeHead(413, { "Content-Type": "application/json", "Connection": "close" });
      res.end(JSON.stringify({ error: "payload_too_large" }));
      return;
    }
    chunks.push(c);
  });
  req.on("end", () => {
    if (tooLarge) return;
    const body = Buffer.concat(chunks).toString("utf8");
    const method = req.method ?? "";
    const url = req.url ?? "";

    const send = (status: number, jsonText: string, after?: () => void): void => {
      res.writeHead(status, {
        "Content-Type": "application/json",
        "Content-Length": Buffer.byteLength(jsonText, "utf8"),
        "Connection": "close",
      });
      res.end(jsonText, after);
    };

    if (method === "GET" && url === "/health") {
      send(200, JSON.stringify({ ok: true, events: ledger.acceptedCount }));
      return;
    }
    if (method === "POST" && url === "/webhooks/events") {
      const reply = handleWebhook(ledger, opts.secret, req.headers, body);
      send(reply.status, reply.body);
      return;
    }
    if (method === "POST" && url === "/rpc") {
      send(200, handleRpc(ledger, body));
      return;
    }
    if (method === "POST" && url === "/shutdown") {
      send(200, JSON.stringify({ ok: true }), () => {
        server.close(() => process.exit(0));
      });
      return;
    }
    send(404, JSON.stringify({ error: "not_found" }));
  });
});

server.listen(opts.port, "127.0.0.1", () => {
  const addr = server.address();
  const boundPort = typeof addr === "object" && addr !== null ? addr.port : opts.port;
  process.stdout.write(`READY ${boundPort}\n`);
});
