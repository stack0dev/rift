// Login sessions.
//
// Every time (`now`, createdAt, lastSeenAt, expiresAt) is a whole number of
// seconds since a fixed starting point, and every duration is in seconds. The
// caller passes the current time in; nothing here reads a clock.
//
// Rules
//
// 1. A new session expires ttl after it is created. A remembered session expires
//    ttl * rememberFactor after it is created.
// 2. A session is "expired" from 5 seconds after its expiry time (the 5 seconds
//    allow for clients whose clock is behind). Otherwise it is "idle" when it was
//    last used more than the idle time ago; a remembered session is never idle.
//    Otherwise it is "active".
// 3. Using a session (touch) that is not active removes it and is rejected.
//    Using an active session sets its last-seen time. When it then has the renew
//    window or less left to live, it is renewed: it expires a full lifetime
//    (rule 1) from now.
// 4. A user may have at most maxPerUser sessions. Creating one more removes the
//    user's session that was used least recently (the lowest id among equals).
// 5. remaining is the time until expiry, and 0 once the expiry time has passed.

import type { SessionPolicy } from "./policy.ts";

export interface Session {
  id: string;
  user: string;
  createdAt: number;
  lastSeenAt: number;
  expiresAt: number;
  remembered: boolean;
  // Position in which the session was created; used to break ties.
  sequence: number;
}

export type SessionState = "active" | "idle" | "expired";
export type TouchResult = "ok" | "renewed" | "rejected";

const CLOCK_SKEW = 5;

export class SessionStore {
  readonly policy: SessionPolicy;
  private readonly sessions = new Map<string, Session>();
  private nextSequence = 1;

  constructor(policy: SessionPolicy) {
    this.policy = policy;
  }

  private lifetime(remembered: boolean): number {
    return remembered ? this.policy.ttlSeconds * this.policy.rememberFactor : this.policy.ttlSeconds;
  }

  create(user: string, now: number, remembered: boolean = false): Session {
    const sequence = this.nextSequence;
    this.nextSequence += 1;
    const session: Session = {
      id: `${user}-${sequence}`,
      user,
      createdAt: now,
      lastSeenAt: now,
      expiresAt: now + this.lifetime(remembered),
      remembered,
      sequence,
    };
    this.sessions.set(session.id, session);

    const mine = this.sessionsOf(user);
    if (mine.length > this.policy.maxPerUser) {
      const victim = [...mine].sort((a, b) =>
        a.lastSeenAt !== b.lastSeenAt ? a.lastSeenAt - b.lastSeenAt : a.sequence - b.sequence)[0];
      this.sessions.delete(victim.id);
    }
    return session;
  }

  get(id: string): Session | undefined {
    return this.sessions.get(id);
  }

  stateOf(session: Session, now: number): SessionState {
    if (now >= session.expiresAt + CLOCK_SKEW) {
      return "expired";
    }
    if (!session.remembered && now - session.lastSeenAt > this.policy.idleSeconds) {
      return "idle";
    }
    return "active";
  }

  touch(id: string, now: number): TouchResult {
    const session = this.sessions.get(id);
    if (session === undefined) {
      return "rejected";
    }
    if (this.stateOf(session, now) !== "active") {
      this.sessions.delete(id);
      return "rejected";
    }
    session.lastSeenAt = now;
    if (session.expiresAt - now <= this.policy.renewWindowSeconds) {
      session.expiresAt = now + this.lifetime(session.remembered);
      return "renewed";
    }
    return "ok";
  }

  remaining(id: string, now: number): number {
    const session = this.sessions.get(id);
    if (session === undefined) {
      return 0;
    }
    return Math.max(0, session.expiresAt - now);
  }

  // Removes every session that is not active. Returns the removed ids in the
  // order the sessions were created.
  sweep(now: number): string[] {
    const removed: string[] = [];
    for (const session of this.all()) {
      if (this.stateOf(session, now) !== "active") {
        this.sessions.delete(session.id);
        removed.push(session.id);
      }
    }
    return removed;
  }

  sessionsOf(user: string): Session[] {
    return this.all().filter((session) => session.user === user);
  }

  // Every session, in the order they were created.
  all(): Session[] {
    return [...this.sessions.values()].sort((a, b) => a.sequence - b.sequence);
  }
}
