import React from "react";
import { FeatureShowcase } from "@/components/feature-showcase";
import { InstallBar } from "@/components/install-bar";
import { SiteHeader } from "@/components/site-header";
import { RiftOrbit } from "@/components/rift-orbit";
import IconArrowRight from "@tabler/icons-react/icons/IconArrowRight";
import IconPlayerPlay from "@tabler/icons-react/icons/IconPlayerPlay";
import IconBolt from "@tabler/icons-react/icons/IconBolt";
import IconShieldCheck from "@tabler/icons-react/icons/IconShieldCheck";
import IconCpu from "@tabler/icons-react/icons/IconCpu";
import IconHistory from "@tabler/icons-react/icons/IconHistory";
import IconArrowUpRight from "@tabler/icons-react/icons/IconArrowUpRight";
import IconTerminal2 from "@tabler/icons-react/icons/IconTerminal2";
import IconBox from "@tabler/icons-react/icons/IconBox";
import IconWorld from "@tabler/icons-react/icons/IconWorld";
import IconCircuitResistor from "@tabler/icons-react/icons/IconCircuitResistor";
import IconChevronDown from "@tabler/icons-react/icons/IconChevronDown";
import { Cmd, Terminal } from "@/components/terminal";
import { WasmPlayground } from "@/components/wasm-playground";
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

const PLATFORMS: [string, string, string, string][] = [
  ["macOS (arm64, x86_64)", "Full", "Native JIT (typed)", "Tasks, channels, select, timers (kqueue)"],
  ["Linux (arm64, x86_64)", "Full", "Native JIT (typed)", "Tasks, channels, select, timers (epoll)"],
  ["Windows (x86_64)", "Full", "Typed interpreter (tir), bytecode (off)", "Tasks, channels, select, timers (Win64 stacks, WSAPoll)"],
  ["FreeBSD", "Full", "Typed interpreter (tir), bytecode (off)", "Tasks, timers (kqueue); channels and waiting select stop with an error"],
];

const TARGETS = [
  { icon: IconTerminal2, name: "Local development", command: "rift run .", text: "Run functions on the native JIT or switch to an interpreter for comparison." },
  { icon: IconBox, name: "Native binary", command: "rift build . -o app", text: "Bundle the runtime in a standalone program. Use --aot-c to compile through C99." },
  { icon: IconWorld, name: "WebAssembly", command: "rift build . --wasm --js -o app.wasm", text: "Generate a Wasm module, JavaScript bindings, and TypeScript declarations." },
  { icon: IconCircuitResistor, name: "Freestanding C11", command: "rift build packet.rift --freestanding --deny-open --emit-c packet.c -o packet.o", text: "Compile a system module for targets without a heap or C library." },
];

const PACKAGES = [
  ["rift-agent", "Build a coding agent with tools and session history.", "packages/rift-agent"],
  ["rift-web", "Serve HTTP and WebSockets. Connect to SQLite or PostgreSQL.", "packages/rift-web"],
  ["rift-ui", "Render a browser interface from a Rift state model.", "packages/rift-ui"],
  ["@rift/react", "Call Rift modules from React with typed bindings.", "packages/rift-react"],
  ["rift-3d", "Model parts and export meshes.", "packages/rift-3d"],
  ["rift-vision", "Detect edges and lines in images.", "packages/rift-vision"],
  ["rift-std", "Work with paths, dates, and data formats.", "packages/rift-std"],
  ["VS Code and Grok Build", "Check and repair code in your editor.", "editors/vscode"],
];

function Section({ id, label, title, intro, children }: {
  id: string;
  label: string;
  title: string;
  intro: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section id={id} className="content-section prose-code" aria-labelledby={id + "-title"}>
      <div className="section-intro">
        <div>
          <span className="section-label">{label}</span>
          <h2 id={id + "-title"} className="section-heading">{title}</h2>
        </div>
        <p>{intro}</p>
      </div>
      {children}
    </section>
  );
}

const HIGHLIGHTS = [
  { icon: IconBolt, title: "Incremental checks", text: "Check 100,000 definitions in 85 ms.", href: "#speed" },
  { icon: IconShieldCheck, title: "Static proofs", text: "Catch overflows before execution.", href: "#tab-proofs" },
  { icon: IconHistory, title: "Deterministic replay", text: "Reproduce a bug from its trace.", href: "#tab-replay" },
  { icon: IconCpu, title: "Build targets", text: "Target native code, Wasm, or C.", href: "#targets" },
];

export default function Home() {
  return (
    <>
      <SiteHeader repo={REPO} />
      <main>
        <section className="hero" aria-labelledby="headline">
          <div className="wrap hero-inner">
            <RiftOrbit />
            <div className="hero-copy">
              <h1 id="headline">
                A programming<br /> language for<br /> <span>AI agents.</span>
              </h1>
              <p>{DESCRIPTION}</p>
              <div className="hero-actions">
                <a className="action action-primary" href="#start">
                  Get started <IconArrowRight size={19} aria-hidden />
                </a>
                <a className="action action-secondary" href="#playground">
                  <IconPlayerPlay size={17} aria-hidden /> Try live demo
                </a>
              </div>
            </div>
          </div>
        </section>
        <div className="highlights">
          <div className="wrap highlights-inner">
            {HIGHLIGHTS.map(({ icon: Icon, title, text, href }) => (
              <a key={title} href={href}>
                <Icon size={26} stroke={1.65} aria-hidden />
                <h2>{title}</h2>
                <p>{text}</p>
              </a>
            ))}
          </div>
        </div>
        <div className="wrap">
          <Section
            id="features"
            label="Language examples"
            title="How Rift guides an agent"
            intro="Step through a recorded compiler repair. Then explore how an agent can check a contract, prove a property, or replay a run."
          >
            <FeatureShowcase />
          </Section>

          <Section
            id="speed"
            label="Performance"
            title="How fast is a check?"
            intro={<>When a function body changes, Rift checks that body again. A signature change also triggers checks in the code that uses it.</>}
          >
            <dl className="metrics">
              {[
                ["85", "ms", "First check", "100,268 definitions across 1.19 million lines."],
                ["0.011", "ms", "Function body edit", "In-memory check at the 99th percentile."],
                ["10.6", "ms", "Edit saved to disk", "Transaction in a 500-file project at the 99th percentile."],
              ].map(([value, unit, label, text]) => (
                <div key={label}>
                  <dt>{label}</dt>
                  <dd>{value}<span>{unit}</span></dd>
                  <dd>{text}</dd>
                </div>
              ))}
            </dl>
            <p className="section-note">
              Run <code>rift bench --defs 100000</code> to compare with these <a href={REPO + "#latency"}>results on a 28-thread Mac</a>.
            </p>
            <div className="agent-results">
              <div>
                <h3>How many tasks did the agent solve?</h3>
                <p>
                  We ran <code>inkling-2-mini</code> on 24 language-neutral tasks.
                  Both setups had the same base tools. Rift also included its guide and MCP tools.
                </p>
                <p className="section-note">
                  One counted run per task and language. The difference was not statistically significant.
                  {" "}<a href={REPO + "/blob/main/docs/scorecard.md#cheap-model-success"}>See the test method</a>.
                </p>
              </div>
              <dl>
                {([["Rift with MCP", 22], ["Strict TypeScript", 18]] as const).map(([language, passed]) => (
                  <div key={language}>
                    <dt>{language}</dt>
                    <dd>{passed} / 24</dd>
                    <dd className="task-bars" aria-hidden="true">
                      {Array.from({ length: 24 }, (_, i) => <span key={i} data-passed={i < passed} />)}
                    </dd>
                  </div>
                ))}
              </dl>
            </div>
            <details className="disclosure">
              <summary>Compare runtime speeds with Python, Node, Go, and Rust <IconChevronDown size={19} aria-hidden /></summary>
              <p className="text-muted">Each number shows the best CPU time in seconds across five runs. Lower values are faster.</p>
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
              <p className="section-note">
                Apple M3 Ultra, 2026-11-12. Python 3.13.7, Node 22.19.0, Go 1.25.4, Rust 1.98.1. Full figures and memory
                use are in <a href={`${REPO}/blob/main/docs/scorecard.md`}>docs/scorecard.md</a>.
              </p>
            </details>
          </Section>

          <Section
            id="playground"
            label="Live demos"
            title="Run Rift in your browser"
            intro={<>Rotate a part, trace the edges of an image, or add a task. Each demo runs locally as WebAssembly compiled from Rift.</>}
          >
            <WasmPlayground />
          </Section>

          <Section
            id="targets"
            label="Build targets"
            title="Where Rift runs"
            intro="Run code locally as you edit. Build a native app, a browser module, or code for a device with the same CLI."
          >
            <dl className="target-list">
              {TARGETS.map(({ icon: Icon, name, command, text }) => (
                <div key={name}>
                  <dt><Icon size={23} stroke={1.6} aria-hidden />{name}</dt>
                  <dd>{text}</dd>
                  <dd><code>{command}</code></dd>
                </div>
              ))}
            </dl>
          </Section>

          <Section
            id="ecosystem"
            label="Ecosystem"
            title="Packages and tools"
            intro={<>Use <code>rift pkg</code> to pin a version by content hash. Check signatures and review changes to package permissions before you upgrade.</>}
          >
            <div className="package-list">
              {PACKAGES.map(([name, summary, path]) => (
                <a key={path} href={REPO + "/tree/main/" + path}>
                  <span><strong>{name}</strong>{summary}</span>
                  <IconArrowUpRight size={20} aria-hidden />
                </a>
              ))}
            </div>
          </Section>

          <Section
            id="start"
            label="Get started"
            title="Install Rift"
            intro={<>Create a project with examples and a law. Run the checks locally, then give your coding agent access to the same project.</>}
          >
            <div className="setup">
              <div>
                <h3>Install the CLI</h3>
                <InstallBar />
                <h3>Create a project</h3>
                <Terminal className="m-0">
                  <Cmd>rift new my-app</Cmd>
                  <Cmd>cd my-app</Cmd>
                  <Cmd>rift check .</Cmd>
                  <Cmd>rift run .</Cmd>
                </Terminal>
              </div>
              <div>
                <h3>Connect your agent</h3>
                <p>Run this in your project folder for Claude Code.</p>
                <Terminal><Cmd>claude mcp add rift -- rift mcp .</Cmd></Terminal>
                <p>Other MCP clients can start <code>rift mcp .</code> in the project folder. The server shares one project state across sessions.</p>
                <p>Agents can preview an edit and check its result. If another session changed the code, Rift reports the conflict.</p>
                <a className="guide-link" href={REPO + "/blob/main/docs/guide.md"}>Read the agent guide <IconArrowUpRight size={18} aria-hidden /></a>
              </div>
            </div>
            <details className="disclosure">
              <summary>Supported platforms <IconChevronDown size={19} aria-hidden /></summary>
              <div className="mt-5 overflow-x-auto">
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
            </details>
          </Section>
        </div>
      </main>
      <div className="wrap">
        <footer className="border-rule text-faint flex flex-wrap justify-between gap-4 border-t pt-8 pb-14 text-[13.5px]">
          <span>Rift v0.3.0</span>
          <nav aria-label="Footer" className="flex flex-wrap gap-[18px] sm:gap-6">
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
