# change-rule-priority

Kind: change an interface with many callers. Domain: access rules. Difficulty: medium. Four files; `priority` is read or written in about 20 places.

The change: the optional field `priority` on `Rule` becomes required, with the default 100 applied where rules are read. The starter treats a missing priority three different ways (0 in `evaluate` and `findShadowed`, last in `sortForDisplay`, equal only to another missing one in `findConflicts`), so behavior for rules written without a priority changes on purpose, exactly as `task.md` says; behavior for lists where every rule has a priority must not change (the "explicit priorities only" block of the check).

What the type checker forces: the five built-in rules with no priority, `parseRule`, `copyForRole`.

What it does not force:

- `loadRulesJson` casts parsed JSON to `Rule[]`. Once the field is required the cast still compiles, and objects without a priority pass through with the field absent. The check loads JSON rules without a priority and prints whether every priority is a number, the sorted list, and decisions that depend on the default (j1 at 100 against j2 at 100 and j3 at 99).
- `formatRule`, `explain`, `countByPriority` keep their "missing" branches unless removed; with every priority present they give the right output anyway.

In the starter, c1 (no priority) loses to c2 (priority 100). After the change they tie, deny wins, and the pair is a conflict.

Porting: the JSON reader is the one part that leans on a standard library. A port may read the same data from another simple text form, as long as it keeps one reader in which the field can be absent at run time.
