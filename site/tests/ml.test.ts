import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { distance, makePlanner, missDistance, path, position, radius, start, target, type Point } from "../lib/bank";
import results from "../lib/bank-results.json";
import { instantiate } from "../public/wasm/rift-ml/bank.mjs";

const asset = (file: string) => readFileSync(new URL("../public/wasm/rift-ml/" + file, import.meta.url));

test("the downloaded CPU example matches the package sources", () => {
  for (const [file, pkg] of [["fit.rift", "rift-ml-examples"], ["ml.rift", "rift-ml"]]) {
    expect(asset(file)).toEqual(readFileSync(new URL("../../packages/" + pkg + "/" + file, import.meta.url)));
  }
});

test("rounding preserves the distinction between a hit and a near miss", () => {
  expect(missDistance(.1)).toBe("5.000%");
  expect(missDistance(.10001357)).toBe("5.001%");
  expect(missDistance(.10000001)).toBe(">5%");
  expect(missDistance(.046)).toBe("2.3%");
});

test("the ball reflects at the rails and stops at the end of the path", () => {
  expect(path([0, 0], [2, -1], .25)).toEqual([[0, 0], [.5, -.25]]);
  expect(path([0, 0], [2, -1], 1)).toEqual([[0, 0], [1, -.5], [0, -1]]);
  expect(position([-.5, 0], [-2.5, 0], 1)).toEqual([1, 0]);
});

test("the published WebAssembly model reproduces the native test set", async () => {
  const net = await instantiate(asset("bank.wasm"));
  const planner = makePlanner(net, asset("weights.bin"));
  expect(() => makePlanner(net, new Uint8Array())).toThrow("Invalid model size");

  // Use the same held-out trials and draw order as evaluate.rift.
  let seed = 215197;
  function uniform() {
    seed = seed * 48271 % 2147483647;
    return 2 * seed / 2147483647 - 1;
  }
  const point = (): Point => [uniform() / 2, uniform() / 2];
  const misses: number[][] = [];
  const initialHits: number[] = [];
  let physics = 0;
  let random = 0;
  for (let i = 0; i < 64; i++) {
    const origin = point();
    const trained = planner("Trained", origin);
    const initial = planner("Untrained", origin);
    const exact = planner("Physics", origin);
    expect(trained.stops.length).toBe(1408);
    for (let j = 0; j < 8; j++) {
      const goal = point();
      const sample = Math.floor((uniform() + 1) * 704);
      const hit = (shots: typeof trained) => distance(position(origin, shots.choose(goal).travel, 1), goal) <= radius;
      if (!hit(trained)) misses.push([8 * i + j, ...origin, ...goal]);
      if (hit(initial)) initialHits.push(8 * i + j);
      if (hit(exact)) physics++;
      if (distance(exact.stops[sample], goal) <= radius) random++;
    }
  }
  expect({ misses, initialHits, physics, random, trained: 512 - misses.length, untrained: initialHits.length }).toEqual(results);
  for (const model of ["Trained", "Untrained", "Physics"] as const) {
    const shot = planner(model, start).choose(target);
    expect(distance(position(start, shot.travel, 1), target) <= radius).toBe(model !== "Untrained");
  }
}, 30000);
