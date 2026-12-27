import type { LlmsTxt } from "@pylonsync/react";

// app/llms.ts is served at /llms.txt, in llmstxt.org format.
const SITE = "https://rift.stack0.app";
const REPO = "https://github.com/stack0dev/rift";
const RAW = "https://raw.githubusercontent.com/stack0dev/rift/main";

export default function llms(): LlmsTxt {
  return {
    title: "Rift",
    summary:
      "Rift is a programming language for AI agents. The compiler checks a program after every edit, proves where a program can stop with an error, records every effect so a run replays exactly, and compiles to native code, WebAssembly, or C. Compiled Rift runs close to Rust on the scorecard benchmarks. Tasks and typed channels are part of the language.",
    details: [
      `Install on macOS or Linux with \`curl -fsSL ${RAW}/scripts/install.sh | sh\`. On Windows, use \`irm ${RAW}/scripts/install.ps1 | iex\` in PowerShell.`,
      "The reference is in the binary. Run `rift guide --brief` for the short reference, or `rift guide` for the full language reference. The full guide lists every prelude function, effect, diagnostic code, and MCP tool, and a test keeps it in sync with the compiler.",
      "To edit a Rift project from an agent, attach the MCP server: `claude mcp add rift -- rift mcp /path/to/project` (add `--compact` to send the brief guide instead of the full guide in `initialize.instructions`; `tools/list` still exposes all 15 tools). All sessions on one project share one daemon. Each edit names the revision it read, and an edit against an old revision changes nothing.",
      "The CLI built from main accepts standalone statements. Use `rift run -e 'print(\"hello\")'` for inline code or `rift run -` to read source from standard input. Use `rift run FILE -- ARG` to pass an argument to a script.",
      "The compiler built from main supports checked ranges such as `type Port = refined I64(1, 65535)`. The constructor returns `Option<Port>`. Range bases include I64, I32, U32 and U8. Use `handle now_ms = fixed_time` to replace clock calls and clock function values in one definition. Pass the function value to other services to share the replacement.",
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
          { title: "rift-std", url: `${SITE}/packages/rift-std`, notes: "std_json, std_path, std_url, std_csv, std_toml, std_regex, std_time, std_cli. The compiler includes every module, so an import needs no install step" },
          { title: "rift-web", url: `${SITE}/packages/rift-web`, notes: "HTTP and HTTPS, WebSockets, SQLite, PostgreSQL over TLS, migrations, sessions, queries, cache, jobs, mail, storage, and a Web Fetch adapter for Wasm handlers" },
          { title: "rift-ui", url: `${SITE}/packages/rift-ui`, notes: "UI framework that compiles to a Wasm module for the DOM and React Native. Also renders PNG, runs in a macOS window and on iOS, compares screenshots, and has an MCP server" },
          { title: "rift-browser", url: `${SITE}/packages/rift-browser`, notes: "Headless browser with CSS layout, accessibility and contrast checks, PNG screenshots, optional QuickJS-NG scripts, and an MCP server" },
          { title: "rift-engine", url: `${SITE}/packages/rift-engine`, notes: "Deterministic 2D and 3D game engine with JSON scenes, .obj meshes, pathfinding, WAV audio, headless playtests, and a GPU window for macOS and the browser" },
          { title: "rift-native", url: `${SITE}/packages/rift-native`, notes: "Window, input, and Metal drawing for macOS and iOS, and WebGPU in the browser" },
          { title: "rift-sheet", url: `${SITE}/packages/rift-sheet`, notes: "Spreadsheet app for macOS, iOS, and the browser" },
          { title: "rift-chat", url: `${SITE}/packages/rift-chat`, notes: "Chat app for Claude on macOS and iOS" },
          { title: "rift-film", url: `${SITE}/packages/rift-film`, notes: "Films as Rift programs, with music, checks, and MP4 output on macOS" },
          { title: "rift-world", url: `${SITE}/packages/rift-world`, notes: `A snowy shore and green hills to walk through in a browser, drawn with WebGPU. See ${SITE}/shore and ${SITE}/hills` },
          { title: "rift-tui", url: `${SITE}/packages/rift-tui`, notes: "Terminal UI framework with a headless driver and an MCP server that reads the screen and sends keys" },
          { title: "rift-agent", url: `${SITE}/packages/rift-agent`, notes: "Coding agent written in Rift for OpenAI, Anthropic and Ollama models" },
          { title: "rift-3d", url: `${SITE}/packages/rift-3d`, notes: "3D SDF and CSG modeling, roof mesh builder and validator, PNG renderer, and STL, OBJ and GLB export" },
          { title: "rift-vision", url: `${SITE}/packages/rift-vision`, notes: "PNG encode and decode, Gaussian, Sobel, Canny, Otsu, Hough lines, orientation, connected components" },
          { title: "rift-ml", url: `${SITE}/packages/rift-ml`, notes: `Automatic differentiation and CPU training. See ${SITE}/ml for the bank shot demo` },
          { title: "rift-ml-metal", url: `${SITE}/packages/rift-ml-metal`, notes: "Train a rift-ml tape on an Apple GPU" },
          { title: "@rift/react", url: `${SITE}/packages/rift-react`, notes: "React hooks for Rift HTTP servers, event streams, WebSockets and Wasm modules" },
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
