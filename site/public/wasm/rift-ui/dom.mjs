// Zero-dependency DOM reconciler for `rift-ui` Wasm apps (`rift build --wasm --js`).
// Works in any browser DOM or lightweight test DOM (`document` passed via options).

function createDomNode(doc, vnode) {
  if (!vnode || vnode.t === "empty") {
    return doc.createComment("rift-empty");
  }
  if (vnode.t === "text") {
    return doc.createTextNode(String(vnode.v ?? ""));
  }
  const el = doc.createElement(vnode.tag);
  if (vnode.key) {
    el.setAttribute("data-key", vnode.key);
  }
  const attrs = vnode.attrs || {};
  for (const [k, v] of Object.entries(attrs)) {
    applyAttr(el, k, v);
  }
  const children = vnode.children || [];
  for (const child of children) {
    el.appendChild(createDomNode(doc, child));
  }
  return el;
}

function applyAttr(el, name, value) {
  if (name === "value" && "value" in el) {
    el.value = value;
  }
  if (name === "checked" && "checked" in el) {
    el.checked = true;
  }
  if (name === "disabled" && "disabled" in el) {
    el.disabled = true;
  }
  el.setAttribute(name, value);
}

function removeAttr(el, name) {
  if (name === "checked" && "checked" in el) {
    el.checked = false;
  }
  if (name === "disabled" && "disabled" in el) {
    el.disabled = false;
  }
  if (name === "value" && "value" in el) {
    el.value = "";
  }
  el.removeAttribute(name);
}

function isInside(root, el) {
  if (!root || !el) return false;
  if (typeof root.contains === "function") {
    return root.contains(el);
  }
  let cur = el;
  while (cur) {
    if (cur === root) return true;
    cur = cur.parentNode;
  }
  return false;
}

function findFocusTarget(node, targetId) {
  if (!node || !node.getAttribute) return null;
  if (
    node.getAttribute("data-input") === targetId ||
    node.getAttribute("data-action") === targetId ||
    node.getAttribute("data-toggle") === targetId ||
    node.getAttribute("data-key") === targetId
  ) {
    return node;
  }
  const kids = node.childNodes || [];
  for (let i = 0; i < kids.length; i++) {
    const found = findFocusTarget(kids[i], targetId);
    if (found) return found;
  }
  return null;
}

function runCommand(rootNode, cmd) {
  if (!cmd || cmd.op === "noop") return;
  if (cmd.op === "focus" && cmd.target) {
    const targetEl = findFocusTarget(rootNode, cmd.target);
    if (targetEl && typeof targetEl.focus === "function") {
      targetEl.focus();
    }
    return;
  }
  if (cmd.op === "batch" && Array.isArray(cmd.commands)) {
    for (const sub of cmd.commands) {
      runCommand(rootNode, sub);
    }
  }
}

/**
 * Applies a list of `rift-ui` `diff.Patch` JSON objects directly onto `domNode`.
 * Returns the (possibly replaced) root DOM node.
 */
export function applyDomPatches(doc, domNode, patches) {
  let cur = domNode;
  for (const p of patches) {
    switch (p.op) {
      case "replace": {
        const next = createDomNode(doc, p.node);
        if (cur.parentNode) {
          cur.parentNode.replaceChild(next, cur);
        }
        cur = next;
        break;
      }
      case "set_text": {
        cur.textContent = p.value;
        break;
      }
      case "set_attr": {
        applyAttr(cur, p.name, p.value);
        break;
      }
      case "remove_attr": {
        removeAttr(cur, p.name);
        break;
      }
      case "append_child": {
        cur.appendChild(createDomNode(doc, p.node));
        break;
      }
      case "truncate": {
        while (cur.childNodes.length > p.len) {
          cur.removeChild(cur.childNodes[cur.childNodes.length - 1]);
        }
        break;
      }
      case "patch_child": {
        const target = cur.childNodes[p.index];
        if (target) {
          applyDomPatches(doc, target, p.patches);
        }
        break;
      }
      default:
        throw new Error(`Unknown rift-ui patch op: ${p.op}`);
    }
  }
  return cur;
}

/**
 * Mounts a `--wasm --js` `rift-ui` app into `container`, reconciling DOM patches
 * incrementally on every event without re-instantiating the Wasm module.
 */
export function mountRiftUi(sdk, container, options = {}) {
  const doc = options.document || globalThis.document;
  const initRes = JSON.parse(sdk.wasm_init());
  let stateJson = JSON.stringify(initRes.state);
  let rootNode = createDomNode(doc, initRes.tree);
  container.appendChild(rootNode);

  function dispatch(kind, targetId, payload = "") {
    const res = JSON.parse(sdk.wasm_step(stateJson, kind, targetId, String(payload)));
    stateJson = JSON.stringify(res.state);
    rootNode = applyDomPatches(doc, rootNode, res.patches || []);
    runCommand(rootNode, res.cmd);
    return res;
  }

  function onClick(ev) {
    const el = ev.target && ev.target.closest ? ev.target.closest("[data-action]") : null;
    if (el && isInside(rootNode, el) && !el.disabled) {
      dispatch("click", el.getAttribute("data-action"), "");
    }
  }

  function onInput(ev) {
    const el = ev.target;
    if (el && isInside(rootNode, el) && el.getAttribute && el.getAttribute("data-input")) {
      dispatch("input", el.getAttribute("data-input"), el.value ?? "");
    }
  }

  function onChange(ev) {
    const el = ev.target;
    if (el && isInside(rootNode, el) && el.getAttribute && el.getAttribute("data-toggle")) {
      dispatch("toggle", el.getAttribute("data-toggle"), el.checked ? "true" : "false");
    }
  }

  function onKeyDown(ev) {
    if (ev.isComposing) return;
    const el = ev.target;
    if (el && isInside(rootNode, el) && el.getAttribute && el.getAttribute("data-input")) {
      dispatch("keydown", el.getAttribute("data-input"), ev.key || "");
    }
  }

  if (container.addEventListener) {
    container.addEventListener("click", onClick);
    container.addEventListener("input", onInput);
    container.addEventListener("change", onChange);
    container.addEventListener("keydown", onKeyDown);
  }

  return {
    dispatch,
    getState: () => JSON.parse(stateJson),
    getRoot: () => rootNode,
    unmount() {
      if (container.removeEventListener) {
        container.removeEventListener("click", onClick);
        container.removeEventListener("input", onInput);
        container.removeEventListener("change", onChange);
        container.removeEventListener("keydown", onKeyDown);
      }
      if (rootNode.parentNode) {
        rootNode.parentNode.removeChild(rootNode);
      }
    },
  };
}
