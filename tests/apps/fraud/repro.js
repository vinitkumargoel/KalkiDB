// Each difference that the other programs found, as small as it gets. usage: node repro.js     (both servers have to run, see servers.sh)
import { Decimal128, MaxKey, MinKey } from "mongodb";
import { canon, connect } from "./util.js";
const cases = [
  ["1 an index loses documents: {m: {$gt: MinKey}} and an array that holds only MinKey", async ({ c }) => { await c.insertMany([{ _id: 0, m: [new MinKey()] }, { _id: 1, m: [1] }]); const f = async () => (await c.find({ m: { $gt: new MinKey() } }).sort({ _id: 1 }).toArray()).map((d) => d._id); const without = await f(); await c.createIndex({ m: 1 }); return { "without index": without, "with index": await f() }; }],
  ["2 distinct with an index and a filter that is always true", async ({ c, db }) => { await c.insertMany([{ _id: 0, flags: ["vpn"] }, { _id: 1, flags: [] }, { _id: 2, flags: [[1, 2]] }, { _id: 3 }]); await c.createIndex({ flags: 1 }); const o = {}; for (const [n, q] of [["{}", {}], ["$nor $in []", { $nor: [{ a: { $in: [] } }] }], ["$and [{}]", { $and: [{}] }], ["$expr true", { $expr: true }], ["$nin []", { a: { $nin: [] } }], ["_id >= 0", { _id: { $gte: 0 } }]]) o[n] = (await db.command({ distinct: "x", key: "flags", query: q })).values.map((v) => canon(v)); return o; }],
  ["3 {$meta: \"textScore\"} without a text search: nothing on MongoDB, an error on KalkiDB", async ({ c, db }) => { await c.insertOne({ _id: 0 }); const t = (f) => f().then((x) => canon(x), (e) => `error ${e.code}`); return { documents: await t(() => db.aggregate([{ $documents: [{ a: 1 }] }, { $project: { s: { $meta: "textScore" } } }]).toArray()), update: await t(async () => (await c.updateOne({ _id: 0 }, [{ $set: { s: { $ifNull: [{ $meta: "textScore" }, 0] } } }])).modifiedCount), collection: await t(() => c.aggregate([{ $project: { s: { $meta: "textScore" } } }]).toArray()) }; }],
  ["4 $jsonSchema: is 1E+6000 a multiple of 2.5?", async ({ c }) => { await c.insertMany([{ _id: 0, n: Decimal128.fromString("1E+6000") }, { _id: 1, n: Decimal128.fromString("7.5") }]); return (await c.find({ $jsonSchema: { properties: { n: { multipleOf: 2.5 } } } }).toArray()).map((d) => d._id); }],
  ["5 change stream: two array filters, of which the second keeps one element's parent out", (x) => event(x, { nest: [{ k: 1, sub: [{ v: 5, t: "p" }] }, { k: 1, sub: [{ v: 6, t: "q" }] }] }, { $set: { "nest.$[e].sub.$[f].v": 9 } }, { arrayFilters: [{ "e.k": 1 }, { "f.t": "q" }] })],
  ["6 change stream: a change that leaves the value as it was", async (x) => ({ rename: await event(x, { a: [], b: [] }, { $rename: { a: "b" } }), nan: await event(x, { a: NaN }, { $inc: { a: 1 } }) })],
  ["7 change stream: a pipeline that moves _id and changes nothing", (x) => event(x, { z: 1, a: "x".repeat(20) }, [{ $replaceWith: { $mergeObjects: [{ z: 1 }, "$$ROOT"] } }])],
  ["8 change stream: order of removedFields", (x) => event(x, { m: 1, n: 1 }, { $unset: { n: 1 }, $rename: { m: "zz" } })],
  ["9 $size of a sliding $addToSet over a missing field", async ({ c }) => { await c.insertMany([{ _id: 0 }, { _id: 1, device: "d1" }]); return c.aggregate([{ $setWindowFields: { sortBy: { _id: 1 }, output: { s: { $addToSet: "$device", window: { documents: [-4, 0] } } } } }, { $project: { n: { $size: "$s" } } }]).toArray(); }],
  ["10 a wrong constant that is never needed", async ({ c }) => { await c.insertOne({ _id: 0 }); return c.aggregate([{ $project: { v: { $or: [1, { $toHashedIndexKey: { $dateTrunc: { date: "$t", unit: "day", binSize: 0 } } }] } } }]).toArray(); }],
  ["11 server-side JavaScript: the length of MaxKey", async ({ c }) => { await c.insertOne({ _id: 0, a: new MaxKey() }); return c.aggregate([{ $project: { v: { $function: { body: "function(a) { return a.length }", args: ["$a"], lang: "js" } } } }]).toArray(); }],
];
let n = 0;
async function event({ c }, doc, change, opts = {}) {
  const _id = `e${n++}`; await c.insertOne({ _id, ...doc }); const s = c.watch([], { maxAwaitTimeMS: 100 }); await s.tryNext();
  await c.updateOne({ _id }, change, opts); await c.insertOne({ _id: _id + "end" }); let out = "no event";
  for (;;) { const e = await s.tryNext(); if (!e) continue; if (e.operationType === "insert") break; out = [e.operationType, e.updateDescription ?? {}]; } await s.close(); return out;
}
let different = 0;
for (const [name, f] of cases) {
  const r = []; for (const w of ["mongodb", "kalkidb"]) { const cl = await connect(w), db = cl.db("repro"); await db.dropDatabase(); const c = await db.createCollection("x"); r.push(await f({ c, db }).then((x) => canon(x), (e) => `error ${e.code}: ${e.message}`)); await cl.close(); }
  if (r[0] !== r[1]) different++; console.log(`${r[0] === r[1] ? "SAME     " : "DIFFERENT"} ${name}\n   mongodb: ${r[0]}\n   kalkidb: ${r[1]}`);
}
console.log(`${different} of ${cases.length} differ`);
