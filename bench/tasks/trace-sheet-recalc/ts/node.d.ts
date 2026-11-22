// The two platform functions this program uses: reading all of standard input,
// and ending the program with an exit code.
declare module "node:fs" {
  export function readFileSync(file: number, encoding: "utf8"): string;
}
declare const process: { exit(code: number): never };
