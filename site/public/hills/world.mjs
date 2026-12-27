// Runs a world in a web page, on WebGPU. The module that `rift build --wasm --js --entry world` made has the walker and
// the renderer. This file has the loop, the keyboard, the mouse, and the controls for a finger.

import { createHost } from "./host.mjs?v=1109970029";
import { createSound } from "./sound.mjs?v=1109970029";

const BUILD = "1109970029"; // build_web.sh writes a number here that changes with the files
const SHADERS = ["common", "paint", "land", "things", "water", "air", "after"];
const KEYS = {
  KeyW: [0, 1], ArrowUp: [0, 1], KeyS: [0, -1], ArrowDown: [0, -1],
  KeyA: [-1, 0], ArrowLeft: [-1, 0], KeyD: [1, 0], ArrowRight: [1, 0],
};
const SLOW = 18; // milliseconds: with frames that take longer, the page draws fewer pixels
const LEAST = 0.6; // the smallest part of the asked scale
const STICK = 48; // the distance in points that a thumb moves the stick

async function loaded(name, read) {
  const answer = await fetch(`${name}?v=${BUILD}`);
  if (!answer.ok) throw new Error(`The browser cannot load ${name}.`);
  return read(answer);
}

/** The file of the world, which is packed. */
function unpacked(answer) {
  return new Response(answer.body.pipeThrough(new DecompressionStream("gzip"))).arrayBuffer();
}

/**
 * Starts the world on `canvas`. `stick` has the element `thumb` in it. `small` is for a phone. `scale` is how many pixels
 * are drawn for each point of the page, and slow frames make it smaller. With `measure`, `spent()` has the time of each pass on the GPU, and `timeWithout()` can be used. `onFail` gets the error that ended it.
 * `onSound` gets whether the sound is on, each time a key or `turnSound` changes it.
 */
export async function runWorld({ canvas, stick, thumb, instantiate, small, scale, measure, onFail, onSound }) {
  const doc = canvas.ownerDocument;
  const view = doc.defaultView;
  const [wasm, file, ...texts] = await Promise.all([
    loaded("world.wasm", (r) => r.arrayBuffer()),
    loaded("world.bin.gz", unpacked),
    ...SHADERS.map((name) => loaded(`shaders/${name}.wgsl`, (r) => r.text())),
  ]);
  const shaders = Object.fromEntries(SHADERS.map((name, i) => [`${name}.wgsl`, texts[i]]));
  let host = null;
  let sound = null;
  let frame = 0;
  let stopped = false;
  let running = false;
  let broken = null; // the error that ended the world
  const stop = new view.AbortController();
  const times = [];
  let frames = 0;
  let work = 0;
  let part = 1; // the part of `scale` that is in use
  let fits = true; // whether slow frames change `part`

  function close() {
    stopped = true;
    stop.abort();
    view.cancelAnimationFrame(frame);
    host?.destroy();
    sound?.close();
  }

  /** An error leaves the memory of the module in an unknown state, so nothing runs after it. */
  function fail(error) {
    if (stopped) return;
    broken = error;
    close();
    if (running) onFail(error);
  }

  /** Does a part of the start. An error in it, or on the GPU while it runs, closes the world and goes to the caller. */
  async function starting(run) {
    try {
      const value = await run();
      if (broken) throw broken;
      return value;
    } catch (e) {
      close();
      throw broken ?? e;
    }
  }

  host = await createHost({ canvas, shaders, measure, onError: fail });
  const app = await starting(() => instantiate(wasm, { libraries: host.libraries }));
  let session = await starting(() => {
    const started = app.start(new Uint8Array(file), small);
    if (!started.ok) throw new Error(started.error);
    return started.value;
  });
  sound = createSound({ numbers: app.sounds(session).map(Number), echo: Number(app.echo()) });

  function guarded(run) {
    if (stopped) return;
    try {
      run();
    } catch (e) {
      fail(e);
    }
  }

  function call(name, ...args) {
    session = app[name](app.$give(session), ...args);
  }

  /** Draws fewer pixels when the last 60 frames were slow. The first frames after a start do not count. */
  function fitToSpeed(time) {
    if (!fits || times.length < 90 || part <= LEAST) return;
    if ((time - times.at(-60)) / 60 <= SLOW) return;
    part = Math.max(LEAST, part * 0.85);
    times.length = 0;
  }

  function draw(time) {
    const begun = performance.now();
    fitToSpeed(time);
    const box = canvas.getBoundingClientRect();
    const [wide, high] = [box.width, box.height].map((side) => Math.max(1, Math.round(side * scale * part)));
    if (canvas.width !== wide) canvas.width = wide;
    if (canvas.height !== high) canvas.height = high;
    call("advance", time / 1000);
    sound.play(app.heard(session));
    const drawn = app.draw(app.$give(session), BigInt(wide), BigInt(high));
    if (!drawn.ok) throw new Error(drawn.error);
    session = drawn.value;
    work += (performance.now() - begun - work) * 0.05;
    times.push(time);
    frames++;
    if (times.length > 121) times.shift();
    frame = view.requestAnimationFrame((next) => guarded(() => draw(next)));
  }

  function play() {
    if (stopped) return;
    frame ||= view.requestAnimationFrame((time) => guarded(() => draw(time)));
    sound.run(!doc.hidden);
  }

  function pause() {
    view.cancelAnimationFrame(frame);
    frame = 0;
    times.length = 0;
    sound.run(false);
  }

  function listen(target, type, run) {
    target.addEventListener(type, (ev) => guarded(() => run(ev)), { signal: stop.signal, passive: false });
  }

  // --- Walking ---

  const held = new Set();
  let run = false;
  let pushed = [0, 0, false];
  function steer() {
    let [right, ahead] = [0, 0];
    for (const code of held) {
      right += KEYS[code][0];
      ahead += KEYS[code][1];
    }
    call("steer", Math.sign(right) + pushed[0], Math.sign(ahead) + pushed[1], run || pushed[2]);
  }
  function onKey(ev) {
    const down = ev.type === "keydown";
    if (ev.key === "Shift") run = down;
    else if (KEYS[ev.code] && !(down && (ev.metaKey || ev.ctrlKey || ev.altKey))) {
      ev.preventDefault();
      if (down) held.add(ev.code);
      else held.delete(ev.code);
    } else return;
    steer();
  }
  listen(view, "keydown", onKey);
  listen(view, "keyup", onKey);
  listen(view, "blur", () => {
    held.clear();
    run = false;
    pushed = [0, 0, false];
    steer();
  });

  // --- The camera ---

  let finger = null;
  listen(canvas, "pointerdown", (ev) => {
    if (finger) return;
    finger = { id: ev.pointerId, x: ev.clientX, y: ev.clientY };
    canvas.setPointerCapture(ev.pointerId);
    canvas.focus({ preventScroll: true });
  });
  listen(canvas, "pointermove", (ev) => {
    if (ev.pointerId !== finger?.id) return;
    call("turn", (ev.clientX - finger.x) * 0.0052, (ev.clientY - finger.y) * 0.0038);
    finger = { id: ev.pointerId, x: ev.clientX, y: ev.clientY };
  });
  for (const type of ["pointerup", "pointercancel"]) {
    listen(canvas, type, (ev) => {
      if (ev.pointerId === finger?.id) finger = null;
    });
  }
  listen(canvas, "wheel", (ev) => {
    ev.preventDefault();
    call("nearer", Math.exp(Math.max(-60, Math.min(60, ev.deltaY)) * 0.003));
  });

  // --- The stick ---

  let hold = null;
  function push(x, y) {
    const far = Math.hypot(x, y);
    const much = Math.min(1, far / STICK);
    // At the edge of the stick the traveller runs.
    pushed = far < 6 ? [0, 0, false] : [(x / far) * much, (-y / far) * much, far > STICK * 1.15];
    const fit = Math.max(1, far / STICK);
    thumb.style.transform = `translate(${x / fit}px, ${y / fit}px)`;
    steer();
  }
  const move = (ev) => {
    if (ev.pointerId !== hold) return;
    const box = stick.getBoundingClientRect();
    push(ev.clientX - box.left - box.width / 2, ev.clientY - box.top - box.height / 2);
  };
  listen(stick, "pointerdown", (ev) => {
    if (hold !== null) return;
    hold = ev.pointerId;
    stick.setPointerCapture(hold);
    move(ev);
  });
  listen(stick, "pointermove", move);
  for (const type of ["pointerup", "pointercancel"]) {
    listen(stick, type, (ev) => {
      if (ev.pointerId !== hold) return;
      hold = null;
      push(0, 0);
    });
  }

  // --- The sound ---

  function turnSound() {
    sound.turn(!sound.on());
    onSound(sound.on());
  }
  listen(view, "keydown", (ev) => {
    if (ev.code === "KeyM" && !ev.repeat && !ev.metaKey && !ev.ctrlKey && !ev.altKey) turnSound();
  });
  for (const type of ["pointerup", "click", "keydown"]) listen(view, type, () => sound.wake());

  // A page in the background gets few frames, which say nothing about the speed.
  listen(doc, "visibilitychange", () => {
    times.length = 0;
    sound.run(frame !== 0 && !doc.hidden);
  });

  await starting(host.finished);
  running = true;
  onSound(sound.on());
  play();
  return {
    close,
    play,
    pause,
    /** The mean number of frames in a second, over the last 120 frames. */
    rate: () => (times.length < 2 ? 0 : ((times.length - 1) * 1000) / (times.at(-1) - times[0])),
    /** How many frames there were since the start. */
    frames: () => frames,
    /** The mean number of milliseconds that Rift and the browser need to prepare a frame. */
    work: () => work,
    goTo: (x, z, yaw) => guarded(() => call("go_to", x, z, yaw)),
    turn: (right, down) => guarded(() => call("turn", right, down)),
    turnSound,
    nearer: (by) => guarded(() => call("nearer", by)),
    where: () => app.where_now(session),
    /** The number of pixels that are drawn, across and down. */
    size: () => [canvas.width, canvas.height],
    /** Draws this part of the asked scale from now on, however slow the frames are. */
    drawAt(wanted) {
      part = wanted;
      fits = false;
    },
    spent: host.spent,
    timeWithout: host.timeWithout,
    finished: host.finished,
  };
}
