import { BUILTIN_RULES, formatRule, parseRules, suspendRole } from "./rules.ts";
import { explain } from "./evaluate.ts";
import { countByPriority, findConflicts, findShadowed, sortForDisplay } from "./audit.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const custom = parseRules(`
# site rules
c1: deny intern read /docs/salaries
c2: allow intern read /docs/salaries priority 100
c3: allow guest read /public/*
`);
const rules = [...BUILTIN_RULES, ...custom, suspendRole("contractor")];

for (const rule of sortForDisplay(rules)) {
  console.log(formatRule(rule));
}
console.log(explain(rules, { role: "intern", action: "read", resource: "/docs/salaries" }));
console.log(explain(rules, { role: "editor", action: "read", resource: "/docs/drafts/plan" }));
console.log(explain(rules, { role: "guest", action: "write", resource: "/docs/handbook" }));
console.log(`conflicts: ${findConflicts(rules).map((pair) => pair.join("/")).join(" ") || "none"}`);
console.log(`shadowed: ${findShadowed(rules).map((s) => `${s.id}<${s.by}`).join(" ") || "none"}`);
console.log(countByPriority(rules).map(([priority, count]) => `${priority}:${count}`).join(" "));
