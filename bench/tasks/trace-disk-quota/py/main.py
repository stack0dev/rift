# Replays commands on a tree of directories and files, one per line:
#
#   mkdir <path>
#   write <path> <bytes>
#   rm <path>
#   mv <source> <destination>
#   quota <directory> <bytes>      0 takes the quota away
#   du <path>
#   verify
#
# Output, with the number of the input line first:
#
#   <line>: refused <reason>
#   <line>: du <path> <bytes>
#   <line>: verify ok <directories> <files> <bytes>
#
# A line that is not one of the commands, or has a path that is not a path, is
# refused with bad_command. The other reasons are given in tree.py.
#
# `verify` recounts the space used by every directory. When a directory's
# carried figure differs, the program prints
#   <line>: FAULT <directory> carries <n> bytes but its files add up to <m>
# and stops with exit code 1. The same check runs after the last line (its
# line number is "end"), followed by
#   end: <directories> directories, <files> files, <bytes> bytes
#
# Run: python3 main.py < failing-input.txt

from __future__ import annotations

import sys

from tree import (
    Change,
    Changed,
    Tree,
    empty_tree,
    find,
    is_path,
    mkdir,
    move,
    recount,
    remove,
    set_quota,
    write,
)


def whole_number(text: str) -> int:
    if len(text) == 0 or len(text) > 12:
        return -1
    value = 0
    for ch in text:
        digit = "0123456789".find(ch)
        if digit < 0:
            return -1
        value = value * 10 + digit
    return value


# Prints the result of a recount. Stops the program when the figures disagree.
def check(tree: Tree, label: str) -> None:
    result = recount(tree)
    if result.wrong_path != "":
        print(
            f"{label}: FAULT {result.wrong_path} carries {result.carried} bytes but its files add up to {result.counted}"
        )
        sys.exit(1)
    if label == "end":
        print(
            f"end: {result.directories} directories, {result.files} files, {result.bytes} bytes"
        )
    else:
        print(
            f"{label}: verify ok {result.directories} {result.files} {result.bytes}"
        )


def main() -> None:
    lines = sys.stdin.read().split("\n")
    tree = empty_tree()

    for i, line in enumerate(lines):
        words = [word for word in line.split(" ") if len(word) > 0]
        if len(words) == 0:
            continue
        n = i + 1
        command = words[0]
        path_ok = len(words) > 1 and is_path(words[1])
        change: Change = Changed(tree=tree)
        known = True

        if command == "mkdir" and len(words) == 2 and path_ok:
            change = mkdir(tree, words[1])
        elif (
            command == "write"
            and len(words) == 3
            and path_ok
            and whole_number(words[2]) >= 0
        ):
            change = write(tree, words[1], whole_number(words[2]))
        elif command == "rm" and len(words) == 2 and path_ok:
            change = remove(tree, words[1])
        elif (
            command == "mv"
            and len(words) == 3
            and path_ok
            and is_path(words[2])
        ):
            change = move(tree, words[1], words[2])
        elif (
            command == "quota"
            and len(words) == 3
            and path_ok
            and whole_number(words[2]) >= 0
        ):
            change = set_quota(tree, words[1], whole_number(words[2]))
        elif command == "du" and len(words) == 2 and path_ok:
            found = find(tree, words[1])
            if found is not None:
                print(f"{n}: du {words[1]} {found.bytes}")
            else:
                print(f"{n}: refused not_found")
        elif command == "verify" and len(words) == 1:
            check(tree, str(n))
        else:
            known = False

        if not known:
            print(f"{n}: refused bad_command")
        elif change.ok:
            tree = change.tree
        else:
            print(f"{n}: refused {change.reason}")

    check(tree, "end")


if __name__ == "__main__":
    main()
