// Uses the functions of the web build as page.mjs does, in Node with no GPU. The argument is the
// folder that build_web.sh wrote.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const folder = resolve(process.argv[2]);
const { instantiate } = await import(pathToFileURL(`${folder}/sheets.mjs`));
const font = new Uint8Array(readFileSync(`${folder}/geist.ttf`));

let frame = null;
let fails = false;
const librift_native = {
  rn_submit(quads, length) {
    assert.equal(BigInt(quads.length), length);
    frame = quads.slice();
    return !fails;
  },
  rn_atlas_reset: () => true,
  rn_atlas_write(alpha, length, x, y, w, h) {
    assert.equal(length, w * h);
    assert.equal(BigInt(alpha.length), length);
    return true;
  },
  rn_error: () => "the device is gone",
};
const app = await instantiate(readFileSync(`${folder}/sheets.wasm`), { libraries: { librift_native } });

function ok(result) {
  assert.ok(result.ok, result.error);
  return result.value;
}

let page = ok(app.start(font, null, true, false, 2));
const call = (name, ...args) => {
  page = app[name](app.$give(page), ...args);
  return app.reply(page);
};
const send = (tag, ...values) => call("event", values.length === 1 ? { tag, value: values[0] } : { tag, values });
const draw = () => {
  const next = ok(app.draw(page, "grid"));
  app.$release(page);
  page = next;
};
const spot = (x, y) => ({ x, y, clicks: 1n, shift: false, command: false });

// The page gets elements, a canvas, and no cells.
const elements = app.elements(page);
assert.match(elements, /"canvas"/);
assert.doesNotMatch(elements, /gridcell/);

// A size, a click on H12, a number, and a formula that reads it.
assert.equal(JSON.parse(call("resized", "grid", 1080n, 700n)).cmd.target, "grid");
call("pointer", "grid", { tag: "Down" }, spot(850n, 345n));
call("pointer", "grid", { tag: "Up" }, spot(850n, 345n));
const typed = JSON.parse(send("Input", "grid", "2"));
assert.equal(typed.cmd.target, "cell");
assert.match(JSON.stringify(typed.patches), /"data-input":"cell"/);
send("Input", "cell", "21");
send("KeyDown", "cell", "Enter");
send("Input", "grid", "=H12*2");
send("KeyDown", "cell", "Enter");
send("KeyDown", "grid", "ArrowUp");
assert.equal(JSON.parse(send("KeyDown", "grid", "Command+c")).cmd.op, "copy");

// The pointer is over the edge of a column, and then over a cell.
assert.deepEqual(JSON.parse(call("pointer", "grid", { tag: "Move" }, spot(223n, 10n))), { cursor: "col-resize" });
assert.deepEqual(JSON.parse(call("pointer", "grid", { tag: "Move" }, spot(100n, 100n))), { cursor: "default" });

// A drawing that fails leaves the page as it was.
draw();
const drawn = Buffer.from(frame);
fails = true;
assert.deepEqual(app.draw(page, "grid"), { ok: false, error: "the device is gone" });
fails = false;
draw();
assert.ok(drawn.equals(frame));

// The text starts the same sheets again, and a text that is not of the app is an error.
const saved = app.text(page);
assert.match(saved, /=H12\*2/);
const again = ok(app.start(font, saved, false, true, 1));
assert.equal(app.text(again), saved);
app.$release(again);
assert.equal(app.start(font, "{", true, false, 1).ok, false);

// A long session keeps its memory.
const work = (count) => {
  for (let i = 0; i < count; i++) {
    call("scroll", "grid", 0n, i % 200 < 100 ? 37n : -37n);
    call("pointer", "grid", { tag: "Move" }, spot(BigInt(i % 900), 200n));
    draw();
  }
};
work(400);
const before = app.memory.buffer.byteLength;
const start = performance.now();
work(1200);
const time = (performance.now() - start) / 1200;
assert.equal(app.memory.buffer.byteLength, before);
console.log(`ok: the page in Node: ${(before / 1048576).toFixed(1)} MB of memory, ${time.toFixed(1)} ms for a scroll, a move, and a frame`);
