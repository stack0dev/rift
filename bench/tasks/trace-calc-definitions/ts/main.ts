// Runs a calculator program from standard input, one statement per line.
// Empty lines and lines that start with # are skipped.
//
// Output: "<line>: <value>" for every print, and "<line>: error <code>" for
// every statement that fails. The language and its rules are described at the
// top of interpreter.ts.
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { Interpreter, RunError } from "./interpreter.ts";
import { parseStatement, SyntaxError_ } from "./syntax.ts";

function run(input: string): string[] {
  const interpreter = new Interpreter();
  const out: string[] = [];
  const lines = input.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (line === "" || line.startsWith("#")) {
      continue;
    }
    const lineNumber = i + 1;
    try {
      const value = interpreter.run(parseStatement(line));
      if (value !== undefined) {
        out.push(`${lineNumber}: ${value}`);
      }
    } catch (error) {
      if (error instanceof SyntaxError_) {
        out.push(`${lineNumber}: error syntax`);
      } else if (error instanceof RunError) {
        out.push(`${lineNumber}: error ${error.code}`);
      } else {
        throw error;
      }
    }
  }
  return out;
}

console.log(run(readFileSync(0, "utf8")).join("\n"));
