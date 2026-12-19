import type { LlmsTxt } from "@pylonsync/react";

// app/llms.ts is served at /llms.txt, in llmstxt.org format.
const SITE = "https://rift.stack0.app";
const REPO = "https://github.com/stack0dev/rift";
const RAW = "https://raw.githubusercontent.com/stack0dev/rift/main";

export default function llms(): LlmsTxt {
  return {
    title: "Rift",
    summary:
      "Rift is a programming language for AI agents. The compiler checks a program after every edit, proves where a program can stop with an error, records every effect so a run replays exactly, and compiles to native code, WebAssembly, or C.",
    details: [
      `Install on macOS or Linux with \`curl -fsSL ${RAW}/scripts/install.sh | sh\`. On Windows, use \`irm ${RAW}/scripts/install.ps1 | iex\` in PowerShell.`,
      "The reference is in the binary. Run `rift guide --brief` for the short reference, or `rift guide` for the full language reference. The full guide lists every prelude function, effect, diagnostic code, and MCP tool, and a test keeps it in sync with the compiler.",
      "To edit a Rift project from an agent, attach the MCP server: `claude mcp add rift -- rift mcp /path/to/project` (add `--compact` to send the brief guide instead of the full guide in `initialize.instructions`; `tools/list` still exposes all 13 tools). All sessions on one project share one daemon. Each edit names the revision it read, and an edit against an old revision changes nothing.",
      "The CLI built from main accepts standalone statements. Use `rift run -e 'print(\"hello\")'` for inline code or `rift run -` to read source from standard input. Use `rift run FILE -- ARG` to pass an argument to a script.",
      "The compiler built from main supports checked ranges such as `type Port = refined I64(1, 65535)`. The constructor returns `Option<Port>`. A function can use `handle now_ms = fixed_time` to replace direct clock calls at compile time.",
      "For repeated calls, keep `rift run --batch FILE` open. Send one JSON object per line, such as `{\"args\":[\"Ada\"]}`. Read one JSON reply per request. Rift reuses the checked workspace while the source files match.",
      "Use `rift check --json .` for diagnostics with structured fixes, `rift fix .` to apply each fix that has one answer, `rift stops .` to list each place a program can stop as proved, open, or fails, and `rift run DIR --record FILE` / `--replay FILE` to record and replay a run.",
      "Rift syntax differs from other languages in ways that cause errors. Bindings are `const` and `var`, not `let` (with `+=`, `-=`, `*=` and `f\"...\"` string interpolation). Generic call type arguments are inferred locally from argument types (`list_length(xs)`, `map_get(m, k)`) and only need explicit `<T>` when uninferrable (such as `map_empty<Text, I64>()`). Functions declare their effects (`effects { io }`), 15 `std_*`/`web_*` modules load lazily with zero install, and every top-level definition starts at column 0. Read the brief guide before writing code.",
    ],
    sections: [
      {
        title: "Docs",
        links: [
          { title: "Website", url: `${SITE}/index.md`, notes: "This site as markdown" },
          { title: "Brief guide", url: `${REPO}/blob/main/docs/guide-brief.md`, notes: "Same text as `rift guide --brief`" },
          { title: "Full guide", url: `${REPO}/blob/main/docs/guide.md`, notes: "Same text as `rift guide`" },
          { title: "README", url: `${REPO}/blob/main/README.md`, notes: "Commands, platforms, latency numbers" },
        ],
      },
      {
        title: "Packages & Examples",
        links: [
          { title: "rlog", url: `${REPO}/tree/main/tools/rift-log`, notes: "Filter JSON Lines, select nested fields, and rank groups by count" },
          { title: "rift-web", url: `${REPO}/tree/main/packages/rift-web`, notes: "HTTP/HTTPS, WebSockets, SQLite, PostgreSQL over TLS, migrations, sessions, batteries (query/cache/jobs/mail/storage), and serverless Web Fetch WASM adapter" },
          { title: "rift-ui", url: `${REPO}/tree/main/packages/rift-ui`, notes: "Deterministic UI framework (WASM DOM/Expo + pure-Rift TrueType .ttf Retina & Metal renderer, widget kit, pixel visual regression diff, BFS explorer, and 7-tool MCP server)" },
          { title: "rift-browser", url: `${REPO}/tree/main/packages/rift-browser`, notes: "Pure-Rift headless agent browser (Arena DOM, CSS cascade, Flexbox/Grid layout & WCAG contrast auditor, PNG overlays, parallel external CSS/JS, QuickJS-NG + cooperative fetch() hydration, and 10-tool MCP server)" },
          { title: "rift-engine", url: `${REPO}/tree/main/packages/rift-engine`, notes: "Deterministic 2D/3D game engine (immutable ECS, JSON scenes, .obj meshes, 3D raycast, A* pathfinding, 2D tilemaps, procedural WAV audio, soft-lock prover, and macOS Metal host)" },
          { title: "rift-agent", url: `${REPO}/tree/main/packages/rift-agent`, notes: "General-purpose multi-provider coding agent written in Rift" },
          { title: "rift-3d", url: `${REPO}/tree/main/packages/rift-3d`, notes: "Pure-Rift 3D SDF/CSG CAD engine, exact-polygon roof mesh builder & validator, studio PNG raymarcher/raytracer, STL/OBJ/GLB export, and live web studio" },
          { title: "rift-ml", url: `${SITE}/ml`, notes: "Automatic differentiation, CPU and Metal training, WebAssembly inference, and a bank shot demo" },
          { title: "rift-vision", url: `${REPO}/tree/main/packages/rift-vision`, notes: "Pure-Rift PNG encode and stored-DEFLATE 8-bit RGB PNG decode, Gaussian, Sobel, Canny, Otsu, Hough lines, Manhattan orientation, connected components" },
          { title: "rift-std", url: `${REPO}/tree/main/packages/rift-std`, notes: "Pure-Rift std_json, std_path, std_url, std_csv, std_toml, std_regex, std_time, std_cli (all embedded lazily in the compiler with zero install)" },
        ],
      },
      {
        title: "Optional",
        links: [
          { title: "Showcase", url: `${REPO}/blob/main/docs/showcase.md`, notes: "An HTTP service with a race, found and replayed" },
          { title: "Scorecard", url: `${REPO}/blob/main/docs/scorecard.md`, notes: "Measured comparisons with Python, Node, Go, Rust, and TypeScript" },
        ],
      },
    ],
  };
}
