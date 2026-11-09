const items = [];
for (let i = 0; i < 100000; i++) items.push({ id: i, name: "item " + i, price: (i % 1000) / 4, tags: ["a", i % 2 === 0] });
const parsed = JSON.parse(JSON.stringify(items));
let total = 0, count = 0;
for (const item of parsed) { count++; total += item.id; }
console.log(count + " " + total);
