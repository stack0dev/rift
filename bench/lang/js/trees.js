function make(d) { return d === 0 ? null : [make(d - 1), make(d - 1)]; }
function check(t) { return t === null ? 1 : 1 + check(t[0]) + check(t[1]); }
const longLived = make(16);
let total = 0;
for (let depth = 4; depth <= 16; depth += 4) for (let i = 0; i < 64; i++) total += check(make(depth));
console.log(total + " " + check(longLived));
