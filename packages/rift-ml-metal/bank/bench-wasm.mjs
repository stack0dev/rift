// Time the same WebAssembly call as the website. Pass an older bank.wasm
// as an optional argument to compare every returned double on the same data.
import { readFileSync } from "node:fs";
import { performance } from "node:perf_hooks";
import { instantiate } from "../../../site/public/wasm/rift-ml/bank.mjs";

const assets = new URL("../../../site/public/wasm/rift-ml/", import.meta.url);
const weights = readFileSync(new URL("weights.bin", assets));
const files = [new URL("bank.wasm", assets), ...process.argv.slice(2)];
const models = await Promise.all(files.map(async file => ({
  file, net: await instantiate(readFileSync(file)), times: [],
})));

// Same starts as evaluate.rift. Each of eight targets consumes three draws.
let seed = 215197;
function uniform() {
  seed = seed * 48271 % 2147483647;
  return seed / 2147483647 - 0.5;
}
const starts = Array.from({ length: 64 }, () => {
  const point = [uniform(), uniform()];
  for (let draw = 0; draw < 24; draw++) uniform();
  return point;
});

function forecast(net, index, trained) {
  const data = weights.subarray(trained ? 0 : weights.length / 2);
  const a = data.subarray(0, 2560);
  const b = data.subarray(2560, 35328);
  const c = data.subarray(35328, 35840);
  const start = performance.now();
  const rows = net.forecast(a, b, c, ...starts[index]);
  const ms = performance.now() - start;
  if (rows.length !== 1408 * 4 || !rows.every(Number.isFinite)) throw new Error("Invalid predictions");
  return { ms, bytes: Buffer.from(Float64Array.from(rows).buffer) };
}

for (const { net } of models) {
  for (let i = 0; i < 5; i++) forecast(net, i, true);
}
for (const trained of [true, false]) {
  for (const i of starts.keys()) {
    let expected;
    for (const model of i % 2 ? [...models].reverse() : models) {
      const { ms, bytes } = forecast(model.net, i, trained);
      if (expected && !expected.equals(bytes)) throw new Error(`Mismatch at start ${i}, trained=${trained}`);
      expected = bytes;
      if (trained) model.times.push(ms);
    }
  }
}
console.log(`Node ${process.version}. Median of 64 trained forecasts after five warmups.`);
for (const { file, times } of models) {
  times.sort((a, b) => a - b);
  console.log(`${file}  ${((times[31] + times[32]) / 2).toFixed(2)} ms`);
}
