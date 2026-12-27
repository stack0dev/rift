// Plays the sounds of a world. `sound.rift` makes them in a worker, and `hear.rift` says what is heard in each frame.

const KEPT = "rift-world-sound"; // where the browser keeps the choice of the person
const LOUD = 1.5; // the compressor holds back what gets too loud
const SOFT = 0.06; // seconds in which a level or a side goes to a new one

/** The choice of the last visit. A page can be without storage. */
function wanted() {
  try {
    return localStorage.getItem(KEPT) !== "off";
  } catch {
    return true;
  }
}

function keep(on) {
  try {
    localStorage.setItem(KEPT, on ? "on" : "off");
  } catch {
    // The choice then holds until the page closes.
  }
}

/** The echo with the rate of the page, which a convolver needs. More samples in a second would make it louder. */
function answerOf(buffer, rate) {
  const offline = new OfflineAudioContext(1, Math.ceil(buffer.duration * rate), rate);
  const source = new AudioBufferSourceNode(offline, { buffer });
  source.connect(new GainNode(offline, { gain: buffer.sampleRate / rate })).connect(offline.destination);
  source.start();
  return offline.startRendering();
}

/** A sound that plays again and again, two times at once from different places in it, so that it comes from two sides. */
function looped(audio, buffer, out) {
  return [-1, 1].map((side) => {
    const source = new AudioBufferSourceNode(audio, { buffer, loop: true });
    const level = new GainNode(audio, { gain: 0 });
    const pan = new StereoPannerNode(audio);
    source.connect(level).connect(pan).connect(out);
    source.start(0, side < 0 ? 0 : buffer.duration / 2);
    return { side, level: level.gain, pan: pan.pan };
  });
}

/**
 * `numbers` are the sounds that the world needs. `echo` is the one that is the answer of the land to a click. A browser
 * starts sound only after the person does something, so nothing is made before `wake`.
 */
export function createSound({ numbers, echo }) {
  const buffers = new Map();
  const loops = new Map();
  let on = wanted();
  let playing = false;
  let audio = null;
  let worker = null;
  let out = null;
  let far = null;
  let closed = false;

  function start() {
    audio = new AudioContext({ latencyHint: "interactive" });
    audio.onstatechange = fit;
    out = new GainNode(audio, { gain: 0 });
    out.gain.setTargetAtTime(LOUD, audio.currentTime, 0.8);
    far = new ConvolverNode(audio, { disableNormalization: true });
    far.connect(out);
    out.connect(new DynamicsCompressorNode(audio, { threshold: -9, ratio: 8, attack: 0.004, release: 0.2 })).connect(audio.destination);
    worker = new Worker(new URL("./sound-worker.mjs?v=4044543419", import.meta.url), { type: "module" });
    const fail = (error) => console.error("The page has no sound.", error);
    worker.onmessage = ({ data }) => {
      if (data.error) return fail(data.error);
      const buffer = audio.createBuffer(1, data.samples.length, data.rate);
      buffer.copyToChannel(data.samples, 0);
      if (data.number === echo) answerOf(buffer, audio.sampleRate).then((own) => { far.buffer = own; }, fail);
      else buffers.set(data.number, buffer);
    };
    worker.onerror = (ev) => fail(ev.message);
    worker.postMessage(numbers);
  }

  function fit() {
    if (!audio || closed) return;
    const runs = on && playing;
    if (runs && audio.state !== "running") audio.resume().catch(() => {});
    if (!runs && audio.state === "running") audio.suspend().catch(() => {});
  }

  function play({ loops: levels, events }) {
    if (audio?.state !== "running") return;
    const now = audio.currentTime;
    for (let i = 0; i * 3 < levels.length; i++) {
      const buffer = buffers.get(i);
      if (!buffer) continue;
      if (!loops.has(i)) loops.set(i, looped(audio, buffer, out));
      const [level, side, wide] = levels.slice(i * 3, i * 3 + 3);
      for (const one of loops.get(i)) {
        one.level.setTargetAtTime(level * Math.SQRT1_2, now, SOFT);
        one.pan.setTargetAtTime(Math.max(-1, Math.min(1, side + one.side * wide)), now, SOFT);
      }
    }
    for (let i = 0; i < events.length; i += 5) {
      const [number, level, side, speed, back] = events.slice(i, i + 5);
      const buffer = buffers.get(number);
      if (!buffer) continue;
      const source = new AudioBufferSourceNode(audio, { buffer, playbackRate: speed });
      const pan = new StereoPannerNode(audio, { pan: side });
      source.connect(new GainNode(audio, { gain: level })).connect(pan).connect(out);
      if (back > 0) source.connect(new GainNode(audio, { gain: back })).connect(far);
      source.start();
    }
  }

  return {
    on: () => on,
    /** Call this in each event in which a browser lets sound start: the end of a touch, a click, or a key. */
    wake() {
      if (closed || !on) return;
      if (!audio) start();
      fit();
    },
    turn(next) {
      on = next;
      keep(on);
      if (on) this.wake();
      else fit();
    },
    /** Whether the world runs. A page in the background is silent. */
    run(next) {
      playing = next;
      fit();
    },
    play,
    close() {
      closed = true;
      worker?.terminate();
      audio?.close().catch(() => {});
    },
  };
}
