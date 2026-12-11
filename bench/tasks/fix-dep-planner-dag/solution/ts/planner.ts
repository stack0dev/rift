export interface Pkg {
  name: string;
  deps: string[];
  cost: number;
}

export type PlanResult =
  | { tag: "Plan"; order: string[]; criticalCost: number }
  | { tag: "MissingDep"; pkg: string; dep: string }
  | { tag: "Cycle"; path: string[] };

export type DepsResult =
  | { ok: true; value: string[] }
  | { ok: false; error: string };

function indexPkgs(pkgs: Pkg[]): Map<string, Pkg> {
  const m = new Map<string, Pkg>();
  for (const p of pkgs) m.set(p.name, p);
  return m;
}

function findCycle(startNodes: string[], byName: Map<string, Pkg>): string[] | null {
  const state = new Map<string, number>();
  for (const start of startNodes) {
    if ((state.get(start) ?? 0) !== 0) continue;
    state.set(start, 1);
    const frames: Array<{ node: string; idx: number }> = [{ node: start, idx: 0 }];
    const path: string[] = [start];
    while (frames.length > 0) {
      const top = frames[frames.length - 1];
      const deps = byName.get(top.node)?.deps ?? [];
      if (top.idx < deps.length) {
        const d = deps[top.idx++];
        const st = state.get(d) ?? 0;
        if (st === 1) {
          const pos = path.indexOf(d);
          return pos >= 0 ? [...path.slice(pos), d] : [d, d];
        }
        if (st === 0) {
          state.set(d, 1);
          frames.push({ node: d, idx: 0 });
          path.push(d);
        }
      } else {
        state.set(top.node, 2);
        frames.pop();
        path.pop();
      }
    }
  }
  return null;
}

function heapPush(heap: string[], val: string): void {
  heap.push(val);
  let i = heap.length - 1;
  while (i > 0) {
    const parent = (i - 1) >> 1;
    if (heap[i] < heap[parent]) {
      const tmp = heap[parent];
      heap[parent] = heap[i];
      heap[i] = tmp;
      i = parent;
    } else {
      break;
    }
  }
}

function heapPop(heap: string[]): string {
  const top = heap[0];
  const last = heap.pop()!;
  if (heap.length > 0) {
    heap[0] = last;
    let i = 0;
    const n = heap.length;
    while (true) {
      const l = 2 * i + 1;
      const r = 2 * i + 2;
      let smallest = i;
      if (l < n && heap[l] < heap[smallest]) smallest = l;
      if (r < n && heap[r] < heap[smallest]) smallest = r;
      if (smallest === i) break;
      const tmp = heap[i];
      heap[i] = heap[smallest];
      heap[smallest] = tmp;
      i = smallest;
    }
  }
  return top;
}

export function planBuild(pkgs: Pkg[]): PlanResult {
  const byName = indexPkgs(pkgs);
  let bestMissing: [string, string] | null = null;
  for (const p of pkgs) {
    for (const d of p.deps) {
      if (!byName.has(d)) {
        if (
          !bestMissing ||
          p.name < bestMissing[0] ||
          (p.name === bestMissing[0] && d < bestMissing[1])
        ) {
          bestMissing = [p.name, d];
        }
      }
    }
  }
  if (bestMissing) {
    return { tag: "MissingDep", pkg: bestMissing[0], dep: bestMissing[1] };
  }
  const names = pkgs.map((p) => p.name).sort();
  const cyc = findCycle(names, byName);
  if (cyc) return { tag: "Cycle", path: cyc };

  const indeg = new Map<string, number>();
  const rev = new Map<string, string[]>();
  for (const name of names) {
    indeg.set(name, 0);
    rev.set(name, []);
  }
  for (const name of names) {
    const udeps = Array.from(new Set(byName.get(name)!.deps));
    indeg.set(name, udeps.length);
    for (const d of udeps) rev.get(d)!.push(name);
  }
  const ready: string[] = [];
  for (const name of names) {
    if (indeg.get(name) === 0) heapPush(ready, name);
  }
  const order: string[] = [];
  while (ready.length > 0) {
    const cur = heapPop(ready);
    order.push(cur);
    for (const depOf of rev.get(cur)!) {
      const next = indeg.get(depOf)! - 1;
      indeg.set(depOf, next);
      if (next === 0) heapPush(ready, depOf);
    }
  }
  const dp = new Map<string, number>();
  let criticalCost = 0;
  for (const name of order) {
    const p = byName.get(name)!;
    let maxDep = 0;
    for (const d of p.deps) {
      const dc = dp.get(d) ?? 0;
      if (dc > maxDep) maxDep = dc;
    }
    const total = p.cost + maxDep;
    dp.set(name, total);
    if (total > criticalCost) criticalCost = total;
  }
  return { tag: "Plan", order, criticalCost };
}

export function transitiveDeps(pkgs: Pkg[], target: string): DepsResult {
  const byName = indexPkgs(pkgs);
  if (!byName.has(target)) return { ok: false, error: `unknown package: ${target}` };
  const cyc = findCycle([target], byName);
  if (cyc) return { ok: false, error: `cycle: ${cyc.join("->")}` };
  const visited = new Set<string>();
  const queue = [target];
  let qi = 0;
  while (qi < queue.length) {
    const cur = queue[qi++];
    const p = byName.get(cur);
    if (!p) return { ok: false, error: `missing dependency: ${cur}` };
    for (const d of p.deps) {
      if (!byName.has(d)) return { ok: false, error: `missing dependency: ${d}` };
      if (!visited.has(d)) {
        visited.add(d);
        queue.push(d);
      }
    }
  }
  return { ok: true, value: Array.from(visited).sort() };
}
