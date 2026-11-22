// Checks on a rule list, for the people who maintain it.

import { resourceCovers } from "./evaluate.ts";
import type { Rule } from "./rules.ts";

// The rules in the order shown to administrators: highest priority first, rules
// without a priority last, and by id inside one priority.
export function sortForDisplay(rules: Rule[]): Rule[] {
  return [...rules].sort((a, b) => {
    const pa = a.priority ?? Number.NEGATIVE_INFINITY;
    const pb = b.priority ?? Number.NEGATIVE_INFINITY;
    if (pa !== pb) {
      return pb - pa;
    }
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });
}

// Pairs of rules that name the same role, action and resource with the same
// priority but different effects. Each pair is listed once, in list order.
export function findConflicts(rules: Rule[]): Array<[string, string]> {
  const conflicts: Array<[string, string]> = [];
  for (let i = 0; i < rules.length; i++) {
    for (let j = i + 1; j < rules.length; j++) {
      const a = rules[i];
      const b = rules[j];
      if (a.role === b.role && a.action === b.action && a.resource === b.resource &&
          a.priority === b.priority && a.effect !== b.effect) {
        conflicts.push([a.id, b.id]);
      }
    }
  }
  return conflicts;
}

function patternCovers(wide: string, narrow: string): boolean {
  return wide === "*" || wide === narrow;
}

function resourcePatternCovers(wide: string, narrow: string): boolean {
  if (narrow.endsWith("*")) {
    return wide.endsWith("*") && narrow.slice(0, -1).startsWith(wide.slice(0, -1));
  }
  return resourceCovers(wide, narrow);
}

// Rules that can never decide a request, because another rule covers everything
// they cover and has a strictly higher priority. Each entry names the rule and the
// first rule in the list that shadows it.
export function findShadowed(rules: Rule[]): Array<{ id: string; by: string }> {
  const shadowed: Array<{ id: string; by: string }> = [];
  for (const rule of rules) {
    for (const other of rules) {
      if (other === rule) {
        continue;
      }
      const covers = patternCovers(other.role, rule.role) && patternCovers(other.action, rule.action) &&
        resourcePatternCovers(other.resource, rule.resource);
      if (covers && (other.priority ?? 0) > (rule.priority ?? 0)) {
        shadowed.push({ id: rule.id, by: other.id });
        break;
      }
    }
  }
  return shadowed;
}

// Number of rules at each priority, highest priority first. Rules without a
// priority are counted under "none", which comes last.
export function countByPriority(rules: Rule[]): Array<[string, number]> {
  const counts = new Map<number, number>();
  let none = 0;
  for (const rule of rules) {
    if (rule.priority === undefined) {
      none += 1;
    } else {
      counts.set(rule.priority, (counts.get(rule.priority) ?? 0) + 1);
    }
  }
  const result: Array<[string, number]> = [...counts.entries()]
    .sort((a, b) => b[0] - a[0])
    .map(([priority, count]) => [String(priority), count]);
  if (none > 0) {
    result.push(["none", none]);
  }
  return result;
}
