import { DEFAULT_POLICY, describePolicy, parseDuration, parsePolicy } from "./policy.ts";
import type { SessionPolicy } from "./policy.ts";
import { SessionStore } from "./sessions.ts";
import type { Session } from "./sessions.ts";
import { averageAge, cookieFor, creationsPerHour, expiringSoon, formatDuration, renderReport, sessionLine } from "./report.ts";

console.log("== durations");
for (const text of ["45", "45s", "30m", "2h", "1d", "250ms", "0", "1500ms", "0ms", "90m"]) {
  console.log(`${text} = ${parseDuration(text)}`);
}
for (const text of ["", "ms", "5 m", "1.5s", "-3s", "10w", "5sm", "m5", "5msm"]) {
  try {
    console.log(`"${text}" = ${parseDuration(text)}`);
  } catch {
    console.log(`"${text}": refused`);
  }
}
console.log([0, 999, 1000, 45000, 59999, 60000, 125000, 3599999, 3600000, 3723999, 86400000, 360000000]
  .map((ms) => `${ms}:${formatDuration(ms)}`).join(" | "));

console.log("== policy");
console.log(`${DEFAULT_POLICY.ttlMs} ${DEFAULT_POLICY.idleMs} ${DEFAULT_POLICY.renewWindowMs} ${DEFAULT_POLICY.maxPerUser} ${DEFAULT_POLICY.rememberFactor}`);
console.log(describePolicy(DEFAULT_POLICY));
for (const text of ["", "ttl=30m idle=10m renew=5m max=2", "ttl=90 idle=45s renew=30", "ttl=2500ms renew=1999ms idle=999ms",
  "remember=2 max=1", "ttl=1h renew=3599999ms", "ttl=1000ms renew=999ms"]) {
  const policy: SessionPolicy = parsePolicy(text);
  console.log(`"${text}" -> ${policy.ttlMs} ${policy.idleMs} ${policy.renewWindowMs} ${policy.maxPerUser} ${policy.rememberFactor} -> ${describePolicy(policy)}`);
}
for (const text of ["ttl=999ms", "ttl=0", "ttl=10m renew=10m", "ttl=10m renew=600001ms", "ttl", "speed=3", "max=0", "ttl=1s renew=1s"]) {
  try {
    parsePolicy(text);
    console.log(`"${text}": accepted`);
  } catch {
    console.log(`"${text}": refused`);
  }
}

console.log("== sessions");
const T = 1700000000000;
const store = new SessionStore(parsePolicy("ttl=30m idle=10m renew=5m max=2"));
function show(session: Session | undefined, now: number): void {
  if (session === undefined) {
    console.log("  (gone)");
    return;
  }
  console.log(`  ${sessionLine(store, session, now)} | ${cookieFor(store, session, now)} | ` +
    `remaining ${store.remaining(session.id, now)} created +${session.createdAt - T} seen +${session.lastSeenAt - T} expires +${session.expiresAt - T}`);
}
const a = store.create("ana", T + 250);
const b = store.create("ben", T + 120500, true);
show(a, T + 250);
show(b, T + 121499);
show(a, T + 600250);
show(a, T + 600251);
console.log(`state at idle limit: ${store.stateOf(a, T + 600250)} then ${store.stateOf(a, T + 600251)}`);
console.log(`touch a: ${store.touch(a.id, T + 500000)}`);
show(a, T + 500000);
console.log(`touch a just outside renew window: ${store.touch(a.id, T + 1100000)} ${store.touch(a.id, T + 1500249)}`);
show(a, T + 1500249);
console.log(`touch a at renew window: ${store.touch(a.id, T + 1500250)}`);
show(a, T + 1500250);
console.log(`remaining a: ${store.remaining(a.id, T + 3300249)} ${store.remaining(a.id, T + 3300250)} ${store.remaining(a.id, T + 3300251)}`);
console.log(`a around expiry: ${store.stateOf(a, T + 3300250)} ${store.stateOf(a, T + 3305249)} ${store.stateOf(a, T + 3305250)}`);
console.log(`b after 23h59m: ${store.stateOf(b, T + 120500 + 86340000)} remaining ${store.remaining(b.id, T + 120500 + 86340000)}`);
console.log(`b lifetime: ${b.expiresAt - b.createdAt}`);
console.log(`b around expiry: ${store.stateOf(b, b.expiresAt - 1)} ${store.stateOf(b, b.expiresAt + 4999)} ${store.stateOf(b, b.expiresAt + 5000)}`);
console.log(`touch missing: ${store.touch("nobody-9", T)}`);

console.log("== skew and removal");
const s2 = new SessionStore(parsePolicy("ttl=10s idle=1h renew=2s max=3"));
const c = s2.create("cho", T);
console.log(`${s2.touch(c.id, T + 7999)} ${c.expiresAt - T}`);
console.log(`${s2.touch(c.id, T + 8000)} ${c.expiresAt - T}`);
console.log(`${s2.touch(c.id, T + 18000 + 4999)} ${c.expiresAt - T}`);
console.log(`${s2.touch(c.id, T + 32999 + 5000)} ${s2.get(c.id) === undefined ? "removed" : "kept"}`);
const d = s2.create("cho", T + 50000);
console.log(`${s2.touch(d.id, T + 50000 + 14999)} then ${s2.touch(d.id, T + 50000 + 14999 + 10000 + 4999)} then ${s2.touch(d.id, T + 200000)} then ${s2.touch(d.id, T + 200001)}`);

console.log("== idle");
const s3 = new SessionStore(parsePolicy("ttl=1h idle=1500ms renew=1s max=3"));
const e = s3.create("eve", T);
const f = s3.create("eve", T, true);
console.log(`${s3.stateOf(e, T + 1500)} ${s3.stateOf(e, T + 1501)} ${s3.stateOf(f, T + 1501)} ${s3.stateOf(f, T + 172800000 - 1)}`);
console.log(`${s3.touch(e.id, T + 1500)} ${s3.touch(e.id, T + 3001)} ${s3.sessionsOf("eve").map((s) => s.id).join(",")}`);

console.log("== max per user");
const s4 = new SessionStore(parsePolicy("ttl=30m idle=10m renew=5m max=2"));
const g1 = s4.create("gus", T + 1);
const g2 = s4.create("gus", T + 2);
s4.touch(g1.id, T + 3);
const g3 = s4.create("gus", T + 4);
console.log(s4.sessionsOf("gus").map((s) => s.id).join(","));
s4.create("gus", T + 4);
console.log(s4.sessionsOf("gus").map((s) => s.id).join(","));
s4.create("hal", T + 5);
console.log(s4.all().map((s) => s.id).join(","), g2.id, g3.id);

console.log("== report");
const s5 = new SessionStore(parsePolicy("ttl=30m idle=11m renew=5m max=5"));
s5.create("ivy", T + 3599999 - (T % 3600000));
s5.create("ivy", T + 3600000 - (T % 3600000));
s5.create("jon", T + 3600000 - (T % 3600000) + 59999, true);
s5.create("jon", T + 7200000 - (T % 3600000) + 1);
const reportNow = T + 7200000 - (T % 3600000) + 601500;
console.log(renderReport(s5, reportNow));
console.log(`average age: ${averageAge(s5.all(), reportNow)} of none: ${averageAge([], reportNow)}`);
console.log([...creationsPerHour(s5.all()).entries()].map(([hour, n]) => `${hour}=${n}`).join(" "));
for (const within of [1198500, 1198501, 82258499, 82258500]) {
  const soon = expiringSoon(s5, "jon", reportNow, within);
  console.log(`jon within ${within}: ${soon === undefined ? "none" : soon.id}`);
}
const soonIvy = expiringSoon(s5, "ivy", reportNow, 86400000);
console.log(`ivy within a day: ${soonIvy === undefined ? "none" : soonIvy.id}`);
console.log(`swept at report time: ${s5.sweep(reportNow).join(" ")}; left ${s5.all().map((s) => s.id).join(" ")}`);
console.log(`swept just before jon-4 is idle: ${s5.sweep(reportNow + 58501).join(" ") || "none"}; a millisecond later: ${s5.sweep(reportNow + 58502).join(" ")}`);
