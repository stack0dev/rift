// Run from the repository root. Only the build needs Node and the Rift CLI.
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const dir = fileURLToPath(new URL(".", import.meta.url));
const output = "target/rift-ml/preview";
mkdirSync(output, { recursive: true });
const rift = (...args) => execFileSync(process.env.RIFT || "rift", args, { encoding: "utf8" });
const run = entry => rift("run", "--entry", entry, "packages/rift-ml/ml.rift", "packages/rift-ml-examples");
const rows = text => text.trim().split("\n").map(line => {
  const numbers = line.split(",").map(Number);
  if (!numbers.every(Number.isFinite)) throw new Error(line);
  return numbers;
});

const data = rows(run("export_model.main"));
const csv = run("orbit.main");
const scores = rows(csv.slice(csv.indexOf("\n") + 1));
const mean = values => values.reduce((a, b) => a + b, 0) / values.length;
const results = [1, 4, 8, 16, 32].map(horizon => {
  const at = penalty => scores.filter(([, steps, p, h]) =>
    steps === 400 && p === penalty && h === horizon);
  const trained = at(2);
  return [horizon, mean(trained.map(r => r[4])), mean(at(0).map(r => r[4])), mean(trained.map(r => r[5]))];
});
const table = results.map(([h, ...values]) =>
  `<tr><th>${h}</th>${values.map(v => `<td>${v.toFixed(3)}</td>`).join("")}</tr>`
).join("\n");

rift("build", "--wasm", "--js", dir + "infer.rift", "-o", "target/rift-ml/infer.wasm");
const html = readFileSync(dir + "index.html", "utf8")
  .replace("<!-- RESULTS -->", table)
  .replace("/* BINDINGS */", () => readFileSync("target/rift-ml/infer.mjs", "utf8"))
  .replace("/* DATA */", JSON.stringify(data))
  .replace("/* WASM */", readFileSync("target/rift-ml/infer.wasm").toString("base64"));
writeFileSync(output + "/orbit.html", html);
writeFileSync(output + "/results.csv", csv);
console.log(output + "/orbit.html");
