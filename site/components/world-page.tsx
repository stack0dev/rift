import React from "react";
import type { Metadata } from "@pylonsync/react";
import { Section } from "@/components/section";
import { SiteFooter, SiteHeader } from "@/components/site-header";
import type { World } from "@/lib/worlds";

const REPO = "https://github.com/stack0dev/rift";
const SITE = "https://rift.stack0.app";

const CONTROLS = [
  ["Walk", "Press W, A, S and D or the arrow keys. On a phone, move the stick."],
  ["Run", "Hold Shift. On a phone, push the stick to its edge."],
  ["Look around", "Drag the picture."],
  ["Move the camera", "Turn the mouse wheel."],
  ["Sound", "Press M or the button at the top right. The sound starts after your first key or tap."],
] as const;

export function worldMetadata({ slug, name, description }: World): Metadata {
  const title = `${name} · Rift`;
  const canonical = `${SITE}/${slug}`;
  return {
    title, description, canonical,
    openGraph: { title, description, type: "website", url: canonical, siteName: "Rift", image: `${SITE}/showcases/${slug}.jpg` },
    icons: { icon: { url: "/favicon.svg", type: "image/svg+xml" } },
  };
}

export function WorldPage({ world }: { world: World }) {
  const page = `/${world.slug}/index.html`;
  return (
    <div className="sheet">
      <div className="grain" aria-hidden="true" />
      <SiteHeader repo={REPO} page="world" />
      <main className="sheet-main">
        <section className="hero">
          <h1 className="headline">{world.name}</h1>
          <p className="lede">{world.lede}</p>
          <div className="hero-links">
            <a href={page}>open {world.called}<span className="arrow">→</span></a>
            <a href={page + "?speed"}>open with the frame rate<span className="arrow">→</span></a>
            <a href={world.other.href}>{world.other.label}<span className="arrow">→</span></a>
            <a href={REPO + "/tree/main/packages/rift-world"}>source and readme<span className="arrow">↗</span></a>
          </div>
        </section>

        <a href={page} className="mt-12 block" aria-label={"Open " + world.called}>
          <img className="shot" src={`/showcases/${world.slug}.jpg`} width={1280} height={720} decoding="async" alt={world.alt} />
        </a>

        <Section id="controls" title="Controls" caption={`You need a browser with WebGPU, such as a current version of Chrome, Edge or Safari. The download is about ${world.megabytes} MB.`}>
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
