// Turns a log of user events into sessions and prints a usage report.
//
// Input, one event per line:
//
//   <time> <collector> <user> <action>
//
// <time> is a whole number of seconds. <action> is one of view, search, cart,
// purchase, logout. Lines that do not have this form are skipped and counted.
//
// Where the lines come from: several collectors record events. Each collector
// writes its own events in time order, and every ten minutes the collectors'
// batches are appended to the log one collector after another. A user is
// usually served by one collector but can move to another at any time.
//
// Rules
//
// 1. The events of a user are taken in order of time. Events of one user with
//    the same time are taken in the order they appear in the log.
// 2. A session is a run of events of one user in which each event is at most
//    1800 seconds after the one before it. An event more than 1800 seconds
//    after the user's previous event starts a new session.
// 3. A logout ends the session it belongs to: the user's next event starts a
//    new session, however soon it comes.
// 4. The length of a session is the time of its last event minus the time of
//    its first event.
//
// Output
//
//   One line per session, users in alphabetical order and each user's sessions
//   in order of time:
//     <user> #<n> start <time> length <seconds> events <count> purchases <count> first <action> last <action>
//   Then:
//     users <count>
//     sessions <count>
//     longest <user> #<n> <seconds>        (the earliest listed among equals; left out when there are no sessions)
//     average <seconds>                    (total length divided by sessions, rounded down; 0 when there are none)
//     skipped <count>
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";

const SESSION_GAP = 1800;
const ACTIONS = ["view", "search", "cart", "purchase", "logout"];

interface LogEvent {
  time: number;
  collector: string;
  user: string;
  action: string;
}

interface Session {
  user: string;
  start: number;
  end: number;
  events: number;
  purchases: number;
  firstAction: string;
  lastAction: string;
  closed: boolean;
}

function parseLine(line: string): LogEvent | undefined {
  const words = line.trim().split(/\s+/);
  if (words.length !== 4 || !/^\d+$/.test(words[0]) || !ACTIONS.includes(words[3])) {
    return undefined;
  }
  return { time: Number(words[0]), collector: words[1], user: words[2], action: words[3] };
}

function readEvents(input: string): { events: LogEvent[]; skipped: number } {
  const events: LogEvent[] = [];
  let skipped = 0;
  for (const line of input.split("\n")) {
    if (line.trim() === "") {
      continue;
    }
    const event = parseLine(line);
    if (event === undefined) {
      skipped += 1;
    } else {
      events.push(event);
    }
  }
  return { events, skipped };
}

function newSession(event: LogEvent): Session {
  return {
    user: event.user,
    start: event.time,
    end: event.time,
    events: 0,
    purchases: 0,
    firstAction: event.action,
    lastAction: event.action,
    closed: false,
  };
}

// Builds the sessions of every user. The result maps each user to that user's
// sessions in order of time.
function buildSessions(events: LogEvent[]): Map<string, Session[]> {
  // The log is in time order only inside one collector's batch, so the events
  // are put in time order first. The sort keeps the log order of equal times.
  const ordered = events
    .map((event, index) => ({ event, index }))
    .sort((a, b) => (a.event.time !== b.event.time ? a.event.time - b.event.time : a.index - b.index))
    .map((entry) => entry.event);
  const byUser = new Map<string, Session[]>();
  for (const event of ordered) {
    let sessions = byUser.get(event.user);
    if (sessions === undefined) {
      sessions = [];
      byUser.set(event.user, sessions);
    }
    let current = sessions[sessions.length - 1];
    if (current === undefined || current.closed || event.time - current.end > SESSION_GAP) {
      current = newSession(event);
      sessions.push(current);
    }
    current.end = event.time;
    current.events += 1;
    current.lastAction = event.action;
    if (event.action === "purchase") {
      current.purchases += 1;
    }
    if (event.action === "logout") {
      current.closed = true;
    }
  }
  return byUser;
}

function sessionLength(session: Session): number {
  const length = session.end - session.start;
  if (length < 0) {
    throw new Error(`session of ${session.user} starting at ${session.start} has a negative length (${length})`);
  }
  return length;
}

function report(byUser: Map<string, Session[]>, skipped: number): string[] {
  const out: string[] = [];
  let count = 0;
  let totalLength = 0;
  let longest: { label: string; length: number } | undefined;

  for (const user of [...byUser.keys()].sort()) {
    const sessions = byUser.get(user) ?? [];
    sessions.forEach((session, index) => {
      const length = sessionLength(session);
      const label = `${user} #${index + 1}`;
      out.push(`${label} start ${session.start} length ${length} events ${session.events} ` +
        `purchases ${session.purchases} first ${session.firstAction} last ${session.lastAction}`);
      count += 1;
      totalLength += length;
      if (longest === undefined || length > longest.length) {
        longest = { label, length };
      }
    });
  }

  out.push(`users ${byUser.size}`);
  out.push(`sessions ${count}`);
  if (longest !== undefined) {
    out.push(`longest ${longest.label} ${longest.length}`);
  }
  out.push(`average ${count === 0 ? 0 : Math.floor(totalLength / count)}`);
  out.push(`skipped ${skipped}`);
  return out;
}

const { events, skipped } = readEvents(readFileSync(0, "utf8"));
console.log(report(buildSessions(events), skipped).join("\n"));
