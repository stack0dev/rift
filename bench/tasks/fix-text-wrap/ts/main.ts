import { wrapText } from "./wrap.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const text = [
  "The quick brown fox jumps over the lazy dog and then",
  "runs back to the den before the rain starts.",
  "",
  "See https://example.com/a/very/long/path/that/does/not/fit for details.",
].join("\n");

for (const justify of [false, true]) {
  console.log(`--- width 20${justify ? ", justified" : ""}`);
  for (const line of wrapText(text, { width: 20, justify })) {
    console.log(`|${line.padEnd(20)}|`);
  }
}
