const { readFileSync } = require("node:fs");
let count = 0;
let total = 0;
for (const line of readFileSync(process.argv[2], "utf8").split("\n")) {
  if (!line) continue;
  total += JSON.parse(line).id;
  count++;
}
console.log(count, total);
