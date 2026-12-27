import React from "react";
import type { Metadata } from "@pylonsync/react";
import { WorldPage, worldMetadata } from "@/components/world-page";
import { SHORE } from "@/lib/worlds";

export const dynamic = "force-static";
export const inlineCss = true;
export const metadata: Metadata = worldMetadata(SHORE);

export default function Shore() {
  return <WorldPage world={SHORE} />;
}
