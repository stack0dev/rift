import { describePolicy, parsePolicy } from "./policy.ts";
import { SessionStore } from "./sessions.ts";
import { cookieFor, expiringSoon, renderReport } from "./report.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const policy = parsePolicy("ttl=30m idle=10m renew=5m max=2");
console.log(describePolicy(policy));

const store = new SessionStore(policy);
const start = 1700000000000;
const a = store.create("ana", start);
const b = store.create("ben", start + 120000, true);
store.create("ana", start + 300000);

console.log(`touch ${a.id}: ${store.touch(a.id, start + 500000)}`);
console.log(`touch ${a.id}: ${store.touch(a.id, start + 1600000)}`);
console.log(cookieFor(store, a, start + 1700000));
console.log(cookieFor(store, b, start + 1700000));
console.log(renderReport(store, start + 1700000));

const soon = expiringSoon(store, "ana", start + 3000000, 600000);
console.log(`expiring soon for ana: ${soon === undefined ? "none" : soon.id}`);
console.log(`swept: ${store.sweep(start + 4000000).join(" ")}`);
