// usage: node node_package.cjs <finding id> <repository>   Exit 1: the bug is there. Needs the package bson (BSON_AT: a directory whose node_modules has it).
// The addon is replaced by a function that keeps what it is sent, so nothing has to be built.
const Module = require("module"), path = require("path"), [id, repo] = process.argv.slice(2);
const at = process.env.BSON_AT || path.join(repo, "packages/node"), from = Module.createRequire(path.join(at, "x.js")), BSON = from("bson"), sent = [];
const addon = { open: async () => 1, close: async () => {}, call: (h, b, name, d) => {
  sent.push({ c: BSON.deserialize(b), docs: d && BSON.deserialize(d.subarray(0, new DataView(d.buffer, d.byteOffset).getInt32(0, true))) });
  return BSON.serialize({ ok: 1, n: 1, cursor: { id: 0, firstBatch: [{ v: BSON.Long.fromNumber(5) }], ns: "t.c" } });
} };
const load = Module._load;
Module._load = (r, ...a) => (r === "./kalkidb.node" ? addon : r === "bson" ? BSON : load(r, ...a));
const { MongoClient } = require(path.join(repo, "packages/node/index.js"));
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const has = (o, ...names) => names.some((n) => n in o);
const good = {
  "tpw1-2": async (d, k) => { await k.createIndex("a", { unique: true, writeConcern: { w: 1 }, comment: "x" }); const i = sent.at(-1).c.indexes[0]; return i.unique && !has(i, "writeConcern", "comment"); },
  "tpw1-3": async (d) => { await d.createCollection("x", { capped: true, size: 4096, j: true, promoteLongs: false }); const c = sent.at(-1).c; return c.capped && !has(c, "j", "promoteLongs"); },
  "tpw1-4": async (d, k) => { await k.find({}, { readConcern: "majority" }).toArray(); return same(sent.at(-1).c.readConcern, { level: "majority" }); },
  "tpw1-5": async (d, k) => { await k.find({}, { sort: { a: 1 }, limit: 5 }).sort({ a: -1 }).limit(2).clone().toArray(); const c = sent.at(-1).c; return c.sort.a === -1 && c.limit === 2; },
  "tpw1-6": async (d) => { const k = d.collection("c", { promoteLongs: false }), one = await k.findOne(), [two] = await k.aggregate([]).toArray(); return typeof one.v === typeof two.v; },
  "tpw1-7": async (d, k) => { const n = sent.length; return k.insertMany([null]).then(() => false, () => sent.length === n); },
  "tpw1-8": async (d, k) => { await k.createIndex(["loc", "2dsphere"]); return same(sent.at(-1).c.indexes[0].key, { loc: "2dsphere" }); },
};
(async () => {
  const d = (await MongoClient.connect("/nowhere")).db("t"), ok = await good[id](d, d.collection("c"));
  console.log(ok ? "right" : "WRONG", JSON.stringify(sent.at(-1)));
  process.exit(ok ? 0 : 1);
})().catch((e) => { console.log("no verdict:", e); process.exit(2); });
