// Runs a game of rift-engine-native in a web page, on WebGPU. The module that
// `rift build --wasm --js --entry play_page` made has the game, and this file has the loop, the
// keyboard, and the controls for a finger.

import { createGpu } from "./gpu.mjs";

// The numbers of the keys on a Mac keyboard, which play.rift uses.
const KEYS = {
  KeyA: 0, KeyS: 1, KeyD: 2, KeyC: 8, KeyW: 13, KeyR: 15, Space: 49,
  ArrowLeft: 123, ArrowRight: 124, ArrowDown: 125, ArrowUp: 126,
};
const STICK = 44; // the distance in points that a thumb moves the stick
const DEAD = 14; // the distance that gives no direction

/**
 * Starts the game on `canvas`. `wasm` can be a promise. `controls` has the elements for a finger: `stick` with the element
 * `thumb` in it, `jump`, `dash`, and `again`, which starts a new game. `status` gets the state of
 * the game as text. `onFail` gets the error that ended the game.
 */
export async function runGame({ canvas, controls, status, instantiate, wasm, gpu, onFail = (e) => console.error(e) }) {
  const doc = canvas.ownerDocument;
  const view = doc.defaultView;
  const host = gpu ?? (await createGpu({ onRestore: () => schedule() }));
  const app = await instantiate(await wasm, { libraries: host.libraries });
  const started = app.start();
  if (!started.ok) throw new Error(started.error);
  let session = started.value;
  let frame = 0;
  let stopped = false;
  let shown = "";
  const stop = new view.AbortController();

  /** An error in the game leaves its memory in an unknown state, so nothing runs after it. */
  function guarded(run) {
    if (stopped) return;
    try {
      run();
    } catch (e) {
      close();
      onFail(e);
    }
  }

  function call(name, ...args) {
    session = app[name](app.$give(session), ...args);
  }

  function schedule() {
    if (!stopped) frame ||= view.requestAnimationFrame((time) => guarded(() => draw(time)));
  }

  function draw(time) {
    frame = 0;
    const scale = view.devicePixelRatio;
    const box = canvas.getBoundingClientRect();
    const [width, height] = [box.width, box.height].map((side) => Math.max(1, Math.round(side * scale)));
    if (canvas.width !== width) canvas.width = width;
    if (canvas.height !== height) canvas.height = height;
    host.target(canvas, scale);
    call("advance", time / 1000);
    const drawn = app.draw(session, width / scale, height / scale);
    if (!drawn.ok) throw new Error(drawn.error);
    const playing = app.playing(session);
    if (controls) controls.again.hidden = playing;
    const text = app.status(session);
    if (status && text !== shown) status.textContent = shown = text;
    if (playing) schedule();
  }

  // --- The keyboard ---

  function key(code, down) {
    call("key", BigInt(code), down);
    schedule();
  }

  function shift(down) {
    call("shift", down);
    schedule();
  }

  function onKey(ev) {
    if (ev.key === "Shift") return shift(ev.type === "keydown");
    const code = KEYS[ev.code];
    if (code === undefined || ev.repeat || (ev.type === "keydown" && (ev.metaKey || ev.ctrlKey || ev.altKey))) return;
    // The space bar and Return press a button that has the focus.
    if (ev.code === "Space" && ev.target.closest?.("button")) return;
    ev.preventDefault();
    key(code, ev.type === "keydown");
  }

  // --- The controls for a finger ---

  function hold(el, press) {
    listen(el, "pointerdown", (ev) => {
      el.setPointerCapture(ev.pointerId);
      press(true);
    });
    for (const type of ["pointerup", "pointercancel"]) listen(el, type, () => press(false));
  }

  let held = new Set();
  function steer(x, y) {
    const next = new Set();
    if (Math.hypot(x, y) > DEAD) {
      // Eight directions: one key, or two at a slant.
      const [across, along] = [Math.abs(x), Math.abs(y)];
      if (across > along * 0.41) next.add(x < 0 ? KEYS.KeyA : KEYS.KeyD);
      if (along > across * 0.41) next.add(y < 0 ? KEYS.KeyW : KEYS.KeyS);
    }
    for (const code of held) if (!next.has(code)) key(code, false);
    for (const code of next) if (!held.has(code)) key(code, true);
    held = next;
    const far = Math.max(1, Math.hypot(x, y) / STICK);
    controls.thumb.style.transform = `translate(${x / far}px, ${y / far}px)`;
  }

  function useStick(stick) {
    let finger = null;
    const move = (ev) => {
      if (ev.pointerId !== finger) return;
      const box = stick.getBoundingClientRect();
      steer(ev.clientX - box.left - box.width / 2, ev.clientY - box.top - box.height / 2);
    };
    listen(stick, "pointerdown", (ev) => {
      if (finger !== null) return;
      finger = ev.pointerId;
      stick.setPointerCapture(finger);
      move(ev);
    });
    listen(stick, "pointermove", move);
    for (const type of ["pointerup", "pointercancel"]) {
      listen(stick, type, (ev) => {
        if (ev.pointerId !== finger) return;
        finger = null;
        steer(0, 0);
      });
    }
  }

  function listen(target, type, run) {
    target.addEventListener(type, (ev) => guarded(() => run(ev)), { signal: stop.signal });
  }

  listen(view, "keydown", onKey);
  listen(view, "keyup", onKey);
  listen(view, "blur", () => {
    held = new Set();
    call("blur");
    shift(false);
  });
  listen(view, "resize", schedule);
  if (controls) {
    useStick(controls.stick);
    hold(controls.jump, (down) => key(KEYS.Space, down));
    hold(controls.dash, shift);
    listen(controls.again, "click", () => {
      key(KEYS.KeyR, true);
      canvas.focus({ preventScroll: true });
    });
  }

  function close() {
    stopped = true;
    stop.abort();
    view.cancelAnimationFrame(frame);
    if (!gpu) host.destroy();
  }

  schedule();
  return { close };
}
