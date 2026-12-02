import { expect, test } from "bun:test";
import { renderHook } from "./dispatcher";
const { createRiftClient, invalidatePrefix, ok, RiftProvider, useRiftQuery } = await import("../src/index");

test("the last subscriber cancels a request and a late response cannot replace new data", async () => {
  const client = createRiftClient({ baseUrl: "http://localhost" });
  RiftProvider({ client });
  const work: { signal: AbortSignal; finish(n: number): void }[] = [];
  const fetcher = (signal: AbortSignal) => new Promise<ReturnType<typeof ok<number>>>(resolve =>
    work.push({ signal, finish: n => resolve(ok(n)) }));
  let enabled = false;
  const view = () => useRiftQuery("notes/1", fetcher, { enabled, initialData: 7 });
  const first = renderHook(view);
  expect(first.current.data).toBe(7);
  expect(work.length).toBe(0);
  enabled = true;
  first.draw();
  const second = renderHook(view);
  expect(work.length).toBe(1);
  first.unmount();
  expect(work[0].signal.aborted).toBe(false);
  second.unmount();
  expect(work[0].signal.aborted).toBe(true);

  const third = renderHook(view);
  invalidatePrefix("notes/", client);
  expect(work.length).toBe(3);
  expect(work[1].signal.aborted).toBe(true);
  work[2].finish(3);
  work[0].finish(1);
  work[1].finish(2);
  await Bun.sleep(0);
  expect(third.current.data).toBe(3);
  third.current.refetch();
  expect(work.length).toBe(4);
  third.unmount();
  work[3].finish(4);
});

test("an HTTP error retains its JSON body and request headers override client defaults", async () => {
  const client = createRiftClient({
    baseUrl: "http://localhost", headers: { "x-test": "default" }, getToken: () => "test",
    fetch: async (url, init) => {
      const request = new Request(url, init);
      expect(request.headers.get("x-test")).toBe("set");
      expect(request.headers.get("authorization")).toBe("Bearer test");
      expect(request.method).toBe("PATCH");
      expect(await request.json()).toEqual({ value: 1 });
      return Response.json({ message: "Invalid value" }, { status: 422 });
    },
  });
  expect(await client.patch("/test", { value: 1 }, { headers: { "x-test": "set" } })).toEqual({
    ok: false, error: { status: 422, message: "Invalid value", body: { message: "Invalid value" } },
  });
});
