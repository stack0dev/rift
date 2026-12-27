import React from "react";
import type { Metadata } from "@pylonsync/react";
import { WorldPage, worldMetadata } from "@/components/world-page";
import { HILLS } from "@/lib/worlds";

export const dynamic = "force-static";
export const inlineCss = true;
export const metadata: Metadata = worldMetadata(HILLS);

export default function Hills() {
  return <WorldPage world={HILLS} />;
}
