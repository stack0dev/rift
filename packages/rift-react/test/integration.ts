import { strict as assert } from "node:assert";
import { createHmac } from "node:crypto";
import { pathToFileURL } from "node:url";
import { renderHook } from "./dispatcher";
const {
  createRiftClient, hydrateRiftIslands, RiftProvider, useRiftAction,
  useRiftQuery, useRiftStream, useRiftWasm,
} = await import("../src/index");

async function until(predicate: () => boolean) {
  const end = Date.now() + 10_000;
  while (!predicate()) {
    assert(Date.now() < end, "Timed out waiting for hook state.");
    await Bun.sleep(5);
  }
}

const [baseUrl, wasmPath] = process.argv.slice(2);
const { instantiate } = await import(pathToFileURL(wasmPath + ".mjs").href);
let loads = 0;
const loader = async () => {
  loads++;
  return instantiate(await Bun.file(wasmPath + ".wasm").arrayBuffer());
};
const wasm = renderHook(() => useRiftWasm(loader));
const second = renderHook(() => useRiftWasm(loader));
await until(() => !!second.current.exports);
assert.equal(loads, 1);
assert.equal(wasm.current.exports, second.current.exports);
const validate = wasm.current.exports.validate_note;
const cases = [
  ["  hello  ", "", undefined],
  ["\t\u2003", "", "Title is required."],
  [" " + "😃".repeat(120) + " ", "é".repeat(4000), undefined],
  ["😃".repeat(121), "", "Title exceeds 120 characters."],
  ["a", "文".repeat(4001), "Body exceeds 4000 characters."],
] as const;
for (const [title, body, error] of cases) {
  assert.deepEqual(validate(title, body), error ? { ok: false, error } : { ok: true, value: undefined });
}
wasm.unmount();
second.unmount();

const tenant = "acme<&'";
const payload = Buffer.from(JSON.stringify(["user", tenant, "writer", 4102444800000]));
const token = payload.toString("base64url") + "." + createHmac("sha256", "local-test-key").update(payload).digest("base64url");
const path = "/tenants/" + encodeURIComponent(tenant) + "/notes";
const client = createRiftClient({ baseUrl, getToken: async () => token });
RiftProvider({ client });
const anonymous = await createRiftClient({ baseUrl }).get(path);
assert.deepEqual(anonymous, { ok: false, error: { status: 401, message: "session required", body: "session required" } });
const forbidden = await client.get("/tenants/other/notes");
assert(!forbidden.ok && forbidden.error.status === 403);
for (const [title, body, error] of cases.filter(c => c[2])) {
  const r = await client.post(path, { title, body });
  assert(!r.ok && r.error.status === 400 && r.error.message === error);
}

type Note = { id: number; title: string; body: string };
let reads = 0;
const fetchNotes = (signal: AbortSignal) => { reads++; return client.get<Note[]>(path, { signal }); };
const list = renderHook(() => useRiftQuery(path, fetchNotes));
const copy = renderHook(() => useRiftQuery(path, fetchNotes));
await until(() => Array.isArray(copy.current.data));
assert.equal(reads, 1);
const save = renderHook(() => useRiftAction((draft: Omit<Note, "id">) => client.post<Note>(path, draft), { invalidateKeys: [path] }));
const draft = { title: "First", body: "Local note" };
const pending = save.current.run(draft);
await Promise.resolve();
assert(save.current.isPending);
assert.deepEqual(await pending, { ok: true, value: { id: 1, ...draft } });
await until(() => list.current.data?.length === 1);
assert.equal(reads, 2);
assert.deepEqual(copy.current.data, [{ id: 1, ...draft }]);
save.current.reset();
await until(() => save.current.result === undefined);

const page = await client.get<string>(path + ".html");
assert(page.ok);
// Reproduce getAttribute on the two quoted attributes that web_html emitted.
const tag = page.value.match(/<div [^>]*data-rift-island[^>]*>/)?.[0];
assert(tag);
const attrs = Object.fromEntries([...tag.matchAll(/ ([\w-]+)="([^"]*)"/g)].map(([, key, value]) =>
  [key, value.replaceAll("&quot;", '"').replaceAll("&#39;", "'").replaceAll("&lt;", "<").replaceAll("&gt;", ">").replaceAll("&amp;", "&")]));
const el = { getAttribute: (name: string) => attrs[name] ?? null };
const root = { querySelectorAll: () => [el] } as unknown as ParentNode;
const registry = { Notes: () => null };
let mounts = 0;
const mount = (element: Element, component: unknown, props: unknown) => {
  assert.equal(element, el);
  assert.equal(component, registry.Notes);
  assert.deepEqual(props, { tenant });
  mounts++;
};
await hydrateRiftIslands(registry, root, mount);
await hydrateRiftIslands(registry, root, mount);
assert.equal(mounts, 1);
list.unmount();
copy.unmount();
save.unmount();

// Hold the response open until the first event reaches the hook.
let endStream!: () => void;
let disconnected = false;
const server = Bun.serve({
  hostname: "127.0.0.1", port: 0,
  fetch(req) {
    assert.equal(req.headers.get("authorization"), "Bearer " + token);
    assert.equal(req.headers.get("accept"), "text/event-stream");
    const bytes = new TextEncoder().encode(": comment\r\nid: 7\revent: note\r\ndata: café\r\ndata: two\r\n\r\n");
    return new Response(new ReadableStream({
      start(controller) {
        const split = bytes.indexOf(0xc3) + 1;
        controller.enqueue(bytes.slice(0, split));
        setTimeout(() => controller.enqueue(bytes.slice(split)), 10);
        endStream = () => controller.close();
      },
      cancel() { disconnected = true; },
    }), { headers: { "content-type": "text/event-stream" } });
  },
});
try {
  const eventsClient = createRiftClient({ baseUrl: server.url, getToken: () => token });
  const abort = new AbortController();
  const received: string[] = [];
  await eventsClient.subscribeSse("/events", {
    signal: abort.signal,
    onEvent(event) { received.push(event.data); abort.abort(); },
    onError(error) { throw new Error(error.message); },
  });
  assert.deepEqual(received, ["café\ntwo"]);
  await until(() => disconnected);
  RiftProvider({ client: eventsClient });
  const stream = renderHook(() => useRiftStream("/events"));
  await until(() => stream.current.events.length === 1);
  assert.equal(stream.current.status, "open");
  assert.deepEqual(stream.current.lastEvent, { event: "note", data: "café\ntwo", id: "7" });
  endStream();
  await until(() => stream.current.status === "closed");
  stream.unmount();
} finally { server.stop(true); }
