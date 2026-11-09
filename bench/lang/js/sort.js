const xs = [];
let seed = 42;
for (let i = 0; i < 1000000; i++) {
  seed = (seed * 48271) % 2147483647;
  xs.push(seed % 1000000);
}
const s = xs.slice().sort((a, b) => a - b);
let check = 0;
for (let j = 0; j < 1000000; j += 1000) check = (check * 31 + s[j]) % 1000000007;
console.log(s[0] + " " + s[999999] + " " + check);
