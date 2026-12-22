// The packages in the Rift repository. Each one has a page at /packages/<slug>.
// The text and examples come from the README of each package.

export type PackageDemo = "cad" | "vision" | "ui" | "config";

export type Package = {
  slug: string;
  name: string;
  /** One line for the package list. */
  summary: string;
  /** The first paragraph of the package page. */
  intro: string;
  /** The directory in the repository. */
  path: string;
  /** Commands that add the package to a project. Leave out for a package with no install step. */
  install?: string[];
  /** What the package contains. Each entry is a name and one sentence. */
  parts: readonly (readonly [string, string])[];
  /** Commands that run the package or its demo. */
  commands?: readonly (readonly [comment: string, command: string])[];
  example?: { file: string; source: string; note?: string };
  demo?: PackageDemo;
  /** A page on this site with more detail. */
  more?: { href: string; label: string };
};

export const PACKAGES: readonly Package[] = [
  {
    slug: "rift-std",
    name: "rift-std",
    summary: "Parse JSON, dates, URLs, paths, CSV and TOML.",
    intro:
      "The standard modules handle common data formats. Each function returns a Result or an Option for bad input. The compiler includes every module, so an import needs no install step.",
    path: "packages/rift-std",
    install: ["rift pkg init", "rift pkg add rift-std /path/to/rift/packages/rift-std", "rift pkg audit"],
    parts: [
      ["std_json", "Parse JSON, read typed fields, look up a path, and build objects."],
      ["std_time", "Convert timestamps to dates. Parse and format RFC 3339 and HTTP dates."],
      ["std_url", "Parse a URL, resolve a relative reference, and read query strings."],
      ["std_path", "Join and normalize POSIX paths. Use safe_join to reject path traversal."],
      ["std_cli", "Declare the options and flags of a command. Print the help text."],
      ["std_regex", "Match, search, capture, split and replace without exponential backtracking."],
      ["std_csv", "Read and write RFC 4180 CSV with quoted fields and headers."],
      ["std_toml", "Parse TOML configuration into typed values."],
    ],
    example: {
      file: "times.rift",
      source: `import std_time

const ts = std_time.parse_rfc3339("2024-02-29T12:34:56.5+05:30")?
const utc = std_time.format_rfc3339_ms(ts)      // "2024-02-29T07:04:56.500Z"
const http = std_time.format_http_date(ts)      // "Thu, 29 Feb 2024 07:04:56 GMT"
const span = std_time.format_duration(std_time.ms_of_hours(2) + std_time.ms_of_minutes(15))`,
      note: "Add the package to a project only to pin a version. A package module replaces the built-in copy.",
    },
    demo: "config",
  },
  {
    slug: "rift-web",
    name: "rift-web",
    summary: "Serve HTTP and WebSockets. Connect to SQLite or PostgreSQL.",
    intro:
      "Build an HTTP/1.1 app with data access that is scoped to a tenant. The same request handlers and parameterized SQL run on SQLite and PostgreSQL.",
    path: "packages/rift-web",
    install: ["rift new my-app --template web"],
    parts: [
      ["web_http", "Read requests with body and time limits. Match routes. Serve HTTP or HTTPS from a worker pool."],
      ["web_ws", "Upgrade a connection to a WebSocket. Send and receive text, binary and control frames."],
      ["web_sqlite, web_pg", "Run queries with bound parameters. Pool PostgreSQL connections and use LISTEN and NOTIFY."],
      ["web_query, web_migrate", "Build SQL without string concatenation. Apply migrations and verify their checksums."],
      ["web_auth, web_mw", "Sign and verify sessions. Add CORS, CSRF tokens, rate limits and access logs."],
      ["web_client, web_rpc", "Send HTTP and HTTPS requests with timeouts and retries. Call JSON RPC functions."],
      ["web_jobs, web_cache", "Run background jobs from a SQLite queue. Cache values with a time limit."],
      ["web_mail, web_storage", "Send email through an HTTP API. Store objects in memory, on disk or in S3."],
      ["web_webhook", "Sign webhook payloads and verify signatures in constant time."],
      ["web_edge", "Run a compiled handler on Vercel Functions, Cloudflare Workers, Deno, Bun or Node."],
    ],
    example: {
      file: "pool.rift",
      source: `const pool = web_pg.pool_open(cfg, "require", "ca.pem", 8)?
const conn = web_pg.pool_acquire_within(pool, 5000)?
match web_pg.query(conn, "SELECT 1", []) {
  Ok(out) => web_pg.pool_release(pool, out.conn)
  Err(_) => web_pg.pool_discard(pool, conn)
}
web_pg.pool_close(pool)`,
      note: "Use --template fullstack to create a Rift server with a React and TypeScript frontend.",
    },
  },
  {
    slug: "rift-ui",
    name: "rift-ui",
    summary: "Render a browser or mobile interface from a Rift state model.",
    intro:
      "Write the state, the update function and the view in Rift. The package compares two views and sends only the changes to the page. The same compiled app runs in a browser and in React Native.",
    path: "packages/rift-ui",
    install: ["rift pkg add rift-ui ./packages/rift-ui"],
    parts: [
      ["style", "Typed tokens for tone, spacing and alignment. The app contains no free-form CSS."],
      ["node", "A view is plain data. Each control names its action with a text ID."],
      ["audit_tree", "Find missing labels, missing actions, empty headings and duplicate keys."],
      ["diff", "Compare two views and return the smallest list of changes."],
      ["ssr", "Render a view as escaped HTML or as an accessibility tree."],
      ["app", "Replay a list of events from the first state and inspect each step."],
      ["runtime/dom.mjs", "Apply the changes to the browser DOM. The file has no dependencies."],
      ["runtime/expo.mjs", "Render the same app with React Native components."],
    ],
    commands: [
      ["Check the package and its examples", "rift check packages/rift-ui"],
      ["Build the demo as WebAssembly with JavaScript bindings", "rift build --wasm --js packages/rift-ui --entry demo.wasm_entry -o dist/ui_demo.wasm"],
    ],
    demo: "ui",
  },
  {
    slug: "rift-tui",
    name: "rift-tui",
    summary: "Build a terminal interface that an agent can read and control.",
    intro:
      "Describe a terminal screen with stacks, rows, cards, tables and inputs. The package lays out the screen and writes only the cells that changed. An agent can read the screen and send keys through MCP.",
    path: "packages/rift-tui",
    parts: [
      ["ui", "Stacks, rows, cards, modals, text, badges, progress bars, buttons, inputs, lists and tables."],
      ["layout", "Place each widget in a grid of cells. Find the widget at a position."],
      ["ansi", "Write the full screen or only the changed cells."],
      ["event", "Read keyboard and mouse input from the terminal."],
      ["headless", "Run an app without a terminal. Send keys and clicks, then read the screen as text."],
      ["mcp", "Serve screen_text, widget_tree, send_key, type_text, click and click_id over MCP."],
      ["tty", "Run the app in a live terminal."],
    ],
    commands: [
      ["Run the dashboard demo in a terminal", "rift run packages/rift-tui --entry demo.run"],
      ["Print an 80 by 24 text snapshot", "rift run packages/rift-tui --entry demo.run -- --headless"],
      ["Serve the running app over MCP", "rift run packages/rift-tui --entry demo.run -- --mcp"],
    ],
  },
  {
    slug: "rift-agent",
    name: "rift-agent",
    summary: "Run a coding agent with tools and session history.",
    intro:
      "A coding agent written in Rift. It works in a repository of any language. It calls OpenAI, Anthropic or Ollama models and keeps each session in a JSONL file.",
    path: "packages/rift-agent",
    parts: [
      ["agent_provider", "Adapters for the OpenAI, Anthropic and Ollama APIs."],
      ["agent_tools", "Read, write, edit, list, glob, grep and fetch inside the workspace."],
      ["Approval modes", "The default mode edits files in the workspace. The full-auto mode adds shell and MCP calls."],
      ["agent_session", "Read AGENTS.md or CLAUDE.md. Compact the context. Save and resume a session."],
      ["agent_loop", "Call tools across turns with a time limit. Detect a loop. Start a subagent."],
      ["main", "A command line and an interactive prompt."],
    ],
    commands: [
      ["Make one edit in a repository", `rift run packages/rift-agent -- --model claude-sonnet-4-6 --cwd /path/to/repo --prompt "Find and fix the off-by-one bug in parser.rs"`],
      ["Start an interactive session", "rift run packages/rift-agent -- --interactive --model claude-sonnet-4-6 --cwd ."],
      ["Use a local Ollama model", `rift run packages/rift-agent -- --model ollama:qwen2.5-coder --cwd . --prompt "Summarize the architecture of this repo"`],
    ],
  },
  {
    slug: "rift-3d",
    name: "rift-3d",
    summary: "Model parts, render images and export meshes.",
    intro:
      "Model a part from boxes, cylinders and other shapes. Render a picture on the CPU. Export a mesh for a 3D printer or a browser. The package needs no GPU.",
    path: "packages/rift-3d",
    install: ["rift pkg add rift-3d /path/to/rift/packages/rift-3d"],
    parts: [
      ["sdf", "Combine, cut, bevel, shell, mirror and repeat shapes."],
      ["render", "Render a part with studio lights and soft shadows on all CPU cores."],
      ["mesh", "Extract a watertight mesh. Export STL, OBJ or GLB."],
      ["poly", "Triangulate a polygon with holes."],
      ["scene", "Export a scene with materials and textures as GLB or OBJ."],
      ["roof", "Build a house model from roof facets. Find gaps and overlaps, then solve for a closed roof."],
      ["png", "Encode an 8-bit RGB PNG."],
    ],
    commands: [
      ["Check the package and run its 40 examples", "rift check packages/rift-3d"],
      ["Render the demo parts and export meshes", "rift run --max-steps 5000000000 --entry demo.main packages/rift-3d"],
    ],
    demo: "cad",
  },
  {
    slug: "rift-vision",
    name: "rift-vision",
    summary: "Find edges, lines and shapes in images.",
    intro:
      "Process images in Rift. The package compiles to native code or to a WebAssembly module with no imports.",
    path: "packages/rift-vision",
    install: ["rift pkg add rift-vision path/to/packages/rift-vision"],
    parts: [
      ["image", "Gray and RGB images. Resize, crop and draw. Encode a PNG."],
      ["filters", "Gaussian blur, Sobel gradients, Canny edges, Otsu threshold, dilate and erode."],
      ["features", "Find lines with a Hough transform. Estimate the main angle. Label connected shapes."],
      ["demo", "Draw a rotated roof, then find its edges, lines, angle and shapes."],
    ],
    commands: [
      ["Check the package", "rift check packages/rift-vision"],
      ["Run the demo", "rift run --max-steps 500000000 --entry demo.main packages/rift-vision"],
    ],
    demo: "vision",
  },
  {
    slug: "rift-ml",
    name: "rift-ml",
    summary: "Train small models with automatic differentiation.",
    intro:
      "Train small neural networks in Rift. A tape records each operation and computes the gradients. The CPU package has no dependencies.",
    path: "packages/rift-ml",
    install: ["rift pkg add rift-ml /path/to/rift/packages/rift-ml"],
    parts: [
      ["ml.tape", "Record operations in order. Start a new tape for each training step."],
      ["ml.variable, ml.constant", "Mark the weights as variables. Mark the inputs and targets as constants."],
      ["ml.matmul, ml.mse", "Build a prediction and a loss."],
      ["ml.backward, ml.sgd", "Compute the gradients and update the weights."],
    ],
    example: {
      file: "step.rift",
      source: `const prediction = ml.matmul(inout t, x, w)
const loss = ml.mse(inout t, prediction, y)
const gradients = ml.backward(t, loss)
const next = ml.sgd(t, gradients, w, 0.0625)`,
    },
    more: { href: "/ml", label: "See the bank shot demo and the training times" },
  },
  {
    slug: "rift-ml-metal",
    name: "rift-ml-metal",
    summary: "Train rift-ml models on an Apple GPU.",
    intro:
      "Train a rift-ml tape on an Apple GPU with float32 arithmetic. This optional package needs macOS, a Metal GPU and the Apple SDK. The CPU package does not depend on it.",
    path: "packages/rift-ml-metal",
    parts: [
      ["metal.train", "Run a number of updates on the GPU. Pass zero steps to compute gradients only."],
      ["metal.train_batches", "Change the inputs between updates with one array per batch."],
      ["metal.weight, metal.gradient", "Read a weight or a gradient after training."],
      ["test.sh", "Compare the CPU and GPU loss, gradients and updates."],
    ],
    commands: [
      ["Build the native bridge", "sh packages/rift-ml-metal/build.sh"],
      ["Build the bridge and run the checks", "sh packages/rift-ml-metal/test.sh"],
    ],
    example: {
      file: "fit.rift",
      source: `module fit

import ml
import metal

function main() -> Result<Unit, Text> effects { io, ffi } {
  var t = ml.tape()
  const x = ml.constant(inout t, array_of_rows([[2.0]]))
  const target = ml.constant(inout t, array_of_rows([[4.0]]))
  const w = ml.variable(inout t, array_of_rows([[0.0]]))
  const predicted = ml.matmul(inout t, x, w)
  const loss = ml.mse(inout t, predicted, target)
  const run = metal.train(t, loss, 5, 0.0625)?
  const weight = metal.need<Array>(metal.weight(run, w))?
  print(run.device + " " + text_of_array(weight))
  return Ok(())
}`,
      note: "After five updates the weight is 1.9375.",
    },
    more: { href: "/ml#training", label: "Compare the GPU training times with PyTorch" },
  },
  {
    slug: "rift-react",
    name: "@rift/react",
    summary: "Call a Rift server or a Rift Wasm module from React.",
    intro:
      "An ESM package for React 18 or later. It sends typed HTTP requests to a Rift server, reads event streams and WebSockets, and loads a Rift WebAssembly module.",
    path: "packages/rift-react",
    install: ["cd packages/rift-react", "npm install", "npm run build"],
    parts: [
      ["createRiftClient", "Send get, post, put, patch and delete requests. Each call returns a result with a value or an error."],
      ["useRiftQuery", "Load data by key. Components with the same key share one request."],
      ["useRiftAction", "Run a write. Refresh the matching queries when it succeeds."],
      ["useRiftStream", "Read a server-sent event stream."],
      ["useRiftSocket", "Open a WebSocket with typed messages. Reconnect after a disconnect."],
      ["useRiftWasm", "Load a Rift WebAssembly module once and call its functions."],
      ["hydrateRiftIslands", "Mount React components in HTML that a Rift server rendered."],
    ],
    example: {
      file: "room.tsx",
      source: `type Note = { title: string };

function Room({ url }: { url: string }) {
  const { status, lastMessage, send } = useRiftSocket<Note, Note>(url, { reconnect: true });
  return <button disabled={status !== "open"} onClick={() => send({ title: "Hello" })}>
    {lastMessage?.title ?? "Send note"}
  </button>;
}`,
    },
  },
];

/** Programs in the repository that are not packages. */
export const TOOLS = [
  ["rlog", "Filter JSON logs and count values of a field.", "tools/rift-log"],
  ["rift search", "Build a text index in parallel and rank matches with BM25.", "tools/rift-search"],
  ["rift-coder", "Run a local model with the Rift guide and MCP tools.", "tools/rift-coder"],
  ["vs code and grok build", "Check and repair code in your editor.", "editors/vscode"],
] as const;

export function findPackage(slug: string): Package | undefined {
  return PACKAGES.find((p) => p.slug === slug);
}
