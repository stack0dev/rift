import type { RiftWasmExports } from "@/public/wasm/rift-ml/bank";

export type Point = [number, number];
export type Model = "Trained" | "Untrained" | "Physics";
export type Plan = { travel: Point; prediction: Point };
export const start: Point = [-0.35, -0.2];
export const target: Point = [0.34, 0.36];
export const radius = 0.1;

export function distance([x, y]: Point, [u, v]: Point) {
  return Math.hypot(x - u, y - v);
}

export function missDistance(error: number) {
  // A miss by a fraction of a pixel must still read above the hit threshold.
  const percent = error * 50;
  const digits = Math.abs(error - radius) < .001 ? 3 : 1;
  const label = percent.toFixed(digits);
  return error > radius && Number(label) <= radius * 50 ? ">5%" : label + "%";
}

// Mirror the path at each rail. A table is two units wide.
function reflect(v: number) {
  const phase = v + 1 - 4 * Math.floor((v + 1) / 4);
  return 1 - Math.abs(phase - 2);
}

export function position([x, y]: Point, [dx, dy]: Point, fraction: number): Point {
  return [reflect(x + dx * fraction), reflect(y + dy * fraction)];
}

export function path(origin: Point, travel: Point, fraction: number) {
  const crossings: number[] = [];
  for (const axis of [0, 1]) {
    if (!travel[axis]) continue;
    // Even the longest shot (2.6 units) stays within the second reflected rail.
    for (const rail of [-3, -1, 1, 3]) {
      const f = (rail - origin[axis]) / travel[axis];
      if (f > 0 && f < fraction) crossings.push(f);
    }
  }
  return [origin, ...crossings.sort((a, b) => a - b).map(f => position(origin, travel, f)),
    position(origin, travel, fraction)];
}

export function makePlanner(net: RiftWasmExports, bytes: Uint8Array) {
  // Two sets of three little-endian float32 matrices, 5 → 128 → 64 → 2.
  const a = 5 * 128 * 4;
  const b = a + 128 * 64 * 4;
  const size = b + 64 * 2 * 4;
  if (bytes.length !== size * 2) throw new Error("Invalid model size");
  return (model: Model, origin: Point) => {
    const weights = bytes.subarray(model === "Untrained" ? size : 0);
    const rows = net.forecast(weights.subarray(0, a), weights.subarray(a, b), weights.subarray(b, size), ...origin);
    const stops: Point[] = [];
    for (let i = 0; i < rows.length; i += 4) {
      if (model === "Physics") {
        // The control uses the same shots. Only this control can see the simulator.
        [rows[i + 2], rows[i + 3]] = position(origin, [rows[i], rows[i + 1]], 1);
      }
      stops.push([rows[i + 2], rows[i + 3]]);
    }
    return {
      stops,
      choose(goal: Point): Plan {
        const i = Number(net.closest(rows, ...goal));
        return { travel: [rows[i], rows[i + 1]], prediction: stops[i / 4] };
      },
    };
  };
}
