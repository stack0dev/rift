// Access rules.
//
// A rule allows or denies an action on a resource for a role.
//
//   role      a role name, or "*" for every role
//   action    an action name, or "*" for every action
//   resource  a path such as "/docs/handbook", or a path that ends in "*",
//             which covers every path that starts with what comes before the "*"
//   priority  a whole number; among the rules that match a request, the one
//             with the highest priority decides. A rule written without a
//             priority gets DEFAULT_PRIORITY when it is read.
//
// Rule text, one rule per line:
//
//   <id>: <allow|deny> <role> <action> <resource> [priority <n>]

export type Effect = "allow" | "deny";

export const DEFAULT_PRIORITY = 100;

export interface Rule {
  id: string;
  effect: Effect;
  role: string;
  action: string;
  resource: string;
  priority: number;
}

export class RuleError extends Error {}

function checkRule(rule: Rule): void {
  if (rule.id === "" || rule.role === "" || rule.action === "" || rule.resource === "") {
    throw new RuleError("a rule needs an id, a role, an action and a resource");
  }
  if (rule.effect !== "allow" && rule.effect !== "deny") {
    throw new RuleError(`rule ${rule.id}: effect must be allow or deny`);
  }
  if (!rule.resource.startsWith("/")) {
    throw new RuleError(`rule ${rule.id}: a resource starts with "/"`);
  }
  if (!Number.isInteger(rule.priority)) {
    throw new RuleError(`rule ${rule.id}: priority must be a whole number`);
  }
}

export function parseRule(line: string): Rule {
  const match = /^(\S+): (allow|deny) (\S+) (\S+) (\S+)(?: priority (-?\d+))?$/.exec(line.trim());
  if (match === null) {
    throw new RuleError(`cannot read rule "${line}"`);
  }
  const rule: Rule = {
    id: match[1],
    effect: match[2] === "allow" ? "allow" : "deny",
    role: match[3],
    action: match[4],
    resource: match[5],
    priority: match[6] === undefined ? DEFAULT_PRIORITY : Number(match[6]),
  };
  checkRule(rule);
  return rule;
}

export function parseRules(text: string): Rule[] {
  const rules: Rule[] = [];
  for (const line of text.split("\n")) {
    if (line.trim() === "" || line.trim().startsWith("#")) {
      continue;
    }
    rules.push(parseRule(line));
  }
  return rules;
}

export function formatRule(rule: Rule): string {
  return `${rule.id}: ${rule.effect} ${rule.role} ${rule.action} ${rule.resource} priority ${rule.priority}`;
}

// Reads rules from JSON text: a list of objects with the fields of Rule.
export function loadRulesJson(text: string): Rule[] {
  // The objects come from outside the program, so a priority may be absent
  // whatever the Rule type says.
  const data = JSON.parse(text) as Array<Omit<Rule, "priority"> & { priority?: number }>;
  if (!Array.isArray(data)) {
    throw new RuleError("expected a list of rules");
  }
  const rules: Rule[] = [];
  for (const raw of data) {
    const rule: Rule = { ...raw, priority: raw.priority === undefined ? DEFAULT_PRIORITY : raw.priority };
    checkRule(rule);
    rules.push(rule);
  }
  return rules;
}

// The rules every installation starts with.
export const BUILTIN_RULES: Rule[] = [
  { id: "b-admin", effect: "allow", role: "admin", action: "*", resource: "/*", priority: 1000 },
  { id: "b-read-docs", effect: "allow", role: "*", action: "read", resource: "/docs/*", priority: DEFAULT_PRIORITY },
  { id: "b-edit-docs", effect: "allow", role: "editor", action: "write", resource: "/docs/*", priority: DEFAULT_PRIORITY },
  { id: "b-drafts", effect: "deny", role: "*", action: "read", resource: "/docs/drafts/*", priority: DEFAULT_PRIORITY },
  { id: "b-editor-drafts", effect: "allow", role: "editor", action: "*", resource: "/docs/drafts/*", priority: 200 },
  { id: "b-billing", effect: "allow", role: "finance", action: "*", resource: "/billing/*", priority: DEFAULT_PRIORITY },
  { id: "b-audit-log", effect: "deny", role: "*", action: "write", resource: "/audit/*", priority: 2000 },
  { id: "b-guest", effect: "deny", role: "guest", action: "write", resource: "/*", priority: DEFAULT_PRIORITY },
];

// A rule that denies everything to a role. Used when a role is suspended.
export function suspendRole(role: string): Rule {
  return { id: `suspend-${role}`, effect: "deny", role, action: "*", resource: "/*", priority: 5000 };
}

// A copy of the rule for another role, with a new id.
export function copyForRole(rule: Rule, role: string): Rule {
  return { ...rule, id: `${rule.id}-${role}`, role };
}
