// The same as bench.py for Node.js. usage: node bench.js [rounds]   SQLite is node:sqlite and, if it is installed, better-sqlite3.
// Before: npm install && npm run build in packages/node. PACKAGES: a folder whose node_modules has better-sqlite3.
"use strict";
const fs = require("node:fs"), os = require("node:os"), path = require("node:path");
const { MongoClient } = require("../../../packages/node");
const N = 50_000, SECS = 1;
const doc = (i) => ({ _id: i, username: `user${String(i).padStart(12, "0")}`, email: `user${i}@example.com`, age: i % 60, group: (i * 7919) % 1000, balance: i / 7, created: 1700000000000 + i, active: 1, city: "Bengaluru", bio: "x".repeat(80) });
async function* sandpiper(folder) {
  const c = await MongoClient.connect(folder), t = c.db("bench").collection("docs");
  await t.insertMany(Array.from({ length: N }, (_, i) => doc(i))); await t.createIndex({ group: 1, created: -1 });
  yield ["Insert", (i) => t.insertOne(doc(N + i))];
  yield ["Read by id", (i) => t.findOne({ _id: (i * 7919) % N })];
  yield ["Update", (i) => t.updateOne({ _id: (i * 7919) % N }, { $inc: { age: 1 } })];
  yield ["Indexed query, 20 results", (i) => t.find({ group: i % 1000 }).sort({ created: -1 }).limit(20).toArray()];
  await c.close();
}
const sqlite = (open) => async function* (folder) {
  const c = open(folder + ".db"); for (const p of ["journal_mode = wal", "synchronous = normal", "mmap_size = 2147418112"]) c.exec(`pragma ${p}`);
  c.exec("create table docs (id integer primary key, username text, email text, age integer, grp integer, balance real, created integer, active integer, city text, bio text)");
  const insert = c.prepare("insert into docs values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"); c.exec("begin"); for (let i = 0; i < N; i++) insert.run(...Object.values(doc(i))); c.exec("commit"); c.exec("create index i on docs (grp, created desc)");
  const read = c.prepare("select * from docs where id = ?"), update = c.prepare("update docs set age = age + 1 where id = ?"), query = c.prepare("select * from docs where grp = ? order by created desc limit 20");
  yield ["Insert", (i) => insert.run(...Object.values(doc(N + i)))];
  yield ["Read by id", (i) => read.get((i * 7919) % N)];
  yield ["Update", (i) => update.run((i * 7919) % N)];
  yield ["Indexed query, 20 results", (i) => query.all(i % 1000)];
  c.close();
};
const kinds = {};
try { const { DatabaseSync } = require("node:sqlite"); kinds["node:sqlite"] = sqlite((f) => new DatabaseSync(f)); } catch {}
try { const Better = require(require.resolve("better-sqlite3", { paths: [process.env.PACKAGES ?? "."] })); kinds["better-sqlite3"] = sqlite((f) => new Better(f)); } catch {}
kinds.SandpiperDB = sandpiper;
(async () => {
  const results = {};
  for (let round = +(process.argv[2] ?? 3); round > 0; round--) for (const [name, make] of Object.entries(kinds)) {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "bench-"));
    for await (const [work, f] of make(path.join(folder, "data"))) {
      let n = 0, took; const start = performance.now();
      while ((took = (performance.now() - start) / 1000) < SECS) for (const end = n + 100; n < end; n++) { const r = f(n); if (r instanceof Promise) await r; }
      ((results[work] ??= {})[name] ??= []).push(n / took);
    }
    fs.rmSync(folder, { recursive: true });
  }
  for (const [work, r] of Object.entries(results)) console.log(work.padEnd(26), ...Object.entries(r).map(([k, v]) => `${k} ${Math.round(v.sort((a, b) => a - b)[v.length >> 1]).toLocaleString("en").padStart(9)}  `));
})();
