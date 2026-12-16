import React from "react";

export function Section({ id, title, caption, children }: {
  id: string;
  title: string;
  caption: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section id={id} className="section prose-code" aria-labelledby={id + "-title"}>
      <div className="section-side">
        <h2 id={id + "-title"}>{title}</h2>
        <p>{caption}</p>
      </div>
      <div className="section-body">{children}</div>
    </section>
  );
}
