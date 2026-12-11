declare const process: {
  argv: string[];
  exit(code?: number): never;
};

declare function setTimeout(cb: () => void, ms: number): unknown;

interface HeadersLike {
  get(name: string): string | null;
}

interface Response {
  readonly status: number;
  readonly ok: boolean;
  readonly headers: HeadersLike;
  json(): Promise<unknown>;
  text(): Promise<string>;
}

interface RequestInit {
  method?: string;
  headers?: Record<string, string>;
  body?: string;
}

declare function fetch(url: string, init?: RequestInit): Promise<Response>;
