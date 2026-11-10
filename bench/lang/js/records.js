const MOD = 1000000007;
const STEPS = 1000000;
const COUNT = 1000;
const UPDATES = 200000;
const CALLS = 1000000;

function account(id, balance) {
  return { id, balance, history: [] };
}

const acct = account(1, 0);
for (let i = 0; i < STEPS; i++) {
  const d = (i * 7 + 3) % 1000;
  acct.balance = (acct.balance + d) % MOD;
  acct.history.push(d);
}

const accounts = [];
for (let i = 0; i < COUNT; i++) accounts.push(account(i, i));
for (let i = 0; i < UPDATES; i++) {
  const a = accounts[i % COUNT];
  a.balance = (a.balance + i) % MOD;
  a.history.push(i % 1000);
}
let accountsSum = 0;
for (const a of accounts) accountsSum = (accountsSum + a.balance + a.history.length) % MOD;

const table = Array.from({ length: 1000 }, (_, x) => (x * x) % 1000);
const lookup = (i) => table[i % 1000] + (i % 7);
const grown = [];
for (let i = 0; i < CALLS; i++) grown.push(lookup(i));
const grownSum = grown.reduce((total, x) => (total + x) % MOD, 0);

const scaled = acct.history.map((x) => (x * 3 + 1) % MOD);
const folded = scaled.reduce((total, x) => (total * 31 + x) % MOD, 7);

console.log(acct.balance, acct.history.length, accountsSum, folded, grownSum);
