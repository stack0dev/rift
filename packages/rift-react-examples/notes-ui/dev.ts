// Run from the example build directory. Send the local test session to Notes.
const assets: Record<string, string> = { "/notes.js": "notes.js", "/validate.wasm": "validate.wasm" };
const token = process.env.NOTES_TOKEN;
if (!token) throw new Error("Set NOTES_TOKEN to a local Notes session.");
const notesPort = Number(process.env.NOTES_PORT ?? 8080);
const server = Bun.serve({
  hostname: "127.0.0.1", port: Number(process.env.UI_PORT ?? 3000),
  async fetch(request) {
    const url = new URL(request.url);
    if (url.hostname !== "127.0.0.1" || (request.method === "POST" && request.headers.get("origin") !== url.origin)) {
      return new Response("Invalid origin", { status: 403 });
    }
    if (Object.hasOwn(assets, url.pathname)) return new Response(Bun.file(assets[url.pathname]));
    if (url.pathname === "/") return Response.redirect(new URL("/tenants/acme/notes.html", url));
    const headers = new Headers({ authorization: "Bearer " + token });
    const type = request.headers.get("content-type");
    if (type) headers.set("content-type", type);
    return fetch("http://127.0.0.1:" + notesPort + url.pathname + url.search, {
      method: request.method, headers, body: request.method === "POST" ? await request.arrayBuffer() : undefined,
    });
  },
});
console.log(server.url.href);
