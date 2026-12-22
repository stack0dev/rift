export interface TonePalette {
  readonly bg: string;
  readonly fg: string;
  readonly border: string;
}

export interface RiftUiTheme {
  readonly background: string;
  readonly surface: string;
  readonly border: string;
  readonly backdrop: string;
  readonly placeholder: string;
  readonly track: string;
  readonly tones: Readonly<Record<string, TonePalette>>;
}

export interface RiftReactElement {
  // Structural match for React.ReactElement across @types/react 18 and 19 without importing react.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  readonly type: string | ((...args: any[]) => any) | (new (...args: any[]) => any);
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  readonly props: any;
  readonly key: string | null;
}

export type VNode =
  | { readonly t: "empty" }
  | { readonly t: "text"; readonly v: string }
  | {
      readonly t: "elem" | "el";
      readonly tag: string;
      readonly key: string;
      readonly attrs: Readonly<Record<string, string>>;
      readonly children: readonly VNode[];
    };

export type PatchOp =
  | { op: "replace"; node: VNode }
  | { op: "set_text"; value: string }
  | { op: "set_attr"; name: string; value: string }
  | { op: "remove_attr"; name: string }
  | { op: "append_child"; node: VNode }
  | { op: "truncate"; len: number }
  | { op: "patch_child"; index: number; patches: PatchOp[] };

export interface RiftUiWasmSdk {
  wasm_init(): string;
  wasm_step(stateJson: string, kind: string, targetId: string, payload: string): string;
}

export interface RiftUiStoreSnapshot<S = unknown> {
  readonly state: S;
  readonly tree: VNode;
  readonly version: number;
  readonly lastCmd: Readonly<Record<string, unknown>>;
  readonly lastPatches: readonly PatchOp[];
}

export interface RiftExpoOptions {
  theme?: "light" | "dark" | Partial<RiftUiTheme>;
  onFocus?: (targetId: string, ref: unknown | null) => void;
  onNavigate?: (url: string) => void;
  onCopy?: (text: string) => void;
  onEmit?: (name: string, payload: string) => void;
  /** Runs the jobs that the app starts (`run` of jobs.mjs). */
  jobs?: (
    id: string,
    request: string,
    job: { progress: (text: string) => void; signal: AbortSignal }
  ) => string | Promise<string>;
}

export interface RiftUiStore<S = unknown> {
  dispatch(kind: string, targetId: string, payload?: string): Record<string, unknown>;
  getSnapshot(): RiftUiStoreSnapshot<S>;
  getState(): S;
  getTree(): VNode;
  registerRef(ids: string[], instance: unknown | null): void;
  makeRefCallback(ids: string[]): (instance: unknown | null) => void;
  subscribe(listener: () => void): () => void;
}

export declare const DEFAULT_LIGHT_THEME: RiftUiTheme;
export declare const DEFAULT_DARK_THEME: RiftUiTheme;

export declare function applyVNodePatches(vnode: VNode, patches: PatchOp[]): VNode;
export declare function parseBoxStyle(css: string, theme?: RiftUiTheme): Record<string, string | number>;
export declare function resolveTheme(themeOption?: RiftExpoOptions["theme"]): RiftUiTheme;
export declare function createRiftUiStore<S = unknown>(
  sdk: RiftUiWasmSdk,
  options?: RiftExpoOptions
): RiftUiStore<S>;
export declare function renderVNodeToNative(
  React: Record<string, unknown>,
  RN: Record<string, unknown>,
  vnode: VNode,
  ctx: {
    theme: RiftUiTheme;
    dispatch: RiftUiStore["dispatch"];
    registerRef: RiftUiStore["registerRef"];
    makeRefCallback?: RiftUiStore["makeRefCallback"];
  },
  fallbackKey?: string,
  insideText?: boolean
): RiftReactElement | string | null;
export declare function createRiftExpoComponent<S = unknown>(
  React: Record<string, unknown>,
  RN: Record<string, unknown>,
  sdk: RiftUiWasmSdk,
  options?: RiftExpoOptions
): {
  Component: (props?: { theme?: RiftExpoOptions["theme"] }) => RiftReactElement | null;
  store: RiftUiStore<S>;
  dispatch: RiftUiStore<S>["dispatch"];
  getState: RiftUiStore<S>["getState"];
  getTree: RiftUiStore<S>["getTree"];
};
