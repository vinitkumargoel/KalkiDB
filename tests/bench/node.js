// What Node.js programs get from a server, through MongoDB's driver or through packages/client. Prints one JSON line.
//   npm install mongodb@8        in a folder of your own, named by NODE_PATH; and `npm install` in packages/client
//   node node.js load <port>                                                       200,000 documents and an index
//   node node.js <read|list|insert|update|mixed> <port> <driver|client> [requests at a time] [seconds] [processes]
//   node node.js web <port> <driver|client> <port of the web server>               each page is a read; ask it with wrk -t1 -c64
// Pin the server to CPUs 0-1 and this to 2-3 with taskset (the web server to 2, and wrk to 3), and let the servers take turns.
"use strict";
const cluster = require("node:cluster"), http = require("node:http"), path = require("node:path");
const [, , what, port, how = "driver", a = 64, seconds = 1, processes = 1] = process.argv, N = 200_000;
const { MongoClient } = require(how === "client" ? path.join(__dirname, "../../packages/client") : "mongodb");
const doc = (i) => ({
  _id: i, name: `user ${i}`, email: `user${i}@example.com`, group: i % 10_000, age: i % 80, active: i % 3 === 0, score: i * 1.5, created: new Date(1.7e12 + (i % 1e8) * 1000),
  tags: ["alpha", "beta", "gamma"], address: { street: `${i} Main Street`, city: `City ${i % 500}`, zip: 10_000 + (i % 9000) },
});
const any = (n) => Math.floor(Math.random() * n);
const sure = (right) => { if (!right) throw new Error("a wrong answer"); };
const work = (db) => {
  const users = db.collection("users"), inserts = db.collection("inserts");
  let next = Date.now() * 1000 + (process.pid % 1000) * 1e8;
  const o = {
    read: async () => { const i = any(N); sure((await users.findOne({ _id: i }))._id === i); },
    list: async () => sure((await users.find({ group: any(10_000) }).limit(20).toArray()).length === 20),
    insert: () => inserts.insertOne(doc(next++)),
    update: async () => sure((await users.updateOne({ _id: any(N) }, { $inc: { age: 1 } })).modifiedCount === 1),
    mixed: () => { const x = Math.random(); return x < 0.7 ? o.read() : x < 0.85 ? o.update() : o.insert(); },
  };
  return o[what];
};
const run = async () => {
  const client = await MongoClient.connect(`mongodb://127.0.0.1:${port}`), db = client.db("bench");
  if (what === "load") {
    await db.dropDatabase();
    for (let i = 0; i < N; i += 5000) await db.collection("users").insertMany(Array.from({ length: 5000 }, (_, k) => doc(i + k)));
    await db.collection("users").createIndex({ group: 1 });
    return client.close();
  }
  if (what === "web") {
    return http.createServer(async (_, res) => res.setHeader("content-type", "application/json").end(JSON.stringify(await db.collection("users").findOne({ _id: any(N) })))).listen(+a, "127.0.0.1");
  }
  const one = work(db), took = [];
  let on = true, counts = false;
  const all = Promise.all(Array.from({ length: +a }, async () => {
    while (on) {
      const t = performance.now();
      await one();
      if (counts) took.push(performance.now() - t);
    }
  }));
  const pause = (s) => Promise.race([all, new Promise((yes) => setTimeout(yes, s * 1000))]); // (all: an error ends it at once)
  await pause(1);
  counts = true;
  const t = performance.now(), cpu = process.cpuUsage();
  await pause(+seconds);
  const s = (performance.now() - t) / 1000, { user, system } = process.cpuUsage(cpu);
  counts = on = false;
  await all;
  took.sort((x, y) => x - y);
  process.send({ ops: took.length / s, p50: took[took.length >> 1], p99: took[Math.floor(took.length * 0.99)], cpu: (user + system) / 1e6 / s });
  await client.close();
  process.disconnect();
};
if (cluster.isPrimary && !["load", "web"].includes(what)) {
  const got = [];
  for (let i = 0; i < +processes; i++) {
    cluster.fork().on("message", (m) => got.push(m)).on("exit", (code) => {
      if (code) process.exit(1);
      if (got.length < +processes || Object.keys(cluster.workers).length) return;
      const sum = (k) => got.reduce((n, g) => n + g[k], 0), most = (k) => Math.max(...got.map((g) => g[k]));
      console.log(JSON.stringify({ what, port: +port, how, at_a_time: +a, processes: +processes, ops_s: Math.round(sum("ops")), p50_ms: +most("p50").toFixed(3), p99_ms: +most("p99").toFixed(3), node_cpu: +sum("cpu").toFixed(2) }));
    });
  }
} else run().catch((e) => { console.error(e); process.exit(1); });
