import React from "react";
import type { Metadata } from "@pylonsync/react";
import { notFound } from "@pylonsync/react";
import { RiftCode } from "@/components/rift-code";
import { Section } from "@/components/section";
import { SiteFooter, SiteHeader } from "@/components/site-header";
import { Cmd, Terminal, Tone } from "@/components/terminal";
import { WasmPlayground } from "@/components/wasm-playground";
import { findPackage, PACKAGES } from "@/lib/packages";

const REPO = "https://github.com/stack0dev/rift";
const SITE = "https://rift.stack0.app";

export const dynamic = "force-static";
export const inlineCss = true;

export function generateMetadata({ params }: { params: { slug: string } }): Metadata {
  const pkg = findPackage(params.slug);
  if (!pkg) return { title: "Package not found · Rift" };
  const title = `${pkg.name} · Rift packages`;
  const canonical = `${SITE}/packages/${pkg.slug}`;
  return {
    title, description: pkg.summary, canonical,
    openGraph: { title, description: pkg.summary, type: "website", url: canonical, siteName: "Rift" },
    icons: { icon: { url: "/favicon.svg", type: "image/svg+xml" } },
  };
}

export default function PackagePage({ params }: { params: { slug: string } }) {
  const pkg = findPackage(params.slug);
  if (!pkg) notFound();
  const source = `${REPO}/tree/main/${pkg.path}`;
  const others = PACKAGES.filter((p) => p.slug !== pkg.slug);

  return (
    <div className="sheet">
      <div className="grain" aria-hidden="true" />
      <SiteHeader repo={REPO} page="packages" />
      <main className="sheet-main">
        <section className="hero">
          <p className="crumbs"><a href="/packages">packages</a> / {pkg.name}</p>
          <h1 className="headline">{pkg.name}</h1>
          <p className="lede">{pkg.intro}</p>
          <div className="hero-links">
            <a href={source}>source and readme<span className="arrow">↗</span></a>
            {pkg.more && <a href={pkg.more.href}>{pkg.more.label}<span className="arrow">→</span></a>}
          </div>
        </section>

        {pkg.demo && (
          <Section id="demo" title="Live demo" caption="The demo runs in your browser as WebAssembly compiled from Rift.">
            <WasmPlayground only={pkg.demo} />
          </Section>
        )}

        {pkg.shot && (
          <Section id="image" title="Example output" caption={pkg.shot.text}>
            <img className="shot" src={pkg.shot.src} width={pkg.shot.width} height={pkg.shot.height} alt={pkg.shot.alt} loading="lazy" decoding="async" />
          </Section>
        )}

        <Section id="contents" title="Contents">
          <dl className="parts">
            {pkg.parts.map(([name, text]) => (
              <div key={name}>
                <dt>{name}</dt>
                <dd>{text}</dd>
              </div>
            ))}
          </dl>
        </Section>

        {(pkg.install || pkg.commands) && (
          <Section id="use" title="Install and run">
            <Terminal className="my-0">
              {pkg.install?.map((line) => <Cmd key={line}>{line}</Cmd>)}
              {pkg.commands?.map(([comment, command], i) => (
                <React.Fragment key={command}>
                  {(i > 0 || pkg.install) && "\n"}
                  <Tone tone="dim"># {comment}</Tone>
                  {"\n"}
                  <Cmd>{command}</Cmd>
                </React.Fragment>
              ))}
            </Terminal>
          </Section>
        )}

        {pkg.example && (
          <Section id="example" title="Example">
            <RiftCode name={pkg.example.file} source={pkg.example.source} className="my-0" />
            {pkg.example.note && <p className="foot">{pkg.example.note}</p>}
          </Section>
        )}

        <Section id="more" title="Other packages">
          <div className="packages">
            {others.map(({ slug, name, summary }) => (
              <a key={slug} className="row-link" href={"/packages/" + slug}>
                <strong>{name}</strong>
                <span className="arrow">→</span>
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
