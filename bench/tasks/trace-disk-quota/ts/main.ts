// Replays commands on a tree of directories and files, one per line:
//
//   mkdir <path>
//   write <path> <bytes>
//   rm <path>
//   mv <source> <destination>
//   quota <directory> <bytes>      0 takes the quota away
//   du <path>
//   verify
//
// Output, with the number of the input line first:
//
//   <line>: refused <reason>
//   <line>: du <path> <bytes>
//   <line>: verify ok <directories> <files> <bytes>
//
// A line that is not one of the commands, or has a path that is not a path, is
// refused with bad_command. The other reasons are given in tree.ts.
//
// `verify` recounts the space used by every directory. When a directory's
// carried figure differs, the program prints
//   <line>: FAULT <directory> carries <n> bytes but its files add up to <m>
// and stops with exit code 1. The same check runs after the last line (its
// line number is "end"), followed by
//   end: <directories> directories, <files> files, <bytes> bytes
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { emptyTree, find, isPath, mkdir, move, recount, remove, setQuota, write } from "./tree.ts";
import type { Change, Tree } from "./tree.ts";

function wholeNumber(text: string): number {
  if (text.length === 0 || text.length > 12) {
    return -1;
  }
  let value = 0;
  for (let i = 0; i < text.length; i++) {
    const digit = "0123456789".indexOf(text[i]);
    if (digit < 0) {
      return -1;
    }
    value = value * 10 + digit;
  }
  return value;
}

// Prints the result of a recount. Stops the program when the figures disagree.
function check(tree: Tree, label: string): void {
  const result = recount(tree);
  if (result.wrongPath !== "") {
    console.log(`${label}: FAULT ${result.wrongPath} carries ${result.carried} bytes but its files add up to ${result.counted}`);
    process.exit(1);
  }
  if (label === "end") {
    console.log(`end: ${result.directories} directories, ${result.files} files, ${result.bytes} bytes`);
  } else {
    console.log(`${label}: verify ok ${result.directories} ${result.files} ${result.bytes}`);
  }
}

const lines = readFileSync(0, "utf8").split("\n");
let tree = emptyTree();

for (let i = 0; i < lines.length; i++) {
  const words = lines[i].split(" ").filter((word) => word.length > 0);
  if (words.length === 0) {
    continue;
  }
  const n = i + 1;
  const command = words[0];
  const pathOk = words.length > 1 && isPath(words[1]);
  let change: Change = { ok: true, tree };
  let known = true;

  if (command === "mkdir" && words.length === 2 && pathOk) {
    change = mkdir(tree, words[1]);
  } else if (command === "write" && words.length === 3 && pathOk && wholeNumber(words[2]) >= 0) {
    change = write(tree, words[1], wholeNumber(words[2]));
  } else if (command === "rm" && words.length === 2 && pathOk) {
    change = remove(tree, words[1]);
  } else if (command === "mv" && words.length === 3 && pathOk && isPath(words[2])) {
    change = move(tree, words[1], words[2]);
  } else if (command === "quota" && words.length === 3 && pathOk && wholeNumber(words[2]) >= 0) {
    change = setQuota(tree, words[1], wholeNumber(words[2]));
  } else if (command === "du" && words.length === 2 && pathOk) {
    const found = find(tree, words[1]);
    console.log(found.ok ? `${n}: du ${words[1]} ${found.entry.bytes}` : `${n}: refused not_found`);
  } else if (command === "verify" && words.length === 1) {
    check(tree, `${n}`);
  } else {
    known = false;
  }

  if (!known) {
    console.log(`${n}: refused bad_command`);
  } else if (change.ok) {
    tree = change.tree;
  } else {
    console.log(`${n}: refused ${change.reason}`);
  }
}

check(tree, "end");
