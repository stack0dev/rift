// Text shown to administrators and sent to browsers.

import type { Session, SessionStore } from "./sessions.ts";

// Takes milliseconds and shows whole seconds, rounded down:
// 3723999 -> "1h 02m 03s", 125000 -> "2m 05s", 45000 -> "45s"
export function formatDuration(ms: number): string {
  const seconds = Math.floor(ms / 1000);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const rest = seconds % 60;
  const two = (n: number): string => String(n).padStart(2, "0");
  if (hours > 0) {
    return `${hours}h ${two(minutes)}m ${two(rest)}s`;
  }
  if (minutes > 0) {
    return `${minutes}m ${two(rest)}s`;
  }
  return `${rest}s`;
}

// The cookie that carries the session id. Max-Age is in whole seconds.
export function cookieFor(store: SessionStore, session: Session, now: number): string {
  const maxAge = Math.floor(store.remaining(session.id, now) / 1000);
  return `sid=${session.id}; Max-Age=${maxAge}; HttpOnly`;
}

export function sessionLine(store: SessionStore, session: Session, now: number): string {
  const state = store.stateOf(session, now);
  const age = formatDuration(now - session.createdAt);
  const unused = formatDuration(now - session.lastSeenAt);
  const left = formatDuration(store.remaining(session.id, now));
  const remembered = session.remembered ? " remembered" : "";
  return `${session.id} ${state}${remembered}: age ${age}, unused ${unused}, expires in ${left}`;
}

// Number of sessions created in each hour. The key is the number of whole hours
// since the starting point of the time scale. Keys are in increasing order.
export function creationsPerHour(sessions: Session[]): Map<number, number> {
  const counts = new Map<number, number>();
  for (const session of sessions) {
    const hour = Math.floor(session.createdAt / 3600000);
    counts.set(hour, (counts.get(hour) ?? 0) + 1);
  }
  return new Map([...counts.entries()].sort((a, b) => a[0] - b[0]));
}

// The average age of the sessions, rounded down, or 0 when there are none.
export function averageAge(sessions: Session[], now: number): number {
  if (sessions.length === 0) {
    return 0;
  }
  const sum = sessions.reduce((total, session) => total + (now - session.createdAt), 0);
  return Math.floor(sum / sessions.length);
}

// The session that will expire first among those that expire within `within`
// from now, or undefined. Used to warn the user before they are logged out.
export function expiringSoon(store: SessionStore, user: string, now: number, within: number): Session | undefined {
  const candidates = store.sessionsOf(user)
    .filter((session) => store.stateOf(session, now) === "active" && session.expiresAt - now <= within)
    .sort((a, b) => a.expiresAt - b.expiresAt);
  return candidates[0];
}

export function renderReport(store: SessionStore, now: number): string {
  const sessions = store.all();
  const out: string[] = [];
  out.push(`Sessions: ${sessions.length}`);
  for (const session of sessions) {
    out.push(`  ${sessionLine(store, session, now)}`);
  }
  out.push(`Average age: ${formatDuration(averageAge(sessions, now))}`);
  for (const [hour, count] of creationsPerHour(sessions)) {
    out.push(`Created in hour ${hour}: ${count}`);
  }
  return out.join("\n");
}
