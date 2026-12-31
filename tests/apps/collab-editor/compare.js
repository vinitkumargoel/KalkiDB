// node compare.js <seed> <steps> [seeds]: the same history on both, then what differs.
import { replay } from "./replay.js";
import { diff } from "./compare-lists.js";
const [seed, steps, seeds = 1] = process.argv.slice(2).map(Number);
const uris = { kalkidb: process.env.K || "mongodb://127.0.0.1:27100/?replicaSet=rs", mongodb: process.env.M || "mongodb://127.0.0.1:27200/?replicaSet=rs" };
let faults = 0;
for (let s = seed; s < seed + seeds; s++) {
  const t = Date.now(), took = {}, [k, m] = await Promise.all(Object.entries(uris).map(async ([n, u]) => { const x = await replay(u, s, steps); took[n] = Date.now() - t; return x; }));
  const kinds = {}, add = (n, d) => { faults++; (kinds[n] ??= []).push(d); };
  k.bad.forEach(b => add("model kalkidb", b)); m.bad.forEach(b => add("model mongodb", b));
  if (k.log.length != m.log.length) add("log length", [k.log.length, m.log.length]);
  k.log.forEach((x, i) => { const d = diff(x, m.log[i], ""); if (d.length) add(x[0], { i, d }); });
  for (const n in k.events) { if (k.events[n].length != m.events[n].length) add("events " + n + " count", [k.events[n].length, m.events[n].length]); k.events[n].forEach((e, i) => { const d = diff(e, m.events[n][i]); if (d.length) add("events " + n + " " + e.operationType, { i, d, desc: JSON.stringify(e.updateDescription)?.slice(0, 300) }); }); }
  console.log(`seed ${s}: ${k.log.length} answers, ${Object.entries(k.events).map(([n, l]) => n + " " + l.length)} events,`, took, Object.keys(kinds).length ? "" : "same");
  for (const [n, l] of Object.entries(kinds)) console.log(`  ${n}: ${l.length}\n    ` + l.slice(0, 2).map(x => JSON.stringify(x).slice(0, 900)).join("\n    "));
  await k.client.close(); await m.client.close();
}
process.exit(faults ? 1 : 0);
