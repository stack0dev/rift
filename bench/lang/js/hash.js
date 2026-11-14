// The hash benchmark: the same program as bench/lang/rift/hash.rift. SHA-256 is written
// out with shifts, as the Rift program writes it, not taken from node:crypto.
const SIZE = 16777216;

const K = new Uint32Array([1116352408, 1899447441, 3049323471, 3921009573, 961987163, 1508970993, 2453635748, 2870763221, 3624381080, 310598401, 607225278, 1426881987, 1925078388, 2162078206, 2614888103, 3248222580, 3835390401, 4022224774, 264347078, 604807628, 770255983, 1249150122, 1555081692, 1996064986, 2554220882, 2821834349, 2952996808, 3210313671, 3336571891, 3584528711, 113926993, 338241895, 666307205, 773529912, 1294757372, 1396182291, 1695183700, 1986661051, 2177026350, 2456956037, 2730485921, 2820302411, 3259730800, 3345764771, 3516065817, 3600352804, 4094571909, 275423344, 430227734, 506948616, 659060556, 883997877, 958139571, 1322822218, 1537002063, 1747873779, 1955562222, 2024104815, 2227730452, 2361852424, 2428436474, 2756734187, 3204031479, 3329325298]);

function buffer() {
  // A growing array of bytes, as the other programs push one byte at a time.
  let b = new Uint8Array(16);
  let len = 0;
  for (let i = 0; i < SIZE; i++) {
    if (len === b.length) {
      const grown = new Uint8Array(b.length * 2);
      grown.set(b);
      b = grown;
    }
    b[len++] = (i * 31 + (i >> 8)) & 255;
  }
  return b.subarray(0, len);
}

function fnv1a(b) {
  let h = 14695981039346656037n;
  const prime = 1099511628211n;
  const mask = (1n << 64n) - 1n;
  for (let i = 0; i < b.length; i++) {
    h = ((h ^ BigInt(b[i])) * prime) & mask;
  }
  return h;
}

function compress(w, data, at) {
  let t = 0;
  for (; t < 16; t++) {
    const p = at + 4 * t;
    w[8 + t] = (data[p] << 24) | (data[p + 1] << 16) | (data[p + 2] << 8) | data[p + 3];
  }
  for (; t < 64; t++) {
    const x = w[t - 7];
    const y = w[t + 6];
    const s0 = ((x >>> 7) | (x << 25)) ^ ((x >>> 18) | (x << 14)) ^ (x >>> 3);
    const s1 = ((y >>> 17) | (y << 15)) ^ ((y >>> 19) | (y << 13)) ^ (y >>> 10);
    w[8 + t] = w[t - 8] + s0 + w[t + 1] + s1;
  }
  let a = w[0], b = w[1], c = w[2], d = w[3], e = w[4], f = w[5], g = w[6], h = w[7];
  for (t = 0; t < 64; t++) {
    const big1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
    const choose = (e & f) ^ (~e & g);
    const t1 = (h + big1 + choose + K[t] + w[8 + t]) >>> 0;
    const big0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
    const majority = (a & b) ^ (a & c) ^ (b & c);
    const t2 = (big0 + majority) >>> 0;
    h = g;
    g = f;
    f = e;
    e = (d + t1) >>> 0;
    d = c;
    c = b;
    b = a;
    a = (t1 + t2) >>> 0;
  }
  w[0] += a;
  w[1] += b;
  w[2] += c;
  w[3] += d;
  w[4] += e;
  w[5] += f;
  w[6] += g;
  w[7] += h;
}

function sha256(data) {
  const s = new Uint32Array(72);
  s.set([1779033703, 3144134277, 1013904242, 2773480762, 1359893119, 2600822924, 528734635, 1541459225]);
  const n = data.length;
  const whole = Math.floor(n / 64) * 64;
  for (let at = 0; at < whole; at += 64) {
    compress(s, data, at);
  }
  const rest = n - whole;
  const tailLen = rest + 1 + ((56 - ((rest + 1) % 64) + 64) % 64) + 8;
  const tail = new Uint8Array(tailLen);
  tail.set(data.subarray(whole));
  tail[rest] = 128;
  const bits = BigInt(n) * 8n;
  for (let i = 0; i < 8; i++) {
    tail[tailLen - 1 - i] = Number((bits >> BigInt(8 * i)) & 255n);
  }
  for (let at = 0; at < tailLen; at += 64) {
    compress(s, tail, at);
  }
  let hex = "";
  for (let i = 0; i < 8; i++) {
    hex += s[i].toString(16).padStart(8, "0");
  }
  return hex;
}

const part = process.argv[2] || "all";
const buf = buffer();
if (part === "build") {
  console.log("build " + buf.length);
}
if (part === "fnv" || part === "all") {
  console.log("fnv " + fnv1a(buf).toString(16).padStart(16, "0"));
}
if (part === "sha" || part === "all") {
  console.log("sha " + sha256(buf));
}
