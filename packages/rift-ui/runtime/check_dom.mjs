// Checks how dom.mjs handles feeds, text areas, and links. Runs in Node.js.

import assert from "node:assert/strict";
import { mountRiftUi } from "./dom.mjs";

const opened = [];
const page = {
  defaultView: { open: (...args) => opened.push(args) },
  createElement: (tag) => new Element(tag),
  createTextNode: (text) => ({ textContent: text, childNodes: [] }),
  createComment: () => ({ childNodes: [] }),
};

class Element {
  constructor(tag) {
    Object.assign(this, { tag, attrs: new Map(), childNodes: [], parentNode: null, ownerDocument: page });
    Object.assign(this, { scrollTop: 0, clientHeight: 100 });
  }
  /** Each child is 80 pixels high. */
  get scrollHeight() {
    return Math.max(this.clientHeight, this.childNodes.length * 80);
  }
  setAttribute(name, value) { this.attrs.set(name, String(value)); }
  getAttribute(name) { return this.attrs.get(name) ?? null; }
  removeAttribute(name) { this.attrs.delete(name); }
  appendChild(child) { child.parentNode = this; this.childNodes.push(child); }
}

const element = (tag, key, attrs, children = []) => ({ t: "el", tag, key, attrs, children });
const entry = (key) => element("div", key, { "data-role": "entry" });
const steps = [];
const events = [];
const app = {
  wasm_init: () => JSON.stringify({
    state: {},
    tree: element("div", "root", {}, [
      element("div", "chat", { "data-role": "feed" }, [entry("1"), entry("2")]),
      element("textarea", "draft", { "data-input": "draft", "data-sends": "true" }),
      element("textarea", "note", { "data-input": "note", "data-sends": "false" }),
    ]),
  }),
  wasm_step(_state, kind, target, payload) {
    events.push([kind, target, payload]);
    return JSON.stringify({ state: {}, patches: [], cmd: { op: "noop" }, ...steps.shift() });
  },
};
const listeners = new Map();
const container = new Element("body");
container.addEventListener = (kind, listener) => listeners.set(kind, listener);
const mounted = mountRiftUi(app, container, { document: page });
const [feed, draft, note] = mounted.getRoot().childNodes;

// A feed shows its end until the user scrolls up.
const grow = (key) => {
  steps.push({ patches: [{ op: "patch_child", index: 0, patches: [{ op: "append_child", node: entry(key) }] }] });
  mounted.dispatch("click", "more");
};
assert.equal(feed.scrollTop, 160);
grow("3");
assert.equal(feed.scrollTop, 240);
feed.scrollTop = 20;
grow("4");
assert.equal(feed.scrollTop, 20);
steps.push({ cmd: { op: "show_end", target: "chat" } });
mounted.dispatch("click", "end");
assert.equal(feed.scrollTop, 320);

// Enter sends the text of `draft`, and starts a line in `note` and with Shift.
events.length = 0;
const press = (target, more) => {
  let prevented = false;
  listeners.get("keydown")({ target, key: "Enter", preventDefault: () => (prevented = true), ...more });
  return prevented;
};
assert.equal(press(draft, {}), true);
assert.equal(press(draft, { shiftKey: true }), false);
assert.equal(press(draft, { isComposing: true }), false);
assert.equal(press(note, {}), false);
assert.deepEqual(events, [["keydown", "draft", "Enter"]]);

for (const url of ["https://example.com/a", "javascript:alert(1)", "file:///etc/passwd"]) {
  steps.push({ cmd: { op: "navigate", url } });
  mounted.dispatch("click", "link");
}
assert.deepEqual(opened, [["https://example.com/a", "_blank", "noopener,noreferrer"]]);

console.log("dom-ok");
