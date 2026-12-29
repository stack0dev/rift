import React from "react";
import { AgentSuiteShowcase } from "@/components/agent-suite-showcase";
import { FEATURE_SNIPPETS, FeatureShowcase } from "@/components/feature-showcase";
import { Section } from "@/components/section";
import { InstallBar } from "@/components/install-bar";
import { RepairExample } from "@/components/repair-example";
import { SiteFooter, SiteHeader } from "@/components/site-header";
import { RuntimeChart } from "@/components/runtime-chart";
import { RiftCode } from "@/components/rift-code";
import { Cmd, Terminal } from "@/components/terminal";
import { WorkerScaling } from "@/components/worker-scaling";
import { findPackage, PACKAGES, TOOLS } from "@/lib/packages";
import { applicationMs, logSeconds } from "@/lib/runtime-results";
import { HILLS, SHORE } from "@/lib/worlds";
import type { Metadata } from "@pylonsync/react";

const SITE = "https://rift.stack0.app";
const TITLE = "Rift · A programming language for AI agents";
const DESCRIPTION =
  "Rift checks edits in milliseconds. Agents can apply compiler fixes, prove contracts, and replay failures from a trace. Compiled Rift runs close to Rust and has tasks and typed channels.";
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
  ["First check", "55", "ms", "100,305 definitions across 1.19 million lines"],
  ["Function body edit", "0.013", "ms", "in-memory check, 99th percentile"],
  ["Edit saved to disk", "17.9", "ms", "transaction in a 500-file project, 99th percentile"],
] as const;

// Source: docs/scorecard.md, "Cheap-model success" and "Controlled 2×2 factorial studies".
const AGENT_STUDIES = [
  {
    model: "inkling-2-mini", total: 24,
    runs: [["Rift with MCP", 22], ["Strict TypeScript", 18]],
  },
  {
    model: "muse-glimmer-1.5", total: 10,
    runs: [["Rift with MCP", 9], ["Strict TypeScript", 9], ["Typed Python", 9], ["Rift CLI", 8]],
  },
] as const;

const SHOWCASES = ["rift-browser", "rift-engine", "rift-ui"].flatMap((slug) => {
  const { name, shot } = findPackage(slug) ?? {};
  return name && shot ? [{ id: slug, label: name, ...shot }] : [];
});

const TARGETS = [
  ["scripts", "rift run -e 'print(\"hello\")'", "Build the CLI from main to run statements without a project. Pass code inline, in a file, or through standard input."],
  ["repeated calls", "rift run --batch examples/greet", 'Send {"args":["Ada"]} on one line. Send another name on the next line. Rift reuses the compiled code until the source changes.'],
  ["separate launches", "rift run --cached-aot app.rift", "On Unix, compile once with a C compiler. Reuse the executable on later launches. Use this only for trusted code. The first build costs extra."],
  ["local development", "rift run .", "Run functions on the native JIT. Switch to an interpreter to compare results."],
  ["native binary", "rift build . -o app", "Bundle the runtime in a standalone program. Use --aot-c to compile through C99."],
  ["webassembly", "rift build . --wasm --js -o app.wasm", "Make a Wasm module with JavaScript bindings and TypeScript declarations."],
  ["freestanding c11", "rift build packet.rift --freestanding --deny-open --emit-c packet.c -o packet.o", "Compile a system module for a target without a heap or a C library."],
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
      <div className="grain" aria-hidden="true" />
      <SiteHeader repo={REPO} />

      <main className="sheet-main">
        <section className="hero home-hero" aria-labelledby="headline">
          <div className="hero-copy">
            <h1 id="headline" className="headline">A programming language for AI agents</h1>
            <p className="lede">
              Rift returns compiler fixes that an agent can apply, proves contracts before
              the code runs, and replays a failure from its trace.
            </p>
            <InstallBar />
            <div className="hero-links">
              <Out href={REPO + "/blob/main/docs/guide.md"}>agent guide</Out>
              <a href="/packages">packages<span className="arrow">→</span></a>
            </div>
          </div>
          <div id="checks" className="hero-demo">
            <RepairExample />
          </div>
        </section>

        <section id="check-speed" className="check-speed prose-code" aria-labelledby="check-speed-title">
          <h2 id="check-speed-title">Check speed</h2>
          <dl className="check-times">
            {CHECKS.map(([label, value, unit, detail]) => (
              <div key={label}>
                <dt>{label}</dt>
                <dd className="value">{value}<small>{unit}</small></dd>
                <dd>{detail}</dd>
              </div>
            ))}
          </dl>
          <p className="foot">
            <span>Run <code>rift bench --defs 100000</code> to compare.</span>
            <Out href={REPO + "#latency"}>results on a 28-thread mac</Out>
          </p>
        </section>

        <Section
          id="language"
          title="Language"
          layout="stack"
          caption="Check a worker count, replace an environment read in a test, or replay a run."
        >
          <FeatureShowcase />
        </Section>

        <Section
          id="speed"
          title="Speed and memory"
          layout="stack"
          caption={<>
            Compiled Rift uses less CPU time than Rust on all 10 core programs in this run. In another run, one of them (<code>loop</code>) was a tie. Select a language or <a href="#tab-modes">compare both Rift modes</a>.
            {" "}Rift AOT excludes build time. <code>rift run</code> includes compilation. Lower values are better.
          </>}
        >
          <RuntimeChart scorecard={SCORECARD + "#run-speed-and-memory-use"} />
          <div className="samples">
            <table className="runtime-sample">
              <caption>
                <Out href={SCORECARD + "#counting-errors-in-1-gib-of-logs"}>1 GiB of JSON logs</Out>
                <span>Count errors by HTTP status. Median elapsed time over five runs.</span>
              </caption>
              <tbody>
                {[
                  ["rlog (AOT)", logSeconds.rift],
                  ["rift run", logSeconds.source],
                  ["Python", logSeconds.python],
                  ["jq", logSeconds.jq],
                ].map(([tool, time]) => (
                  <tr key={tool}><th scope="row">{tool}</th><td>{time} s</td></tr>
                ))}
              </tbody>
            </table>
            <table className="runtime-sample">
              <caption>
                <Out href={SCORECARD + "#application-benchmarks"}>100,000 temperature readings</Out>
                <span>Median time to start, read the file and print statistics for 250 stations.</span>
              </caption>
              <tbody>
                {([
                  ["Rift AOT", applicationMs.stations.rift],
                  ["Rust", applicationMs.stations.rust],
                  ["Go", applicationMs.stations.go],
                  ["rift run", applicationMs.stations.source],
                ] as const).map(([build, ms]) => (
                  <tr key={build}><th scope="row">{build}</th><td>{ms.toFixed(2)} ms</td></tr>
                ))}
              </tbody>
            </table>
          </div>
          <p className="foot"><Out href={SCORECARD}>all results and test methods</Out></p>
        </Section>

        <Section
          id="concurrency"
          title="Concurrency"
          layout="stack"
          caption={<>Start a task with <code>spawn</code>. Tasks pass values through typed channels. A waiting task gives up its thread.</>}
        >
          <div className="code-split">
            <RiftCode name="workers.rift" source={FEATURE_SNIPPETS.workers} className="my-0" />
            <div>
              <Terminal className="my-0">
                <Cmd>rift run . --tasks 4</Cmd>
                result: 49
              </Terminal>
              <WorkerScaling scorecard={SCORECARD} />
            </div>
          </div>
          <p className="foot">
            <Out href={SCORECARD + "#channel-scheduling"}>channel transfers</Out>
            <Out href={SCORECARD + "#message-latency"}>message latency</Out>
            <Out href={SCORECARD + "#http-json-responses"}>HTTP load test</Out>
            <Out href={SCORECARD + "#concurrency"}>memory with 10,000 idle connections</Out>
          </p>
        </Section>

        <Section
          id="agents"
          title="Agent tasks"
          caption="We gave small local models the same tasks in each language. The models had no training on Rift. Each bar counts the tasks that passed."
        >
          {AGENT_STUDIES.map(({ model, total, runs }) => (
            <React.Fragment key={model}>
              <h3 className="group-title">{total} tasks with {model}</h3>
              <div className="tasks rows">
                {runs.map(([setup, passed]) => (
                  <div className="row" key={setup} data-rift={setup.startsWith("Rift")}>
                    <span>{setup}</span>
                    <span className="task-bars" aria-hidden="true">
                      {Array.from({ length: total }, (_, i) => <span key={i} data-passed={i < passed} />)}
                    </span>
                    <span className="num">{passed} / {total}</span>
                  </div>
                ))}
              </div>
            </React.Fragment>
          ))}
          <p className="foot">
            <span>One counted run per task and setup. The differences are not statistically significant.</span>
            <Out href={SCORECARD + "#cheap-model-success"}>test methods and all results</Out>
          </p>
        </Section>

        <Section
          id="suite"
          title="Agent tooling"
          layout="stack"
          caption="Test a page, a game or an interface without opening a window. A Rift program drew each image."
        >
          <AgentSuiteShowcase packages={SHOWCASES} />
        </Section>

        <Section
          id="worlds"
          title="Worlds in a browser"
          layout="stack"
          caption="Walk through green hills or on a snowy shore. Rift makes the land, the plants and the travellers. WebGPU draws them."
        >
          <a href="/hills" aria-label="Open the page of the green hills">
            <img className="shot" src="/showcases/hills.jpg" width={1280} height={720} loading="lazy" decoding="async"
              alt={HILLS.alt} />
          </a>
          <p className="foot"><a href="/hills">walk through the hills<span className="arrow">→</span></a></p>
          <a href="/shore" className="mt-10 block" aria-label="Open the page of the snowy shore">
            <img className="shot" src="/showcases/shore.jpg" width={1280} height={720} loading="lazy" decoding="async"
              alt={SHORE.alt} />
          </a>
          <p className="foot"><a href="/shore">walk on the shore<span className="arrow">→</span></a></p>
        </Section>

        <Section
          id="packages"
          title="Packages"
          caption={<><code>rift pkg</code> pins each version by content hash. Check signatures and permission changes before you upgrade.</>}
        >
          <div className="packages">
            {PACKAGES.map(({ slug, name, summary }) => (
              <a key={slug} className="row-link" href={"/packages/" + slug}>
                <strong>{name}</strong>
                <span className="arrow">→</span>
                <span>{summary}</span>
              </a>
            ))}
          </div>
          <h3 className="group-title">Tools</h3>
          <div className="packages">
            {TOOLS.map(([name, summary, path]) => (
              <a key={path} className="row-link" href={REPO + "/tree/main/" + path}>
                <strong>{name}</strong>
                <span className="arrow">↗</span>
                <span>{summary}</span>
              </a>
            ))}
          </div>
        </Section>

        <Section
          id="install"
          title="Install"
          caption="Create a project and run the checks. Then give your coding agent access to the same project. Rift builds native binaries, WebAssembly modules, and freestanding C11."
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
            <summary>run and build commands</summary>
            <div className="targets rows">
              {TARGETS.map(([name, command, text]) => (
                <div className="row" key={name}>
                  <span>{name}</span>
                  <p>{text}</p>
                  <code>{command}</code>
                </div>
              ))}
            </div>
          </details>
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

      <SiteFooter />
    </div>
  );
}
