import { runTests } from "./tests.ts";

try {
  runTests();
  console.log("TESTS_OK");
} catch (e) {
  console.log("TESTS_FAIL: " + (e instanceof Error ? e.message : String(e)));
  process.exit(1);
}
