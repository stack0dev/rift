from __future__ import annotations

from dataclasses import dataclass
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


def index_pkgs(pkgs: list[Pkg]) -> dict[str, Pkg]:
    m: dict[str, Pkg] = {}
    for p in pkgs:
        m[p.name] = p
    return m


def critical_from(name: str, by_name: dict[str, Pkg]) -> int:
    p = by_name.get(name)
    if p is None:
        return 0
    best = 0
    for d in p.deps:
        sub = critical_from(d, by_name)
        if sub > best:
            best = sub
    return p.cost + best


def collect_order(name: str, by_name: dict[str, Pkg], out: list[str]) -> None:
    p = by_name.get(name)
    if p is None:
        return
    for d in p.deps:
        if d not in out:
            collect_order(d, by_name, out)
    if name not in out:
        out.append(name)


def plan_build(pkgs: list[Pkg]) -> PlanResult:
    by_name = index_pkgs(pkgs)
    for p in pkgs:
        for d in p.deps:
            if d not in by_name:
                return MissingDep(pkg=p.name, dep=d)
    for p in pkgs:
        for d in p.deps:
            dp = by_name.get(d)
            if dp is not None and p.name in dp.deps:
                return Cycle(path=[p.name, d, p.name])
    order: list[str] = []
    best = 0
    for p in pkgs:
        collect_order(p.name, by_name, order)
        c = critical_from(p.name, by_name)
        if c > best:
            best = c
    return Plan(order=order, critical_cost=best)


def collect_deps(name: str, by_name: dict[str, Pkg], out: list[str]) -> None:
    p = by_name.get(name)
    if p is None:
        return
    for d in p.deps:
        out.append(d)
        collect_deps(d, by_name, out)


def transitive_deps(pkgs: list[Pkg], target: str) -> DepsResult:
    by_name = index_pkgs(pkgs)
    if target not in by_name:
        return DepsErr(error=f"unknown package: {target}")
    raw: list[str] = []
    collect_deps(target, by_name, raw)
    raw.sort()
    return DepsOk(value=raw)
