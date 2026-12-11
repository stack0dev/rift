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

function criticalFrom(name: string, byName: Map<string, Pkg>): number {
  const p = byName.get(name);
  if (!p) return 0;
  let best = 0;
  for (const d of p.deps) {
    const sub = criticalFrom(d, byName);
    if (sub > best) best = sub;
  }
  return p.cost + best;
}

function collectOrder(name: string, byName: Map<string, Pkg>, out: string[]): void {
  const p = byName.get(name);
  if (!p) return;
  for (const d of p.deps) {
    if (!out.includes(d)) collectOrder(d, byName, out);
  }
  if (!out.includes(name)) out.push(name);
}

export function planBuild(pkgs: Pkg[]): PlanResult {
  const byName = indexPkgs(pkgs);
  for (const p of pkgs) {
    for (const d of p.deps) {
      if (!byName.has(d)) return { tag: "MissingDep", pkg: p.name, dep: d };
    }
  }
  for (const p of pkgs) {
    for (const d of p.deps) {
      const dp = byName.get(d);
      if (dp && dp.deps.includes(p.name)) {
        return { tag: "Cycle", path: [p.name, d, p.name] };
      }
    }
  }
  const order: string[] = [];
  let best = 0;
  for (const p of pkgs) {
    collectOrder(p.name, byName, order);
    const c = criticalFrom(p.name, byName);
    if (c > best) best = c;
  }
  return { tag: "Plan", order, criticalCost: best };
}

function collectDeps(name: string, byName: Map<string, Pkg>, out: string[]): void {
  const p = byName.get(name);
  if (!p) return;
  for (const d of p.deps) {
    out.push(d);
    collectDeps(d, byName, out);
  }
}

export function transitiveDeps(pkgs: Pkg[], target: string): DepsResult {
  const byName = indexPkgs(pkgs);
  if (!byName.has(target)) return { ok: false, error: `unknown package: ${target}` };
  const raw: string[] = [];
  collectDeps(target, byName, raw);
  raw.sort();
  return { ok: true, value: raw };
}
