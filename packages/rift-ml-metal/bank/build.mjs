// Train on the Mac, then bundle weights and the Rift predictor for offline use.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = fileURLToPath(new URL(".", import.meta.url));
const out = resolve("target/rift-ml");
const rift = (...args) => execFileSync(process.env.RIFT || "rift", args, {
  encoding: "utf8",
  env: { ...process.env, DYLD_LIBRARY_PATH: out }
});
mkdirSync(out + "/preview", { recursive: true });
execFileSync("sh", [here + "../build.sh"], { stdio: "inherit" });
const rows = rift("run", "--entry", "evaluate.export_weights",
  "packages/rift-ml/ml.rift", "packages/rift-ml-metal").trim().split("\n").map(line => JSON.parse(line));
const [scores, misses, initialHits, ...weights] = rows;
function validWeights(encoded, i) {
  if (typeof encoded !== "string") return false;
  const bytes = Buffer.from(encoded, "base64");
  if (bytes.length !== 4 * [640, 8192, 128][i % 3]) return false;
  for (let at = 0; at < bytes.length; at += 4) {
    if (!Number.isFinite(bytes.readFloatLE(at))) return false;
  }
  return true;
}
if (rows.length !== 9 || !weights.every(validWeights) ||
    misses.length !== 512 - scores[0] || initialHits.length !== scores[1]) {
  throw new Error("Unexpected training output");
}
console.log("Hits in 512 trials (trained, untrained, random, oracle)", scores);
rift("build", "--wasm", "--js", here + "bank.rift", "-o", out + "/bank.wasm");
const html = readFileSync(here + "index.html", "utf8")
  .replace("/* BINDINGS */", () => readFileSync(out + "/bank.mjs", "utf8"))
  .replace("/* WEIGHTS */", JSON.stringify(weights))
  .replace("/* WASM */", readFileSync(out + "/bank.wasm").toString("base64"))
  .replace(/<!-- SCORE (\d) -->/g, (_, i) => scores[i]);
writeFileSync(out + "/preview/bank.html", html);
console.log(out + "/preview/bank.html");

if (process.argv.includes("--site")) {
  const dest = resolve("site/public/wasm/rift-ml");
  mkdirSync(dest, { recursive: true });
  for (const file of ["bank.wasm", "bank.mjs", "bank.d.ts"]) {
    copyFileSync(out + "/" + file, dest + "/" + file);
  }
  writeFileSync(dest + "/weights.bin", Buffer.concat(weights.map(w => Buffer.from(w, "base64"))));
  const [trained, untrained, random, physics] = scores;
  writeFileSync("site/lib/bank-results.json", JSON.stringify({
    trained, untrained, random, physics, misses, initialHits
  }, null, 2) + "\n");
  copyFileSync("packages/rift-ml/ml.rift", dest + "/ml.rift");
  copyFileSync("packages/rift-ml-examples/fit.rift", dest + "/fit.rift");
}
