import { formatValue, parseValue } from "./values.ts";
import type { Issue, Result, Value } from "./values.ts";
import { applyOverride, lookup, parseConfig, renderConfig } from "./parser.ts";
import type { Config } from "./parser.ts";
import { describeSettings, loadServerSettings, readSettings } from "./settings.ts";

function issuesText(issues: Issue[]): string {
  return issues.length === 0 ? "(no issues listed)" : issues.map((issue) => `${issue.line}:${issue.code}`).join(" ");
}

function outcome<T>(result: Result<T>, describe: (value: T) => string): string {
  return result.ok ? `ok ${describe(result.value)}` : `issues ${issuesText(result.issues)}`;
}

function guarded(label: string, run: () => string): void {
  try {
    console.log(`${label} -> ${run()}`);
  } catch {
    console.log(`${label} -> THREW`);
  }
}

console.log("== values");
const valueTexts = ['"plain"', '"with \\"quotes\\" and \\\\ and \\n"', "42", "-7", "0", "true", "false", "[]", "[ ]",
  '[1, 2, 3]', '["a", "b,c", "d\\"e"]', "[true, 1, \"x\"]", "  12  ", '"unterminated', '"bad \\q escape"', '"ends with \\',
  '"a" b', "12.5", "yes", "", "[1, 2", "[1, [2]]", "[1, , 2]", '[1, "x]', "[nope]", "+5", "1e3", '["a" "b"]', "- 3"];
for (const text of valueTexts) {
  guarded(`value ${text}`, () => outcome(parseValue(text, 7), formatValue));
}

console.log("== parse");
const GOOD = `
# production
[server]
host = "example.org"
port = 8443
tls = true

[limits]
allowed_origins = ["https://a.example", "https://b.example"]
max_body_kb = 2048

[log]
file = "/var/log/server.log"
level = "warn"
`;
const describeConfig = (config: Config): string => renderConfig(config).split("\n").join(" / ");
guarded("good", () => outcome(parseConfig(GOOD), describeConfig));
guarded("empty", () => outcome(parseConfig(""), (config) => `sections=${config.sections.size}`));
guarded("comments only", () => outcome(parseConfig("# a\n\n   # b\n"), (config) => `sections=${config.sections.size}`));
const good = parseConfig(GOOD);
if (good.ok) {
  const port = lookup(good.value, "server", "port");
  const file = lookup(good.value, "log", "file");
  console.log(`lines: port ${port?.line} file ${file?.line} missing ${lookup(good.value, "log", "nothing") === undefined}`);
}

const BAD = `orphan = 1
[server]
port = 80800
host = example.org
port = 81
[Server]
tls = maybe
[server]
workers = 2
name with space = 1
just some words
[limits
max_body_kb = "big"
[limits]
allowed_origins = ["a", 5, nope]
allowed_origins = ["a"]
[log]
level = "loud
file = "x" trailing
note = "bad \\x"
[]
[log]
level = "info"
9lives = 1
= 5
`;
guarded("bad", () => outcome(parseConfig(BAD), describeConfig));
guarded("one bad line", () => outcome(parseConfig("[a]\nx = 1\ny = ?\nz = 3"), describeConfig));
guarded("bad header then keys", () => outcome(parseConfig("[ok]\na = 1\n[Not Ok]\nb = 2\na = 3\n[ok]\nc = 4"), describeConfig));
guarded("no section at all", () => outcome(parseConfig("a = 1\nb = 2\n\nc"), describeConfig));

console.log("== override");
if (good.ok) {
  const base = good.value;
  for (const text of ["server.port=9000", "server.port = 9001", "cache.size=64", "log.level=\"debug\"", "limits.allowed_origins=[]",
    "server.port", "serverport=1", "server=port.1", "Server.port=1", "server.Port=1", "server.port=", "server.port=abc",
    "server.port=\"x", ".port=1", "server.=1", "server.port=[1, 2"]) {
    guarded(`override ${text}`, () => outcome(applyOverride(base, text), (config) => {
      const dot = text.indexOf(".");
      const section = text.slice(0, dot).trim();
      const key = text.slice(dot + 1, text.indexOf("=")).trim();
      const entry = lookup(config, section, key);
      return `${section}.${key}=${entry === undefined ? "?" : formatValue(entry.value)} line ${entry?.line}`;
    }));
  }
  console.log(`base unchanged: ${describeConfig(base) === describeConfig((parseConfig(GOOD) as { ok: true; value: Config }).value)}`);
}

console.log("== settings");
function settingsOf(name: string, text: string, overrides: string[] = []): void {
  guarded(`settings ${name}`, () => outcome(loadServerSettings(text, overrides), describeSettings));
}
settingsOf("good", GOOD);
settingsOf("good with overrides", GOOD, ["server.port=9000", "log.level=\"debug\"", "server.tls=false", "limits.allowed_origins=[]"]);
settingsOf("minimal", "[server]\nport = 1\n[log]\nfile = \"f\"");
settingsOf("limits at the edges", "[server]\nport = 65535\nworkers = 64\n[limits]\nmax_body_kb = 1048576\n[log]\nfile = \"f\"");
settingsOf("empty", "");
settingsOf("everything wrong",
  "[server]\nhost = 5\nport = 0\ntls = \"yes\"\nworkers = 65\n[limits]\nmax_body_kb = true\nallowed_origins = [\"a\", 2]\n[log]\nlevel = \"loud\"\nfile = []");
settingsOf("some wrong",
  "[log]\nlevel = 3\n[limits]\nallowed_origins = \"a\"\nmax_body_kb = 0\n[server]\nworkers = 0\nport = 65536");
settingsOf("parse problems hide the rest", "[server]\nport = 99999\nhost = nope\n[log]\nlevel = \"loud\"\nx", ["bad"]);
settingsOf("overrides fix it", "[server]\nport = 99999\n[log]\nlevel = \"loud\"", ["server.port=80", "log.level=\"error\"", "log.file=\"out.log\""]);
settingsOf("overrides break it", GOOD, ["server.port=0", "nonsense", "log.level=\"loud\"", "server.workers=abc", "server.host=\"h\"", "limits.x=1"]);
settingsOf("bad override is left out", GOOD, ["server.port=70000x", "server.workers=8"]);
settingsOf("bad overrides and missing settings", "[server]\ntls = true", ["a", "b.c=", "server.port=[1]"]);
if (good.ok) {
  guarded("readSettings good", () => outcome(readSettings(good.value), describeSettings));
}
const partial = parseConfig("[server]\nworkers = 100\n[log]\nlevel = \"debug\"");
if (partial.ok) {
  guarded("readSettings partial", () => outcome(readSettings(partial.value), describeSettings));
}
