import { BUILTIN_RULES, DEFAULT_PRIORITY, copyForRole, formatRule, loadRulesJson, parseRule, parseRules, suspendRole } from "./rules.ts";
import type { Rule } from "./rules.ts";
import { evaluate, explain, matches, resourceCovers } from "./evaluate.ts";
import type { Request } from "./evaluate.ts";
import { countByPriority, findConflicts, findShadowed, sortForDisplay } from "./audit.ts";

function req(role: string, action: string, resource: string): Request {
  return { role, action, resource };
}

function audit(name: string, rules: Rule[]): void {
  console.log(`-- ${name}`);
  for (const rule of sortForDisplay(rules)) {
    console.log(`  ${formatRule(rule)}`);
  }
  console.log(`  conflicts: ${findConflicts(rules).map((pair) => pair.join("/")).join(" ") || "none"}`);
  console.log(`  shadowed: ${findShadowed(rules).map((s) => `${s.id}<${s.by}`).join(" ") || "none"}`);
  console.log(`  counts: ${countByPriority(rules).map(([priority, count]) => `${priority}:${count}`).join(" ") || "none"}`);
  console.log(`  priorities are numbers: ${rules.every((rule) => typeof rule.priority === "number")}`);
}

console.log(`default ${DEFAULT_PRIORITY}`);

console.log("== reading");
for (const line of ["r1: allow admin write /docs/*", "r2: deny * * /* priority 7", "r3: allow a b /c priority -5",
  "r4: allow a b /c priority 0", "  r5: deny guest read /x  "]) {
  const rule = parseRule(line);
  console.log(`${formatRule(rule)} | priority ${rule.priority}`);
}
for (const line of ["r1 allow admin write /docs/*", "r1: permit admin write /docs/*", "r1: allow admin write docs",
  "r1: allow admin write /docs priority", "r1: allow admin write /docs priority high", "r1: allow admin write /docs priority 1.5"]) {
  try {
    parseRule(line);
    console.log(`"${line}": accepted`);
  } catch {
    console.log(`"${line}": refused`);
  }
}
const roundTrip = parseRules("a: allow x y /z\nb: deny x y /z priority 100\nc: allow x y /z priority 3");
console.log(roundTrip.map(formatRule).map(parseRule).map(formatRule).join(" | "));

console.log("== json");
const fromJson = loadRulesJson(JSON.stringify([
  { id: "j1", effect: "allow", role: "dev", action: "deploy", resource: "/apps/*" },
  { id: "j2", effect: "deny", role: "dev", action: "deploy", resource: "/apps/prod", priority: 100 },
  { id: "j3", effect: "deny", role: "dev", action: "deploy", resource: "/apps/legacy", priority: 99 },
  { id: "j4", effect: "allow", role: "dev", action: "deploy", resource: "/apps/tools", priority: 0 },
  { id: "j5", effect: "deny", role: "*", action: "delete", resource: "/apps/*" },
  { id: "j6", effect: "allow", role: "ops", action: "delete", resource: "/apps/*", priority: 101 },
]));
audit("json rules", fromJson);
for (const request of [req("dev", "deploy", "/apps/prod"), req("dev", "deploy", "/apps/legacy"), req("dev", "deploy", "/apps/tools"),
  req("dev", "deploy", "/apps/web"), req("ops", "delete", "/apps/web"), req("dev", "delete", "/apps/web"), req("ops", "deploy", "/apps/web")]) {
  console.log(explain(fromJson, request));
}
for (const text of ['{"id":"x"}', '[{"id":"x","effect":"allow","role":"a","action":"b","resource":"/c","priority":"high"}]',
  '[{"id":"x","effect":"allow","role":"a","action":"b","resource":"/c","priority":1.5}]',
  '[{"id":"x","effect":"maybe","role":"a","action":"b","resource":"/c"}]']) {
  try {
    loadRulesJson(text);
    console.log("json accepted");
  } catch {
    console.log("json refused");
  }
}

console.log("== built-in");
audit("built-in", BUILTIN_RULES);
const suspended = suspendRole("contractor");
const copied = [copyForRole(BUILTIN_RULES[1], "partner"), copyForRole(BUILTIN_RULES[4], "partner"), copyForRole(parseRule("z: deny a b /c"), "q")];
console.log(formatRule(suspended));
console.log(copied.map(formatRule).join(" | "));

console.log("== site rules");
const custom = parseRules(`
# site rules
c1: deny intern read /docs/salaries
c2: allow intern read /docs/salaries priority 100
c3: allow guest read /public/*
c4: allow guest write /public/inbox priority 100
c5: deny * read /docs/secret priority 99
c6: allow intern read /docs/secret priority 98
c7: deny finance read /billing/archive/* priority 100
c8: allow finance read /billing/archive/2024 priority 101
`);
const all = [...BUILTIN_RULES, ...custom, suspended];
audit("all", all);
const requests = [
  req("intern", "read", "/docs/salaries"), req("editor", "read", "/docs/drafts/plan"), req("guest", "write", "/docs/handbook"),
  req("guest", "write", "/public/inbox"), req("guest", "read", "/public/logo"), req("intern", "read", "/docs/secret"),
  req("intern", "read", "/docs/drafts/x"), req("admin", "write", "/audit/2024"), req("admin", "read", "/audit/2024"),
  req("finance", "read", "/billing/archive/2023"), req("finance", "read", "/billing/archive/2024"), req("finance", "pay", "/billing/run"),
  req("contractor", "read", "/docs/handbook"), req("nobody", "dance", "/floor"), req("editor", "write", "/docs/drafts/x"),
  req("editor", "write", "/docs/handbook"), req("intern", "write", "/docs/handbook"), req("guest", "read", "/docs/handbook"),
];
for (const request of requests) {
  const decision = evaluate(all, request);
  console.log(`${explain(all, request)} | ${decision.effect} ${decision.ruleId ?? "-"}`);
}

console.log("== explicit priorities only");
const explicit = parseRules(`
e1: allow * read /a/* priority 10
e2: deny * read /a/b priority 10
e3: allow dev read /a/b priority 11
e4: deny dev * /a/* priority 0
e5: allow dev write /a/b priority -1
e6: deny ops read /a/b priority 10
e7: allow ops read /a/b priority 10
e8: allow * * /* priority -100
`);
audit("explicit", explicit);
for (const request of [req("x", "read", "/a/b"), req("dev", "read", "/a/b"), req("dev", "write", "/a/b"), req("dev", "write", "/a/c"),
  req("ops", "read", "/a/b"), req("ops", "sing", "/z"), req("x", "read", "/a/c")]) {
  console.log(explain(explicit, request));
}
console.log(matches(explicit[0], req("x", "read", "/a/")), matches(explicit[0], req("x", "read", "/a")),
  resourceCovers("/a/*", "/a/b/c"), resourceCovers("/a", "/a/"));
