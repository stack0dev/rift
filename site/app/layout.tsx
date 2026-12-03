import React from "react";

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en">
      <head>
        <meta charSet="utf-8" />
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <meta name="theme-color" media="(prefers-color-scheme: light)" content="#fbfaf8" />
        <meta name="theme-color" media="(prefers-color-scheme: dark)" content="#121211" />
        <link rel="icon" type="image/svg+xml" href="/icon.svg" />
        {/* Pylon compiles app/globals.css and adds the stylesheet link here. */}
      </head>
      <body>{children}</body>
    </html>
  );
}
