import { ConfigError } from "./values.ts";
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
  try {
    console.log(`${name}: ${describeSettings(loadServerSettings(text, overrides))}`);
  } catch (error) {
    if (error instanceof ConfigError) {
      console.log(`${name}: line ${error.line}: ${error.code}`);
    } else {
      throw error;
    }
  }
}

show("good", good, []);
show("good with overrides", good, ["server.port=9000", "log.level=\"debug\""]);
show("bad", bad, []);
console.log(renderConfig(parseConfig(good)));
