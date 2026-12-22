// Plays the web build in Node, with no GPU. The argument is the folder that build_web.sh wrote.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const folder = resolve(process.argv[2]);
const { instantiate } = await import(pathToFileURL(`${folder}/game.mjs`));

let meshes = 0;
let solids = 0;
let quads = 0;
let fails = false;
const librift_native = {
  rn_mesh(points, length) {
    assert.equal(BigInt(points.length), length);
    assert.equal(points.length % 36, 0);
    return BigInt(++meshes);
  },
  rn_scene(scene, sceneLength, bytes, length) {
    assert.equal(sceneLength, 224n);
    assert.equal(BigInt(bytes.length), length);
    solids = bytes.length / 80;
    return !fails;
  },
  rn_submit(bytes, length) {
    assert.equal(BigInt(bytes.length), length);
    quads = bytes.length / 80;
    return true;
  },
  rn_error: () => "the device is gone",
};
const app = await instantiate(readFileSync(`${folder}/game.wasm`), { libraries: { librift_native } });
const ok = (r) => {
  if (!r.ok) throw new Error(r.error);
  return r.value;
};
let s = ok(app.start());
assert.equal(meshes, 4);
let time = 0;
const call = (name, ...args) => { s = app[name](app.$give(s), ...args); };
const play = (count) => {
  for (let i = 0; i < count; i++) {
    call("advance", (time += 1 / 60));
    ok(app.draw(s, 1120, 630));
  }
};

play(2);
assert.ok(solids > 10 && quads > 10);
assert.equal(app.status(s), "Playing. Score 0. Gems 0 of 3.");
const without = quads;
call("key", 8n, true);
play(1);
assert.ok(quads > without + 100, "C shows the colliders");
call("key", 8n, true);

// A frame that fails leaves the game as it was.
fails = true;
assert.deepEqual(app.draw(s, 1120, 630), { ok: false, error: "the device is gone" });
fails = false;

// W runs to the first gem, and D then goes off the side of the deck.
call("key", 13n, true);
play(60);
assert.equal(app.status(s), "Playing. Score 100. Gems 1 of 3.");
call("key", 13n, false);
call("key", 2n, true);
call("shift", true);
for (let i = 0; i < 600 && app.playing(s); i++) play(1);
assert.equal(app.playing(s), false);
assert.match(app.status(s), /^Game over\. Score 100\. Gems 1 of 3\.$/);
call("blur");
call("shift", false);
call("key", 15n, true);
assert.equal(app.playing(s), true);

// A long game keeps its memory.
play(600);
const before = app.memory.buffer.byteLength;
const start = performance.now();
play(3000);
const each = (performance.now() - start) / 3000;
assert.equal(app.memory.buffer.byteLength, before);
console.log(`ok: the game in Node: ${(before / 1048576).toFixed(1)} MB of memory, ${each.toFixed(2)} ms for a step and a frame`);
