// What programs that use Mongoose get from a server: the stock package, with only the address changed. Prints one JSON line.
//   npm install mongoose@9        in a folder of your own, named by NODE_PATH
//   node mongoose.js load <port>                                               200,000 documents and an index; before anything else
//   node mongoose.js <work> <port> [requests at a time] [seconds] [processes]        the kinds of work are in `work` below
//   node mongoose.js web <port> <port of the web server>                       each page is a findById; ask it with wrk -t1 -c64
// Pin the server to CPUs 0-1 and this to 2-3 with taskset (the web server to 2, and wrk to 3), and let the servers take turns.
"use strict";
const cluster = require("node:cluster"), http = require("node:http"), mongoose = require("mongoose");
const [, , what, port, a = 64, seconds = 1.2, processes = 1] = process.argv, N = 200_000;
const fields = {
  _id: Number, name: { type: String, required: true }, email: String, group: Number, age: Number, active: Boolean, score: Number, created: Date,
  tags: [String], address: { street: String, city: String, zip: Number },
};
const User = mongoose.model("User", new mongoose.Schema(fields).index({ group: 1 })), Insert = mongoose.model("Insert", new mongoose.Schema(fields));
const doc = (i) => ({
  _id: i, name: `user ${i}`, email: `user${i}@example.com`, group: i % 10_000, age: i % 80, active: i % 3 === 0, score: (i * 7919) % 300_000, created: new Date(1.7e12 + (i % 1e8) * 1000),
  tags: ["alpha", "beta", "gamma"], address: { street: `${i} Main Street`, city: `City ${i % 500}`, zip: 10_000 + (i % 9000) },
});
const any = (n) => Math.floor(Math.random() * n);
const sure = (right) => { if (!right) throw new Error("a wrong answer"); };
let next = Date.now() * 1000 + (process.pid % 1000) * 1e8;
const work = {
  findById: async () => { const i = any(N); sure((await User.findById(i))._id === i); },
  findByIdLean: async () => { const i = any(N); sure((await User.findById(i).lean())._id === i); },
  find20: async () => sure((await User.find({ group: any(10_000) }).limit(20)).length === 20),
  find20Lean: async () => sure((await User.find({ group: any(10_000) }).limit(20).lean()).length === 20),
  create: () => Insert.create(doc(next++)),
  updateOne: async () => sure((await User.updateOne({ _id: any(N) }, { $inc: { age: 1 } })).modifiedCount === 1),
  loadSave: async () => { const d = await User.findById(any(N)); d.score = Math.random(); await d.save(); },
  mixed: () => { const x = Math.random(); return x < 0.7 ? work.findById() : x < 0.85 ? work.updateOne() : work.create(); },
  // over the whole collection, without an index that fits
  group: async () => sure((await User.aggregate([{ $group: { _id: "$active", n: { $sum: 1 }, avg: { $avg: "$score" } } }])).length === 2),
  count: async () => sure((await User.countDocuments({ score: { $gt: 1000 + any(200_000) } })) > 0),
  search: async () => sure((await User.find({ "address.zip": 10_000 + any(9000) }).sort({ score: -1 }).limit(50).lean()).length > 0),
};
const run = async () => {
  await mongoose.connect(`mongodb://127.0.0.1:${port}/mongoose`, { autoIndex: false });
  if (what === "load") {
    await mongoose.connection.dropDatabase();
    for (let i = 0; i < N; i += 5000) await User.insertMany(Array.from({ length: 5000 }, (_, k) => doc(i + k)));
    await User.syncIndexes();
    return mongoose.disconnect();
  }
  if (what === "web") return http.createServer(async (_, res) => res.setHeader("content-type", "application/json").end(JSON.stringify(await User.findById(any(N))))).listen(+a, "127.0.0.1");
  const one = work[what], took = [];
  let on = true, counts = false;
  const all = Promise.all(Array.from({ length: +a }, async () => {
    while (on) {
      const t = performance.now();
      await one();
      if (counts) took.push(performance.now() - t);
    }
  }));
  const pause = (s) => Promise.race([all, new Promise((yes) => setTimeout(yes, s * 1000))]); // (all: an error ends it at once)
  await pause(1.2);
  counts = true;
  const t = performance.now(), cpu = process.cpuUsage();
  await pause(+seconds);
  const s = (performance.now() - t) / 1000, { user, system } = process.cpuUsage(cpu);
  counts = on = false;
  await all;
  took.sort((x, y) => x - y);
  process.send({ ops: took.length / s, p50: took[took.length >> 1], p99: took[Math.floor(took.length * 0.99)], cpu: (user + system) / 1e6 / s });
  await mongoose.disconnect();
  process.disconnect();
};
if (cluster.isPrimary && !["load", "web"].includes(what)) {
  const got = [];
  for (let i = 0; i < +processes; i++) {
    cluster.fork().on("message", (m) => got.push(m)).on("exit", (code) => {
      if (code) process.exit(1);
      if (got.length < +processes || Object.keys(cluster.workers).length) return;
      const sum = (k) => got.reduce((n, g) => n + g[k], 0), most = (k) => Math.max(...got.map((g) => g[k]));
      console.log(JSON.stringify({ what, port: +port, at_a_time: +a, processes: +processes, ops_s: Math.round(sum("ops") * 10) / 10, p50_ms: +most("p50").toFixed(3), p99_ms: +most("p99").toFixed(3), node_cpu: +sum("cpu").toFixed(2) }));
    });
  }
} else run().catch((e) => { console.error(e); process.exit(1); });
