// Decides whether a request is allowed.
//
// 1. A rule matches a request when its role, action and resource all cover the
//    request's.
// 2. Among the matching rules, the one with the highest priority decides.
// 3. When several matching rules share the highest priority, a deny rule decides;
//    among several of the same effect, the one that comes first in the list.
// 4. When no rule matches, the request is denied.

import type { Effect, Rule } from "./rules.ts";

export interface Request {
  role: string;
  action: string;
  resource: string;
}

export interface Decision {
  effect: Effect;
  // The rule that decided, or undefined when no rule matched.
  ruleId: string | undefined;
}

function nameCovers(pattern: string, name: string): boolean {
  return pattern === "*" || pattern === name;
}

export function resourceCovers(pattern: string, resource: string): boolean {
  if (pattern.endsWith("*")) {
    return resource.startsWith(pattern.slice(0, -1));
  }
  return pattern === resource;
}

export function matches(rule: Rule, request: Request): boolean {
  return nameCovers(rule.role, request.role) && nameCovers(rule.action, request.action) &&
    resourceCovers(rule.resource, request.resource);
}

export function evaluate(rules: Rule[], request: Request): Decision {
  let best: Rule | undefined;
  for (const rule of rules) {
    if (!matches(rule, request)) {
      continue;
    }
    if (best === undefined) {
      best = rule;
      continue;
    }
    const priority = rule.priority ?? 0;
    const bestPriority = best.priority ?? 0;
    if (priority > bestPriority || (priority === bestPriority && rule.effect === "deny" && best.effect === "allow")) {
      best = rule;
    }
  }
  if (best === undefined) {
    return { effect: "deny", ruleId: undefined };
  }
  return { effect: best.effect, ruleId: best.id };
}

export function explain(rules: Rule[], request: Request): string {
  const decision = evaluate(rules, request);
  const what = `${request.role} ${request.action} ${request.resource}`;
  if (decision.ruleId === undefined) {
    return `${what}: deny (no rule matches)`;
  }
  const rule = rules.find((candidate) => candidate.id === decision.ruleId);
  const priority = rule?.priority === undefined ? "no priority" : `priority ${rule.priority}`;
  return `${what}: ${decision.effect} (rule ${decision.ruleId}, ${priority})`;
}
