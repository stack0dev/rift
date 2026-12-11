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
  const stack: string[] = [];
  function dfs(u: string): string[] | null {
    state.set(u, 1);
    stack.push(u);
    const p = byName.get(u);
    if (p) {
      for (const d of p.deps) {
        const st = state.get(d) ?? 0;
        if (st === 1) {
          const idx = stack.indexOf(d);
          return [...stack.slice(idx), d];
        }
        if (st === 0) {
          const cyc = dfs(d);
          if (cyc) return cyc;
        }
      }
    }
    stack.pop();
    state.set(u, 2);
    return null;
  }
  for (const name of startNodes) {
    if ((state.get(name) ?? 0) === 0) {
      const cyc = dfs(name);
      if (cyc) return cyc;
    }
  }
  return null;
}

function insertSorted(arr: string[], val: string): void {
  let lo = 0;
  let hi = arr.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (arr[mid] < val) lo = mid + 1;
    else hi = mid;
  }
  arr.splice(lo, 0, val);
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
    if (indeg.get(name) === 0) ready.push(name);
  }
  const order: string[] = [];
  while (ready.length > 0) {
    const cur = ready.shift()!;
    order.push(cur);
    for (const depOf of rev.get(cur)!) {
      const next = indeg.get(depOf)! - 1;
      indeg.set(depOf, next);
      if (next === 0) insertSorted(ready, depOf);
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
