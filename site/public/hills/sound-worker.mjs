// Makes the sounds of a world beside the page, so that making them does not stop a frame. The page sends the numbers of
// the sounds. The answer to each number is its samples, or an error.

import { instantiate } from "./sound-app.mjs?v=1109970029";

async function make(numbers) {
  const answer = await fetch("sound.wasm?v=1109970029");
  if (!answer.ok) throw new Error("The browser cannot load sound.wasm.");
  const app = await instantiate(await answer.arrayBuffer());
  for (const number of numbers) {
    const samples = new Float32Array(app.sound(BigInt(number)).slice().buffer);
    self.postMessage({ number, samples, rate: app.rate() }, [samples.buffer]);
  }
}

self.onmessage = ({ data }) => {
  make(data).catch((error) => self.postMessage({ error }));
};
