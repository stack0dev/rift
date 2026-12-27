// Makes the sounds of a world beside the page, so that making them does not stop a frame. The page sends the numbers of
// the sounds. The answer to each number is its samples, or an error.

import { instantiate } from "./sound-app.mjs?v=2382499564";

async function load(name) {
  const answer = await fetch(`${name}?v=2382499564`);
  if (!answer.ok) throw new Error(`The browser cannot load ${name}.`);
  return new Uint8Array(await answer.arrayBuffer());
}

async function make(numbers) {
  const [program, steps] = await Promise.all([load("sound.wasm"), load("steps.bin")]);
  const app = await instantiate(program);
  for (const number of numbers) {
    const samples = new Float32Array(app.sound(BigInt(number), steps).slice().buffer);
    self.postMessage({ number, samples, rate: app.rate() }, [samples.buffer]);
  }
}

self.onmessage = ({ data }) => {
  make(data).catch((error) => self.postMessage({ error }));
};
