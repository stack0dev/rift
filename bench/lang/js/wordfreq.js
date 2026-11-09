const syl = ["ka", "lo", "mi", "ne", "su", "ta", "ri", "po"];
const parts = [];
let seed = 12345;
for (let i = 0; i < 1000000; i++) {
  seed = (seed * 48271) % 2147483647;
  parts.push(syl[seed % 8] + syl[Math.floor(seed / 8) % 8] + syl[Math.floor(seed / 64) % 8]);
}
const text = parts.join(" ");
const counts = new Map();
for (const w of text.split(" ")) counts.set(w, (counts.get(w) ?? 0) + 1);
let best = 0;
for (const v of counts.values()) best = Math.max(best, v);
console.log(counts.size + " " + best);
