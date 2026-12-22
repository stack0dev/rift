import React from "react";
import type { Metadata } from "@pylonsync/react";
import { Section } from "@/components/section";
import { SiteFooter, SiteHeader } from "@/components/site-header";
import { Cmd, Terminal } from "@/components/terminal";
import { PACKAGES, TOOLS } from "@/lib/packages";

const REPO = "https://github.com/stack0dev/rift";
const title = "Rift packages";
const description = "Packages for web servers, user interfaces, agents, 3D models, images and machine learning. Each package is written in Rift.";
const canonical = "https://rift.stack0.app/packages";

export const dynamic = "force-static";
export const inlineCss = true;
export const metadata: Metadata = {
  title, description, canonical,
  openGraph: { title, description, type: "website", url: canonical, siteName: "Rift" },
  icons: { icon: { url: "/favicon.svg", type: "image/svg+xml" } },
};

export default function Packages() {
  return (
    <div className="sheet">
      <div className="grain" aria-hidden="true" />
      <SiteHeader repo={REPO} page="packages" />
      <main className="sheet-main">
        <section className="hero">
          <h1 className="headline">Packages</h1>
          <p className="lede">Each package is written in Rift. A package has no dependencies unless its page lists one.</p>
        </section>

        <Section id="list" title="Packages">
          <div className="packages">
            {PACKAGES.map(({ slug, name, summary }) => (
              <a key={slug} className="row-link" href={"/packages/" + slug}>
                <strong>{name}</strong>
                <span className="arrow">→</span>
                <span>{summary}</span>
              </a>
            ))}
          </div>
        </Section>

        <Section
          id="add"
          title="Add a package"
          caption={<><code>rift pkg</code> pins each version by content hash. Check signatures and permission changes before you upgrade.</>}
        >
          <Terminal className="my-0">
            <Cmd>rift pkg init</Cmd>
            <Cmd>rift pkg add rift-web /path/to/rift/packages/rift-web</Cmd>
            <Cmd>rift pkg audit</Cmd>
            <Cmd>rift check .</Cmd>
          </Terminal>
        </Section>

        <Section id="tools" title="Tools">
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
      </main>
      <SiteFooter />
    </div>
  );
}
