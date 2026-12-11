declare module "node:fs" {
  export function existsSync(p: string): boolean;
  export function readFileSync(p: string, enc: "utf8"): string;
  export function writeFileSync(p: string, data: string, enc?: "utf8"): void;
  export function appendFileSync(p: string, data: string, enc?: "utf8"): void;
  export function mkdirSync(p: string, opts?: { recursive?: boolean }): void;
  export function renameSync(oldPath: string, newPath: string): void;
  export function unlinkSync(p: string): void;
  export function rmSync(p: string, opts?: { force?: boolean; recursive?: boolean }): void;
  export function readdirSync(p: string): string[];
  const fs: {
    existsSync: typeof existsSync;
    readFileSync: typeof readFileSync;
    writeFileSync: typeof writeFileSync;
    appendFileSync: typeof appendFileSync;
    mkdirSync: typeof mkdirSync;
    renameSync: typeof renameSync;
    unlinkSync: typeof unlinkSync;
    rmSync: typeof rmSync;
    readdirSync: typeof readdirSync;
  };
  export default fs;
}

declare module "node:path" {
  export function join(...parts: string[]): string;
  export function dirname(p: string): string;
  export function basename(p: string): string;
  const path: {
    join: typeof join;
    dirname: typeof dirname;
    basename: typeof basename;
  };
  export default path;
}

declare const process: {
  argv: string[];
  exit(code?: number): never;
};
