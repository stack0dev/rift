import React from "react";

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en">
      <head>
        <meta charSet="utf-8" />
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <meta name="theme-color" media="(prefers-color-scheme: light)" content="#f4f2ed" />
        <meta name="theme-color" media="(prefers-color-scheme: dark)" content="#121211" />
        {/* Pylon compiles app/globals.css and adds the stylesheet link here. */}
      </head>
      <body>{children}</body>
    </html>
  );
}
