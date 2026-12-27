import React from "react";
import type { Metadata } from "@pylonsync/react";
import { Section } from "@/components/section";
import { SiteFooter, SiteHeader } from "@/components/site-header";

const REPO = "https://github.com/stack0dev/rift";
const SITE = "https://rift.stack0.app";
const title = "Snowy shore · Rift";
const description = "Walk on a snowy shore at sunset in your browser. Rift makes the land and the traveller, and WebGPU draws them.";
const canonical = `${SITE}/shore`;
const image = "/showcases/shore.jpg";
// packages/rift-world/build_web.sh wrote the files in public/shore.
const WORLD = "/shore/index.html";

export const dynamic = "force-static";
export const inlineCss = true;
export const metadata: Metadata = {
  title, description, canonical,
  openGraph: { title, description, type: "website", url: canonical, siteName: "Rift", image: SITE + image },
  icons: { icon: { url: "/favicon.svg", type: "image/svg+xml" } },
};

const CONTROLS = [
  ["Walk", "Press W, A, S and D or the arrow keys. On a phone, move the stick."],
  ["Run", "Hold Shift. On a phone, push the stick to its edge."],
  ["Look around", "Drag the picture."],
  ["Move the camera", "Turn the mouse wheel."],
] as const;

export default function Shore() {
  return (
    <div className="sheet">
      <div className="grain" aria-hidden="true" />
      <SiteHeader repo={REPO} page="shore" />
      <main className="sheet-main">
        <section className="hero">
          <h1 className="headline">Snowy shore</h1>
          <p className="lede">Walk on a shore at sunset in your browser. Rift makes the land, the trees, the traveller and each movement. WebGPU draws them.</p>
          <div className="hero-links">
            <a href={WORLD}>open the shore<span className="arrow">→</span></a>
            <a href={WORLD + "?speed"}>open it with the frame rate<span className="arrow">→</span></a>
            <a href={REPO + "/tree/main/packages/rift-world"}>source and readme<span className="arrow">↗</span></a>
          </div>
        </section>

        <a href={WORLD} className="mt-12 block" aria-label="Open the shore">
          <img className="shot" src={image} width={1280} height={720} decoding="async"
            alt="A traveller in a red coat stands on a pebble beach with snow. A pier, a hut and mountains are in front of a low sun." />
        </a>

        <Section id="controls" title="Controls" caption="The shore needs a browser with WebGPU, such as a current version of Chrome, Edge or Safari. The download is about 5 MB.">
          <dl className="parts">
            {CONTROLS.map(([name, text]) => (
              <div key={name}>
                <dt>{name}</dt>
                <dd>{text}</dd>
              </div>
            ))}
          </dl>
        </Section>
      </main>
      <SiteFooter />
    </div>
  );
}
