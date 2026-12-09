declare module "node:fs" {
  export function readFileSync(file: number, encoding: "utf8"): string;
}
declare function setTimeout(fn: () => void, ms: number): unknown;
