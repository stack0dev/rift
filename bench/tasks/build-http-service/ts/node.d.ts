declare module "node:http" {
  export interface IncomingMessage {
    method?: string;
    url?: string;
    headers: Record<string, string | string[] | undefined>;
    on(event: "data", listener: (chunk: Uint8Array) => void): this;
    on(event: "end", listener: () => void): this;
    on(event: "error", listener: (err: Error) => void): this;
  }
  export interface ServerResponse {
    writeHead(statusCode: number, headers?: Record<string, string | number>): this;
    end(data?: string | Uint8Array, cb?: () => void): this;
  }
  export interface AddressInfo {
    port: number;
    family: string;
    address: string;
  }
  export interface Server {
    listen(port: number, host: string, cb?: () => void): this;
    address(): AddressInfo | string | null;
    close(cb?: () => void): this;
  }
  export function createServer(
    listener: (req: IncomingMessage, res: ServerResponse) => void
  ): Server;
}

declare module "node:crypto" {
  export interface Hmac {
    update(data: string | Uint8Array): Hmac;
    digest(): Uint8Array;
  }
  export function createHmac(algorithm: string, key: string | Uint8Array): Hmac;
  export function timingSafeEqual(a: Uint8Array, b: Uint8Array): boolean;
}

declare const Buffer: {
  concat(list: Uint8Array[]): { toString(encoding: "utf8"): string; length: number };
  from(str: string, encoding: "utf8" | "hex"): Uint8Array & { length: number };
  byteLength(str: string, encoding?: "utf8"): number;
};

declare const process: {
  argv: string[];
  exit(code?: number): never;
  stdout: { write(chunk: string): boolean };
};
