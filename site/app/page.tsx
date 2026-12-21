import React from "react";
import { AgentSuiteShowcase } from "@/components/agent-suite-showcase";
import { FeatureShowcase } from "@/components/feature-showcase";
import { Section } from "@/components/section";
import { ShotResults } from "@/components/shot-results";
import { InstallBar } from "@/components/install-bar";
import { RiftLogo, SiteHeader } from "@/components/site-header";
import { RuntimeChart } from "@/components/runtime-chart";
import { Cmd, Terminal } from "@/components/terminal";
import { WasmPlayground } from "@/components/wasm-playground";
import { scriptCalls } from "@/lib/runtime-results";
import type { Metadata } from "@pylonsync/react";

const SITE = "https://rift.stack0.app";
const TITLE = "Rift · A programming language for AI agents";
const DESCRIPTION =
  "Rift checks edits in milliseconds. Agents can apply compiler fixes, prove contracts, and replay failures from a trace.";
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
const SCORECARD = `${REPO}/blob/main/docs/scorecard.md`;

// Source: README, "Latency".
const CHECKS = [
  ["first check", "85", "ms", "100,268 definitions across 1.19 million lines"],
  ["function body edit", "0.011", "ms", "in-memory check, 99th percentile"],
  ["edit saved to disk", "10.6", "ms", "transaction in a 500-file project, 99th percentile"],
] as const;

// Source: docs/scorecard.md, "Cheap-model success" & "Controlled 2x2 factorial studies".
const AGENT_RUNS = [
  ["rift + mcp (neutral)", 22, 24, true],
  ["typescript (neutral)", 18, 24, false],
  ["rift + mcp (3-lang 10)", 9, 10, true],
  ["ts cli (3-lang 10)", 9, 10, false],
  ["typed python (3-lang 10)", 9, 10, false],
  ["rift cli (3-lang 10)", 8, 10, true],
] as const;

const TARGETS = [
  ["scripts", "rift run -e 'print(\"hello\")'", "Build the CLI from main to run statements without a project. Pass code inline, in a file, or through standard input."],
  ["repeated calls", "rift run --batch examples/greet", 'Send {"args":["Ada"]} on one line. Send another name on the next line. Rift reuses the compiled code until the source changes.'],
  ["local development", "rift run .", "Run functions on the native JIT. Switch to an interpreter to compare results."],
  ["native binary", "rift build . -o app", "Bundle the runtime in a standalone program. Use --aot-c to compile through C99."],
  ["webassembly", "rift build . --wasm --js -o app.wasm", "Make a Wasm module with JavaScript bindings and TypeScript declarations."],
  ["freestanding c11", "rift build packet.rift --freestanding --deny-open --emit-c packet.c -o packet.o", "Compile a system module for a target without a heap or a C library."],
] as const;

const PACKAGES = [
  ["rift-agent", "Build a coding agent with tools and session history.", "packages/rift-agent"],
  ["rift-web", "Serve HTTP and WebSockets. Connect to SQLite or PostgreSQL.", "packages/rift-web"],
  ["rift-ui", "WASM, Retina PNG, and Metal UI with widget kit, visual diff, and 7-tool MCP.", "packages/rift-ui"],
  ["rift-browser", "Headless CSS/WCAG auditor, QuickJS-NG + fetch() hydration, PNGs, and 10-tool MCP.", "packages/rift-browser"],
  ["rift-engine", "Deterministic 2D/3D engine with JSON scenes, .obj, A*, WAV audio, and soft-lock prover.", "packages/rift-engine"],
  ["@rift/react", "Call Rift modules from React with typed bindings.", "packages/rift-react"],
  ["rift-3d", "Model parts and export meshes.", "packages/rift-3d"],
  ["rift-ml", "Train small models with automatic differentiation.", "/ml"],
  ["rift-vision", "Find edges and lines in images.", "packages/rift-vision"],
  ["rift-std", "Work with paths, dates, and data formats.", "packages/rift-std"],
  ["vs code and grok build", "Check and repair code in your editor.", "editors/vscode"],
] as const;

const PLATFORMS = [
  ["macos (arm64, x86_64)", "full", "native JIT (typed)", "tasks, channels, select, timers (kqueue)"],
  ["linux (arm64, x86_64)", "full", "native JIT (typed)", "tasks, channels, select, timers (epoll)"],
  ["windows (x86_64)", "full", "typed interpreter (tir), bytecode (off)", "tasks, channels, select, timers (Win64 stacks, WSAPoll)"],
  ["freebsd", "full", "typed interpreter (tir), bytecode (off)", "tasks, timers (kqueue). channels and a waiting select stop with an error."],
] as const;

function Out({ href, children }: { href: string; children: React.ReactNode }) {
  return <a href={href}>{children}<span className="arrow">↗</span></a>;
}

export default function Home() {
  return (
    <div className="sheet">
      <svg className="svg-defs" aria-hidden="true">
        <filter id="rough">
          <feTurbulence type="fractalNoise" baseFrequency="0.7" numOctaves="2" seed="3" result="noise" />
          <feDisplacementMap in="SourceGraphic" in2="noise" scale="2.2" xChannelSelector="R" yChannelSelector="G" />
        </filter>
      </svg>
      <div className="grain" aria-hidden="true" />
      <SiteHeader repo={REPO} />

      <main className="sheet-main">
        <section className="hero" aria-labelledby="headline">
          <h1 id="headline" className="wordmark">
            <RiftLogo />
            Rift
            <span className="sr-only">: a programming language for AI agents</span>
          </h1>
          <p className="lede">
            Rift is a programming language for AI agents. It checks a function edit
            in <span className="mark">0.011 ms</span>, returns <span className="mark">compiler repairs</span> that
            an agent can apply, <span className="mark">proves contracts</span> before the code runs,
            and <span className="mark">replays a failure</span> from its trace.
          </p>
          <p className="lede-more">
            Rift runs on a native JIT. It builds <b>native binaries</b>, <b>WebAssembly</b> modules,
            and <b>freestanding C11</b>. Agents connect through <b>MCP</b>.
          </p>
          <div className="hero-links">
            <a href="#demos">live demos<span className="arrow">↓</span></a>
            <Out href={REPO + "/blob/main/docs/guide.md"}>agent guide</Out>
            <Out href={REPO}>github</Out>
          </div>
          <InstallBar />
        </section>

        <Section
          id="checks"
          title="Check speed"
          caption="Rift checks a changed function body again. A signature change also checks the code that uses it."
        >
          <div className="checks rows">
            <div className="rows-head" aria-hidden="true">
              <span>event</span>
              <span className="num">time</span>
              <span>scope</span>
            </div>
            {CHECKS.map(([label, value, unit, detail]) => (
              <div className="row" key={label}>
                <span>{label}</span>
                <span className="value">{value}<small>{unit}</small></span>
                <span className="dim">{detail}</span>
              </div>
            ))}
          </div>
          <p className="foot">
            <span>run <code>rift bench --defs 100000</code> to compare.</span>
            <Out href={REPO + "#latency"}>results on a 28-thread mac</Out>
          </p>
        </Section>

        <Section
          id="agents"
          title="Agent tasks"
          caption={<>Local open-model studies with zero Rift pretraining: <code>inkling-2-mini</code> on 24 neutral tasks, plus controlled 3-language runs (Rift vs. TypeScript vs. <code>mypy --strict</code> Python) with Meta&apos;s 30B <code>muse-glimmer-1.5</code> across 10 paired tasks (6 standard + 4 hard backend/concurrency).</>}
        >
          <div className="tasks rows">
            {AGENT_RUNS.map(([setup, passed, total, isRift]) => (
              <div className="row" key={setup} data-rift={isRift ? "true" : undefined}>
                <span>{setup}</span>
                <span
                  className="task-bars"
                  style={{ gridTemplateColumns: `repeat(${total}, 1fr)` }}
                  aria-hidden="true"
                >
                  {Array.from({ length: total }, (_, i) => <span key={i} data-passed={i < passed} />)}
                </span>
                <span className="num">{passed} / {total}</span>
              </div>
            ))}
          </div>
          <p className="foot">
            <span>one counted run per task per arm. on the 4 hard backend tasks, <code>rift mcp --compact</code> lifted Rift +25 pp to tie TypeScript &amp; Typed Python (3/4) and cut output tokens per success 21%.</span>
            <Out href={SCORECARD + "#cheap-model-success"}>full 3-language results</Out>
            <Out href={SCORECARD + "#concurrency"}>97k req/s · 78 MB @ 10k conns</Out>
          </p>
        </Section>

        <Section
          id="runtime"
          title="Speed and memory"
          caption={<>
            Select a language or <a href="#tab-modes">compare both Rift modes</a>.
            {" "}Rift AOT excludes build time. <code>rift run</code> includes compilation.
            {" "}Lower values are better. A result is close when the middle 50% of the samples overlap.
            {" "}Compare Rift builds on <Out href={SCORECARD + "#json-containers-in-the-native-runner"}>JSON containers</Out>,
            {" "}<Out href={SCORECARD + "#toml-scans-in-the-native-runner"}>TOML scans</Out>,
            {" "}<Out href={SCORECARD + "#decimal-output-in-the-native-runner"}>decimal output</Out>,
            {" "}and <Out href={SCORECARD + "#native-runner-comparisons"}>other workloads</Out>.
          </>}
        >
          <RuntimeChart scorecard={SCORECARD + "#run-speed-and-memory-use"} />
        </Section>

        <Section
          id="features"
          title="Language"
          caption="Step through a compiler repair. Check a worker count, replace an environment read in a test, or replay a run."
        >
          <FeatureShowcase />
        </Section>

        <Section
          id="demos"
          title="Live demos"
          caption="Each demo runs in your browser as WebAssembly compiled from Rift."
        >
          <WasmPlayground />
        </Section>

        <Section
          id="suite"
          title="Agent tooling"
          caption="Rendered directly by pure-Rift packages with zero headless Chrome, Unity, or native GUI wrappers."
        >
          <AgentSuiteShowcase />
        </Section>

        <Section
          id="ml"
          title="Rift ML"
          caption="Train a neural network on a CPU or an Apple GPU. Run the model in a browser with WebAssembly."
        >
          <p>Can a model learn how a ball bounces? We trained one on 2,048 shots.
            Then we gave it 512 new targets. Each orange square marks a hit.</p>
          <ShotResults />
          <p className="foot">
            <a href="/ml">Try the bank shot demo<span className="arrow">→</span></a>
            <a href="/ml#start">Train your first model<span className="arrow">→</span></a>
          </p>
        </Section>

        <Section
          id="targets"
          title="Run and build"
          caption={<>
            Run a script or check a project as you edit. Build a native app, a browser module, or code for a device.
            {" "}Try <Out href={REPO + "/tree/main/tools/rift-log"}>rlog</Out> to count HTTP status codes in JSON logs.
            {" "}Compare <Out href={SCORECARD + "#script-startup"}>script startup times</Out>.
            {" "}For <Out href={SCORECARD + "#repeated-script-calls"}>{scriptCalls.requests} greetings</Out>,
            {" "}one batch took {scriptCalls.batchMs} ms. Separate launches took {scriptCalls.separateMs} ms.
          </>}
        >
          <div className="targets rows">
            {TARGETS.map(([name, command, text]) => (
              <div className="row" key={name}>
                <span>{name}</span>
                <p>{text}</p>
                <code>{command}</code>
              </div>
            ))}
          </div>
        </Section>

        <Section
          id="packages"
          title="Packages"
          caption={<><code>rift pkg</code> pins each version by content hash. Check signatures and permission changes before you upgrade.</>}
        >
          <div className="packages">
            {PACKAGES.map(([name, summary, path]) => (
              <a key={path} className="row-link" href={path.startsWith("/") ? path : REPO + "/tree/main/" + path}>
                <strong>{name}</strong>
                <span className="arrow">{path.startsWith("/") ? "→" : "↗"}</span>
                <span>{summary}</span>
              </a>
            ))}
          </div>
        </Section>

        <Section
          id="install"
          title="Install"
          caption="Create a project and run the checks. Then give your coding agent access to the same project."
        >
          <div className="steps">
            <div>
              <h3><span className="n">01</span>install the cli</h3>
              <InstallBar />
              <h3 className="mt-8"><span className="n">02</span>create a project</h3>
              <Terminal className="m-0">
                <Cmd>rift new my-app</Cmd>
                <Cmd>cd my-app</Cmd>
                <Cmd>rift check .</Cmd>
                <Cmd>rift run .</Cmd>
              </Terminal>
            </div>
            <div>
              <h3><span className="n">03</span>connect your agent</h3>
              <p>Run this command in your project folder for Claude Code.</p>
              <Terminal className="my-3"><Cmd>claude mcp add rift -- rift mcp .</Cmd></Terminal>
              <p>Other MCP clients can start <code>rift mcp .</code> in the project folder. All sessions share one project state.</p>
              <p>An agent can preview an edit and check the result. If another session changed the code, Rift reports the conflict.</p>
              <p><Out href={REPO + "/blob/main/docs/guide.md"}>read the agent guide</Out></p>
            </div>
          </div>
          <details className="disclosure">
            <summary>supported platforms</summary>
            <div className="platforms rows">
              <div className="rows-head">
                <span>platform</span>
                <span>checker &amp; aot</span>
                <span>execution</span>
                <span>concurrency</span>
              </div>
              {PLATFORMS.map(([platform, aot, exec, conc]) => (
                <div className="row" key={platform}>
                  <span>{platform}</span>
                  <span className="dim">{aot}</span>
                  <span className="dim">{exec}</span>
                  <span className="dim">{conc}</span>
                </div>
              ))}
            </div>
          </details>
        </Section>
      </main>

      <footer className="site-foot">
        <RiftLogo />
        <nav aria-label="Footer">
          <a href={REPO + "/blob/main/docs/guide.md"}>guide</a>
          <a href={SCORECARD}>scorecard</a>
          <a href={REPO + "/blob/main/docs/showcase.md"}>showcase</a>
          <a href={REPO}>github</a>
        </nav>
        <span>rift v0.3.0 · stack0</span>
      </footer>
    </div>
  );
}
