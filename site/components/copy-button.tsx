"use client";

import React, { useEffect, useState } from "react";

export function CopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(timer);
  }, [copied]);

  return (
    <button
      type="button"
      onClick={() => navigator.clipboard?.writeText(text).then(() => setCopied(true), () => {})}
      className="bg-bg text-fg border-rule hover:border-faint shrink-0 cursor-pointer rounded-[7px] border px-3 py-[7px] text-[13px] font-medium transition-[border-color,transform] duration-100 active:scale-[0.97]"
    >
      {copied ? "Copied" : "Copy"}
    </button>
  );
}
