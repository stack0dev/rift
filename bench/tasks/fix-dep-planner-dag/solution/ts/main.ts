import { planBuild } from "./planner.ts";

const pkgs = [
  { name: "app", deps: ["ui", "api"], cost: 5 },
  { name: "ui", deps: ["core"], cost: 3 },
  { name: "api", deps: ["http"], cost: 4 },
  { name: "core", deps: [], cost: 2 },
  { name: "http", deps: [], cost: 1 },
];

const res = planBuild(pkgs);
if (res.tag === "Plan") {
  console.log(`plan=${res.order.join(",")} cost=${res.criticalCost}`);
} else if (res.tag === "MissingDep") {
  console.log(`missing=${res.pkg}->${res.dep}`);
} else {
  console.log(`cycle=${res.path.join("->")}`);
}
