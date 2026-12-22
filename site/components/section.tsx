import React from "react";

export function Section({ id, title, caption, layout = "rail", children }: {
  id: string;
  title: string;
  caption?: React.ReactNode;
  /** "rail" puts the heading beside the content. "stack" puts it above, for wide content. */
  layout?: "rail" | "stack";
  children: React.ReactNode;
}) {
  return (
    <section id={id} data-layout={layout} className="section prose-code" aria-labelledby={id + "-title"}>
      <div className="section-side">
        <h2 id={id + "-title"}>{title}</h2>
        {caption && <p>{caption}</p>}
      </div>
      <div className="section-body">{children}</div>
    </section>
  );
}
