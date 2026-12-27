// Walks in a world in Node, with no GPU. The arguments are the folder that build_web.sh wrote, and the x, the z, and the
// turn of a place with open land before it.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { gunzipSync } from "node:zlib";

const folder = resolve(process.argv[2]);
const open = process.argv.slice(3, 6).map(Number);
assert.ok(open.length === 3 && open.every(Number.isFinite), "the place has three numbers");
const { instantiate } = await import(pathToFileURL(`${folder}/world-app.mjs`));
const file = new Uint8Array(gunzipSync(readFileSync(`${folder}/world.bin.gz`)));
const shaders = Object.fromEntries(
  ["common", "paint", "land", "things", "water", "air", "after"].map((name) => [`${name}.wgsl`, readFileSync(`${folder}/shaders/${name}.wgsl`, "utf8")]),
);

// The library keeps what Rift makes, and checks each command against it.
const things = new Map();
let last = 0;
let frames = [];
let fails = false;
function keep(kind, own = {}) {
  things.set(++last, { kind, ...own });
  return BigInt(last);
}
function get(id, kind) {
  const thing = things.get(Number(id));
  assert.equal(thing?.kind, kind, `thing ${id}`);
  return thing;
}
/** The names of the functions of a shader that a pipeline can start. */
function entry(shader, stage, name) {
  assert.match(shaders[shader], new RegExp(`@${stage}[^{]*fn ${name}\\(`), `${shader} has ${name}`);
}
const COUNTS = { 1: 2, 2: 2, 3: 3, 4: 4, 5: 1, 6: 1, 7: 4, 8: 2, 9: 4 };
const KINDS = { 1: [1, "pass"], 2: [1, "pipeline"], 3: [2, "group"], 8: [1, "buffer"] };
const librift_gpu = {
  gp_buffer(use, bytes, length) {
    assert.equal(BigInt(bytes.length), length);
    assert.ok(["uniform", "storage", "index"].includes(use));
    return keep("buffer", { size: bytes.length });
  },
  gp_write(id, bytes, length) {
    assert.equal(BigInt(bytes.length), length);
    assert.ok(bytes.length <= get(id, "buffer").size, "the buffer has room");
    const numbers = new Float32Array(bytes.slice().buffer);
    assert.ok(numbers.every(Number.isFinite), "every number is finite");
  },
  gp_texture: (text) => keep("texture", JSON.parse(text)),
  gp_texture_write: (id) => void get(id, "texture"),
  gp_sampler: (text) => keep("sampler", JSON.parse(text)),
  gp_layout: (text) => keep("layout", { entries: JSON.parse(text) }),
  gp_group(layout, text) {
    assert.equal(JSON.parse(text).length, get(layout, "layout").entries.length);
    return keep("group");
  },
  gp_pipeline(text) {
    const p = JSON.parse(text);
    for (const l of p.layouts) get(l, "layout");
    for (const stage of ["vertex", "fragment", "compute"]) if (p[stage]) entry(p.shader, stage, p[stage]);
    return keep("pipeline");
  },
  gp_pass: () => keep("pass"),
  gp_free: (id) => assert.ok(things.delete(Number(id)), "a thing is freed once"),
  gp_submit(bytes, length) {
    assert.equal(BigInt(bytes.length), length);
    const c = new Float32Array(bytes.slice().buffer);
    const frame = { passes: 0, corners: 0 };
    let open = false;
    for (let i = 0; i < c.length; i += COUNTS[c[i]]) {
      assert.ok(COUNTS[c[i]], `command ${c[i]}`);
      if (KINDS[c[i]]) get(c[i + KINDS[c[i]][0]], KINDS[c[i]][1]);
      if (c[i] === 1 || c[i] === 6) {
        assert.ok(!open, "a pass ends before the next one");
        open = true;
        frame.passes++;
      } else if (c[i] === 5) open = false;
      else assert.ok(open, "a command is in a pass");
      if (c[i] === 4 || c[i] === 9) frame.corners += c[i + 1] * c[i + 2];
    }
    assert.ok(!open);
    frames.push(frame);
    return !fails;
  },
  gp_error: () => "the device is gone",
};

const app = await instantiate(readFileSync(`${folder}/world.wasm`), { libraries: { librift_gpu } });

// A file that is not whole gives an error.
for (const part of [file.slice(0, 0), file.slice(0, 3), file.slice(0, 200), file.slice(0, file.length - 9), new Uint8Array([255, 255, 255, 255, 1]), new Uint8Array(4)]) {
  assert.deepEqual(app.start(part, true), { ok: false, error: "The file of the world is damaged." });
}

const started = app.start(file, true);
assert.ok(started.ok, started.error);
let s = started.value;
let time = 0;
let heard = []; // what the traveller heard in each frame
const call = (name, ...args) => { s = app[name](app.$give(s), ...args); };
function play(count, wide = 1280n, high = 720n) {
  frames = [];
  heard = [];
  for (let i = 0; i < count; i++) {
    call("advance", (time += 1 / 60));
    heard.push(app.heard(s));
    const drawn = app.draw(app.$give(s), wide, high);
    assert.ok(drawn.ok, drawn.error);
    s = drawn.value;
  }
}

play(2);
// The first frame has three shadows, the world, six steps of the glow down and five up, and the screen. On a phone, no later
// frame draws all three shadows.
assert.equal(frames[0].passes, 16);

// W walks, and Shift runs further in the same time. A small traveller goes slower.
function gone(run) {
  call("go_to", ...open);
  const [x, , z] = app.where_now(s);
  call("steer", 0, 1, run);
  play(120);
  call("steer", 0, 0, false);
  const [u, , v] = app.where_now(s);
  return Math.hypot(u - x, v - z);
}
const [walked, ran] = [gone(false), gone(true)];
assert.ok(walked > 2.2 && walked < 3.6, `two seconds of walking go ${walked} m`);
assert.ok(ran > 6 && ran < 9, `two seconds of running go ${ran} m`);
const most = Math.max(...frames.map((f) => f.corners));
const mean = frames.reduce((sum, f) => sum + f.corners, 0) / frames.length;
assert.ok(frames.slice(1).every((f) => f.passes === 14 || f.passes === 15));
assert.ok(frames.filter((f) => f.passes === 15).length <= 64, "the shadows are kept");
assert.ok(mean > 2e5 && mean < 2.5e6 && most < 4e6, `a frame for a phone has ${Math.round(mean / 1000)} thousand corners, and the largest one ${Math.round(most / 1000)} thousand`);

// Each step is heard once. A run has more steps than a walk, and every level can be played.
const { instantiate: sounds } = await import(pathToFileURL(`${folder}/sound-app.mjs`));
const maker = await sounds(readFileSync(`${folder}/sound.wasm`));
const [loops, steps] = [Number(maker.loops()), maker.steps().map(Number)];
function footfalls(run) {
  gone(run);
  let count = 0;
  for (const { loops: levels, events } of heard) {
    assert.equal(levels.length, loops * 3);
    assert.equal(events.length % 5, 0);
    for (let i = 0; i < levels.length; i += 3) assert.ok(levels[i] >= 0 && levels[i] <= 1 && Math.abs(levels[i + 1]) <= 1, `a level and a side: ${levels}`);
    for (let i = 0; i < events.length; i += 5) {
      const [number, level, side, speed] = events.slice(i, i + 5);
      assert.ok(level > 0 && level <= 1 && Math.abs(side) <= 1 && speed > 0.8 && speed < 1.4, `an event: ${events}`);
      if (steps.includes(number)) count++;
    }
  }
  return count;
}
const [walks, runs] = [footfalls(false), footfalls(true)];
assert.ok(walks >= 3 && walks <= 6 && runs > walks && runs <= 11, `two seconds have ${walks} steps of a walk and ${runs} of a run`);

// The sounds are whole: finite, not too loud, and with no jump where a sound begins again.
const recorded = new Uint8Array(readFileSync(`${folder}/steps.bin`));
assert.equal(recorded.length, steps.length * Number(maker.step_long()), "steps.bin has every step");
const needs = app.sounds(s).map(Number);
assert.ok(steps.every((number) => needs.includes(number)), "every ground has its steps");
assert.ok(needs.includes(Number(app.echo())));
assert.equal(new Set(needs).size, needs.length);
for (const number of needs) {
  const samples = new Float32Array(maker.sound(BigInt(number), recorded).slice().buffer);
  assert.ok(samples.length > maker.rate() * 0.3, `sound ${number} is long enough`);
  let [top, jump] = [0, 0];
  samples.forEach((v, i) => {
    top = Math.max(top, Math.abs(v));
    if (i > 0) jump = Math.max(jump, Math.abs(v - samples[i - 1]));
  });
  assert.ok(samples.every(Number.isFinite) && top > 0.01 && top <= 0.951, `sound ${number} goes up to ${top}`);
  const seam = Math.abs(samples[0] - samples.at(-1));
  assert.ok(number < loops ? seam <= jump : seam < 0.01, `sound ${number} ends ${seam} from its start`);
}

// Another size makes new pictures and frees the old ones.
play(1, 640n, 360n);
const many = things.size;
for (let i = 0; i < 6; i++) play(1, 640n + BigInt(i), 360n);
assert.equal(things.size, many);

// A long walk keeps its memory.
call("steer", 0.3, 1, true);
play(300);
const memory = app.memory.buffer.byteLength;
play(600);
assert.equal(app.memory.buffer.byteLength, memory);

fails = true;
assert.deepEqual(app.draw(app.$give(s), 1280n, 720n), { ok: false, error: "the device is gone" });
console.log(`The world passed: ${walked.toFixed(1)} m walked and ${ran.toFixed(1)} m run in two seconds, ${Math.round(mean / 3000)} thousand triangles in a frame, and ${Math.round(most / 3000)} thousand in the largest one.`);
