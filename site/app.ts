import { buildManifest, discoverAppRoutes } from "@pylonsync/sdk";

// The Rift website. It has pages only: no entities, policies, or functions.
const manifest = buildManifest({
  name: "rift-site",
  version: "0.1.0",
  entities: [],
  queries: [],
  actions: [],
  policies: [],
  routes: await discoverAppRoutes(),
});

// `pylon` runs `bun run app.ts` and reads the manifest from stdout.
console.log(JSON.stringify(manifest, null, 2));

export default manifest;
