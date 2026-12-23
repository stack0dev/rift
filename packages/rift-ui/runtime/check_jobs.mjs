// Checks jobs.mjs, and that dom.mjs and expo.mjs run jobs. Runs in Node.js.

import assert from "node:assert/strict";
import { mountRiftUi } from "./dom.mjs";
import { createRiftUiStore } from "./expo.mjs";
import { createJobs } from "./jobs.mjs";

const settled = () => new Promise((resolve) => setTimeout(resolve, 5));

const events = [];
const waiting = new Map();
const signals = new Map();
const jobs = createJobs(
  (id, request, { progress, signal }) => {
    signals.set(id + request, signal);
    if (request === "wait") return new Promise((resolve, reject) => waiting.set(id, { resolve, reject, progress }));
    progress(`${request}...`);
    if (request === "bad") throw new Error("no such page");
    return request;
  },
  (kind, id, text) => events.push([kind, id, text]),
);
const take = () => events.splice(0);

assert.equal(jobs.runCommand({ op: "focus", target: "a" }), false);
assert.equal(jobs.runCommand({ op: "start", id: "a", request: "x" }), true);
assert.deepEqual(take(), [], "a job sends nothing while the app handles the event that started it");
await settled();
assert.deepEqual(take(), [["progress", "a", "x..."], ["done", "a", "x"]]);

jobs.runCommand({ op: "start", id: "a", request: "bad" });
await settled();
assert.deepEqual(take(), [["progress", "a", "bad..."], ["failed", "a", "no such page"]]);

// A stopped job sends nothing, also when it goes on.
jobs.runCommand({ op: "start", id: "a", request: "wait" });
await settled();
const old = waiting.get("a");
old.progress("1");
jobs.runCommand({ op: "stop", id: "a" });
assert.ok(signals.get("await").aborted);
old.progress("2");
old.resolve("late");
await settled();
assert.deepEqual(take(), [["progress", "a", "1"]]);

// A job takes the place of the one with its id.
jobs.runCommand({ op: "start", id: "a", request: "wait" });
await settled();
const replaced = waiting.get("a");
jobs.runCommand({ op: "start", id: "a", request: "y" });
replaced.reject(new Error("aborted"));
await settled();
assert.deepEqual(take(), [["progress", "a", "y..."], ["done", "a", "y"]]);

jobs.runCommand({ op: "start", id: "a", request: "wait" });
jobs.stopAll();
await settled();
assert.deepEqual(take(), [], "a job that was stopped before it started does not start");

// An app that starts the job `load` with a click, and keeps the events that it gets.
function fakeApp() {
  const got = [];
  return {
    got,
    wasm_init: () => JSON.stringify({ state: {}, tree: { t: "empty" } }),
    wasm_step(_state, kind, target, payload) {
      got.push([kind, target, payload]);
      const cmd = kind === "click" ? { op: "batch", commands: [{ op: "start", id: "load", request: target }] } : { op: "noop" };
      return JSON.stringify({ state: {}, patches: [], cmd });
    },
  };
}
const loads = async (_id, request) => `<${request}>`;
const expected = [["click", "go", ""], ["done", "load", "<go>"]];

const node = { childNodes: [], getAttribute: () => null };
const page = fakeApp();
const mounted = mountRiftUi(page, { appendChild() {} }, { document: { createComment: () => ({ ...node }) }, jobs: loads });
mounted.dispatch("click", "go");
await settled();
assert.deepEqual(page.got, expected);

const phone = fakeApp();
createRiftUiStore(phone, { jobs: loads }).dispatch("click", "go");
await settled();
assert.deepEqual(phone.got, expected);

const without = fakeApp();
createRiftUiStore(without).dispatch("click", "go");
await settled();
assert.deepEqual(without.got[1], ["failed", "load", "this page runs no jobs, so `load` cannot start"]);

console.log("jobs-ok");
