const parts = [];
for (let i = 0; i < 1000000; i++) parts.push("line " + i + ";");
const text = parts.join("");
let found = 0;
for (let j = 0; j < 1000; j++) if (text.includes("line " + j * 997 + ";")) found++;
const upper = text.slice(0, 1000).toUpperCase();
console.log(text.length + " " + found + " " + upper.slice(0, 6));
