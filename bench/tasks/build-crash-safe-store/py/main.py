from __future__ import annotations

import sys

from store import run_cmd


def main() -> None:
    args = sys.argv[1:]
    if len(args) < 3 or args[0] != "--dir":
        print("ERR usage")
        sys.exit(1)
    res = run_cmd(args[1], args[2:])
    if res.ok:
        for line in res.lines:
            print(line)
    else:
        print(f"ERR {res.error}")
        sys.exit(1)


if __name__ == "__main__":
    main()
