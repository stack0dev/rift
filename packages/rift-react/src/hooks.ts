import {
  createContext, createElement, useCallback, useContext, useEffect, useRef,
  useState, useSyncExternalStore, type ReactNode,
} from "react";
import { transportError, type RiftClient, type SseEvent } from "./client.js";
import { err, type RiftHttpError, type RiftResult } from "./result.js";

import { createRiftSocket, type RiftSocket, type RiftSocketOptions, type SocketStatus } from "./socket.js";

const Context = createContext<RiftClient | null>(null);

export function RiftProvider({ client, children }: { client: RiftClient; children?: ReactNode }) {
  return createElement(Context.Provider, { value: client }, children);
}

export function useRiftClient() {
  const client = useContext(Context);
  if (!client) throw new Error("Wrap this component in RiftProvider.");
  return client;
}

type Result<T> = RiftResult<T, RiftHttpError>;
type Fetcher<T> = (signal: AbortSignal) => Promise<Result<T>>;
type Listener = () => void;

class Query<T> {
  result?: Result<T>;
  pending?: AbortController;
  stale = true;
  listeners = new Map<Listener, Fetcher<T>>();
  snapshot: { result?: Result<T>; isFetching: boolean } = { isFetching: false };
  read = () => this.snapshot;

  publish() {
    this.snapshot = { result: this.result, isFetching: !!this.pending };
    for (const notify of this.listeners.keys()) notify();
  }

  load(fetcher: Fetcher<T>) {
    if (this.pending) return;
    const controller = new AbortController();
    this.pending = controller;
    this.stale = false;
    this.publish();
    void (async () => {
      let result: Result<T>;
      try { result = await fetcher(controller.signal); }
      catch (cause) { result = err(transportError(cause)); }
      if (controller !== this.pending) return;
      this.result = result;
      this.pending = undefined;
      this.publish();
    })();
  }

  cancel() {
    const pending = this.pending;
    this.pending = undefined;
    pending?.abort();
    this.stale = true;
  }

  invalidate() {
    this.cancel();
    const first = this.listeners.values().next();
    if (!first.done) this.load(first.value);
    else this.publish();
  }

  subscribe(notify: Listener, fetcher: Fetcher<T>) {
    this.listeners.set(notify, fetcher);
    if (this.stale) this.load(fetcher);
    return () => {
      this.listeners.delete(notify);
      if (!this.listeners.size && this.pending) {
        this.cancel();
        this.publish();
      }
    };
  }
}

// Each client owns a cache. A key has one result type within that cache.
const caches = new WeakMap<RiftClient, Map<string, Query<unknown>>>();
function queryFor<T>(client: RiftClient, key: string): Query<T> {
  let cache = caches.get(client);
  if (!cache) caches.set(client, cache = new Map());
  let query = cache.get(key);
  if (!query) cache.set(key, query = new Query());
  return query as Query<T>;
}

export function invalidateQuery(key: string, client: RiftClient) {
  caches.get(client)?.get(key)?.invalidate();
}

export function invalidatePrefix(prefix: string, client: RiftClient) {
  for (const [key, query] of caches.get(client) ?? []) {
    if (key.startsWith(prefix)) query.invalidate();
  }
}

export function useRiftQuery<T>(key: string, fetcher: Fetcher<T>, opts: { enabled?: boolean; initialData?: T } = {}) {
  const query = queryFor<T>(useRiftClient(), key);
  const latest = useRef(fetcher);
  useEffect(() => { latest.current = fetcher; }, [fetcher]);
  const enabled = opts.enabled ?? true;
  const subscribe = useCallback((notify: Listener) =>
    enabled ? query.subscribe(notify, signal => latest.current(signal)) : () => {}, [query, enabled]);
  const state = useSyncExternalStore(subscribe, query.read, query.read);
  const refetch = useCallback(() => query.invalidate(), [query]);
  return {
    data: state.result?.ok ? state.result.value : opts.initialData,
    error: state.result?.ok === false ? state.result.error : undefined,
    isFetching: enabled && state.isFetching, refetch,
  };
}

export function useRiftAction<Input, Output>(action: (input: Input) => Promise<Result<Output>>,
  opts: { invalidateKeys?: readonly string[]; invalidatePrefixes?: readonly string[] } = {}) {
  const client = useRiftClient();
  const generation = useRef(0);
  const [result, setResult] = useState<Result<Output>>();
  const [isPending, setPending] = useState(false);
  function reset() {
    generation.current++;
    setPending(false);
    setResult(undefined);
  }
  async function run(input: Input) {
    const current = ++generation.current;
    setPending(true);
    let next: Result<Output>;
    try { next = await action(input); }
    catch (cause) { next = err(transportError(cause)); }
    if (next.ok) {
      const cache = caches.get(client);
      for (const [key, query] of cache ?? []) {
        if (opts.invalidateKeys?.includes(key) || opts.invalidatePrefixes?.some(p => key.startsWith(p))) query.invalidate();
      }
    }
    if (current === generation.current) {
      setResult(next);
      setPending(false);
    }
    return next;
  }
  return { run, isPending, result, reset };
}

type StreamStatus = "connecting" | "open" | "closed" | "error";
interface StreamState<T> { status: StreamStatus; events: T[]; error?: RiftHttpError }

export function useRiftStream<T = SseEvent>(path: string,
  opts: { headers?: HeadersInit; decode?: (event: SseEvent) => T } = {}) {
  const client = useRiftClient();
  const controller = useRef<AbortController | null>(null);
  const decode = useRef(opts.decode);
  useEffect(() => { decode.current = opts.decode; }, [opts.decode]);
  const headers = JSON.stringify(Array.from(new Headers(opts.headers)));
  const [state, setState] = useState<StreamState<T>>({ status: "connecting", events: [] });
  const close = useCallback(() => {
    controller.current?.abort();
    setState(previous => ({ ...previous, status: "closed" }));
  }, []);
  useEffect(() => {
    const sub = new AbortController();
    controller.current = sub;
    setState({ status: "connecting", events: [] });
    void client.subscribeSse(path, {
      signal: sub.signal, headers: JSON.parse(headers),
      onOpen() { if (!sub.signal.aborted) setState(previous => ({ ...previous, status: "open" })); },
      onEvent(event) {
        if (sub.signal.aborted) return;
        const value = decode.current ? decode.current(event) : event as T;
        setState(previous => ({ ...previous, events: [...previous.events, value] }));
      },
      onError(error) {
        if (!sub.signal.aborted) setState(previous => ({ ...previous, status: "error", error }));
      },
    }).then(() => {
      if (!sub.signal.aborted) setState(previous => previous.status === "error" ? previous : { ...previous, status: "closed" });
    });
    return () => sub.abort();
  }, [client, path, headers]);
  return { ...state, lastEvent: state.events.at(-1), close };
}

const modules = new WeakMap<() => Promise<unknown>, Promise<unknown>>();

export function useRiftWasm<TExports>(loader: () => Promise<TExports>) {
  const [state, setState] = useState<{ loader: typeof loader; exports?: TExports; error?: Error }>();
  useEffect(() => {
    let active = true;
    let promise = modules.get(loader) as Promise<TExports> | undefined;
    if (!promise) {
      promise = Promise.resolve().then(loader);
      modules.set(loader, promise);
      promise.catch(() => modules.delete(loader));
    }
    promise.then(
      exports => { if (active) setState({ loader, exports }); },
      cause => { if (active) setState({ loader, error: cause instanceof Error ? cause : new Error(String(cause)) }); },
    );
    return () => { active = false; };
  }, [loader]);
  return { exports: state?.loader === loader ? state.exports : undefined, error: state?.loader === loader ? state.error : undefined };
}

export function useRiftSocket<TIn = unknown, TOut = unknown>(url: string, opts: RiftSocketOptions<TIn> = {}) {
  const socket = useRef<RiftSocket<TOut> | null>(null);
  const latest = useRef(opts);
  useEffect(() => { latest.current = opts; }, [opts]);
  const { reconnect, reconnectDelayMs } = opts;
  const [state, setState] = useState<{ status: SocketStatus; lastMessage?: TIn; error?: Error }>({ status: "connecting" });
  useEffect(() => {
    let active = true;
    const client = createRiftSocket<TIn, TOut>(url, {
      reconnect, reconnectDelayMs,
      onStatus(status, error) {
        if (!active) return;
        setState(previous => status === "connecting" ? { status } : { ...previous, status, error });
        latest.current.onStatus?.(status, error);
      },
      onMessage(lastMessage) {
        if (!active) return;
        setState(previous => ({ ...previous, lastMessage }));
        latest.current.onMessage?.(lastMessage);
      },
    });
    socket.current = client;
    return () => {
      active = false;
      socket.current = null;
      client.close();
    };
  }, [url, reconnect, reconnectDelayMs]);
  const send = useCallback((value: TOut) => {
    if (!socket.current) throw new Error("WebSocket is not open.");
    socket.current.send(value);
  }, []);
  const close = useCallback(() => socket.current?.close(), []);
  return { ...state, send, close };
}
