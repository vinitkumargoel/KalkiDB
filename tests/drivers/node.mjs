// The checks with MongoDB's Node.js driver. usage: node node.mjs <uri>
import mongodb from "mongodb";
const { MongoClient, ObjectId, Decimal128, Long, Binary, Timestamp, GridFSBucket, MinKey } = mongodb;
const NAME = `drv_node${process.env.VERSION ?? ""}`;
const uri = process.argv[2];
const client = new MongoClient(uri, process.env.VERSION === "3" ? { useUnifiedTopology: true } : {});
await client.connect();
const db = client.db(NAME);
const c = db.collection("c");
async function check(name, f) {
  let r;
  try { r = await f(); } catch (e) { r = `error ${e.code ?? e.name} ${(e.errorLabels ?? []).sort()}`; }
  console.log(`${name}: ${JSON.stringify(r)}`);
}
const later = (ms) => new Promise((r) => setTimeout(r, ms));
await db.dropDatabase();
await check("insert", async () => (await c.insertMany(Array.from({ length: 1000 }, (_, i) => ({ _id: i, a: i % 10, s: "x".repeat(i) })))).insertedCount);
await check("cursor", async () => { let n = 0; for await (const d of c.find({ a: { $gt: 3 } }).sort({ _id: -1 }).batchSize(37)) n += d._id; return n; });
await check("early stop", async () => { for await (const d of c.find().batchSize(5)) if (d._id > 20) return d._id; });
await check("update", async () => { const r = await c.updateMany({ a: 1 }, { $inc: { n: 1 } }); return [r.matchedCount, r.modifiedCount]; });
await check("upsert", async () => { const r = await c.updateOne({ _id: "u" }, { $set: { b: 1 } }, { upsert: true }); return [r.upsertedId, r.upsertedCount]; });
await check("duplicate", () => c.insertOne({ _id: 1 }));
await check("unordered bulk", async () => { try { await c.bulkWrite([{ insertOne: { document: { _id: 1 } } }, { insertOne: { document: { _id: 5000 } } }, { deleteOne: { filter: { _id: 2 } } }], { ordered: false }); } catch (e) { return [e.code, e.result.insertedCount, e.result.deletedCount, e.writeErrors.length]; } });
await check("client bulkWrite", async () => { const r = await client.bulkWrite([{ namespace: NAME + ".c", name: "insertOne", document: { _id: 6000 } }, { namespace: NAME + ".d", name: "insertOne", document: { _id: 1 } }]); return r.insertedCount; });
await check("find and modify", async () => (await c.findOneAndUpdate({ _id: 3 }, { $set: { z: 1 } }, { returnDocument: "after", returnOriginal: false, projection: { s: 0 } }).then((r) => r.lastErrorObject ? r.value : r)));
await check("aggregate", async () => c.aggregate([{ $match: { a: { $type: "number" } } }, { $group: { _id: "$a", n: { $sum: 1 } } }, { $sort: { _id: 1 } }]).toArray());
await check("indexes", async () => { await c.createIndex({ a: 1, _id: -1 }, { name: "ai" }); await c.createIndex({ n: 1 }, { sparse: true, unique: false }); return (await c.indexes()).map((i) => i.name).sort(); });
await check("explain", async () => JSON.stringify(await c.find({ a: 3 }).explain("queryPlanner")).includes("IXSCAN"));
await check("types", async () => {
  const d = { _id: "t", o: new ObjectId("65a1b2c3d4e5f60718293a4b"), d: Decimal128.fromString("1.10"), l: Long.fromString("9007199254740993"), b: new Binary(Buffer.from("hi")), t: new Date(0), ts: process.env.VERSION === "3" ? new Timestamp(2, 1) : new Timestamp({ t: 1, i: 2 }), r: /a/i, m: new MinKey(), n: null };
  await c.insertOne(d); return c.findOne({ _id: "t" }, { promoteLongs: false });
});
await check("count and distinct", async () => [await c.countDocuments({ a: 4 }), (await c.distinct("a")).length, (await db.listCollections().toArray()).map((x) => x.name).sort()]);
await check("transaction", async () => {
  await db.createCollection("bank"); const bank = db.collection("bank"); await bank.insertMany([{ _id: "a", n: 100 }, { _id: "b", n: 0 }]);
  await client.withSession((s) => s.withTransaction(async () => { await bank.updateOne({ _id: "a" }, { $inc: { n: -10 } }, { session: s }); await bank.updateOne({ _id: "b" }, { $inc: { n: 10 } }, { session: s }); }));
  return bank.find().sort({ _id: 1 }).toArray();
});
await check("aborted transaction", async () => { const s = client.startSession(); s.startTransaction(); await db.collection("bank").insertOne({ _id: "c" }, { session: s }); await s.abortTransaction(); await s.endSession(); return db.collection("bank").countDocuments(); });
await check("transactions that conflict", async () => {
  const bank = db.collection("bank");
  await Promise.all(Array.from({ length: 12 }, () => client.withSession((s) => s.withTransaction(async () => { const a = await bank.findOne({ _id: "a" }, { session: s }); await bank.updateOne({ _id: "a" }, { $set: { n: a.n + 1 } }, { session: s }); }))));
  return (await bank.findOne({ _id: "a" })).n;
});
await check("change stream", async () => {
  const w = db.collection("w"); await w.insertOne({ _id: 0 }); const s = w.watch([], { fullDocument: "updateLookup", maxAwaitTimeMS: 500 }); await s.tryNext();
  await w.insertOne({ _id: 1 }); await w.updateOne({ _id: 1 }, { $set: { a: 1 } }); await w.deleteOne({ _id: 0 });
  const a = await s.next(); const token = a._id; await s.close();
  const t = w.watch([], { resumeAfter: token, fullDocument: "updateLookup" }); const out = [a.operationType];
  for (let i = 0; i < 2; i++) { const e = await t.next(); out.push([e.operationType, e.documentKey._id, e.fullDocument ?? null]); }
  await t.close(); return out;
});
await check("change stream as events", async () => { const w = db.collection("w"); const s = w.watch(); const got = new Promise((r, no) => { s.once("change", (e) => r(e.fullDocument)); s.once("error", no); }); got.catch(() => {}); await later(500); await w.insertOne({ _id: "ev" }); const r = await got; await s.close(); return r; });
await check("majority and snapshot", async () => { const s = client.startSession({ snapshot: true }); const a = await c.countDocuments({}, { session: s }); await c.insertOne({ _id: "late" }); const b = await c.countDocuments({}, { session: s }); await s.endSession(); return a === b; });
await check("GridFS", async () => {
  const b = new GridFSBucket(db); const data = Buffer.alloc(700000, 7);
  await new Promise((ok, no) => b.openUploadStream("f").on("finish", ok).on("error", no).end(data));
  const parts = []; for await (const p of b.openDownloadStreamByName("f")) parts.push(p); return Buffer.concat(parts).equals(data);
});
for (const z of ["zlib", "none"]) await check(`compression ${z}`, async () => { const k = new MongoClient(uri, { compressors: z }); const n = await k.db(NAME).collection("c").countDocuments({ a: 5 }); await k.close(); return n; });
await check("stable API", async () => { const k = new MongoClient(uri, { serverApi: { version: "1", strict: true, deprecationErrors: true } }); const n = await k.db(NAME).collection("c").countDocuments({ a: 5 }); await k.close(); return n; });
await client.close();
