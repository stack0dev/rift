// Replays build-graph commands from standard input, one per line:
//
//   target <name> <minutes>
//   dep <name> <needs>
//   undep <name> <needs>
//   remove <name>
//   users <name>
//   plan <name>
//
// Output, with the number of the input line first:
//
//   <line>: refused <reason>          a command the graph refuses
//   <line>: refused bad_command       a line that is not a command
//   <line>: users <name>: <targets that need it directly, or "none">
//   <line>: plan <name>: <targets in build order> | total <minutes> span <minutes>
//
// `users` and `plan` of a target that is not declared are refused (unknown).
// The rules are at the top of graph.ts.
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { BuildGraph } from "./graph.ts";
import type { Outcome } from "./graph.ts";

function run(input: string): string[] {
  const graph = new BuildGraph();
  const out: string[] = [];
  const lines = input.split("\n");

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (line === "") {
      continue;
    }
    const n = i + 1;
    const words = line.split(/\s+/);
    const [command, a, b] = words;
    let outcome: Outcome | undefined;

    if (command === "target" && words.length === 3 && /^\d+$/.test(b)) {
      outcome = graph.declare(a, Number(b));
    } else if (command === "dep" && words.length === 3) {
      outcome = graph.addDependency(a, b);
    } else if (command === "undep" && words.length === 3) {
      outcome = graph.removeDependency(a, b);
    } else if (command === "remove" && words.length === 2) {
      outcome = graph.remove(a);
    } else if (command === "users" && words.length === 2) {
      const users = graph.neededBy(a);
      if (users === undefined) {
        out.push(`${n}: refused unknown`);
      } else {
        out.push(`${n}: users ${a}: ${users.length === 0 ? "none" : users.join(" ")}`);
      }
    } else if (command === "plan" && words.length === 2) {
      const plan = graph.plan(a);
      if (plan === undefined) {
        out.push(`${n}: refused unknown`);
      } else {
        out.push(`${n}: plan ${a}: ${plan.order.join(" ")} | total ${plan.totalMinutes} span ${plan.spanMinutes}`);
      }
    } else {
      out.push(`${n}: refused bad_command`);
    }

    if (outcome !== undefined && !outcome.ok) {
      out.push(`${n}: refused ${outcome.reason}`);
    }
  }
  return out;
}

console.log(run(readFileSync(0, "utf8")).join("\n"));
