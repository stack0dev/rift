// A tree of directories and files with space quotas.
//
// A path is "/" for the root, or one or more names each with "/" in front:
// "/photos/2024/a.jpg". A name is made of letters, digits, "." and "-".
//
// Rules
//
//  1. An entry is a directory or a file. A file has a size in bytes. The space
//     used by a directory is the total size of all files at any depth below it.
//  2. A directory may have a quota. A change that would make the space used by
//     any directory larger than that directory's quota is refused
//     (quota_exceeded). A quota may be set below what is already used; nothing
//     is removed, but nothing more can be added.
//  3. mkdir and write need the parent directory to exist (no_parent). mkdir
//     refuses a path that exists (exists). write creates a file or replaces
//     the size of an existing file; it refuses a directory (is_directory).
//  4. rm removes an entry and, for a directory, everything below it. The root
//     cannot be removed (bad_path); an entry that does not exist gives
//     not_found.
//  5. mv gives an entry, with everything below it, a new path. The source must
//     exist (not_found) and not be the root (bad_path); the destination must
//     not exist (exists), its parent must be a directory (no_parent), and it
//     must not be the source or below the source (into_itself). For the quota
//     check, only directories that will hold the entry afterwards and do not
//     hold it now can be exceeded.
//  6. "Below": /a/b/c and /a/b/c/d are below /a/b. /a/bc is not below /a/b; it
//     is another entry of /a whose name starts with the same letters.
//  7. A refused command changes nothing. When several reasons apply, the one
//     named first in the description of the command above is reported.
//
// To answer quickly, each directory entry carries the space used below it, and
// every change keeps those figures up to date. `recount` works the figures out
// again from the files alone; the two must always agree.

export interface Entry {
  path: string;
  kind: "dir" | "file";
  // For a file, its size. For a directory, the space used below it.
  bytes: number;
  // For a directory, its quota, or 0 for none. Always 0 for a file.
  quota: number;
}

export type Tree = Entry[];

export type Reason =
  | "bad_path" | "no_parent" | "exists" | "is_directory" | "not_found" | "not_directory" | "into_itself" | "quota_exceeded";

export type Change = { ok: true; tree: Tree } | { ok: false; reason: Reason };

export function emptyTree(): Tree {
  return [{ path: "/", kind: "dir", bytes: 0, quota: 0 }];
}

const NAME_CHARACTERS = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-";

export function isPath(text: string): boolean {
  if (text === "/") {
    return true;
  }
  if (text.length === 0 || text[0] !== "/" || text[text.length - 1] === "/") {
    return false;
  }
  for (let i = 1; i < text.length; i++) {
    if (text[i] === "/") {
      if (text[i - 1] === "/") {
        return false;
      }
    } else if (NAME_CHARACTERS.indexOf(text[i]) < 0) {
      return false;
    }
  }
  return true;
}

// The path of the directory that holds the entry. The root has no parent; for
// the root this returns "/".
export function parentOf(path: string): string {
  let cut = path.length - 1;
  while (cut > 0 && path[cut] !== "/") {
    cut -= 1;
  }
  return cut === 0 ? "/" : path.slice(0, cut);
}

function hasPrefix(text: string, prefix: string): boolean {
  if (prefix.length > text.length) {
    return false;
  }
  for (let i = 0; i < prefix.length; i++) {
    if (text[i] !== prefix[i]) {
      return false;
    }
  }
  return true;
}

// Whether `path` is below the directory `dir` (rule 6).
export function isBelow(path: string, dir: string): boolean {
  if (dir === "/") {
    return path !== "/";
  }
  return path.length > dir.length && path[dir.length] === "/" && hasPrefix(path, dir);
}

type Found = { ok: true; entry: Entry } | { ok: false };

export function find(tree: Tree, path: string): Found {
  for (const entry of tree) {
    if (entry.path === path) {
      return { ok: true, entry };
    }
  }
  return { ok: false };
}

function isDirectory(tree: Tree, path: string): boolean {
  const found = find(tree, path);
  return found.ok && found.entry.kind === "dir";
}

// The directories that hold the path, at any depth: its parent, its parent's
// parent, and so on up to the root.
function holders(path: string): string[] {
  const result: string[] = [];
  let current = path;
  while (current !== "/") {
    current = parentOf(current);
    result.push(current);
  }
  return result;
}

function listed(list: string[], item: string): boolean {
  for (const entry of list) {
    if (entry === item) {
      return true;
    }
  }
  return false;
}

// True when adding `bytes` to each of the directories would exceed a quota.
function wouldExceed(tree: Tree, directories: string[], bytes: number): boolean {
  if (bytes <= 0) {
    return false;
  }
  for (const entry of tree) {
    if (entry.kind === "dir" && entry.quota > 0 && listed(directories, entry.path) && entry.bytes + bytes > entry.quota) {
      return true;
    }
  }
  return false;
}

// Adds `bytes` (which may be negative) to the space used by each directory.
function adjust(tree: Tree, directories: string[], bytes: number): Tree {
  return tree.map((entry) =>
    entry.kind === "dir" && listed(directories, entry.path)
      ? { path: entry.path, kind: entry.kind, bytes: entry.bytes + bytes, quota: entry.quota }
      : entry);
}

export function mkdir(tree: Tree, path: string): Change {
  if (path === "/") {
    return { ok: false, reason: "exists" };
  }
  if (!isDirectory(tree, parentOf(path))) {
    return { ok: false, reason: "no_parent" };
  }
  if (find(tree, path).ok) {
    return { ok: false, reason: "exists" };
  }
  return { ok: true, tree: [...tree, { path, kind: "dir", bytes: 0, quota: 0 }] };
}

export function write(tree: Tree, path: string, bytes: number): Change {
  if (path === "/") {
    return { ok: false, reason: "is_directory" };
  }
  if (!isDirectory(tree, parentOf(path))) {
    return { ok: false, reason: "no_parent" };
  }
  const existing = find(tree, path);
  if (existing.ok && existing.entry.kind === "dir") {
    return { ok: false, reason: "is_directory" };
  }
  const before = existing.ok ? existing.entry.bytes : 0;
  if (wouldExceed(tree, holders(path), bytes - before)) {
    return { ok: false, reason: "quota_exceeded" };
  }
  const without = tree.filter((entry) => entry.path !== path);
  const file: Entry = { path, kind: "file", bytes, quota: 0 };
  return { ok: true, tree: adjust([...without, file], holders(path), bytes - before) };
}

export function remove(tree: Tree, path: string): Change {
  if (path === "/") {
    return { ok: false, reason: "bad_path" };
  }
  const found = find(tree, path);
  if (!found.ok) {
    return { ok: false, reason: "not_found" };
  }
  const kept = tree.filter((entry) => entry.path !== path && !isBelow(entry.path, path));
  return { ok: true, tree: adjust(kept, holders(path), -found.entry.bytes) };
}

export function move(tree: Tree, source: string, destination: string): Change {
  if (source === "/") {
    return { ok: false, reason: "bad_path" };
  }
  const found = find(tree, source);
  if (!found.ok) {
    return { ok: false, reason: "not_found" };
  }
  if (find(tree, destination).ok) {
    return { ok: false, reason: "exists" };
  }
  if (!isDirectory(tree, parentOf(destination))) {
    return { ok: false, reason: "no_parent" };
  }
  if (destination === source || isBelow(destination, source)) {
    return { ok: false, reason: "into_itself" };
  }
  const leaving = holders(source);
  const receiving = holders(destination);
  const bytes = found.entry.bytes;
  if (wouldExceed(tree, receiving.filter((dir) => !listed(leaving, dir)), bytes)) {
    return { ok: false, reason: "quota_exceeded" };
  }
  const renamed = tree.map((entry) => {
    if (entry.path === source) {
      return { path: destination, kind: entry.kind, bytes: entry.bytes, quota: entry.quota };
    }
    if (isBelow(entry.path, source)) {
      return { path: destination + entry.path.slice(source.length), kind: entry.kind, bytes: entry.bytes, quota: entry.quota };
    }
    return entry;
  });
  return { ok: true, tree: adjust(adjust(renamed, leaving, -bytes), receiving, bytes) };
}

export function setQuota(tree: Tree, path: string, quota: number): Change {
  const found = find(tree, path);
  if (!found.ok) {
    return { ok: false, reason: "not_found" };
  }
  if (found.entry.kind !== "dir") {
    return { ok: false, reason: "not_directory" };
  }
  return {
    ok: true,
    tree: tree.map((entry) => (entry.path === path ? { path, kind: entry.kind, bytes: entry.bytes, quota } : entry)),
  };
}

export interface Recount {
  directories: number;
  files: number;
  bytes: number;
  // The first directory, in the order of the tree, whose carried figure is not
  // what its files add up to; "" when all agree.
  wrongPath: string;
  carried: number;
  counted: number;
}

// Works out the space used by every directory from the files alone, going up
// from each file through its parents, and compares it with the carried figure.
export function recount(tree: Tree): Recount {
  let result: Recount = { directories: 0, files: 0, bytes: 0, wrongPath: "", carried: 0, counted: 0 };
  for (const entry of tree) {
    if (entry.kind === "file") {
      result = { ...result, files: result.files + 1, bytes: result.bytes + entry.bytes };
      continue;
    }
    let counted = 0;
    for (const other of tree) {
      if (other.kind === "file" && listed(holders(other.path), entry.path)) {
        counted += other.bytes;
      }
    }
    result = { ...result, directories: result.directories + 1 };
    if (counted !== entry.bytes && result.wrongPath === "") {
      result = { ...result, wrongPath: entry.path, carried: entry.bytes, counted };
    }
  }
  return result;
}
