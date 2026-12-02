export type RiftResult<T, E> = { ok: true; value: T } | { ok: false; error: E };

export interface RiftHttpError {
  status: number;
  message: string;
  body?: unknown;
}

export const ok = <T>(value: T) => ({ ok: true as const, value });
export const err = <E>(error: E) => ({ ok: false as const, error });
export const isOk = <T, E>(r: RiftResult<T, E>): r is { ok: true; value: T } => r.ok;
export const isErr = <T, E>(r: RiftResult<T, E>): r is { ok: false; error: E } => !r.ok;

export function mapResult<T, E, U>(r: RiftResult<T, E>, map: (value: T) => U): RiftResult<U, E> {
  return r.ok ? ok(map(r.value)) : r;
}

export function unwrapOr<T, E>(r: RiftResult<T, E>, fallback: T): T {
  return r.ok ? r.value : fallback;
}

export function matchResult<T, E, U>(r: RiftResult<T, E>, arms: { ok(value: T): U; err(error: E): U }): U {
  return r.ok ? arms.ok(r.value) : arms.err(r.error);
}
