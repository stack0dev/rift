// Reads book and bank lines from standard input and prints the reconciliation
// report. The input and the rules are described in reconcile.ts, the report in
// report.ts. Empty lines are ignored.
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { Reconciler } from "./reconcile.ts";
import { renderReport } from "./report.ts";

const reconciler = new Reconciler();
for (const line of readFileSync(0, "utf8").split("\n")) {
  if (line.trim() !== "") {
    reconciler.accept(line);
  }
}
console.log(renderReport(reconciler.finish()).join("\n"));
