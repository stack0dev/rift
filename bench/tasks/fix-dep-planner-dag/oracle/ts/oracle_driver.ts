import { planBuild, transitiveDeps, type Pkg } from "./planner.ts";

function validCycle(pkgs: Pkg[], path: string[]): boolean {
  if (path.length < 2 || path[0] !== path[path.length - 1]) return false;
  const byName = new Map<string, Pkg>();
  for (const p of pkgs) byName.set(p.name, p);
  const seen = new Set<string>();
  for (let i = 0; i < path.length - 1; i++) {
    const u = path[i];
    const v = path[i + 1];
    if (seen.has(u)) return false;
    seen.add(u);
    const p = byName.get(u);
    if (!p || !p.deps.includes(v)) return false;
  }
  return true;
}

function validTopo(pkgs: Pkg[], order: string[]): boolean {
  if (order.length !== pkgs.length) return false;
  const pos = new Map<string, number>();
  for (let i = 0; i < order.length; i++) {
    if (pos.has(order[i])) return false;
    pos.set(order[i], i);
  }
  for (const p of pkgs) {
    const pp = pos.get(p.name);
    if (pp === undefined) return false;
    for (const d of p.deps) {
      const dp = pos.get(d);
      if (dp === undefined || dp >= pp) return false;
    }
  }
  return true;
}

function makeDiamond(layers: number): Pkg[] {
  const pkgs: Pkg[] = [
    { name: "L00_a", deps: [], cost: 1 },
    { name: "L00_b", deps: [], cost: 2 },
  ];
  for (let i = 1; i <= layers; i++) {
    const prevTag = i - 1 < 10 ? `L0${i - 1}` : `L${i - 1}`;
    const curTag = i < 10 ? `L0${i}` : `L${i}`;
    pkgs.push({ name: `${curTag}_a`, deps: [`${prevTag}_a`, `${prevTag}_b`], cost: 3 });
    pkgs.push({ name: `${curTag}_b`, deps: [`${prevTag}_a`, `${prevTag}_b`], cost: 2 });
  }
  return pkgs;
}

function makeLargeDag(n: number): Pkg[] {
  const fmt = (k: number) => (k < 10 ? `n00${k}` : k < 100 ? `n0${k}` : `n${k}`);
  const pkgs: Pkg[] = [];
  for (let i = 0; i < n; i++) {
    const deps: string[] = [];
    if (i >= 1) deps.push(fmt(i - 1));
    if (i >= 3) deps.push(fmt(i - 3));
    if (i >= 7) deps.push(fmt((i * 5) % i));
    pkgs.push({ name: fmt(i), deps, cost: (i % 7) + 1 });
  }
  return pkgs;
}

const rEmpty = planBuild([]);
console.log(rEmpty.tag === "Plan" ? `empty=${rEmpty.order.length}:${rEmpty.criticalCost}` : "empty=BAD");

const diamond: Pkg[] = [
  { name: "top", deps: ["mid_z", "mid_a", "mid_a"], cost: 10 },
  { name: "mid_z", deps: ["base"], cost: 4 },
  { name: "mid_a", deps: ["base"], cost: 7 },
  { name: "base", deps: [], cost: 2 },
  { name: "alone_b", deps: [], cost: 1 },
  { name: "alone_a", deps: [], cost: 1 },
];
const rDia = planBuild(diamond);
console.log(rDia.tag === "Plan" ? `diamond=${rDia.order.join(",")}:${rDia.criticalCost}` : "diamond=BAD");
const tdDia = transitiveDeps(diamond, "top");
console.log(tdDia.ok ? `tdeps_diamond=${tdDia.value.join(",")}` : "tdeps_diamond=ERR");

const preempt: Pkg[] = [
  { name: "z", deps: [], cost: 1 },
  { name: "a", deps: ["b"], cost: 2 },
  { name: "b", deps: [], cost: 3 },
];
const rPreempt = planBuild(preempt);
console.log(rPreempt.tag === "Plan" ? `preempt=${rPreempt.order.join(",")}:${rPreempt.criticalCost}` : "preempt=BAD");

const missing: Pkg[] = [
  { name: "z_pkg", deps: ["a_miss"], cost: 1 },
  { name: "a_pkg", deps: ["z_miss", "b_miss"], cost: 1 },
];
const rMiss = planBuild(missing);
console.log(rMiss.tag === "MissingDep" ? `missing=${rMiss.pkg}:${rMiss.dep}` : "missing=BAD");

const selfLoop: Pkg[] = [
  { name: "ok", deps: [], cost: 1 },
  { name: "loop", deps: ["loop"], cost: 1 },
];
const rSelf = planBuild(selfLoop);
console.log(`self_loop=${rSelf.tag === "Cycle" && validCycle(selfLoop, rSelf.path) ? "OK" : "BAD"}`);

const cyc4: Pkg[] = [
  { name: "entry", deps: ["a"], cost: 1 },
  { name: "a", deps: ["b", "leaf"], cost: 1 },
  { name: "b", deps: ["c"], cost: 1 },
  { name: "c", deps: ["d"], cost: 1 },
  { name: "d", deps: ["a"], cost: 1 },
  { name: "leaf", deps: [], cost: 1 },
];
const rCyc4 = planBuild(cyc4);
console.log(`cyc4=${rCyc4.tag === "Cycle" && validCycle(cyc4, rCyc4.path) ? "OK" : "BAD"}`);
console.log(`tdeps_cyc=${transitiveDeps(cyc4, "entry").ok ? "BAD" : "ERR"}`);
const tdLeaf = transitiveDeps(cyc4, "leaf");
console.log(tdLeaf.ok ? `tdeps_leaf=${tdLeaf.value.length}` : "tdeps_leaf=ERR");

const d30 = makeDiamond(30);
const rD30 = planBuild(d30);
console.log(
  rD30.tag === "Plan"
    ? `d30=${rD30.order.length}:${rD30.order[0]}:${rD30.order[61]}:${rD30.criticalCost}`
    : "d30=BAD"
);
const tdD30 = transitiveDeps(d30, "L30_a");
console.log(
  tdD30.ok
    ? `d30_tdeps=${tdD30.value.length}:${tdD30.value[0]}:${tdD30.value[59]}`
    : "d30_tdeps=ERR"
);

const dag300 = makeLargeDag(300);
const rDag300 = planBuild(dag300);
console.log(
  rDag300.tag === "Plan"
    ? `dag300=${validTopo(dag300, rDag300.order) ? "OK" : "BAD"}:${rDag300.order.length}:${rDag300.order[0]}:${rDag300.order[150]}:${rDag300.order[299]}:${rDag300.criticalCost}`
    : "dag300=BAD"
);
