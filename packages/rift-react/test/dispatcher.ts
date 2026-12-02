// A hook host for offline integration tests. Flush effects after each render.
import { mock } from "bun:test";

type Effect = () => void | (() => void);
type Host = { slots: any[]; index: number; effects: Effect[]; update(): void };
let host: Host;
function ref<T>(initial: T): { current: T } {
  return host.slots[host.index++] ??= { current: initial };
}
function effect(fn: Effect, deps: readonly unknown[]) {
  const slot = ref<{ deps?: readonly unknown[]; cleanup?: void | (() => void) }>({});
  if (slot.current.deps?.length === deps.length && deps.every((v, i) => Object.is(v, slot.current.deps![i]))) return;
  slot.current.deps = deps;
  host.effects.push(() => {
    slot.current.cleanup?.();
    slot.current.cleanup = fn();
  });
}
function callback<T>(fn: T, deps: readonly unknown[]) {
  const slot = ref({ fn, deps });
  if (deps.some((d, i) => !Object.is(d, slot.current.deps[i]))) slot.current = { fn, deps };
  return slot.current.fn;
}

mock.module("react", () => ({
  createContext: (value: unknown) => ({ Provider: {}, value }),
  createElement: (Provider: object, props: { value: unknown }) => Object.assign(Provider, props),
  useContext: (ctx: { Provider: { value?: unknown }; value: unknown }) => ctx.Provider.value ?? ctx.value,
  useRef: ref, useEffect: effect, useCallback: callback,
  useState<T>(value: T) {
    const state = ref(value);
    const owner = host;
    return [state.current, (next: T | ((previous: T) => T)) => {
      state.current = typeof next === "function" ? (next as (v: T) => T)(state.current) : next;
      owner.update();
    }];
  },
  useSyncExternalStore(subscribe: (fn: () => void) => () => void, read: () => unknown) {
    const owner = host;
    effect(() => subscribe(owner.update), [subscribe]);
    return read();
  },
}));

export function renderHook<T>(render: () => T) {
  let value: T, queued = false, live = true;
  const owner: Host = {
    slots: [], index: 0, effects: [],
    update() {
      if (queued || !live) return;
      queued = true;
      queueMicrotask(() => { queued = false; if (live) draw(); });
    },
  };
  function draw() {
    host = owner;
    owner.index = 0;
    value = render();
    for (const fn of owner.effects.splice(0)) fn();
  }
  draw();
  return {
    get current() { return value; },
    draw,
    unmount() {
      live = false;
      for (const slot of owner.slots) slot.current?.cleanup?.();
    },
  };
}
