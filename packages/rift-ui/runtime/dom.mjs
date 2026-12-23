// Zero-dependency DOM reconciler for `rift-ui` Wasm apps (`rift build --wasm --js`).
// Works in any browser DOM or lightweight test DOM (`document` passed via options).

import { createJobs } from "./jobs.mjs";

export function createDomNode(doc, vnode) {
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
  if (Object.prototype.hasOwnProperty.call(attrs, "data-role")) {
    applyAttr(el, "data-role", attrs["data-role"]);
  }
  for (const [k, v] of Object.entries(attrs)) {
    if (k !== "data-role") {
      applyAttr(el, k, v);
    }
  }
  const children = vnode.children || [];
  for (const child of children) {
    el.appendChild(createDomNode(doc, child));
  }
  return el;
}

function isDialogTag(el) {
  if (!el) return false;
  return (el.tagName || el.tag || "").toLowerCase() === "dialog";
}

function isModalDialogEl(el) {
  return isDialogTag(el) && Boolean(el.getAttribute && el.getAttribute("data-role") === "modal");
}

function isManagedModalEl(el) {
  return (
    isDialogTag(el) &&
    Boolean(
      el.getAttribute &&
        (el.getAttribute("data-role") === "modal" || el.getAttribute("data-rift-open") !== null)
    )
  );
}

function closeModalDialogsInSubtree(node) {
  if (!node) return;
  if (isManagedModalEl(node) && node.open && typeof node.close === "function") {
    node.close();
  }
  const kids = node.childNodes || [];
  for (let i = 0; i < kids.length; i++) {
    closeModalDialogsInSubtree(kids[i]);
  }
}

function releaseModalOwnership(el) {
  if (!isDialogTag(el) || !el.getAttribute) return;
  const riftOpen = el.getAttribute("data-rift-open");
  if (riftOpen === null) return;
  el.removeAttribute("data-rift-open");
  if (el.open && typeof el.close === "function") {
    el.close();
  }
  if (riftOpen !== "false") {
    el.setAttribute("open", riftOpen);
  }
}

function applyAttr(el, name, value) {
  if (name === "data-role" && value !== "modal" && isDialogTag(el)) {
    releaseModalOwnership(el);
  }
  if (name === "open" && isModalDialogEl(el) && typeof el.showModal === "function") {
    el.setAttribute("data-rift-open", value);
    return;
  }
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
  if (name === "data-role" && isDialogTag(el)) {
    releaseModalOwnership(el);
  }
  if (name === "open" && isManagedModalEl(el) && typeof el.showModal === "function") {
    el.removeAttribute("data-rift-open");
    if (el.open && typeof el.close === "function") {
      el.close();
    }
    el.removeAttribute("open");
    return;
  }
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

export function isInside(root, el) {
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

export function findFocusTarget(node, targetId) {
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

function openAddress(rootNode, address) {
  // Other schemes, such as `javascript`, can run a program.
  if (/^(https?:\/\/|mailto:)/i.test(address)) {
    rootNode.ownerDocument?.defaultView?.open(address, "_blank", "noopener,noreferrer");
  }
}

function eachFeed(node, visit) {
  if (!node || !node.getAttribute) return;
  if (node.getAttribute("data-role") === "feed") visit(node);
  for (const child of node.childNodes || []) eachFeed(child, visit);
}

/** The keys of the feeds that the user scrolled away from their end. */
function feedsAwayFromEnd(rootNode) {
  const away = new Set();
  eachFeed(rootNode, (feed) => {
    if (feed.scrollHeight - feed.scrollTop - feed.clientHeight > 2) away.add(feed.getAttribute("data-key"));
  });
  return away;
}

/** A feed shows its end until the user scrolls up, as in a native window. */
function followEnds(rootNode, away) {
  eachFeed(rootNode, (feed) => {
    if (!away.has(feed.getAttribute("data-key"))) feed.scrollTop = feed.scrollHeight;
  });
}

function runCommand(rootNode, cmd, jobs) {
  if (!cmd || cmd.op === "noop" || jobs.runCommand(cmd)) return;
  if (cmd.op === "focus" && cmd.target) {
    const targetEl = findFocusTarget(rootNode, cmd.target);
    if (targetEl && typeof targetEl.focus === "function") {
      targetEl.focus();
    }
    return;
  }
  if (cmd.op === "copy") {
    rootNode.ownerDocument?.defaultView?.navigator?.clipboard?.writeText(cmd.text ?? "").catch((e) => console.error("copy failed", e));
    return;
  }
  if (cmd.op === "navigate") {
    openAddress(rootNode, cmd.url ?? "");
    return;
  }
  if (cmd.op === "show_end") {
    eachFeed(rootNode, (feed) => {
      if (feed.getAttribute("data-key") === cmd.target) feed.scrollTop = feed.scrollHeight;
    });
    return;
  }
  if (cmd.op === "batch" && Array.isArray(cmd.commands)) {
    for (const sub of cmd.commands) {
      runCommand(rootNode, sub, jobs);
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
        closeModalDialogsInSubtree(cur);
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
          const removed = cur.childNodes[cur.childNodes.length - 1];
          closeModalDialogsInSubtree(removed);
          cur.removeChild(removed);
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
 * Gives a function that opens and closes the modal dialogs of a tree as their attributes say.
 * `close` gets the close action of a dialog that the user dismisses.
 */
export function dialogSync(close) {
  const bound = new WeakSet();
  return function sync(node) {
    if (!node) return;
    if (isModalDialogEl(node)) {
      if (!bound.has(node) && typeof node.addEventListener === "function") {
        bound.add(node);
        node.addEventListener("cancel", (ev) => {
          if (!isModalDialogEl(node)) return;
          const closeAction = node.getAttribute ? node.getAttribute("data-close-action") : "";
          if (closeAction) {
            if (typeof ev.preventDefault === "function") ev.preventDefault();
            close(closeAction);
          }
        });
      }
      if (typeof node.showModal === "function") {
        const wantOpen =
          (node.getAttribute && node.getAttribute("data-rift-open")) !== null &&
          node.getAttribute("data-rift-open") !== "false";
        if (wantOpen && !node.open) {
          node.showModal();
        } else if (!wantOpen && node.open && typeof node.close === "function") {
          node.close();
        }
      }
    }
    const kids = node.childNodes || [];
    for (let i = 0; i < kids.length; i++) {
      sync(kids[i]);
    }
  };
}

/** The tab that an arrow key, Home, or End goes to from the tab `el`, or null. */
export function tabForKey(rootNode, el, key) {
  if (el.getAttribute("role") !== "tab" || typeof el.closest !== "function") return null;
  const list = el.closest('[role="tablist"]');
  if (!list || !isInside(rootNode, list) || typeof list.querySelectorAll !== "function") return null;
  const tabs = Array.from(list.querySelectorAll('[role="tab"]')).filter((t) => {
    if (t.disabled) return false;
    const dAttr = t.getAttribute ? t.getAttribute("disabled") : null;
    return dAttr === null || dAttr === "false";
  });
  const curIdx = tabs.indexOf(el);
  if (curIdx < 0) return null;
  let nextIdx = -1;
  if (key === "ArrowRight") nextIdx = (curIdx + 1) % tabs.length;
  else if (key === "ArrowLeft") nextIdx = (curIdx - 1 + tabs.length) % tabs.length;
  else if (key === "Home") nextIdx = 0;
  else if (key === "End") nextIdx = tabs.length - 1;
  return nextIdx >= 0 && nextIdx !== curIdx ? tabs[nextIdx] : null;
}

/**
 * Mounts a `--wasm --js` `rift-ui` app into `container`, reconciling DOM patches
 * incrementally on every event without re-instantiating the Wasm module. `options.jobs` runs the
 * jobs that the app starts (`run` of jobs.mjs).
 */
export function mountRiftUi(sdk, container, options = {}) {
  const doc = options.document || globalThis.document;
  const initRes = JSON.parse(sdk.wasm_init());
  let stateJson = JSON.stringify(initRes.state);
  let rootNode = createDomNode(doc, initRes.tree);
  const syncDialogs = dialogSync((action) => dispatch("click", action, ""));
  const jobs = createJobs(options.jobs, dispatch);

  container.appendChild(rootNode);
  syncDialogs(rootNode);
  followEnds(rootNode, new Set());

  function dispatch(kind, targetId, payload = "") {
    const res = JSON.parse(sdk.wasm_step(stateJson, kind, targetId, String(payload)));
    stateJson = JSON.stringify(res.state);
    const away = feedsAwayFromEnd(rootNode);
    rootNode = applyDomPatches(doc, rootNode, res.patches || []);
    syncDialogs(rootNode);
    followEnds(rootNode, away);
    runCommand(rootNode, res.cmd, jobs);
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
    if (!el || !isInside(rootNode, el) || !el.getAttribute) return;
    if (el.getAttribute("data-input")) {
      if (ev.key === "Enter" && el.getAttribute("data-sends") !== null) {
        // Enter starts a line in a text area, except in one that sends its text.
        if (el.getAttribute("data-sends") !== "true" || ev.shiftKey || ev.altKey) return;
        if (typeof ev.preventDefault === "function") ev.preventDefault();
      }
      dispatch("keydown", el.getAttribute("data-input"), ev.key || "");
      return;
    }
    const targetTab = tabForKey(rootNode, el, ev.key);
    if (targetTab) {
      if (typeof ev.preventDefault === "function") ev.preventDefault();
      if (typeof targetTab.focus === "function") targetTab.focus();
      const actionId = targetTab.getAttribute ? targetTab.getAttribute("data-action") : "";
      if (actionId) dispatch("click", actionId, "");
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
      jobs.stopAll();
      if (container.removeEventListener) {
        container.removeEventListener("click", onClick);
        container.removeEventListener("input", onInput);
        container.removeEventListener("change", onChange);
        container.removeEventListener("keydown", onKeyDown);
      }
      closeModalDialogsInSubtree(rootNode);
      if (rootNode.parentNode) {
        rootNode.parentNode.removeChild(rootNode);
      }
    },
  };
}
