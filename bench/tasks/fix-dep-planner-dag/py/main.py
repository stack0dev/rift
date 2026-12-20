from __future__ import annotations

from planner import Pkg, plan_build


def main() -> None:
    pkgs: list[Pkg] = [
        Pkg(name="app", deps=["ui", "api"], cost=5),
        Pkg(name="ui", deps=["core"], cost=3),
        Pkg(name="api", deps=["http"], cost=4),
        Pkg(name="core", deps=[], cost=2),
        Pkg(name="http", deps=[], cost=1),
    ]

    res = plan_build(pkgs)
    if res.tag == "Plan":
        print(f"plan={','.join(res.order)} cost={res.critical_cost}")
    elif res.tag == "MissingDep":
        print(f"missing={res.pkg}->{res.dep}")
    else:
        print(f"cycle={'->'.join(res.path)}")


if __name__ == "__main__":
    main()
