# A tree of directories and files with space quotas.
#
# A path is "/" for the root, or one or more names each with "/" in front:
# "/photos/2024/a.jpg". A name is made of letters, digits, "." and "-".
#
# Rules
#
#  1. An entry is a directory or a file. A file has a size in bytes. The space
#     used by a directory is the total size of all files at any depth below it.
#  2. A directory may have a quota. A change that would make the space used by
#     any directory larger than that directory's quota is refused
#     (quota_exceeded). A quota may be set below what is already used; nothing
#     is removed, but nothing more can be added.
#  3. mkdir and write need the parent directory to exist (no_parent). mkdir
#     refuses a path that exists (exists). write creates a file or replaces
#     the size of an existing file; it refuses a directory (is_directory).
#  4. rm removes an entry and, for a directory, everything below it. The root
#     cannot be removed (bad_path); an entry that does not exist gives
#     not_found.
#  5. mv gives an entry, with everything below it, a new path. The source must
#     exist (not_found) and not be the root (bad_path); the destination must
#     not exist (exists), its parent must be a directory (no_parent), and it
#     must not be the source or below the source (into_itself). For the quota
#     check, only directories that will hold the entry afterwards and do not
#     hold it now can be exceeded.
#  6. "Below": /a/b/c and /a/b/c/d are below /a/b. /a/bc is not below /a/b; it
#     is another entry of /a whose name starts with the same letters.
#  7. A refused command changes nothing. When several reasons apply, the one
#     named first in the description of the command above is reported.
#
# To answer quickly, each directory entry carries the space used below it, and
# every change keeps those figures up to date. `recount` works the figures out
# again from the files alone; the two must always agree.

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal

Kind = Literal["dir", "file"]


@dataclass(frozen=True)
class Entry:
    path: str
    kind: Kind
    # For a file, its size. For a directory, the space used below it.
    bytes: int
    # For a directory, its quota, or 0 for none. Always 0 for a file.
    quota: int


Tree = list[Entry]

Reason = Literal[
    "bad_path",
    "no_parent",
    "exists",
    "is_directory",
    "not_found",
    "not_directory",
    "into_itself",
    "quota_exceeded",
]


@dataclass(frozen=True)
class Changed:
    tree: Tree
    ok: Literal[True] = True


@dataclass(frozen=True)
class Refused:
    reason: Reason
    ok: Literal[False] = False


Change = Changed | Refused


def empty_tree() -> Tree:
    return [Entry(path="/", kind="dir", bytes=0, quota=0)]


NAME_CHARACTERS = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-"


def is_path(text: str) -> bool:
    if text == "/":
        return True
    if len(text) == 0 or text[0] != "/" or text[-1] == "/":
        return False
    for i in range(1, len(text)):
        if text[i] == "/":
            if text[i - 1] == "/":
                return False
        elif text[i] not in NAME_CHARACTERS:
            return False
    return True


# The path of the directory that holds the entry. The root has no parent; for
# the root this returns "/".
def parent_of(path: str) -> str:
    cut = len(path) - 1
    while cut > 0 and path[cut] != "/":
        cut -= 1
    return "/" if cut == 0 else path[:cut]


def has_prefix(text: str, prefix: str) -> bool:
    if len(prefix) > len(text):
        return False
    for i in range(len(prefix)):
        if text[i] != prefix[i]:
            return False
    return True


# Whether `path` is below the directory `directory` (rule 6).
def is_below(path: str, directory: str) -> bool:
    if directory == "/":
        return path != "/"
    return (
        len(path) > len(directory)
        and path[len(directory)] == "/"
        and has_prefix(path, directory)
    )


def find(tree: Tree, path: str) -> Entry | None:
    for entry in tree:
        if entry.path == path:
            return entry
    return None


def is_directory(tree: Tree, path: str) -> bool:
    found = find(tree, path)
    return found is not None and found.kind == "dir"


# The directories that hold the path, at any depth: its parent, its parent's
# parent, and so on up to the root.
def holders(path: str) -> list[str]:
    result: list[str] = []
    current = path
    while current != "/":
        current = parent_of(current)
        result.append(current)
    return result


def listed(items: list[str], item: str) -> bool:
    for entry in items:
        if entry == item:
            return True
    return False


# True when adding `size` to each of the directories would exceed a quota.
def would_exceed(tree: Tree, directories: list[str], size: int) -> bool:
    if size <= 0:
        return False
    for entry in tree:
        if (
            entry.kind == "dir"
            and entry.quota > 0
            and listed(directories, entry.path)
            and entry.bytes + size > entry.quota
        ):
            return True
    return False


# Adds `delta` (which may be negative) to the space used by each directory.
def adjust(tree: Tree, directories: list[str], delta: int) -> Tree:
    return [
        Entry(
            path=entry.path,
            kind=entry.kind,
            bytes=entry.bytes + delta,
            quota=entry.quota,
        )
        if entry.kind == "dir" and listed(directories, entry.path)
        else entry
        for entry in tree
    ]


def mkdir(tree: Tree, path: str) -> Change:
    if path == "/":
        return Refused(reason="exists")
    if not is_directory(tree, parent_of(path)):
        return Refused(reason="no_parent")
    if find(tree, path) is not None:
        return Refused(reason="exists")
    return Changed(tree=[*tree, Entry(path=path, kind="dir", bytes=0, quota=0)])


def write(tree: Tree, path: str, size: int) -> Change:
    if path == "/":
        return Refused(reason="is_directory")
    if not is_directory(tree, parent_of(path)):
        return Refused(reason="no_parent")
    existing = find(tree, path)
    if existing is not None and existing.kind == "dir":
        return Refused(reason="is_directory")
    before = existing.bytes if existing is not None else 0
    if would_exceed(tree, holders(path), size - before):
        return Refused(reason="quota_exceeded")
    without = [entry for entry in tree if entry.path != path]
    file_entry = Entry(path=path, kind="file", bytes=size, quota=0)
    return Changed(tree=adjust([*without, file_entry], holders(path), size - before))


def remove(tree: Tree, path: str) -> Change:
    if path == "/":
        return Refused(reason="bad_path")
    found = find(tree, path)
    if found is None:
        return Refused(reason="not_found")
    kept = [
        entry for entry in tree if entry.path != path and not is_below(entry.path, path)
    ]
    return Changed(tree=adjust(kept, holders(path), -found.bytes))


def move(tree: Tree, source: str, destination: str) -> Change:
    if source == "/":
        return Refused(reason="bad_path")
    found = find(tree, source)
    if found is None:
        return Refused(reason="not_found")
    if find(tree, destination) is not None:
        return Refused(reason="exists")
    if not is_directory(tree, parent_of(destination)):
        return Refused(reason="no_parent")
    if destination == source or is_below(destination, source):
        return Refused(reason="into_itself")
    leaving = holders(source)
    receiving = holders(destination)
    size = found.bytes
    if would_exceed(
        tree, [directory for directory in receiving if not listed(leaving, directory)], size
    ):
        return Refused(reason="quota_exceeded")
    renamed: Tree = []
    for entry in tree:
        if entry.path == source:
            renamed.append(
                Entry(
                    path=destination,
                    kind=entry.kind,
                    bytes=entry.bytes,
                    quota=entry.quota,
                )
            )
        elif is_below(entry.path, source):
            renamed.append(
                Entry(
                    path=destination + entry.path[len(source) :],
                    kind=entry.kind,
                    bytes=entry.bytes,
                    quota=entry.quota,
                )
            )
        else:
            renamed.append(entry)
    return Changed(tree=adjust(adjust(renamed, leaving, -size), receiving, size))


def set_quota(tree: Tree, path: str, quota: int) -> Change:
    found = find(tree, path)
    if found is None:
        return Refused(reason="not_found")
    if found.kind != "dir":
        return Refused(reason="not_directory")
    return Changed(
        tree=[
            Entry(path=path, kind=entry.kind, bytes=entry.bytes, quota=quota)
            if entry.path == path
            else entry
            for entry in tree
        ]
    )


@dataclass(frozen=True)
class Recount:
    directories: int
    files: int
    bytes: int
    # The first directory, in the order of the tree, whose carried figure is not
    # what its files add up to; "" when all agree.
    wrong_path: str
    carried: int
    counted: int


# Works out the space used by every directory from the files alone, going up
# from each file through its parents, and compares it with the carried figure.
def recount(tree: Tree) -> Recount:
    directories = 0
    files = 0
    total_bytes = 0
    wrong_path = ""
    carried = 0
    wrong_counted = 0
    for entry in tree:
        if entry.kind == "file":
            files += 1
            total_bytes += entry.bytes
            continue
        counted = 0
        for other in tree:
            if other.kind == "file" and listed(holders(other.path), entry.path):
                counted += other.bytes
        directories += 1
        if counted != entry.bytes and wrong_path == "":
            wrong_path = entry.path
            carried = entry.bytes
            wrong_counted = counted
    return Recount(
        directories=directories,
        files=files,
        bytes=total_bytes,
        wrong_path=wrong_path,
        carried=carried,
        counted=wrong_counted,
    )
