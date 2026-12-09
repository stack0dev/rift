export function parseMoneyText(raw: string): { ok: true; value: number } | { ok: false; error: string } {
  const parts = raw.trim().split(" ");
  if (parts.length !== 2) return { ok: false, error: "invalid money text" };
  const dot = parts[0]!.split(".");
  if (dot.length === 1) {
    const w = Number(dot[0]);
    if (!Number.isInteger(w)) return { ok: false, error: "bad int" };
    return { ok: true, value: w * 100 };
  }
  if (dot.length !== 2) return { ok: false, error: "bad decimal" };
  const w = Number(dot[0]);
  const f = Number(dot[1]);
  if (!Number.isInteger(w) || !Number.isInteger(f)) return { ok: false, error: "bad decimal" };
  return { ok: true, value: w * 100 + f };
}
