# @rift/react

Use this ESM package with React 18 or later. Install React DOM to use the default island adapter. Run `npm install` and `npm run build` in this directory to build JavaScript and type declarations for Node 22, Bun, or a browser bundler. Run `bun test` to run the offline unit tests.

## HTTP requests

`createRiftClient({ baseUrl, getToken, headers, fetch })` accepts an absolute base URL. The other options are optional. The client reads the token for each request. A request header overrides a client header. The client adds a bearer token when the headers omit authorization.

```ts
const client = createRiftClient({ baseUrl: "https://notes.example" });
const result = await client.get<Note[]>("/tenants/acme/notes", { signal });
if (result.ok) showNotes(result.value);
else showError(result.error.message);
```

Use `post`, `put`, or `patch` with a path, JSON value, and optional fetch options. Use `get`, `del`, or `request` with a path and optional fetch options. JSON responses produce JavaScript values. Text responses produce strings. An empty response gives `undefined`. An HTTP error contains the status, message, and response body. A fetch or decode failure has status zero.

`subscribeSse(path, { onEvent, onError, signal, headers })` reads one event stream. Each event has a name in `event`, a text `data` field, and an `id`. The promise settles when the stream ends. Abort the signal to disconnect.

## Hooks

Wrap components in `<RiftProvider client={client}>`. Use one client per user session and per server render. Call `useRiftClient()` to get that client.

- `useRiftQuery(key, signal => client.get(path, { signal }), options)` returns `data`, `error`, `isFetching`, and `refetch`. Use a string key that identifies the data and its type. Components with the same client and key share a request. The last subscriber cancels pending work when it leaves. Set `initialData` for server rendering. Set `enabled: false` to pause the subscription.
- `invalidateQuery(key, client)` and `invalidatePrefix(prefix, client)` refresh active queries. Inactive queries refresh on their next subscription. Prefixes use string prefix matching.
- `useRiftAction(action, { invalidateKeys, invalidatePrefixes })` returns `run(input)`, `result`, `isPending`, and `reset()`. Return a Rift HTTP result from the action. A successful action refreshes matching queries. The latest call controls the displayed result.
- `useRiftStream(path, { decode, headers })` returns `status`, `lastEvent`, `events`, `error`, and `close()`. The optional decoder converts an SSE event to an application value. Events accumulate for the life of the subscription.
- `useRiftWasm(loader)` returns `exports` when loading succeeds or `error` when loading fails. Pass a stable function such as the generated `instantiate` export. Components share one instance per loader. Call its functions synchronously after loading.

## Islands

Import `hydrateRiftIslands` from `@rift/react/islands`. Pass a registry such as `{ Notes: NotesIsland }`. The adapter parses JSON from the DOM attribute `data-rift-props` and finds the component by `data-rift-island`. Use `web_html.attr` for both attributes. The browser decodes HTML entities before the adapter reads them.

The adapter calls `createRoot` for empty elements and `hydrateRoot` for elements that contain server-rendered React content. Supply a root and a custom `mount(element, component, props)` as the second and third arguments to use another renderer. Await the returned promise before inspecting the mounted elements.

## WebSockets

Use an absolute `ws://` or `wss://` URL. Both APIs use the native WebSocket in browsers, Node 22, and Bun. Messages use JSON text. The first type parameter describes incoming messages. The second describes outgoing messages. Check incoming data in your application if its shape can vary.

```tsx
type Note = { title: string };

function Room({ url }: { url: string }) {
  const { status, lastMessage, send } = useRiftSocket<Note, Note>(url, { reconnect: true });
  return <button disabled={status !== "open"} onClick={() => send({ title: "Hello" })}>
    {lastMessage?.title ?? "Send note"}
  </button>;
}
```

The hook opens the socket after mount and closes it on unmount or URL change. It works without a provider. It returns `status`, `lastMessage`, `error`, `send(value)`, and `close()`. Send only when the status is `open`.

Outside React, call `createRiftSocket<Note, Note>(url, { onMessage, onStatus })`. Read `socket.status` or use `onStatus(status, error?)` to track changes. Both APIs accept `reconnect: true` to retry after a disconnect. Set `reconnectDelayMs` to change the default delay of 1000 ms. Call `close()` to cancel retries.
