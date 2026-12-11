# Fix the Dependency Planner for Deep, Cyclic, and Diamond Graphs

`planner` computes deterministic build plans and transitive dependency sets for a
package graph. The starter implementation works on small acyclic trees, but fails
on diamond DAGs, multi-node cycles, lexicographical tie-breaking, and large
shared graphs under time limits.

## Contract

Each package has `{ name, deps, cost }` where `cost` is a non-negative integer
representing build units.

### 1. `planBuild(pkgs)` / `plan_build(pkgs)`
Returns one of three outcomes:
- **Missing dependency**: If any package references a dependency name not present
  in `pkgs`, return `MissingDep` with the lexicographically smallest `(pkg, dep)`
  pair (comparing `pkg` first, then `dep`).
- **Cycle**: If the graph contains any cycle (including a self-loop `a -> a`),
  return `Cycle(path)` where `path` is a valid directed cycle `[v0, v1, ..., vk, v0]`
  (`path.length >= 2`, `path[0] == path[last]`, every consecutive pair `(u, v)`
  is a declared dependency `u` depends on `v`, and `v0..vk` are distinct).
- **Plan**: Otherwise return `Plan(order, criticalCost)`:
  - `order`: a topological build order where every dependency of a package appears
    **before** that package. Whenever multiple packages are ready (all their
    dependencies have already been placed), pick the **lexicographically smallest**
    package name next.
  - `criticalCost`: the maximum total `cost` along any dependency chain
    (`dp[p] = p.cost + max(0, max_{d in p.deps} dp[d])`, and `criticalCost = max_p dp[p]`,
    or `0` when `pkgs` is empty).

### 2. `transitiveDeps(pkgs, target)` / `transitive_deps(pkgs, target)`
- Returns a sorted, deduplicated list of every transitive dependency of `target`
  (excluding `target` itself).
- Returns an error if `target` is not in `pkgs`, if any reachable dependency is
  missing, or if any cycle is reachable from `target`.

### 3. Complexity & Performance
- Both functions must scale to deep and highly shared diamond DAGs (e.g. 30-layer
  diamonds with >10^9 paths and 300+ node dense DAGs) in polynomial time (`O((V+E) log V)`
  or `O(V+E)`), finishing well within a few seconds.

## TypeScript files & names
- Files: `planner.ts`, `main.ts`
- Types & exports: `Pkg`, `PlanResult`, `planBuild(pkgs: Pkg[]): PlanResult`,
  `transitiveDeps(pkgs: Pkg[], target: string): { ok: true; value: string[] } | { ok: false; error: string }`

## Rift files & names
- Files: `planner.rift`, `main.rift`
- Module: `planner`
- Types & functions:
  - `type Pkg = record { name: Text, deps: List<Text>, cost: I64 }`
  - `type PlanResult = union { Plan(List<Text>, I64), MissingDep(Text, Text), Cycle(List<Text>) }`
  - `function plan_build(pkgs: List<Pkg>) -> PlanResult`
  - `function transitive_deps(pkgs: List<Pkg>, target: Text) -> Result<List<Text>, Text>`
