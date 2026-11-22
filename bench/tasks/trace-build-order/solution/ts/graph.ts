// Build targets and what they depend on.
//
// Rules
//
// 1. A target has a name and the minutes its own build step takes. A name can
//    be declared once (duplicate), until the target is removed.
// 2. `dep A B` records that A needs B built first. Both must be declared
//    (unknown). The same dependency cannot be recorded twice (duplicate).
// 3. The dependencies must never form a cycle: a target cannot need itself,
//    directly or through any chain of other targets. A `dep` that would close a
//    cycle is refused (cycle) and records nothing.
// 4. `undep A B` removes a recorded dependency (unknown when either target or
//    the dependency does not exist).
// 5. A target that another target depends on cannot be removed (in_use).
//    Removing a target also removes the dependencies it has on others.
// 6. The plan for a target lists everything that must be built, each target
//    once, and every target after all the targets it needs. The order is fixed:
//    to place a target, first place the targets it needs, in alphabetical
//    order, each with what it needs in turn; then the target itself.
// 7. The total of a plan is the sum of the minutes of the targets in it. The
//    span of a plan is the shortest time in which it can be built when
//    independent targets are built at the same time: a target's span is its own
//    minutes plus the largest span among the targets it needs.

export type Reason = "duplicate" | "unknown" | "cycle" | "in_use";

export type Outcome = { ok: true } | { ok: false; reason: Reason };

const OK: Outcome = { ok: true };
const refuse = (reason: Reason): Outcome => ({ ok: false, reason });

interface Target {
  name: string;
  minutes: number;
  needs: Set<string>;
}

export interface Plan {
  order: string[];
  totalMinutes: number;
  spanMinutes: number;
}

export class GraphError extends Error {}

export class BuildGraph {
  private readonly targets = new Map<string, Target>();

  declare(name: string, minutes: number): Outcome {
    if (this.targets.has(name)) {
      return refuse("duplicate");
    }
    this.targets.set(name, { name, minutes, needs: new Set() });
    return OK;
  }

  addDependency(name: string, needs: string): Outcome {
    const target = this.targets.get(name);
    const needed = this.targets.get(needs);
    if (target === undefined || needed === undefined) {
      return refuse("unknown");
    }
    if (target.needs.has(needs)) {
      return refuse("duplicate");
    }
    if (this.reaches(needed, name)) {
      return refuse("cycle");
    }
    target.needs.add(needs);
    return OK;
  }

  // True when `goal` is the start itself or can be reached from it by following
  // dependencies.
  private reaches(start: Target, goal: string): boolean {
    const seen = new Set<string>();
    const pending = [start];
    while (pending.length > 0) {
      const current = pending.pop();
      if (current === undefined || seen.has(current.name)) {
        continue;
      }
      if (current.name === goal) {
        return true;
      }
      seen.add(current.name);
      for (const neededName of current.needs) {
        const next = this.targets.get(neededName);
        if (next !== undefined) {
          pending.push(next);
        }
      }
    }
    return false;
  }

  removeDependency(name: string, needs: string): Outcome {
    const target = this.targets.get(name);
    if (target === undefined || !this.targets.has(needs) || !target.needs.has(needs)) {
      return refuse("unknown");
    }
    target.needs.delete(needs);
    return OK;
  }

  remove(name: string): Outcome {
    if (!this.targets.has(name)) {
      return refuse("unknown");
    }
    for (const other of this.targets.values()) {
      if (other.needs.has(name)) {
        return refuse("in_use");
      }
    }
    this.targets.delete(name);
    return OK;
  }

  // The targets that directly need the given one, in alphabetical order.
  neededBy(name: string): string[] | undefined {
    if (!this.targets.has(name)) {
      return undefined;
    }
    return [...this.targets.values()].filter((target) => target.needs.has(name)).map((target) => target.name).sort();
  }

  plan(name: string): Plan | undefined {
    const root = this.targets.get(name);
    if (root === undefined) {
      return undefined;
    }
    const order: string[] = [];
    const span = new Map<string, number>();
    const placing = new Set<string>();
    let totalMinutes = 0;

    const place = (target: Target): number => {
      const known = span.get(target.name);
      if (known !== undefined) {
        return known;
      }
      if (placing.has(target.name)) {
        throw new GraphError(`the dependencies of ${target.name} lead back to ${target.name}`);
      }
      placing.add(target.name);
      let longest = 0;
      for (const neededName of [...target.needs].sort()) {
        const needed = this.targets.get(neededName);
        if (needed === undefined) {
          throw new GraphError(`${target.name} needs ${neededName}, which does not exist`);
        }
        longest = Math.max(longest, place(needed));
      }
      placing.delete(target.name);
      order.push(target.name);
      totalMinutes += target.minutes;
      const own = target.minutes + longest;
      span.set(target.name, own);
      return own;
    };

    const spanMinutes = place(root);
    return { order, totalMinutes, spanMinutes };
  }
}
