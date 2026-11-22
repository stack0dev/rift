// The one platform function this program uses: reading all of standard input.
declare module "node:fs" {
  export function readFileSync(file: number, encoding: "utf8"): string;
}
