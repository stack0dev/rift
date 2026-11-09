const n = 5000000;
const composite = [];
for (let i = 0; i <= n; i++) composite.push(false);
let count = 0;
for (let p = 2; p <= n; p++) {
  if (!composite[p]) {
    count++;
    for (let m = p * p; m <= n; m += p) composite[m] = true;
  }
}
console.log(count);
