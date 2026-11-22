import { parseConfig, renderConfig } from "./parser.ts";
import { describeSettings, loadServerSettings } from "./settings.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const good = `
# production
[server]
host = "example.org"
port = 8443
tls = true

[limits]
allowed_origins = ["https://a.example", "https://b.example"]

[log]
file = "/var/log/server.log"
`;

const bad = `
[server]
port = 80800
host = example.org
[log]
level = "loud"
`;

function show(name: string, text: string, overrides: string[]): void {
  const result = loadServerSettings(text, overrides);
  if (result.ok) {
    console.log(`${name}: ${describeSettings(result.value)}`);
    return;
  }
  for (const issue of result.issues) {
    console.log(`${name}: line ${issue.line}: ${issue.code}`);
  }
}

show("good", good, []);
show("good with overrides", good, ["server.port=9000", "log.level=\"debug\""]);
show("bad", bad, []);
const parsed = parseConfig(good);
if (parsed.ok) {
  console.log(renderConfig(parsed.value));
}
