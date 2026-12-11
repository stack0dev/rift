import { runCmd } from "./store.ts";

const args = process.argv.slice(2);
if (args.length < 3 || args[0] !== "--dir") {
  console.log("ERR usage");
  process.exit(1);
}
const res = runCmd(args[1], args.slice(2));
if (res.ok) {
  for (const line of res.lines) console.log(line);
} else {
  console.log(`ERR ${res.error}`);
  process.exit(1);
}
