// Each difference on its own: node repro.js [number]. Prints both answers, and ends with 1 while something differs. Uses the database "probe".
import { UUID, Long, MongoClient } from "mongodb";
import { Wire } from "./lib/wire.js";
import { URIS, EJSON } from "./lib/both.js";
const only = process.argv[2], names = ["mongodb", "kalkidb"], wires = {}, clients = {}; let differ = 0;
for (const n of names) { wires[n] = await Wire.open(Number(URIS[n].match(/:(\d+)\//)[1])); clients[n] = await MongoClient.connect(URIS[n]); }
const json = (x) => JSON.stringify(EJSON.serialize(x, { relaxed: true }));
async function show(number, title, work) {
  if (only && only !== String(number)) return;
  const a = []; for (const n of names) { await clients[n].db("probe").dropDatabase(); a.push(json(await work(clients[n].db("probe"), (db, cmd) => wires[n].command(db, cmd)))); }
  const same = a[0] === a[1]; if (!same) differ++; console.log(`${number}. ${title}: ${same ? "the same" : "DIFFERENT"}\n   MongoDB: ${a[0]}\n   KalkiDB: ${a[1]}`);
}
const txn = (send) => { const lsid = { id: new UUID() }; let n = 0; return { do: (db, c) => send(db, { ...c, lsid, txnNumber: Long.fromNumber(1), autocommit: false, ...(!n++ && { startTransaction: true }) }), commit: () => send("admin", { commitTransaction: 1, lsid, txnNumber: Long.fromNumber(1), autocommit: false }) }; };
const all = (db, c = "a") => db.collection(c).find().sort({ _id: 1 }).toArray(), short = (r) => r.ok ? r.writeErrors?.map((e) => e.code) ?? "ok" : r.code;

await show(1, "bulkWrite: a delete after an update with `constants` uses them instead of the command's `let`, and deletes another document", async (db, send) => {
  await db.collection("a").insertMany([{ _id: 1 }, { _id: 3 }, { _id: 5 }]);
  await send("admin", { bulkWrite: 1, ops: [{ update: 0, filter: { _id: 1 }, updateMods: [{ $set: { x: "$$k" } }], constants: { k: 3 } }, { delete: 0, filter: { $expr: { $eq: ["$_id", "$$k"] } } }], nsInfo: [{ ns: "probe.a" }], let: { k: 5 } });
  return { left: await all(db) };
});
const N = 60_000, plan = async (db, q, o) => { const s = (await db.collection("r").find(q, o).explain("executionStats")).executionStats; return { found: s.nReturned, few: s.totalDocsExamined <= 3 * s.nReturned + 500, read: s.totalDocsExamined }; };
const show2 = async (number, title, q) => { if (only && only !== String(number)) return; const a = []; for (const n of names) { const db = clients[n].db("probe_plans"), c = db.collection("r");
  if (await c.countDocuments() !== N) { await c.drop(); for (let i = 0; i < N; i += 5000) await c.insertMany(Array.from({ length: 5000 }, (_, j) => { const k = i + j, x = (k * 37 % 360) - 180 + .01, y = (k * 17 % 160) - 80, s = 1 + k % 3; return { _id: k, camp: k % 3000, freq: [{ n: k % 7 }, { n: k }], ...(k % 6 === 0 && { area: { type: "Polygon", coordinates: [[[x, y], [x + s, y], [x + s, y + s], [x, y + s], [x, y]]] } }) }; })); await c.createIndexes([{ key: { camp: 1 } }, { key: { area: "2dsphere" }, sparse: true }, { key: { "freq.$**": 1 } }]); }
  const p = await plan(db, q), t = []; for (let i = 0; i < 30; i++) { const s = performance.now(); await c.find(q, { projection: { _id: 1 } }).toArray(); t.push(performance.now() - s); } a.push({ ...p, ms: Number(t.sort((x, y) => x - y)[15].toFixed(2)) }); }
  const bad = a[1].read > 10 * a[0].read; if (bad) differ++; console.log(`${number}. ${title}: ${bad ? "DIFFERENT" : "alike"}\n${names.map((n, i) => `   ${n}: finds ${a[i].found}, reads ${a[i].read} documents, ${a[i].ms} ms`).join("\n")}`); };
await show2(2, "an $or with $expr in a branch uses no index", { $or: [{ camp: 9 }, { $expr: { $eq: ["$camp", 7] } }] });
await show2(3, "a wildcard index is not used for a place in an array", { "freq.1.n": 777 });
await show2(4, "a 2dsphere index over polygons: each document is read once for every key", { area: { $geoWithin: { $centerSphere: [[2.3, 48.8], .3] } } });
await show(5, "a malformed statement ends the whole transaction", async (db, send) => { await db.collection("a").insertOne({ _id: 1 }); const t = txn(send); return [short(await t.do("probe", { insert: "a", documents: [{ _id: 2 }] })), short(await t.do("probe", { update: "a", updates: [{ q: {} }] })), short(await t.do("admin", { bulkWrite: 1, ops: [{ insert: 4, document: {} }], nsInfo: [{ ns: "probe.a" }] })), short(await t.commit()), await all(db)]; });
await show(6, "an unknown index in `hint` is accepted in a transaction when the collection doesn't exist", async (db, send) => { const t = txn(send); return [short(await t.do("probe", { update: "a", updates: [{ q: { n: 1 }, u: { $set: { a: 1 }, $setOnInsert: { _id: 6 } }, upsert: true, hint: "nope" }] })), short(await t.commit()), await all(db)]; });
await show(7, "an update of a capped collection in a transaction is refused only if it finds something", async (db, send) => { await db.createCollection("a", { capped: true, size: 4096 }); const t = txn(send); return [short(await t.do("probe", { update: "a", updates: [{ q: { _id: 5 }, u: { $set: { n: 1 } } }] })), short(await t.commit())]; });
await show(8, "bulkWrite sent twice: the second reply lists operations out of order", async (db, send) => { await db.collection("a").insertOne({ _id: 1 }); const c = { bulkWrite: 1, ops: [2, 1, 3].map((_id) => ({ insert: 0, document: { _id } })), nsInfo: [{ ns: "probe.a" }], ordered: false, lsid: { id: new UUID() }, txnNumber: Long.fromNumber(1) }; await send("admin", c); return (await send("admin", c)).cursor.firstBatch.map((x) => x.idx); });
await show(9, "no change event when a capped collection drops its oldest document", async (db) => { await db.createCollection("a", { capped: true, size: 4096, max: 2 }); const s = db.collection("a").watch([], { maxAwaitTimeMS: 200 }), e = []; await s.tryNext(); await db.collection("a").insertMany([{ _id: 1 }, { _id: 2 }, { _id: 3 }]); for (let i = 0; i < 6; i++) { const x = await s.tryNext(); if (x) e.push(`${x.operationType} ${x.documentKey._id}`); } await s.close(); return e; });
await show(10, "findAndModify with `$expr` in the filter and a positional projection", async (db, send) => { await db.collection("a").insertOne({ _id: 1 }); return [short(await send("probe", { findAndModify: "a", query: { $expr: { $eq: ["$_id", 1] } }, remove: true, fields: { "g.$": 1 } })), await all(db)]; });
await show(11, "findAndModify whose positional projection fails: MongoDB has changed the document all the same", async (db, send) => { await db.collection("a").insertOne({ _id: 1, n: 1, g: [1] }); return [short(await send("probe", { findAndModify: "a", query: { n: 1 }, update: { $inc: { n: 1 } }, fields: { "g.$": 1 } })), await all(db)]; });
await show(12, "`sort` with `multi` in a later statement: MongoDB carries out the statements before it, then fails", async (db, send) => { await db.collection("a").insertMany([{ _id: 1 }, { _id: 2 }]); return [short(await send("probe", { update: "a", updates: [{ q: { _id: 1 }, u: { $set: { x: 1 } } }, { q: { _id: 2 }, u: { $set: { x: 1 } }, multi: true, sort: { _id: 1 } }] })), await all(db)]; });
await show(13, "two mistakes in one update: the filter is looked at before the update", async (db, send) => (await send("probe", { update: "a", updates: [{ q: { $bad: 1 }, u: { $set: { n: 1 }, $inc: { n: 1 } } }] })).writeErrors[0].code);
await show(14, "MongoDB's own: $rank gives equal values different ranks when a $sort by more fields follows", async (db) => { await db.collection("a").insertMany([{ _id: 1, t: 1 }, { _id: 2, t: 2 }, { _id: 3, t: 2 }, { _id: 4, t: 3 }]); return (await db.collection("a").aggregate([{ $setWindowFields: { sortBy: { t: 1 }, output: { r: { $rank: {} } } } }, { $sort: { t: 1, _id: 1 } }]).toArray()).map((x) => x.r); });
for (const n of names) { await clients[n].db("probe").dropDatabase(); wires[n].close(); await clients[n].close(); }
console.log(`${differ} differ`); process.exit(differ ? 1 : 0);
