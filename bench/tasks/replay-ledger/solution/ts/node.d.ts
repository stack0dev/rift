// The part of Node's API this project uses. Node's own type package is not installed.
declare module "node:fs" {
  export function readFileSync(fd: number, encoding: "utf8"): string;
}
