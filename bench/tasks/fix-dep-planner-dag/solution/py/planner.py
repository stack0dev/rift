from __future__ import annotations

from dataclasses import dataclass
import heapq
from typing import Literal


@dataclass(frozen=True)
class Pkg:
    name: str
    deps: list[str]
    cost: int


@dataclass(frozen=True)
class Plan:
    order: list[str]
    critical_cost: int
    tag: Literal["Plan"] = "Plan"


@dataclass(frozen=True)
class MissingDep:
    pkg: str
    dep: str
    tag: Literal["MissingDep"] = "MissingDep"


@dataclass(frozen=True)
class Cycle:
    path: list[str]
    tag: Literal["Cycle"] = "Cycle"


PlanResult = Plan | MissingDep | Cycle


@dataclass(frozen=True)
class DepsOk:
    value: list[str]
    ok: Literal[True] = True


@dataclass(frozen=True)
class DepsErr:
    error: str
    ok: Literal[False] = False


DepsResult = DepsOk | DepsErr


@dataclass
class _Frame:
    node: str
    idx: int


def index_pkgs(pkgs: list[Pkg]) -> dict[str, Pkg]:
    m: dict[str, Pkg] = {}
    for p in pkgs:
        m[p.name] = p
    return m


def find_cycle(start_nodes: list[str], by_name: dict[str, Pkg]) -> list[str] | None:
    state: dict[str, int] = {}
    for start in start_nodes:
        if state.get(start, 0) != 0:
            continue
        state[start] = 1
        frames: list[_Frame] = [_Frame(node=start, idx=0)]
        path: list[str] = [start]
        while frames:
            top = frames[-1]
            pkg = by_name.get(top.node)
            deps = pkg.deps if pkg is not None else []
            if top.idx < len(deps):
                d = deps[top.idx]
                top.idx += 1
                st = state.get(d, 0)
                if st == 1:
                    if d in path:
                        pos = path.index(d)
                        return [*path[pos:], d]
                    return [d, d]
                if st == 0:
                    state[d] = 1
                    frames.append(_Frame(node=d, idx=0))
                    path.append(d)
            else:
                state[top.node] = 2
                frames.pop()
                path.pop()
    return None


def plan_build(pkgs: list[Pkg]) -> PlanResult:
    by_name = index_pkgs(pkgs)
    best_missing: tuple[str, str] | None = None
    for p in pkgs:
        for d in p.deps:
            if d not in by_name:
                pair = (p.name, d)
                if best_missing is None or pair < best_missing:
                    best_missing = pair
    if best_missing is not None:
        return MissingDep(pkg=best_missing[0], dep=best_missing[1])

    names = sorted(p.name for p in pkgs)
    cyc = find_cycle(names, by_name)
    if cyc is not None:
        return Cycle(path=cyc)

    indeg: dict[str, int] = {name: 0 for name in names}
    rev: dict[str, list[str]] = {name: [] for name in names}
    for name in names:
        udeps = list(dict.fromkeys(by_name[name].deps))
        indeg[name] = len(udeps)
        for d in udeps:
            rev[d].append(name)

    ready: list[str] = [name for name in names if indeg[name] == 0]
    heapq.heapify(ready)

    order: list[str] = []
    while ready:
        cur = heapq.heappop(ready)
        order.append(cur)
        for dep_of in rev[cur]:
            nxt = indeg[dep_of] - 1
            indeg[dep_of] = nxt
            if nxt == 0:
                heapq.heappush(ready, dep_of)

    dp: dict[str, int] = {}
    critical_cost = 0
    for name in order:
        p = by_name[name]
        max_dep = 0
        for d in p.deps:
            dc = dp.get(d, 0)
            if dc > max_dep:
                max_dep = dc
        total = p.cost + max_dep
        dp[name] = total
        if total > critical_cost:
            critical_cost = total

    return Plan(order=order, critical_cost=critical_cost)


def transitive_deps(pkgs: list[Pkg], target: str) -> DepsResult:
    by_name = index_pkgs(pkgs)
    if target not in by_name:
        return DepsErr(error=f"unknown package: {target}")
    cyc = find_cycle([target], by_name)
    if cyc is not None:
        return DepsErr(error=f"cycle: {'->'.join(cyc)}")
    visited: set[str] = set()
    queue: list[str] = [target]
    qi = 0
    while qi < len(queue):
        cur = queue[qi]
        qi += 1
        p = by_name.get(cur)
        if p is None:
            return DepsErr(error=f"missing dependency: {cur}")
        for d in p.deps:
            if d not in by_name:
                return DepsErr(error=f"missing dependency: {d}")
            if d not in visited:
                visited.add(d)
                queue.append(d)
    return DepsOk(value=sorted(visited))
