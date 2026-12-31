// Finding A: the same report by 1, 2 and 4 clients at once. KalkiDB takes far longer when threads that work at the same time share a memory arena. Which do is
// chance, so everything is measured 12 times with new connections, and the slowest and fastest are shown too.
//   node crowded.mjs [mongodb|kalkidb] [cores, such as 0-1]      starts and ends a server of its own
import { MongoClient } from "mongodb";
import { execFileSync } from "node:child_process";
import { launch, ready, uri } from "./lib.mjs";
const kind = process.argv[2] || "kalkidb", port = 27441, p = launch(kind, { port, fresh: true }); if (process.argv[3]) execFileSync("taskset", ["-acp", process.argv[3], String(p.pid)]);
try {
  await ready(port); const c = await MongoClient.connect(uri(port)); await c.db("t").collection("m").insertMany(Array.from({ length: 60000 }, (_, i) => ({ _id: i, from: `p${i % 60}`, size: (i * 7919) % 100003 }))); await c.close();
  const report = [{ $group: { _id: "$from", biggest: { $top: { sortBy: { size: -1 }, output: { id: "$_id", size: "$size" } } } } }];
  for (const n of [1, 2, 4]) {
    const rates = []; for (let k = 0; k < 12; k++) { const x = await MongoClient.connect(uri(port), { maxPoolSize: n }), m = x.db("t").collection("m"), t0 = performance.now(); let done = 0; await Promise.all(Array.from({ length: n }, async () => { while (performance.now() < t0 + 700) { await m.aggregate(report).toArray(); done++; } })); rates.push(done / (performance.now() - t0) * 1000); await x.close(); }
    rates.sort((a, b) => a - b); console.log(`${kind} ${n} at once: middle ${rates[6].toFixed(0)} a second, slowest ${rates[0].toFixed(0)}, fastest ${rates[11].toFixed(0)}`);
  }
} finally { p.kill("SIGKILL"); }
