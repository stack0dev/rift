import React from "react";
import type { Metadata } from "@pylonsync/react";
import { BankShot } from "@/components/bank-shot";
import { RiftCode } from "@/components/rift-code";
import { Section } from "@/components/section";
import { ShotResults } from "@/components/shot-results";
import { RiftLogo, SiteHeader } from "@/components/site-header";
import { Cmd, Terminal } from "@/components/terminal";
import results from "@/lib/bank-results.json";

const REPO = "https://github.com/stack0dev/rift";
const title = "Rift ML · Train neural networks in Rift";
const description = "Train small models on a CPU or an Apple GPU. Test a neural network in your browser and compare it with an exact physics solver.";
const canonical = "https://rift.stack0.app/ml";

export const dynamic = "force-static";
export const inlineCss = true;
export const metadata: Metadata = {
  title, description, canonical,
  openGraph: { title, description, type: "website", url: canonical, siteName: "Rift" },
  icons: { icon: { url: "/favicon.svg", type: "image/svg+xml" } },
};

const step = `const prediction = ml.matmul(inout t, x, w)
const loss = ml.mse(inout t, prediction, y)
const gradients = ml.backward(t, loss)
const next = ml.sgd(t, gradients, w, 0.0625)`;

export default function MachineLearning() {
  return (
    <div className="sheet">
      <div className="grain" aria-hidden="true" />
      <SiteHeader repo={REPO} ml />
      <main className="sheet-main ml-page">
        <BankShot>
          <h1 className="wordmark"><RiftLogo />Rift ML</h1>
          <p className="lede">Train small neural networks in Rift on a CPU or an Apple GPU.
            Compile the prediction code to WebAssembly and run it in a browser.</p>
          <div className="hero-links">
            <a href="#results">test results ↓</a>
            <a href="#training">training times ↓</a>
            <a href="#start">quickstart ↓</a>
          </div>
        </BankShot>

        <Section id="results" title="Test results"
          caption="We used 64 new starting positions. Each column shows eight targets for one position. Orange marks a hit.">
          <ShotResults />
          <p>Random selection hit {results.random} targets. The physics solver hit {results.physics}.
            A hit means the ball stops within 5% of the table width from the target center.
            The simulation uses perfect reflections and ignores spin.</p>
          <details className="ml-details">
            <summary>What did the network learn?</summary>
            <p>Each training example pairs a starting position and a shot with the final position of the ball.
              The network learns to predict the final position. It never sees the target or the rules for a bounce.</p>
            <p>Two hidden layers have 128 and 64 units. At each start, the network predicts a stop for each of
              128 directions and 11 travel distances. The planner picks the prediction nearest the target.
              A separate simulator then calculates the actual path.</p>
            <p>The WebAssembly model predicted all 1,408 stops in 5.74 ms per start on an Apple M3 Ultra.
              We measured the median of 64 starts in Node 22.19.0 after five warmups.
              Your browser may take a different amount of time.</p>
          </details>
        </Section>

        <Section id="training" title="Training times"
          caption="We trained the bank shot model on an Apple M3 Ultra. Each run started with the same weights and float32 data.">
          <div className="ml-times">
            <table>
              <caption>GPU training time in milliseconds · Lower is faster</caption>
              <thead>
                <tr><th rowSpan={2}>Updates</th><th rowSpan={2}>Batch</th>
                  <th colSpan={2} scope="colgroup">First call</th><th colSpan={2} scope="colgroup">Warm median</th></tr>
                <tr><th>Rift</th><th>PyTorch</th><th>Rift</th><th>PyTorch</th></tr>
              </thead>
              <tbody>
                <tr><td>128</td><td>128</td><td>111</td><td>210.6</td><td>20</td><td>38.4</td></tr>
                <tr><td>128</td><td>2,048</td><td>114</td><td>590.7</td><td>27</td><td>42.4</td></tr>
                <tr><td>24,000</td><td>2,048</td><td>4,339</td><td>7,547</td><td>4,265</td><td>7,725.2</td></tr>
              </tbody>
            </table>
          </div>
          <p>Rift uses Apple’s Metal graph API. PyTorch 2.15.0 runs in eager mode on Metal.
            The first call includes GPU setup. The warm median covers seven more calls.
            Rift reuses the graph on these calls.</p>
          <details className="ml-details">
            <summary>What did we measure?</summary>
            <p>Times include model setup, transfers, weight updates and final gradients.
              We excluded process startup, data generation and the final comparison.
              Batch size gives the number of examples per update.</p>
            <p>At a learning rate of 0.05, the root mean squared difference between final predictions
              stayed below 0.000001. A separate run at 0.1 exceeded our limit of 0.001 after 6,000 updates.
              These timings apply to this model and hardware.</p>
          </details>
        </Section>

        <Section id="start" title="CPU quickstart"
          caption="Rift ML records operations on a tape. It reads the tape in reverse to compute the gradients for each weight.">
          <p>Use the current Rift source build. Save <a href="/wasm/rift-ml/ml.rift" download>ml.rift</a> and{" "}
            <a href="/wasm/rift-ml/fit.rift" download>fit.rift</a> in the same directory.
            Run one training step there. This example needs no GPU.</p>
          <Terminal><Cmd>rift run --entry fit.main ml.rift fit.rift</Cmd>1.0</Terminal>
          <RiftCode name="fit.rift · training step" source={step} />
          <p>The model multiplies 2 by a weight. The target is 4. The first update changes the weight
            from 0 to 1. The prediction moves from 0 to 2.</p>
          <details className="ml-details">
            <summary>Which models can I train?</summary>
            <p>The CPU package uses 64-bit arrays. It computes first derivatives for operations
              such as matrix multiplication, elementwise arithmetic and the hyperbolic tangent.
              The examples include prediction from noisy images.</p>
            <p>The optional Metal backend needs macOS and an Apple GPU. It uses 32-bit values
              and fixed batch shapes. All batches must fit in memory at the same time.</p>
          </details>
          <p className="foot">
            <a href="/#install">Get Rift</a>
            <a href={REPO + "/tree/main/packages/rift-ml"}>CPU reference ↗</a>
            <a href={REPO + "/tree/main/packages/rift-ml-examples"}>JEPA experiments ↗</a>
            <a href={REPO + "/tree/main/packages/rift-ml-metal"}>Metal setup and benchmarks ↗</a>
          </p>
        </Section>
      </main>
      <footer className="site-foot">
        <RiftLogo />
        <nav aria-label="Footer"><a href="/">rift</a><a href="/#demos">live demos</a><a href={REPO}>github</a></nav>
        <span>rift ml · stack0</span>
      </footer>
    </div>
  );
}
