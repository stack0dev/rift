// Runs a rift-ui app in a web page. The elements of the page show the view of the app, and
// WebGPU draws the content of each surface on a canvas.
//
// `page.rift` has the functions of the app that this file calls, and packages/rift-sheet has an
// app that uses both.

import { applyDomPatches, createDomNode, dialogSync, findFocusTarget, isInside, tabForKey } from "./dom.mjs";
import { createGpu } from "./gpu.mjs";
import { createJobs } from "./jobs.mjs";

const SAVE_AFTER = 600; // milliseconds after the last change
const DOUBLE_CLICK = 500; // milliseconds
const HOLD = 350; // milliseconds until a finger selects in place of scrolling
const SLOP = 6; // points that a finger or a second click can move
const LINE = 40; // points of a wheel step that is given in lines

const NAMED_KEYS = new Set([
  "Enter", "Tab", "Backspace", "Delete", "Escape", "Home", "End", "PageUp", "PageDown",
  "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown",
]);
// The other keys with Command that a surface gets. The browser keeps the rest, such as Command+r.
const SURFACE_KEYS = new Set(["a", "c", "x", "z", "Shift+z"]);

/**
 * Starts an app in `container`.
 *
 * - `instantiate`: from the module that `rift build --wasm --js` made, and `wasm`: its bytes.
 * - `font`: the bytes of a TrueType font, which the page and the canvas use.
 * - `gpu`: for tests, in place of the one of `createGpu`.
 * - `store`: `load()` and `save(text)`, or nothing for an app that keeps nothing.
 * - `jobs`: runs the jobs that the app starts (`run` of jobs.mjs).
 * - `onFail`: gets the error that stopped the app. The text that was saved last stays.
 */
export async function runApp({ container, instantiate, wasm, font, gpu, store, jobs: runJob, onFail = (e) => console.error(e) }) {
  const doc = container.ownerDocument;
  const view = doc.defaultView;
  const mac = /Mac|iPhone|iPad/.test(view.navigator.platform);
  const darkMedia = view.matchMedia("(prefers-color-scheme: dark)");
  const host = gpu ?? (await createGpu({ onRestore: () => guarded(restart) }));
  const app = await instantiate(wasm, { libraries: host.libraries });

  const face = new view.FontFace("Rift UI", font, { weight: "100 900" });
  doc.fonts.add(await face.load());
  container.style.fontFamily = '"Rift UI", system-ui, sans-serif';
  container.dataset.theme = darkMedia.matches ? "dark" : "light";

  let page = okOf(app.start(font, (await store?.load()) ?? null, view.innerWidth > 640, darkMedia.matches, view.devicePixelRatio));
  let root = createDomNode(doc, JSON.parse(app.elements(page)));
  const shortcuts = app.shortcuts();
  const surfaces = new Map(); // element -> { id, canvas, typing, width, height }
  const stop = new view.AbortController();
  let stopped = false;
  let frame = 0;
  let saved = app.revision(page);
  let saveTimer = 0;
  let touched = false; // whether the last pointer was a finger

  function okOf(result) {
    if (!result.ok) throw new Error(result.error);
    return result.value;
  }

  /** An error in the app leaves its memory in an unknown state, so nothing runs after it. */
  function guarded(run) {
    if (stopped) return;
    try {
      run();
    } catch (e) {
      close();
      onFail(e);
    }
  }

  // --- Events of the app ---

  /** Calls a function of the app that gives the next state of the page. */
  function call(name, ...args) {
    page = app[name](app.$give(page), ...args);
    follow();
  }

  /** Does what the last call replied. */
  function follow() {
    const text = app.reply(page);
    if (text === "") return;
    const reply = JSON.parse(text);
    if (reply.cursor) {
      for (const s of surfaces.values()) s.canvas.style.cursor = reply.cursor;
      return;
    }
    root = applyDomPatches(doc, root, reply.patches);
    syncDialogs(root);
    if (reply.patches.length > 0) syncSurfaces();
    runCommand(reply.cmd);
    saveSoon();
    schedule();
  }

  const send = (tag, ...values) => call("event", values.length === 1 ? { tag, value: values[0] } : { tag, values });
  const syncDialogs = dialogSync((action) => guarded(() => send("Click", action)));

  const jobs = createJobs(runJob, (kind, id, text) => guarded(() => {
    if (kind === "progress") send("Progress", id, text);
    else send("Done", id, kind === "done" ? { ok: true, value: text } : { ok: false, error: text });
  }));

  function runCommand(cmd) {
    if (jobs.runCommand(cmd)) return;
    if (cmd.op === "focus") {
      const found = findFocusTarget(root, cmd.target);
      if (found) focusOn(surfaces.get(found)?.typing ?? found);
    } else if (cmd.op === "copy") {
      copy(cmd.text);
    } else if (cmd.op === "batch") {
      cmd.commands.forEach(runCommand);
    }
  }

  function focusOn(el) {
    // The keyboard of a phone opens for a cell, and not for each cell that is selected.
    if (el.dataset.role === "typing") el.inputMode = touched ? "none" : "text";
    if (doc.activeElement === el) return;
    el.focus({ preventScroll: true });
    if (el.type === "text") el.setSelectionRange(el.value.length, el.value.length);
  }

  // A copy event takes the text itself. After a key or a button the clipboard gets it.
  let clipboard = null;
  function copy(text) {
    if (clipboard) clipboard.setData("text/plain", text);
    else view.navigator.clipboard.writeText(text).catch((e) => console.error("The text is not on the clipboard.", e));
  }

  // --- Surfaces ---

  const sizes = new view.ResizeObserver(() => guarded(measure));

  function syncSurfaces() {
    for (const el of surfaces.keys()) {
      if (!root.contains(el)) {
        sizes.unobserve(el);
        surfaces.delete(el);
      }
    }
    for (const el of root.querySelectorAll('[data-role="surface"]')) {
      if (surfaces.has(el)) continue;
      const canvas = el.querySelector("canvas");
      surfaces.set(el, { id: el.dataset.action, canvas, typing: el.querySelector('[data-role="typing"]'), width: 0, height: 0 });
      sizes.observe(el);
    }
  }

  /** Gives the app each surface that has a new size, and draws it before the page shows. */
  function measure() {
    for (const [el, s] of surfaces) {
      const width = Math.floor(el.clientWidth);
      const height = Math.floor(el.clientHeight);
      if (width < 1 || height < 1 || (width === s.width && height === s.height)) continue;
      s.width = width;
      s.height = height;
      fitCanvas(s);
      call("resized", s.id, BigInt(width), BigInt(height));
    }
    draw();
  }

  function fitCanvas(s) {
    const scale = view.devicePixelRatio;
    s.canvas.width = Math.round(s.width * scale);
    s.canvas.height = Math.round(s.height * scale);
    s.canvas.style.width = `${s.canvas.width / scale}px`;
    s.canvas.style.height = `${s.canvas.height / scale}px`;
  }

  function schedule() {
    if (frame === 0) frame = view.requestAnimationFrame((now) => guarded(() => onFrame(now)));
  }

  function onFrame(now) {
    frame = 0;
    flushMove();
    if (glide) glideOn(now);
    flushScroll();
    draw();
  }

  function draw() {
    view.cancelAnimationFrame(frame);
    frame = 0;
    for (const s of surfaces.values()) {
      if (s.width === 0) continue;
      host.target(s.canvas, view.devicePixelRatio);
      // A drawing that fails leaves the page as it is, so this call does not give it away.
      replace(app.draw(page, s.id));
      if (doc.activeElement === s.typing) placeTyping(s);
    }
    if (glide) schedule();
  }

  function replace(result) {
    const next = okOf(result);
    app.$release(page);
    page = next;
  }

  function restart() {
    replace(app.restart(page));
    draw();
  }

  /** Puts the input below the text that the user types, where an input method shows its window. */
  function placeTyping(s) {
    const [x, y, w, h] = app.typing_place(page, s.id).map(Number);
    Object.assign(s.typing.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` });
  }

  function look() {
    container.dataset.theme = darkMedia.matches ? "dark" : "light";
    call("look", darkMedia.matches, view.devicePixelRatio);
    for (const s of surfaces.values()) fitCanvas(s);
    draw();
  }

  function watchScale() {
    const media = view.matchMedia(`(resolution: ${view.devicePixelRatio}dppx)`);
    media.addEventListener("change", () => guarded(() => {
      watchScale();
      look();
    }), { once: true, signal: stop.signal });
  }

  // --- The pointer ---

  let press = null; // the pointer that is down: { s, id, touch, selects, x, y, timer, moves }
  let lastClick = { time: 0, x: 0, y: 0, clicks: 0 };
  let move = null;
  let scroll = { s: null, x: 0, y: 0 };
  let glide = null; // the scroll that goes on after a finger: { s, vx, vy, time }

  function surfaceOf(target) {
    return target.tagName === "CANVAS" ? surfaces.get(target.parentNode) : undefined;
  }

  function spotOf(s, ev, clicks) {
    const box = s.canvas.getBoundingClientRect();
    return {
      x: BigInt(Math.floor(ev.clientX - box.left)),
      y: BigInt(Math.floor(ev.clientY - box.top)),
      clicks: BigInt(clicks),
      shift: ev.shiftKey,
      command: mac ? ev.metaKey : ev.ctrlKey,
    };
  }

  function clicksOf(ev) {
    const near = Math.hypot(ev.clientX - lastClick.x, ev.clientY - lastClick.y) <= SLOP;
    const clicks = near && ev.timeStamp - lastClick.time <= DOUBLE_CLICK ? lastClick.clicks + 1 : 1;
    lastClick = { time: ev.timeStamp, x: ev.clientX, y: ev.clientY, clicks };
    return clicks;
  }

  const point = (s, phase, ev, clicks) => call("pointer", s.id, { tag: phase }, spotOf(s, ev, clicks));

  function flushMove() {
    if (!move) return;
    const { s, ev } = move;
    move = null;
    if (surfaces.has(s.canvas.parentNode)) point(s, "Move", ev, press?.clicks ?? 1);
  }

  function select(ev, clicks) {
    press.selects = true;
    press.clicks = clicks;
    focusOn(press.s.typing);
    point(press.s, "Down", ev, press.clicks);
  }

  function onPointerDown(ev) {
    touched = ev.pointerType === "touch";
    glide = null;
    const s = surfaceOf(ev.target);
    if (!s || ev.button !== 0 || press) return;
    s.canvas.setPointerCapture(ev.pointerId);
    press = { s, id: ev.pointerId, selects: false, clicks: 1, x: ev.clientX, y: ev.clientY, moves: [], scrolls: false, timer: 0 };
    if (!touched) return select(ev, clicksOf(ev));
    press.timer = view.setTimeout(() => guarded(() => select(ev, 1)), HOLD);
  }

  function onPointerMove(ev) {
    if (press && ev.pointerId !== press.id) return;
    if (press && !press.selects) return pan(ev);
    const s = press?.s ?? surfaceOf(ev.target);
    if (!s) return;
    move = { s, ev };
    schedule();
  }

  function pan(ev) {
    if (!press.scrolls && Math.hypot(ev.clientX - press.x, ev.clientY - press.y) < SLOP) return;
    view.clearTimeout(press.timer);
    press.scrolls = true;
    addScroll(press.s, press.x - ev.clientX, press.y - ev.clientY);
    press.x = ev.clientX;
    press.y = ev.clientY;
    press.moves = [...press.moves.filter((m) => ev.timeStamp - m.time < 80), { time: ev.timeStamp, x: ev.clientX, y: ev.clientY }];
  }

  function onPointerUp(ev) {
    if (!press || ev.pointerId !== press.id) return;
    const { s, selects, scrolls, clicks, moves, timer } = press;
    view.clearTimeout(timer);
    flushMove();
    if (selects) {
      press = null;
      point(s, "Up", ev, clicks);
    } else if (scrolls) {
      press = null;
      const first = moves[0];
      const time = ev.timeStamp - first.time;
      if (time > 0 && ev.timeStamp - moves.at(-1).time < 50) {
        glide = { s, vx: (first.x - ev.clientX) / time, vy: (first.y - ev.clientY) / time, time: view.performance.now() };
        schedule();
      }
    } else {
      // A tap.
      select(ev, clicksOf(ev));
      press = null;
      point(s, "Up", ev, 1);
    }
  }

  function onPointerCancel(ev) {
    if (!press || ev.pointerId !== press.id) return;
    const { s, selects, clicks, timer } = press;
    view.clearTimeout(timer);
    press = null;
    if (selects) point(s, "Up", ev, clicks);
  }

  function onPointerOut(ev) {
    const s = surfaceOf(ev.target);
    if (!s || press) return;
    move = null;
    point(s, "Leave", ev, 1);
  }

  /** Slows down by the same part each millisecond, as a scroll view of iOS does. */
  function glideOn(now) {
    const time = Math.max(0, now - glide.time);
    addScroll(glide.s, glide.vx * time, glide.vy * time);
    const rest = 0.998 ** time;
    glide = { ...glide, vx: glide.vx * rest, vy: glide.vy * rest, time: Math.max(now, glide.time) };
    if (Math.hypot(glide.vx, glide.vy) < 0.02) glide = null;
  }

  function onWheel(ev) {
    const s = surfaceOf(ev.target);
    // The browser zooms the page with Control.
    if (!s || ev.ctrlKey) return;
    ev.preventDefault();
    glide = null;
    const unit = ev.deltaMode === 1 ? LINE : ev.deltaMode === 2 ? s.height : 1;
    const sideways = ev.shiftKey && ev.deltaX === 0;
    addScroll(s, (sideways ? ev.deltaY : ev.deltaX) * unit, (sideways ? 0 : ev.deltaY) * unit);
  }

  function addScroll(s, dx, dy) {
    if (scroll.s !== s) scroll = { s, x: 0, y: 0 };
    scroll.x += dx;
    scroll.y += dy;
    schedule();
  }

  /** The app scrolls by whole points. The rest is for the next frame. */
  function flushScroll() {
    const x = Math.trunc(scroll.x);
    const y = Math.trunc(scroll.y);
    if ((x === 0 && y === 0) || !surfaces.has(scroll.s.canvas.parentNode)) return;
    scroll.x -= x;
    scroll.y -= y;
    call("scroll", scroll.s.id, BigInt(x), BigInt(y));
  }

  // --- The keyboard ---

  const typingOf = (el) => (el?.dataset?.role === "typing" ? surfaces.get(el.parentNode) : undefined);

  /** The name of a key, such as `Command+Shift+z`. Control counts as Command except on a Mac. */
  function nameOf(ev) {
    const command = mac ? ev.metaKey : ev.ctrlKey;
    const control = mac ? ev.ctrlKey : ev.metaKey;
    const key = ev.key.length === 1 ? ev.key.toLowerCase() : ev.key;
    return `${command ? "Command+" : ""}${control ? "Control+" : ""}${ev.altKey ? "Option+" : ""}${ev.shiftKey ? "Shift+" : ""}${key}`;
  }

  /** Whether the app gets a key that was pressed in a text input. */
  function inputGives(el, key) {
    const plain = key.replace("Shift+", "");
    if (plain === "Enter" || key === "Escape") return true;
    if (plain === "Tab") return el.dataset.variant !== undefined;
    return el.dataset.arrows === "true" && plain.startsWith("Arrow");
  }

  function onKeyDown(ev) {
    if (ev.isComposing || ev.keyCode === 229 || !isInside(root, ev.target)) return;
    const name = nameOf(ev);
    const modal = ev.target.closest("dialog");
    const action = modal ? undefined : shortcuts.get(name);
    const surface = typingOf(ev.target);
    let run = null;
    if (action !== undefined) {
      run = () => send("Click", action);
    } else if (surface) {
      const key = !mac && name === "Command+y" ? "Command+Shift+z" : name;
      const known = NAMED_KEYS.has(ev.key) ? !ev.altKey : key.startsWith("Command+") && SURFACE_KEYS.has(key.slice(8));
      if (known) run = () => send("KeyDown", surface.id, key);
    } else if (ev.target.dataset.input !== undefined) {
      if (inputGives(ev.target, name)) run = () => send("KeyDown", ev.target.dataset.input, name);
    } else {
      const tab = tabForKey(root, ev.target, ev.key);
      if (tab) {
        run = () => {
          tab.focus();
          send("Click", tab.dataset.action);
        };
      }
    }
    if (!run) return;
    // Escape closes a dialog through its own event.
    if (modal && ev.key === "Escape") return;
    ev.preventDefault();
    run();
  }

  function typed(s, text) {
    s.typing.value = "";
    if (text !== "") send("Input", s.id, text);
  }

  function onInput(ev) {
    const el = ev.target;
    const s = typingOf(el);
    if (s) {
      if (!ev.isComposing) typed(s, el.value);
      return;
    }
    const id = el.dataset.input;
    if (id === undefined) return;
    send("Input", id, el.value);
    // The app can keep another text than the one that was typed.
    const kept = el.getAttribute("value") ?? "";
    if (!ev.isComposing && el.isConnected && el.dataset.input === id && el.value !== kept) el.value = kept;
  }

  function onComposition(ev) {
    const s = typingOf(ev.target);
    if (!s) return;
    s.typing.toggleAttribute("data-composing", ev.type === "compositionstart");
    if (ev.type === "compositionend") typed(s, s.typing.value);
  }

  function onPaste(ev) {
    const s = typingOf(ev.target);
    if (!s) return;
    ev.preventDefault();
    send("Paste", s.id, ev.clipboardData.getData("text/plain"));
  }

  /** Copy and Cut from a menu of the browser. */
  function onCopy(ev) {
    const s = typingOf(ev.target);
    if (!s) return;
    ev.preventDefault();
    clipboard = ev.clipboardData;
    try {
      send("KeyDown", s.id, ev.type === "cut" ? "Command+x" : "Command+c");
    } finally {
      clipboard = null;
    }
  }

  // --- Controls ---

  function onClick(ev) {
    const el = ev.target.closest("[data-action]");
    if (el && isInside(root, el) && !el.disabled && el.dataset.role !== "surface") send("Click", el.dataset.action);
  }

  function onChange(ev) {
    if (ev.target.dataset.toggle !== undefined) send("Toggle", ev.target.dataset.toggle, ev.target.checked);
  }

  /** A press on an empty part of the page leaves the focus where it is. */
  function onMouseDown(ev) {
    if (!ev.target.closest("input, button")) ev.preventDefault();
  }

  // --- Saving ---

  function saveSoon() {
    if (!store || app.revision(page) === saved) return;
    view.clearTimeout(saveTimer);
    saveTimer = view.setTimeout(() => guarded(save), SAVE_AFTER);
  }

  function save() {
    view.clearTimeout(saveTimer);
    if (!store || app.revision(page) === saved) return;
    const revision = app.revision(page);
    const before = saved;
    saved = revision;
    store.save(app.text(page)).catch((e) => {
      // The next change saves again.
      if (saved === revision) saved = before;
      console.error("The change is not saved.", e);
    });
  }

  function close() {
    if (stopped) return;
    stopped = true;
    stop.abort();
    jobs.stopAll();
    sizes.disconnect();
    view.cancelAnimationFrame(frame);
    view.clearTimeout(saveTimer);
    if (press) view.clearTimeout(press.timer);
  }

  function on(target, type, run, options) {
    target.addEventListener(type, (ev) => guarded(() => run(ev)), { ...options, signal: stop.signal });
  }

  container.replaceChildren(root);
  syncDialogs(root);
  syncSurfaces();
  guarded(follow);
  on(container, "pointerdown", onPointerDown);
  on(container, "pointermove", onPointerMove);
  on(container, "pointerup", onPointerUp);
  on(container, "pointercancel", onPointerCancel);
  on(container, "pointerout", onPointerOut);
  on(container, "mousedown", onMouseDown);
  on(container, "wheel", onWheel, { passive: false });
  on(container, "keydown", onKeyDown);
  on(container, "input", onInput);
  on(container, "change", onChange);
  on(container, "compositionstart", onComposition);
  on(container, "compositionend", onComposition);
  on(container, "paste", onPaste);
  on(container, "copy", onCopy);
  on(container, "cut", onCopy);
  on(container, "click", onClick);
  on(container, "contextmenu", (ev) => surfaceOf(ev.target) && ev.preventDefault());
  on(darkMedia, "change", look);
  on(doc, "visibilitychange", () => doc.visibilityState === "hidden" && save());
  on(view, "pagehide", save);
  watchScale();
  guarded(measure);
  return {
    /** The text that the app keeps. */
    text: () => app.text(page),
    save,
    close() {
      guarded(save);
      close();
      app.$release(page);
      container.replaceChildren();
      if (!gpu) host.destroy();
    },
  };
}

/** Keeps one text in the database `name` of the browser. */
export function browserStore(name) {
  const opened = new Promise((resolve, reject) => {
    const request = indexedDB.open(name, 1);
    request.onupgradeneeded = () => request.result.createObjectStore("texts");
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  async function ask(mode, run) {
    const transaction = (await opened).transaction("texts", mode);
    const request = run(transaction.objectStore("texts"));
    return new Promise((resolve, reject) => {
      transaction.oncomplete = () => resolve(request.result);
      transaction.onerror = transaction.onabort = () => reject(transaction.error);
    });
  }
  return {
    load: () => ask("readonly", (texts) => texts.get("app")),
    save: (text) => ask("readwrite", (texts) => texts.put(text, "app")),
  };
}
