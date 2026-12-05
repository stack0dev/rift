import React from "react";
import { FeatureShowcase } from "@/components/feature-showcase";
import { InstallBar } from "@/components/install-bar";
import { RiftCode } from "@/components/rift-code";
import { RiftUiDemo } from "@/components/rift-ui-demo";
import { Cmd, Terminal, Tone } from "@/components/terminal";
import { WasmPlayground } from "@/components/wasm-playground";
import type { Metadata } from "@pylonsync/react";

const SITE = "https://rift.stack0.app";
const TITLE = "Rift";
const DESCRIPTION =
  "Rift checks types, effects, contracts, and laws in milliseconds, proves where a program can stop, replays every effect deterministically, and compiles to native code, WebAssembly, or freestanding C11.";
const OG_IMAGE_ALT = "Rift. A programming language for AI agents.";

export const metadata: Metadata = {
  title: TITLE,
  description: DESCRIPTION,
  canonical: `${SITE}/`,
  openGraph: {
    type: "website",
    url: `${SITE}/`,
    siteName: "Rift",
    title: TITLE,
    description: DESCRIPTION,
    image: `${SITE}/og.png`,
    imageType: "image/png",
    imageWidth: 1200,
    imageHeight: 630,
    imageAlt: OG_IMAGE_ALT,
  },
  twitter: {
    card: "summary_large_image",
    title: TITLE,
    description: DESCRIPTION,
    image: `${SITE}/og.png`,
    imageAlt: OG_IMAGE_ALT,
  },
  icons: {
    icon: { url: "/favicon.svg", type: "image/svg+xml" },
    apple: { url: "/apple-touch-icon.png", sizes: "180x180" },
  },
};

// The page reads no request data, so every visitor gets the same cached render until the next deploy.
export const dynamic = "force-static";
export const inlineCss = true;

const REPO = "https://github.com/stack0dev/rift";

export const HERO_RIFT = `module ledger

type Receipt = record {
  remaining: I64
  debited: I64
}

type DebitErr = union {
  InsufficientFunds(I64)
}

function debit(balance: I64, amount: I64) -> Result<Receipt, DebitErr>
requires balance >= 0 && amount > 0
example debit(100, 40) == Ok(Receipt { remaining: 60, debited: 40 })
example debit(25, 40) == Err(DebitErr.InsufficientFunds(25))
{
  if balance < amount {
    return Err(DebitErr.InsufficientFunds(balance))
  }
  return Ok(Receipt { remaining: balance - amount, debited: amount })
}

function report(balance: I64, amount: I64) -> Unit
effects { io }
requires balance >= 0 && amount > 0
{
  match debit(balance, amount) {
    Ok(r) => print("remaining: " + text_of_int(r.remaining))
    Err(DebitErr.InsufficientFunds(have)) => print("short: " + text_of_int(have))
  }
}`;

// CPU seconds, best of five. Source: docs/scorecard.md, "Run speed and memory use".
const BENCH: [string, number, number, number, number, number][] = [
  ["fib", 0.01, 0.19, 0.02, 0.0, 0.0],
  ["loop", 0.3, 8.6, 0.31, 0.27, 0.27],
  ["sieve", 0.02, 1.34, 0.08, 0.01, 0.01],
  ["wordfreq", 0.11, 0.4, 0.28, 0.08, 0.05],
  ["sort", 0.01, 0.27, 0.41, 0.1, 0.01],
  ["json", 0.09, 0.23, 0.09, 0.53, 0.05],
  ["strings", 0.31, 0.63, 0.54, 1.53, 1.01],
  ["trees", 0.13, 0.62, 0.1, 0.72, 0.08],
  ["nbody", 0.03, 1.32, 0.03, 0.01, 0.0],
  ["records", 0.06, 0.44, 0.07, 0.02, 0.01],
];

const TARGETS: [string, React.ReactNode][] = [
  [
    "Native JIT",
    <>
      <code>rift run</code> compiles each function to arm64 or x86_64 machine code on macOS and Linux (
      <code>typed</code>, default). The typed interpreter (<code>tir</code>) and bytecode oracle (<code>off</code>) run
      with matching semantics on every supported platform.
    </>,
  ],
  [
    "Native binary",
    <>
      <code>rift build -o app</code> writes a standalone executable with the full runtime. Adding <code>--aot-c</code>{" "}
      compiles reachable typed IR to C99 through <code>cc -O3</code> with proved checks omitted and direct{" "}
      <code>extern &quot;C&quot;</code> calls.
    </>,
  ],
  [
    "WebAssembly",
    <>
      <code>rift build --wasm --js</code> emits a WebAssembly 1.0 binary with WASI preview1 support, an ES module (
      <code>.mjs</code>), and TypeScript declarations (<code>.d.ts</code>) directly in Rust with no external toolchain.
    </>,
  ],
  [
    "Freestanding C11",
    <>
      <code>rift build --freestanding --deny-open</code> compiles <code>profile system</code> modules with no libc and
      no heap, verifying every <code>repr(C)</code> layout with <code>_Static_assert</code>.
    </>,
  ],
];

const PLATFORMS: [string, string, string, string][] = [
  ["macOS (arm64, x86_64)", "Full", "Native JIT (typed)", "Tasks, channels, select, timers (kqueue)"],
  ["Linux (arm64, x86_64)", "Full", "Native JIT (typed)", "Tasks, channels, select, timers (epoll)"],
  ["Windows (x86_64)", "Full", "Typed interpreter (tir), bytecode (off)", "Tasks, channels, select, timers (Win64 stacks, WSAPoll)"],
  ["FreeBSD", "Full", "Typed interpreter (tir), bytecode (off)", "Tasks, timers (kqueue); channels and waiting select stop with an error"],
];

function Section({ id, title, children }: { id: string; title: string; children: React.ReactNode }) {
  return (
    <section id={id} className="border-rule prose-code scroll-mt-14 border-t py-11 sm:py-14">
      <h2 className="mb-3 text-[22px] leading-[1.3] font-semibold tracking-[-0.015em]">{title}</h2>
      {children}
    </section>
  );
}

function P({ children, tone = "fg" }: { children: React.ReactNode; tone?: "fg" | "muted" }) {
  return <p className={`mb-4 max-w-[66ch] ${tone === "muted" ? "text-muted" : ""}`}>{children}</p>;
}

function Note({ children }: { children: React.ReactNode }) {
  return <p className="text-faint max-w-[66ch] text-[13.5px]">{children}</p>;
}

export default function Home() {
  return (
    <>
      <header className="border-rule bg-bg/85 sticky top-0 z-10 border-b backdrop-blur-md backdrop-saturate-150">
        <div className="mx-auto flex h-14 max-w-[1040px] items-center justify-between px-4 sm:px-6">
          <a href="#" className="flex items-center gap-2.5 font-semibold tracking-[-0.01em] no-underline">
            <svg viewBox="0 0 32 32" aria-hidden="true" className="size-[22px]" fill="currentColor">
              <path d="M6 1H20L7 31H6A5 5 0 0 1 1 26V6A5 5 0 0 1 6 1Z" />
              <path d="M26 31H12L25 1H26A5 5 0 0 1 31 6V26A5 5 0 0 1 26 31Z" />
            </svg>
            Rift
          </a>
          <nav className="text-muted flex gap-5 text-sm sm:gap-6">
            {/* Section links stay off small screens; the page scrolls to them. */}
            <a className="hover:text-fg hidden no-underline sm:inline" href="#features">Features</a>
            <a className="hover:text-fg hidden no-underline sm:inline" href="#ui">Rift UI</a>
            <a className="hover:text-fg hidden no-underline md:inline" href="#playground">Live WASM</a>
            <a className="hover:text-fg hidden no-underline sm:inline" href="#speed">Speed</a>
            <a className="hover:text-fg hidden no-underline md:inline" href="#targets">Targets</a>
            <a className="hover:text-fg hidden no-underline md:inline" href="#ecosystem">Ecosystem</a>
            <a className="hover:text-fg no-underline" href={`${REPO}/blob/main/docs/guide.md`}>Guide</a>
            <a className="hover:text-fg no-underline" href={REPO}>Source</a>
          </nav>
        </div>
      </header>

      <div className="mx-auto max-w-[1040px] px-4 sm:px-6">
        <main>
          <div className="py-8 sm:pt-14 sm:pb-14">
            <h1 className="mb-4 max-w-[20ch] text-[clamp(34px,6vw,48px)] leading-[1.08] font-semibold tracking-[-0.03em]">
              A programming language for AI agents.
            </h1>
            <p className="text-muted mb-8 max-w-[62ch] text-[17px] sm:text-lg">
              Rift checks types, effects, contracts, and laws in milliseconds after every edit. It proves where a program
              can stop, replays every effect deterministically, and compiles to native code, WebAssembly, or freestanding
              C11.
            </p>

            <InstallBar />

            <dl className="panel mt-4 grid grid-cols-2 overflow-hidden rounded-[14px] sm:grid-cols-4">
              {[
                ["Version", "0.2.0"],
                ["Runs on", "macOS, Linux, Windows"],
                ["Rust dependencies", "1 (libc)"],
                ["Compiles to", "native, Wasm, C11"],
              ].map(([label, value], i) => (
                <div
                  key={label}
                  className={`border-rule min-w-0 px-4 py-3 sm:px-[18px] ${i % 2 === 1 ? "border-l" : ""} ${
                    i >= 2 ? "border-t sm:border-t-0 sm:border-l" : ""
                  }`}
                >
                  <dt className="text-muted text-xs">{label}</dt>
                  <dd className="truncate font-mono text-[13.5px] font-medium tracking-[-0.02em]">{value}</dd>
                </div>
              ))}
            </dl>

            <div className="mt-9 grid grid-cols-1 items-start gap-4 lg:grid-cols-[1.12fr_0.88fr]">
              <RiftCode name="ledger.rift" source={HERO_RIFT} className="my-0" />
              <Terminal className="my-0">
                <Cmd>rift check --deny-open .</Cmd>
                <Tone tone="ok">0 error(s), 0 lint(s), 0 of 2 example(s) failed</Tone>
                {"\n"}
                <Tone tone="dim">in 278 definition(s), 1 file(s), 1.1 ms</Tone>
                {"\n"}
                <Tone tone="dim">stops: 2 sites, 2 proved, 0 open, 0 fail</Tone>
                {"\n\n"}
                <Cmd>rift stops .</Cmd>
                ledger.debit{"  "}./ledger.rift:20:34 overflow `-`{"       "}
                <Tone tone="ok">proved</Tone>
                {"\n"}
                ledger.report ./ledger.rift:27:9{"  "}requires `debit`{"  "}
                <Tone tone="ok">proved</Tone>
              </Terminal>
            </div>
          </div>

          <Section id="features" title="Inside the language">
            <FeatureShowcase />
          </Section>

          <Section id="ui" title="Rift UI in 66 KB of WebAssembly">
            <P>
              The task board below is written in Rift with{" "}
              <a href={`${REPO}/tree/main/packages/rift-ui`}>rift-ui</a> and compiled to one Wasm binary. Every keystroke
              and click goes into the binary. It updates the state, renders the view, diffs it against the last one,
              audits it for accessibility, and renders the server HTML. The page only applies the patches it returns.
            </P>
            <P tone="muted">
              The only JavaScript is <code>dom.mjs</code>, a 222-line patcher with no dependencies. The readouts are live:
              run the stress test and watch the memory stay the same.
            </P>
            <div className="mt-7">
              <RiftUiDemo />
            </div>
          </Section>

          <Section id="playground" title="Try Rift live in WebAssembly">
            <P tone="muted">
              Both demos below are pure Rift packages compiled directly to standalone WebAssembly 1.0 by{" "}
              <code>rift build --wasm --js</code> and executed locally in your browser with no server or external
              JavaScript libraries.
            </P>
            <WasmPlayground />
          </Section>

          <Section id="speed" title="Check speed and run speed">
            <P>
              Every top-level definition starts at column 0, so files split into definitions without parsing. Signatures
              are explicit and type arguments are written at call sites, so each body checks against signatures alone.
              Editing a body re-checks only that body.
            </P>
            <div className="screen my-7 grid grid-cols-1 overflow-hidden rounded-[14px] sm:grid-cols-3">
              {[
                ["85", "ms", "Cold check of 100,268 definitions, 1.19 million lines"],
                ["0.011", "ms", "Body edit re-checked in store, p99"],
                ["10.6", "ms", "Edit transaction written to disk, 500 files, p99"],
              ].map(([value, unit, label], i) => (
                <div
                  key={label}
                  className={`border-screen-rule px-5 pt-[18px] pb-4 ${i > 0 ? "border-t sm:border-t-0 sm:border-l" : ""}`}
                >
                  <b className="readout-value block text-[34px]">
                    {value}
                    <small>{unit}</small>
                  </b>
                  <span className="text-screen-dim mt-1.5 block text-[13px] leading-[1.45]">{label}</span>
                </div>
              ))}
            </div>
            <Note>
              Measured with <code>rift bench --defs 100000</code> on an Apple M3 Ultra with 28 threads.
            </Note>

            <h3 className="mt-10 mb-3 text-[17px] font-semibold tracking-[-0.01em]">Runtime benchmarks</h3>
            <P tone="muted">
              CPU seconds, best of five runs across the ten programs in <code>bench/lang</code>. Rift is faster than
              Python on all ten programs, faster than Node on seven, faster than Go on four, and faster than Rust on one.
            </P>
            <div className="mt-5 mb-3 overflow-x-auto">
              <table className="w-full border-collapse text-sm tabular-nums">
                <thead>
                  <tr>
                    {["Program", "Rift", "Python", "Node", "Go", "Rust"].map((h, i) => (
                      <th
                        key={h}
                        className={`border-rule border-b px-3 py-2.5 text-xs font-medium tracking-[0.06em] whitespace-nowrap uppercase first:pl-0 last:pr-0 ${
                          i === 0 ? "text-left" : "text-right"
                        } ${i === 1 ? "text-fg font-semibold" : "text-faint"}`}
                      >
                        {h}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {BENCH.map(([program, ...times]) => (
                    <tr key={program}>
                      <td className="border-rule border-b py-2.5 pr-3 font-mono text-[13px]">{program}</td>
                      {times.map((t, i) => (
                        <td
                          key={i}
                          className={`border-rule border-b px-3 py-2.5 text-right whitespace-nowrap last:pr-0 ${
                            i === 0 ? "text-fg font-semibold" : "text-muted"
                          }`}
                        >
                          {t.toFixed(2)}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <Note>
              Apple M3 Ultra, 2026-11-12. Python 3.13.7, Node 22.19.0, Go 1.25.4, Rust 1.98.1. Full figures and memory
              use are in <a href={`${REPO}/blob/main/docs/scorecard.md`}>docs/scorecard.md</a>.
            </Note>
          </Section>

          <Section id="targets" title="Execution and build targets">
            <dl className="mt-5 grid grid-cols-1 sm:grid-cols-[180px_1fr]">
              {TARGETS.map(([name, text]) => (
                <div key={name} className="contents">
                  <dt className="border-rule border-t pt-3.5 font-medium sm:py-3.5">{name}</dt>
                  <dd className="text-muted [&_code]:text-fg pb-3.5 sm:border-rule sm:border-t sm:pt-3.5">{text}</dd>
                </div>
              ))}
            </dl>
          </Section>

          <Section id="ecosystem" title="Web, packages, editors, and agents">
            <div className="mt-6 grid grid-cols-1 gap-x-10 gap-y-8 md:grid-cols-2">
              <div className="border-rule border-t pt-4">
                <h3 className="mb-2 text-[16px] font-semibold">
                  <a href={`${REPO}/tree/main/packages/rift-web`}>rift-web</a>
                </h3>
                <p className="text-muted text-[14.5px] leading-[1.6]">
                  HTTP/1.1 and HTTPS servers (<code>web_http</code>), RFC 6455 WebSockets (<code>web_ws</code>), SQLite (
                  <code>web_sqlite</code>), and PostgreSQL with SCRAM-SHA-256, TLS, actor-backed pooling (
                  <code>PgPool</code>), and <code>LISTEN</code>/<code>NOTIFY</code> (<code>web_pg</code>). Also ships
                  checksum-verified migrations (<code>web_migrate</code>), an HTTP/HTTPS client (<code>web_client</code>),
                  CORS, CSRF, rate-limit, and static-file middleware (<code>web_mw</code>), signed sessions (
                  <code>web_auth</code>), and auto-escaping HTML (<code>web_html</code>).
                </p>
              </div>

              <div className="border-rule border-t pt-4">
                <h3 className="mb-2 text-[16px] font-semibold">
                  <a href={`${REPO}/tree/main/packages/rift-react`}>@rift/react</a> and <code>rift ts-types</code>
                </h3>
                <p className="text-muted text-[14.5px] leading-[1.6]">
                  Run compiled Rift validation modules in React through WebAssembly with <code>useRiftWasm</code>, call
                  HTTP and WebSocket endpoints with <code>useRiftQuery</code>, <code>useRiftAction</code>,{" "}
                  <code>useRiftStream</code>, and <code>useRiftSocket</code>, or hydrate server-rendered islands. Generate
                  WASM or <code>--json</code> HTTP wire declarations with <code>rift ts-types</code>.
                </p>
              </div>

              <div className="border-rule border-t pt-4">
                <h3 className="mb-2 text-[16px] font-semibold">
                  Content-addressed packages (<code>rift pkg</code>)
                </h3>
                <p className="text-muted text-[14.5px] leading-[1.6]">
                  <code>rift pkg init</code>, <code>add</code>, <code>audit</code>, <code>sign</code>,{" "}
                  <code>verify</code>, and <code>upgrade</code> pin local paths, Git commits, or archives by SHA-256 in{" "}
                  <code>rift.lock</code> with a shared <code>~/.rift/store/</code> cache. No install-time scripts run,
                  Ed25519 keys sign revisions, and upgrades block new effects or <code>extern &quot;C&quot;</code>{" "}
                  bindings unless <code>--allow-new-authority</code> is passed.
                </p>
              </div>

              <div className="border-rule border-t pt-4">
                <h3 className="mb-2 text-[16px] font-semibold">
                  <a href={`${REPO}/tree/main/packages/rift-3d`}>rift-3d</a> and{" "}
                  <a href={`${REPO}/tree/main/packages/rift-vision`}>rift-vision</a>
                </h3>
                <p className="text-muted text-[14.5px] leading-[1.6]">
                  Zero-dependency pure-Rift 3D SDF/CSG CAD, multi-core studio PNG raymarching, watertight binary STL,
                  OBJ, and glTF 2.0 (<code>.glb</code>) export, plus an interactive{" "}
                  <a href={`${REPO}/tree/main/packages/rift-3d-examples/studio`}>live web CAD studio</a>.{" "}
                  <code>rift-vision</code> adds pure-Rift PNG encoding and stored-DEFLATE 8-bit RGB PNG decoding,
                  Gaussian, Sobel, Canny, Otsu, Hough line detection, Manhattan orientation, and connected components —
                  native JIT or standalone <code>--wasm --js</code>.
                </p>
              </div>

              <div className="border-rule border-t pt-4">
                <h3 className="mb-2 text-[16px] font-semibold">
                  <a href={`${REPO}/tree/main/packages/rift-std`}>rift-std</a>, native LLMs, and{" "}
                  <a href={`${REPO}/tree/main/tools/rift-coder`}>rift-coder</a>
                </h3>
                <p className="text-muted text-[14.5px] leading-[1.6]">
                  Pure-Rift standard modules (<code>std_path</code>, <code>std_url</code>, <code>std_csv</code>,{" "}
                  <code>std_toml</code>, <code>std_regex</code>, <code>std_time</code>, <code>std_cli</code>), pure-Rift{" "}
                  <a href={`${REPO}/tree/main/examples/microgpt`}>microgpt</a>,{" "}
                  <a href={`${REPO}/tree/main/examples/gpt2`}>GPT-2</a>, and{" "}
                  <a href={`${REPO}/tree/main/examples/qwen`}>Qwen2.5</a> inference demos, and{" "}
                  <code>tools/rift-coder</code> for MLX SFT/GRPO training and local-model evaluation with Rift&apos;s
                  live verifier.
                </p>
              </div>

              <div className="border-rule border-t pt-4">
                <h3 className="mb-2 text-[16px] font-semibold">
                  <a href={`${REPO}/tree/main/editors/vscode`}>VS Code and Grok Build</a> + <code>rift mcp</code>
                </h3>
                <p className="text-muted text-[14.5px] leading-[1.6]">
                  The editor extension runs <code>rift lsp</code> for diagnostics, hover, go-to-definition, quick fixes,
                  formatting, and document outline. For coding agents, <code>rift mcp</code> (with{" "}
                  <code>--compact</code> to send the brief guide instead of the full guide in{" "}
                  <code>initialize.instructions</code>; <code>tools/list</code> still exposes all 13 tools) shares one
                  daemon per project with optimistic revision transactions, dry-run replay diffs, and{" "}
                  <code>rift guide --brief</code> (~2,500 tokens).
                </p>
              </div>
            </div>
          </Section>

          <Section id="start" title="Platforms and quickstart">
            <div className="mt-4 mb-8 overflow-x-auto">
              <table className="w-full border-collapse text-sm">
                <thead>
                  <tr>
                    {["Platform", "Checker & AOT", "Execution", "Concurrency"].map((h) => (
                      <th
                        key={h}
                        className="border-rule text-faint border-b px-3 py-2.5 text-left text-xs font-medium tracking-[0.06em] whitespace-nowrap uppercase first:pl-0 last:pr-0"
                      >
                        {h}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {PLATFORMS.map(([platform, aot, exec, conc]) => (
                    <tr key={platform}>
                      <td className="border-rule border-b py-2.5 pr-3 font-medium whitespace-nowrap">{platform}</td>
                      <td className="border-rule text-muted border-b px-3 py-2.5 whitespace-nowrap">{aot}</td>
                      <td className="border-rule text-muted border-b px-3 py-2.5">{exec}</td>
                      <td className="border-rule text-muted border-b py-2.5 pl-3">{conc}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>

            <P>
              Scaffold a project with <code>rift new</code> using <code>--template basic</code> (default),{" "}
              <code>web</code>, or <code>fullstack</code>, or attach a project to an MCP client.
            </P>
            <Terminal>
              <Cmd>rift new my-app</Cmd>
              created basic project `my-app` in my-app:{"\n"}
              {"  "}rift.json{"\n"}
              {"  "}.rift/policy.json{"\n"}
              {"  "}main.rift{"\n\n"}
              <Cmd>cd my-app &amp;&amp; rift check . &amp;&amp; rift run .</Cmd>
              <Tone tone="ok">0 error(s), 0 lint(s), 0 of 5 example(s) failed, 0 of 1 law(s) failed,</Tone>
              {"\n"}
              <Tone tone="ok">1 law(s) proved for every input</Tone>{" "}
              <Tone tone="dim">in 279 definition(s), 1 file(s), 1.6 ms</Tone>
              {"\n"}
              <Tone tone="dim">stops: 3 sites, 3 proved, 0 open, 0 fail</Tone>
              {"\n"}
              requests: 3{"\n\n"}
              <Tone tone="dim"># Connect a coding agent over MCP:</Tone>
              {"\n"}
              <Cmd>claude mcp add rift -- rift mcp /path/to/my-app</Cmd>
            </Terminal>
          </Section>
        </main>

        <footer className="border-rule text-faint flex flex-wrap justify-between gap-4 border-t pt-8 pb-14 text-[13.5px]">
          <span>Rift 0.2.0</span>
          <nav className="flex flex-wrap gap-[18px] sm:gap-6">
            <a className="hover:text-fg no-underline" href={`${REPO}/blob/main/docs/guide.md`}>Guide</a>
            <a className="hover:text-fg no-underline" href={`${REPO}/blob/main/docs/scorecard.md`}>Scorecard</a>
            <a className="hover:text-fg no-underline" href={`${REPO}/blob/main/docs/showcase.md`}>Showcase</a>
            <a className="hover:text-fg no-underline" href={REPO}>Source</a>
          </nav>
        </footer>
      </div>
    </>
  );
}
