// Groups the differences that fuzz.mjs wrote by their errors.  node kinds.mjs <file> [how many]
import { readFileSync } from "node:fs";
const g = {}; for (const l of readFileSync(process.argv[2], "utf8").split("\n").filter(Boolean)) { const x = JSON.parse(l); const m = (v) => v?.message ? `${JSON.stringify(v.error.$numberInt ?? v.error)} ${v.message.slice(0, 170)}` : "ok"; const k = `${x.kind} | ${m(x.mongodb)} | ${m(x.kalkidb)}`.replace(/\d{3,}|offset \d+/g, "N"); (g[k] ??= []).push(JSON.stringify(x.op)); }
for (const [k, l] of Object.entries(g).sort((a, b) => b[1].length - a[1].length).slice(0, +(process.argv[3] || 25))) console.log(l.length, k, "\n      ", l.sort((a, b) => a.length - b.length).slice(0, 2).join("\n       ").slice(0, 700));
