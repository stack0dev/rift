// Zero-dependency Expo / React Native host runtime for `rift-ui` Wasm apps (`rift build --wasm --js`).
// Works with Expo Go, Expo Prebuild, React Native, React Native Web, and Node test harnesses
// via dependency injection of `(React, RN)` — zero external package imports required.

const FORBIDDEN_KEYS = new Set(["__proto__", "constructor", "prototype"]);

export const DEFAULT_LIGHT_THEME = Object.freeze({
  background: "#f8fafc",
  surface: "#ffffff",
  border: "#e2e8f0",
  backdrop: "rgba(15, 23, 42, 0.55)",
  placeholder: "#94a3b8",
  track: "#e2e8f0",
  tones: Object.freeze({
    neutral: Object.freeze({ bg: "#f1f5f9", fg: "#0f172a", border: "#cbd5e1" }),
    primary: Object.freeze({ bg: "#2563eb", fg: "#ffffff", border: "#1d4ed8" }),
    success: Object.freeze({ bg: "#16a34a", fg: "#ffffff", border: "#15803d" }),
    warning: Object.freeze({ bg: "#d97706", fg: "#ffffff", border: "#b45309" }),
    danger: Object.freeze({ bg: "#dc2626", fg: "#ffffff", border: "#b91c1c" }),
    muted: Object.freeze({ bg: "#f1f5f9", fg: "#64748b", border: "#e2e8f0" }),
  }),
});

export const DEFAULT_DARK_THEME = Object.freeze({
  background: "#0f172a",
  surface: "#1e293b",
  border: "#334155",
  backdrop: "rgba(2, 6, 23, 0.72)",
  placeholder: "#64748b",
  track: "#334155",
  tones: Object.freeze({
    neutral: Object.freeze({ bg: "#1e293b", fg: "#f8fafc", border: "#475569" }),
    primary: Object.freeze({ bg: "#3b82f6", fg: "#ffffff", border: "#2563eb" }),
    success: Object.freeze({ bg: "#22c55e", fg: "#052e16", border: "#16a34a" }),
    warning: Object.freeze({ bg: "#f59e0b", fg: "#451a03", border: "#d97706" }),
    danger: Object.freeze({ bg: "#ef4444", fg: "#ffffff", border: "#dc2626" }),
    muted: Object.freeze({ bg: "#1e293b", fg: "#94a3b8", border: "#334155" }),
  }),
});

const HEADING_SIZES = Object.freeze({
  h1: 28,
  h2: 22,
  h3: 18,
  h4: 16,
  h5: 14,
  h6: 13,
});

function cloneVNode(node) {
  if (!node || typeof node !== "object") {
    return { t: "empty" };
  }
  if (node.t === "empty") {
    return { t: "empty" };
  }
  if (node.t === "text") {
    return { t: "text", v: String(node.v ?? "") };
  }
  const attrs = {};
  if (node.attrs && typeof node.attrs === "object") {
    for (const [k, v] of Object.entries(node.attrs)) {
      if (!FORBIDDEN_KEYS.has(k)) {
        attrs[k] = String(v ?? "");
      }
    }
  }
  const children = Array.isArray(node.children) ? node.children.map(cloneVNode) : [];
  return {
    t: "elem",
    tag: String(node.tag ?? "div"),
    key: String(node.key ?? ""),
    attrs,
    children,
  };
}

/**
 * Immutably applies a list of `rift-ui` `diff.Patch` JSON ops to a VNode tree.
 * Structural copy-on-write guarantees React / React Native `useSyncExternalStore`
 * snapshots stay immutable across renders.
 */
export function applyVNodePatches(vnode, patches) {
  let cur = vnode;
  if (!Array.isArray(patches) || patches.length === 0) {
    return cur;
  }
  for (const p of patches) {
    switch (p.op) {
      case "replace": {
        cur = cloneVNode(p.node);
        break;
      }
      case "set_text": {
        cur = { t: "text", v: String(p.value ?? "") };
        break;
      }
      case "set_attr": {
        if (cur && cur.t === "elem" && typeof p.name === "string" && !FORBIDDEN_KEYS.has(p.name)) {
          cur = {
            ...cur,
            attrs: { ...cur.attrs, [p.name]: String(p.value ?? "") },
          };
        }
        break;
      }
      case "remove_attr": {
        if (cur && cur.t === "elem" && typeof p.name === "string" && !FORBIDDEN_KEYS.has(p.name)) {
          const nextAttrs = { ...cur.attrs };
          delete nextAttrs[p.name];
          cur = { ...cur, attrs: nextAttrs };
        }
        break;
      }
      case "append_child": {
        if (cur && cur.t === "elem") {
          cur = {
            ...cur,
            children: [...cur.children, cloneVNode(p.node)],
          };
        }
        break;
      }
      case "truncate": {
        if (cur && cur.t === "elem") {
          const len = Number.isInteger(p.len) ? Math.max(0, Math.min(cur.children.length, p.len)) : 0;
          cur = {
            ...cur,
            children: cur.children.slice(0, len),
          };
        }
        break;
      }
      case "patch_child": {
        if (cur && cur.t === "elem" && Number.isInteger(p.index) && p.index >= 0 && p.index < cur.children.length) {
          const nextChild = applyVNodePatches(cur.children[p.index], p.patches || []);
          const nextChildren = cur.children.slice();
          nextChildren[p.index] = nextChild;
          cur = { ...cur, children: nextChildren };
        }
        break;
      }
      default:
        throw new Error(`Unknown rift-ui patch op: ${p.op}`);
    }
  }
  return cur;
}

function parsePx(raw) {
  const trimmed = raw.trim();
  const numStr = trimmed.endsWith("px") ? trimmed.slice(0, -2) : trimmed;
  const n = Number(numStr);
  return Number.isFinite(n) && n >= 0 ? n : null;
}

/**
 * Translates `rift-ui`'s typed `box_to_css` string into a React Native style object.
 * Web-only properties (`display`, `overflow-y`) are omitted cleanly.
 */
export function parseBoxStyle(css, theme = DEFAULT_LIGHT_THEME) {
  const out = {};
  if (typeof css !== "string" || css.length === 0) {
    return out;
  }
  for (const decl of css.split(";")) {
    const colon = decl.indexOf(":");
    if (colon <= 0) continue;
    const prop = decl.slice(0, colon).trim().toLowerCase();
    const val = decl.slice(colon + 1).trim();
    if (!val) continue;
    switch (prop) {
      case "flex-direction":
        if (val === "row" || val === "column") out.flexDirection = val;
        break;
      case "align-items":
        if (val === "flex-start" || val === "center" || val === "flex-end" || val === "stretch") {
          out.alignItems = val;
        }
        break;
      case "justify-content":
        if (val === "flex-start" || val === "center" || val === "flex-end" || val === "space-between") {
          out.justifyContent = val;
        }
        break;
      case "gap": {
        const px = parsePx(val);
        if (px !== null) out.gap = px;
        break;
      }
      case "padding": {
        const px = parsePx(val);
        if (px !== null) out.padding = px;
        break;
      }
      case "border-radius": {
        const px = parsePx(val);
        if (px !== null) out.borderRadius = px;
        break;
      }
      case "border":
        if (val !== "none" && val !== "0") {
          out.borderWidth = 1;
          out.borderColor = theme.border;
        }
        break;
      case "flex": {
        const f = Number(val);
        if (Number.isFinite(f) && f >= 0) out.flex = f;
        break;
      }
      case "width":
        if (val === "100%") {
          out.width = "100%";
        } else {
          const px = parsePx(val);
          if (px !== null) out.width = px;
        }
        break;
      default:
        break;
    }
  }
  return out;
}

export function resolveTheme(themeOption) {
  if (themeOption === "dark") return DEFAULT_DARK_THEME;
  if (themeOption === "light" || !themeOption) return DEFAULT_LIGHT_THEME;
  return {
    ...DEFAULT_LIGHT_THEME,
    ...themeOption,
    tones: {
      ...DEFAULT_LIGHT_THEME.tones,
      ...(themeOption.tones || {}),
    },
  };
}

function getToneColors(theme, toneName) {
  return theme.tones[toneName] || theme.tones.neutral;
}

function runCommand(cmd, handlers) {
  if (!cmd || cmd.op === "noop") return;
  if (cmd.op === "focus" && cmd.target) {
    handlers.focus(cmd.target);
    return;
  }
  if (cmd.op === "navigate" && cmd.route) {
    if (typeof handlers.onNavigate === "function") {
      handlers.onNavigate(cmd.route);
    }
    return;
  }
  if (cmd.op === "emit" && cmd.name) {
    if (typeof handlers.onEmit === "function") {
      handlers.onEmit(cmd.name, cmd.payload ?? "");
    }
    return;
  }
  if (cmd.op === "batch" && Array.isArray(cmd.commands)) {
    for (const sub of cmd.commands) {
      runCommand(sub, handlers);
    }
  }
}

/**
 * Creates a reactive, incremental Wasm store compatible with React's `useSyncExternalStore`.
 */
export function createRiftUiStore(sdk, options = {}) {
  const initRes = JSON.parse(sdk.wasm_init());
  let stateJson = JSON.stringify(initRes.state);
  let snapshot = Object.freeze({
    state: initRes.state,
    tree: cloneVNode(initRes.tree),
    version: 0,
    lastCmd: { op: "noop" },
    lastPatches: [],
  });
  const listeners = new Set();
  const focusRefs = new Map();

  function focusTarget(targetId) {
    const ref = focusRefs.get(targetId);
    if (ref && typeof ref.focus === "function") {
      ref.focus();
    }
    if (typeof options.onFocus === "function") {
      options.onFocus(targetId, ref || null);
    }
  }

  function makeRefCallback(ids) {
    let attached = null;
    return (instance) => {
      if (instance) {
        attached = instance;
        for (const id of ids) {
          if (id) focusRefs.set(id, instance);
        }
      } else {
        for (const id of ids) {
          if (id && focusRefs.get(id) === attached) {
            focusRefs.delete(id);
          }
        }
        attached = null;
      }
    };
  }

  function registerRef(ids, instance) {
    for (const id of ids) {
      if (!id) continue;
      if (instance) {
        focusRefs.set(id, instance);
      } else {
        focusRefs.delete(id);
      }
    }
  }

  function dispatch(kind, targetId, payload = "") {
    const res = JSON.parse(sdk.wasm_step(stateJson, String(kind), String(targetId), String(payload)));
    stateJson = JSON.stringify(res.state);
    const patches = Array.isArray(res.patches) ? res.patches : [];
    const nextTree = applyVNodePatches(snapshot.tree, patches);
    const cmd = res.cmd || { op: "noop" };
    snapshot = Object.freeze({
      state: res.state,
      tree: nextTree,
      version: snapshot.version + 1,
      lastCmd: cmd,
      lastPatches: patches,
    });
    for (const listener of Array.from(listeners)) {
      listener();
    }
    runCommand(cmd, {
      focus: focusTarget,
      onNavigate: options.onNavigate,
      onEmit: options.onEmit,
    });
    return res;
  }

  return {
    dispatch,
    getSnapshot: () => snapshot,
    getState: () => snapshot.state,
    getTree: () => snapshot.tree,
    registerRef,
    makeRefCallback,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

function collectText(vnode) {
  if (!vnode || vnode.t === "empty") return "";
  if (vnode.t === "text") return vnode.v;
  return (vnode.children || []).map(collectText).filter(Boolean).join(" ");
}

/**
 * Recursively converts a `rift-ui` VNode tree into React Native / Expo elements.
 */
export function renderVNodeToNative(React, RN, vnode, ctx, fallbackKey = "0", insideText = false) {
  if (!vnode || vnode.t === "empty") {
    return null;
  }
  const h = React.createElement;
  const { View, Text, Pressable, TextInput, Switch, ScrollView, Modal, SafeAreaView } = RN;
  const { theme, dispatch, registerRef, makeRefCallback } = ctx;
  const bindRef = (ids) =>
    typeof makeRefCallback === "function"
      ? makeRefCallback(ids)
      : (inst) => registerRef(ids, inst);

  if (vnode.t === "text") {
    if (insideText) {
      return vnode.v;
    }
    return h(
      Text,
      { key: fallbackKey, style: { color: theme.tones.neutral.fg, fontSize: 15 } },
      vnode.v
    );
  }

  const attrs = vnode.attrs || {};
  const role = attrs["data-role"] || "";
  const toneName = attrs["data-tone"] || "neutral";
  const tone = getToneColors(theme, toneName);
  const elemKey = vnode.key || fallbackKey;
  const boxStyle = parseBoxStyle(attrs.style || "", theme);

  const renderChildren = (asText = false) =>
    (vnode.children || [])
      .map((child, idx) => renderVNodeToNative(React, RN, child, ctx, `${elemKey}:${idx}`, asText))
      .filter((el) => el !== null && el !== undefined);

  // Safe area root container
  if (role === "safe-area" || vnode.tag === "main") {
    const Comp = SafeAreaView || View;
    return h(
      Comp,
      {
        key: elemKey,
        testID: vnode.key || undefined,
        style: { flex: 1, backgroundColor: theme.background, ...boxStyle },
      },
      ...renderChildren(false)
    );
  }

  // Scrollable vertical container
  if (role === "scroll") {
    const Comp = ScrollView || View;
    const { flex, ...contentStyle } = boxStyle;
    return h(
      Comp,
      {
        key: elemKey,
        testID: vnode.key || undefined,
        style: { flex: flex ?? 1 },
        contentContainerStyle: contentStyle,
      },
      ...renderChildren(false)
    );
  }

  // Cross-platform modal overlay
  if (role === "modal" || vnode.tag === "dialog") {
    const isOpen =
      !Object.prototype.hasOwnProperty.call(attrs, "open") || attrs.open !== "false";
    if (!isOpen) {
      return null;
    }
    const closeAction = attrs["data-close-action"] || "";
    const title = attrs["aria-label"] || "";
    const Comp = Modal || View;
    const modalContent = h(
      View,
      {
        style: {
          flex: 1,
          backgroundColor: theme.backdrop,
          justifyContent: "center",
          alignItems: "center",
          padding: 16,
        },
      },
      h(
        View,
        {
          accessibilityRole: "summary",
          accessibilityLabel: title || undefined,
          style: {
            width: "100%",
            maxWidth: 420,
            backgroundColor: theme.surface,
            borderRadius: 14,
            borderWidth: 1,
            borderColor: theme.border,
            padding: 16,
            gap: 12,
          },
        },
        ...renderChildren(false)
      )
    );
    if (!Modal) {
      return h(View, { key: elemKey, testID: vnode.key || undefined }, modalContent);
    }
    return h(
      Comp,
      {
        key: elemKey,
        testID: vnode.key || undefined,
        visible: true,
        transparent: true,
        animationType: "fade",
        onRequestClose: () => {
          if (closeAction) dispatch("click", closeAction, "");
        },
      },
      modalContent
    );
  }

  // Bounded progress bar
  if (role === "progress") {
    const rawVal = Number(attrs["data-value"] ?? 0);
    const rawMax = Number(attrs["data-max"] ?? 100);
    const safeMax = Number.isFinite(rawMax) && rawMax > 0 ? rawMax : 1;
    const clamped = Number.isFinite(rawVal) ? Math.max(0, Math.min(safeMax, rawVal)) : 0;
    const pct = Math.floor((clamped * 100) / safeMax);
    return h(
      View,
      {
        key: elemKey,
        testID: vnode.key || undefined,
        accessibilityRole: "progressbar",
        accessibilityLabel: attrs["aria-label"] || undefined,
        accessibilityValue: { min: 0, max: safeMax, now: clamped },
        style: { gap: 4, width: "100%" },
      },
      h(
        View,
        {
          style: {
            height: 8,
            width: "100%",
            backgroundColor: theme.track,
            borderRadius: 999,
            overflow: "hidden",
          },
        },
        h(View, {
          style: {
            height: 8,
            width: `${pct}%`,
            backgroundColor: tone.bg,
            borderRadius: 999,
          },
        })
      ),
      h(Text, { style: { fontSize: 12, color: theme.tones.muted.fg } }, `${pct}%`)
    );
  }

  // Divider hairline
  if (role === "divider" || vnode.tag === "hr") {
    return h(View, {
      key: elemKey,
      testID: vnode.key || undefined,
      style: { height: 1, width: "100%", backgroundColor: theme.border },
    });
  }

  // Semantic headings (h1..h6)
  if (Object.prototype.hasOwnProperty.call(HEADING_SIZES, vnode.tag)) {
    return h(
      Text,
      {
        key: elemKey,
        testID: vnode.key || undefined,
        accessibilityRole: "header",
        style: {
          fontSize: HEADING_SIZES[vnode.tag],
          fontWeight: "700",
          color: theme.tones.neutral.fg,
        },
      },
      ...renderChildren(true)
    );
  }

  // Status badge pill
  if (role === "badge") {
    return h(
      View,
      {
        key: elemKey,
        testID: vnode.key || undefined,
        style: {
          alignSelf: "flex-start",
          backgroundColor: tone.bg,
          borderColor: tone.border,
          borderWidth: 1,
          borderRadius: 999,
          paddingHorizontal: 10,
          paddingVertical: 3,
        },
      },
      h(
        Text,
        { style: { color: tone.fg, fontSize: 12, fontWeight: "600" } },
        ...renderChildren(true)
      )
    );
  }

  // Inline label / text span
  if (vnode.tag === "span" || vnode.tag === "p") {
    const textColor =
      toneName === "neutral"
        ? theme.tones.neutral.fg
        : toneName === "muted"
          ? theme.tones.muted.fg
          : tone.bg;
    return h(
      Text,
      {
        key: elemKey,
        testID: vnode.key || undefined,
        style: { fontSize: 15, color: textColor },
      },
      ...renderChildren(true)
    );
  }

  // Interactive button or tab
  if (vnode.tag === "button") {
    const actionId = attrs["data-action"] || "";
    const disabled =
      Object.prototype.hasOwnProperty.call(attrs, "disabled") && attrs.disabled !== "false";
    const isTab = role === "tab" || attrs.role === "tab";
    const hasPressed = Object.prototype.hasOwnProperty.call(attrs, "aria-pressed");
    const selected = isTab
      ? attrs["aria-selected"] === "true"
      : hasPressed
        ? attrs["aria-pressed"] === "true"
        : undefined;
    const labelText = collectText(vnode) || attrs["aria-label"] || "";
    const btnBg = isTab && !selected ? "transparent" : tone.bg;
    const btnFg = isTab && !selected ? theme.tones.muted.fg : tone.fg;
    return h(
      Pressable,
      {
        key: elemKey,
        ref: bindRef([actionId, vnode.key]),
        testID: vnode.key || actionId || undefined,
        disabled,
        accessibilityRole: isTab ? "tab" : "button",
        accessibilityLabel: attrs["aria-label"] || labelText || undefined,
        accessibilityState: selected !== undefined ? { disabled, selected } : { disabled },
        onPress: () => {
          if (!disabled && actionId) {
            dispatch("click", actionId, "");
          }
        },
        style: {
          backgroundColor: btnBg,
          borderColor: isTab && !selected ? theme.border : tone.border,
          borderWidth: 1,
          borderRadius: 8,
          paddingHorizontal: 12,
          paddingVertical: 8,
          opacity: disabled ? 0.5 : 1,
          alignItems: "center",
          justifyContent: "center",
        },
      },
      h(Text, { style: { color: btnFg, fontSize: 14, fontWeight: "600" } }, labelText)
    );
  }

  // Controlled text input or checkbox switch
  if (vnode.tag === "input") {
    const inputType = attrs.type || "text";
    if (inputType === "checkbox" || attrs["data-toggle"]) {
      const toggleId = attrs["data-toggle"] || "";
      const checked =
        Object.prototype.hasOwnProperty.call(attrs, "checked") && attrs.checked !== "false";
      return h(Switch, {
        key: elemKey,
        ref: bindRef([toggleId, vnode.key]),
        testID: vnode.key || toggleId || undefined,
        value: checked,
        accessibilityRole: "switch",
        accessibilityLabel: attrs["aria-label"] || undefined,
        onValueChange: (nextVal) => {
          if (toggleId) {
            dispatch("toggle", toggleId, nextVal ? "true" : "false");
          }
        },
      });
    }
    const inputId = attrs["data-input"] || "";
    return h(TextInput, {
      key: elemKey,
      ref: bindRef([inputId, vnode.key]),
      testID: vnode.key || inputId || undefined,
      value: attrs.value ?? "",
      placeholder: attrs.placeholder ?? "",
      placeholderTextColor: theme.placeholder,
      accessibilityLabel: attrs["aria-label"] || undefined,
      onChangeText: (text) => {
        if (inputId) {
          dispatch("input", inputId, String(text ?? ""));
        }
      },
      onSubmitEditing: () => {
        if (inputId) {
          dispatch("keydown", inputId, "Enter");
        }
      },
      onKeyPress: (ev) => {
        const key = ev && ev.nativeEvent && ev.nativeEvent.key;
        if (inputId && key && key !== "Enter") {
          dispatch("keydown", inputId, String(key));
        }
      },
      style: {
        borderWidth: 1,
        borderColor: theme.border,
        borderRadius: 8,
        paddingHorizontal: 12,
        paddingVertical: 8,
        backgroundColor: theme.surface,
        color: theme.tones.neutral.fg,
        fontSize: 15,
        minWidth: 120,
      },
    });
  }

  // Card surface or generic View container (`stack`, `row`, `section`, `div`)
  const surfaceStyle = role === "card" ? { backgroundColor: theme.surface } : {};
  return h(
    View,
    {
      key: elemKey,
      testID: vnode.key || undefined,
      style: { ...surfaceStyle, ...boxStyle },
    },
    ...renderChildren(false)
  );
}

/**
 * Creates a ready-to-render React Native / Expo component backed by a compiled
 * `rift-ui` Wasm module (`rift build --wasm --js`).
 *
 * Usage in Expo:
 *   import React from "react";
 *   import * as RN from "react-native";
 *   import { instantiate } from "./ui_demo.mjs";
 *   import { createRiftExpoComponent } from "rift-ui/runtime/expo.mjs";
 *   const sdk = await instantiate();
 *   const { Component: App } = createRiftExpoComponent(React, RN, sdk, { theme: "dark" });
 */
export function createRiftExpoComponent(React, RN, sdk, options = {}) {
  const store = createRiftUiStore(sdk, options);
  const baseTheme = resolveTheme(options.theme);

  function RiftExpoApp(props = {}) {
    const snap =
      typeof React.useSyncExternalStore === "function"
        ? React.useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot)
        : store.getSnapshot();
    const theme = props && props.theme ? resolveTheme(props.theme) : baseTheme;
    return renderVNodeToNative(
      React,
      RN,
      snap.tree,
      {
        theme,
        dispatch: store.dispatch,
        registerRef: store.registerRef,
        makeRefCallback: store.makeRefCallback,
      },
      "root",
      false
    );
  }

  return {
    Component: RiftExpoApp,
    store,
    dispatch: store.dispatch,
    getState: store.getState,
    getTree: store.getTree,
  };
}
