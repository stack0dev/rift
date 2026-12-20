from __future__ import annotations

from planner import Pkg, plan_build, transitive_deps


def valid_cycle(pkgs: list[Pkg], path: list[str]) -> bool:
    if len(path) < 2 or path[0] != path[-1]:
        return False
    by_name: dict[str, Pkg] = {p.name: p for p in pkgs}
    seen: set[str] = set()
    for i in range(len(path) - 1):
        u = path[i]
        v = path[i + 1]
        if u in seen:
            return False
        seen.add(u)
        p = by_name.get(u)
        if p is None or v not in p.deps:
            return False
    return True


def valid_topo(pkgs: list[Pkg], order: list[str]) -> bool:
    if len(order) != len(pkgs):
        return False
    pos: dict[str, int] = {}
    for i, name in enumerate(order):
        if name in pos:
            return False
        pos[name] = i
    for p in pkgs:
        pp = pos.get(p.name)
        if pp is None:
            return False
        for d in p.deps:
            dp = pos.get(d)
            if dp is None or dp >= pp:
                return False
    return True


def make_diamond(layers: int) -> list[Pkg]:
    pkgs: list[Pkg] = [
        Pkg(name="L00_a", deps=[], cost=1),
        Pkg(name="L00_b", deps=[], cost=2),
    ]
    for i in range(1, layers + 1):
        prev_tag = f"L0{i - 1}" if i - 1 < 10 else f"L{i - 1}"
        cur_tag = f"L0{i}" if i < 10 else f"L{i}"
        pkgs.append(
            Pkg(name=f"{cur_tag}_a", deps=[f"{prev_tag}_a", f"{prev_tag}_b"], cost=3)
        )
        pkgs.append(
            Pkg(name=f"{cur_tag}_b", deps=[f"{prev_tag}_a", f"{prev_tag}_b"], cost=2)
        )
    return pkgs


def make_large_dag(n: int) -> list[Pkg]:
    def fmt(k: int) -> str:
        if k < 10:
            return f"n00{k}"
        if k < 100:
            return f"n0{k}"
        return f"n{k}"

    pkgs: list[Pkg] = []
    for i in range(n):
        deps: list[str] = []
        if i >= 1:
            deps.append(fmt(i - 1))
        if i >= 3:
            deps.append(fmt(i - 3))
        if i >= 7:
            deps.append(fmt((i * 5) % i))
        pkgs.append(Pkg(name=fmt(i), deps=deps, cost=(i % 7) + 1))
    return pkgs


def main() -> None:
    r_empty = plan_build([])
    if r_empty.tag == "Plan":
        print(f"empty={len(r_empty.order)}:{r_empty.critical_cost}")
    else:
        print("empty=BAD")

    diamond: list[Pkg] = [
        Pkg(name="top", deps=["mid_z", "mid_a", "mid_a"], cost=10),
        Pkg(name="mid_z", deps=["base"], cost=4),
        Pkg(name="mid_a", deps=["base"], cost=7),
        Pkg(name="base", deps=[], cost=2),
        Pkg(name="alone_b", deps=[], cost=1),
        Pkg(name="alone_a", deps=[], cost=1),
    ]
    r_dia = plan_build(diamond)
    if r_dia.tag == "Plan":
        print(f"diamond={','.join(r_dia.order)}:{r_dia.critical_cost}")
    else:
        print("diamond=BAD")
    td_dia = transitive_deps(diamond, "top")
    if td_dia.ok:
        print(f"tdeps_diamond={','.join(td_dia.value)}")
    else:
        print("tdeps_diamond=ERR")

    preempt: list[Pkg] = [
        Pkg(name="z", deps=[], cost=1),
        Pkg(name="a", deps=["b"], cost=2),
        Pkg(name="b", deps=[], cost=3),
    ]
    r_preempt = plan_build(preempt)
    if r_preempt.tag == "Plan":
        print(f"preempt={','.join(r_preempt.order)}:{r_preempt.critical_cost}")
    else:
        print("preempt=BAD")

    missing: list[Pkg] = [
        Pkg(name="z_pkg", deps=["a_miss"], cost=1),
        Pkg(name="a_pkg", deps=["z_miss", "b_miss"], cost=1),
    ]
    r_miss = plan_build(missing)
    if r_miss.tag == "MissingDep":
        print(f"missing={r_miss.pkg}:{r_miss.dep}")
    else:
        print("missing=BAD")

    self_loop: list[Pkg] = [
        Pkg(name="ok", deps=[], cost=1),
        Pkg(name="loop", deps=["loop"], cost=1),
    ]
    r_self = plan_build(self_loop)
    self_ok = r_self.tag == "Cycle" and valid_cycle(self_loop, r_self.path)
    print(f"self_loop={'OK' if self_ok else 'BAD'}")

    cyc4: list[Pkg] = [
        Pkg(name="entry", deps=["a"], cost=1),
        Pkg(name="a", deps=["b", "leaf"], cost=1),
        Pkg(name="b", deps=["c"], cost=1),
        Pkg(name="c", deps=["d"], cost=1),
        Pkg(name="d", deps=["a"], cost=1),
        Pkg(name="leaf", deps=[], cost=1),
    ]
    r_cyc4 = plan_build(cyc4)
    cyc4_ok = r_cyc4.tag == "Cycle" and valid_cycle(cyc4, r_cyc4.path)
    print(f"cyc4={'OK' if cyc4_ok else 'BAD'}")
    print(f"tdeps_cyc={'BAD' if transitive_deps(cyc4, 'entry').ok else 'ERR'}")
    td_leaf = transitive_deps(cyc4, "leaf")
    if td_leaf.ok:
        print(f"tdeps_leaf={len(td_leaf.value)}")
    else:
        print("tdeps_leaf=ERR")

    d30 = make_diamond(30)
    r_d30 = plan_build(d30)
    if r_d30.tag == "Plan":
        print(
            f"d30={len(r_d30.order)}:{r_d30.order[0]}:{r_d30.order[61]}:{r_d30.critical_cost}"
        )
    else:
        print("d30=BAD")
    td_d30 = transitive_deps(d30, "L30_a")
    if td_d30.ok:
        print(f"d30_tdeps={len(td_d30.value)}:{td_d30.value[0]}:{td_d30.value[59]}")
    else:
        print("d30_tdeps=ERR")

    dag300 = make_large_dag(300)
    r_dag300 = plan_build(dag300)
    if r_dag300.tag == "Plan":
        topo_ok = "OK" if valid_topo(dag300, r_dag300.order) else "BAD"
        print(
            f"dag300={topo_ok}:{len(r_dag300.order)}:{r_dag300.order[0]}:{r_dag300.order[150]}:{r_dag300.order[299]}:{r_dag300.critical_cost}"
        )
    else:
        print("dag300=BAD")


if __name__ == "__main__":
    main()
