export type SocketStatus = "connecting" | "open" | "closed" | "error";

export interface RiftSocketOptions<TIn> {
  reconnect?: boolean;
  reconnectDelayMs?: number;
  onMessage?: (message: TIn) => void;
  onStatus?: (status: SocketStatus, error?: Error) => void;
}

export interface RiftSocket<TOut> {
  readonly status: SocketStatus;
  send(value: TOut): void;
  close(): void;
}

export function createRiftSocket<TIn = unknown, TOut = unknown>(
  url: string, opts: RiftSocketOptions<TIn> = {},
): RiftSocket<TOut> {
  let socket: WebSocket | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let status: SocketStatus = "connecting";
  let stopped = false;

  function publish(next: SocketStatus, error?: Error) {
    status = next;
    opts.onStatus?.(next, error);
  }

  function connect() {
    publish("connecting");
    if (stopped) return;
    let ws: WebSocket;
    try { ws = new WebSocket(url); }
    catch (cause) {
      publish("error", cause instanceof Error ? cause : new Error(String(cause)));
      return;
    }
    socket = ws;
    ws.onopen = () => { if (socket === ws) publish("open"); };
    ws.onmessage = event => {
      if (socket !== ws || status !== "open") return;
      let message: TIn;
      try {
        if (typeof event.data !== "string") throw new Error("Expected a JSON text message.");
        message = JSON.parse(event.data);
      } catch (cause) {
        ws.close(4007, "Invalid JSON message");
        publish("error", cause instanceof Error ? cause : new Error(String(cause)));
        return;
      }
      opts.onMessage?.(message);
    };
    ws.onerror = () => {
      if (socket === ws) publish("error", new Error("WebSocket connection failed."));
    };
    ws.onclose = () => {
      if (socket !== ws) return;
      socket = undefined;
      if (status !== "error") publish("closed");
      if (!stopped && opts.reconnect) timer = setTimeout(connect, opts.reconnectDelayMs ?? 1000);
    };
  }

  connect();
  return {
    get status() { return status; },
    send(value) {
      if (!socket || status !== "open") throw new Error("WebSocket is not open.");
      const json = JSON.stringify(value);
      if (json === undefined) throw new TypeError("Expected a JSON value.");
      socket.send(json);
    },
    close() {
      if (stopped) return;
      stopped = true;
      clearTimeout(timer);
      const ws = socket;
      socket = undefined;
      ws?.close(1000);
      publish("closed");
    },
  };
}
