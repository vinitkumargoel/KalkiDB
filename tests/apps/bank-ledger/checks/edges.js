// The corners a bank meets sooner or later, one scenario after the other on both databases: what each step answers must be the same.
import { Decimal128, Long, Int32, Double, MongoClient, Timestamp } from "mongodb";
import { attempt, Differences } from "../src/compare.js";
import { sleep } from "../src/servers.js";
const D = (s) => Decimal128.fromString(String(s)), MAJ = { writeConcern: { w: "majority" } };
const shape = (e) => e && { op: e.operationType, key: e.documentKey, doc: e.fullDocument, before: e.fullDocumentBeforeChange, change: e.updateDescription, txn: !!e.txnNumber, ns: e.ns?.coll };
const drain = async (s, ms = 700) => { const out = []; for (const end = Date.now() + ms; Date.now() < end;) { const e = await s.tryNext(); if (e) out.push(e); else await sleep(20); } return out; };

/** Each gets a database, a client and `say(name, work)`, which notes what the work answers. */
const scenarios = {
  async amounts({ db, say }) {
    const c = db.collection("a"), values = [D("0.10"), D("0.1"), D("1E+3"), D("-0"), D("NaN"), D("Infinity"), D("9999999999999999999999999999999999"), D("1E-6176"), D("9.999999999999999999999999999999999E+6144"), Long.fromString("9223372036854775807"), new Int32(2147483647), new Double(0.1), new Double(1e308), Long.fromNumber(5)];
    let n = 0;
    for (const a of values) for (const b of values) for (const op of ["$inc", "$mul", "$max", "$min"]) { const _id = n++; await c.insertOne({ _id, v: a }); await say(`${a} ${op} ${b}`, async () => { await c.updateOne({ _id }, { [op]: { v: b } }); return c.findOne({ _id }, { promoteValues: false }); }); }
    await say("pipeline", () => c.aggregate([{ $match: { _id: { $lt: 200 } } }, { $project: { t: { $type: "$v" }, s: { $toString: "$v" }, r: { $cond: [{ $and: [{ $gt: ["$v", -1e9] }, { $lt: ["$v", 1e9] }] }, { r: { $round: ["$v", 1] }, tr: { $trunc: ["$v", 2] }, c: { $ceil: "$v" }, i: { $toLong: "$v" } }, null] }, d: { $cond: [{ $in: ["$v", [0, NaN]] }, null, { $divide: [1, "$v"] }] } } }, { $sort: { _id: 1 } }]).toArray());
    for (const v of ["1.005", "2.5", "-2.5", "0.125", "1E+33", "0.45", "1234567.891"]) for (const p of [-2, 0, 1, 2]) await say(`round ${v} ${p}`, () => db.aggregate([{ $documents: [{ v: D(v) }] }, { $project: { a: { $round: ["$v", p] }, b: { $trunc: ["$v", p] } } }]).toArray());
    const u = db.collection("u"); await u.createIndex({ v: 1 }, { unique: true });
    for (const v of [D("1.0"), D("1.00"), 1, Long.fromNumber(1), new Double(1.1), D("1.1"), D("NaN"), NaN, D("-0"), 0]) await say(`unique ${v}`, async () => (await u.insertOne({ _id: n++, v })).acknowledged);
    for (const v of [1, D("1.000"), D("1.1"), 1.1, D("NaN"), -0]) await say(`find ${v}`, () => u.find({ v }).toArray());
  },
  async changeStreamAfterRestart({ client, db, cluster, say }) {
    await db.createCollection("acc", { changeStreamPreAndPostImages: { enabled: true } });
    const c = db.collection("acc"); await c.insertMany([{ _id: 1, b: D(10), l: [1, 2] }, { _id: 2, b: D(20), l: [] }], MAJ);
    const o = { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable" }, s = c.watch([], o); await s.tryNext();
    const pay = async (x) => { const t = client.startSession(); await t.withTransaction(async () => { await c.updateOne({ _id: 1 }, { $inc: { b: D(-x) }, $push: { l: x } }, { session: t }); await c.updateOne({ _id: 2 }, { $inc: { b: D(x) }, $set: { "m.last": x } }, { session: t }); await c.insertOne({ _id: `t${x}`, x }, { session: t }); }); await t.endSession(); };
    await pay(1); const first = await drain(s); await say("first events", async () => first.map(shape)); const token = first[1]._id, middle = first[0].clusterTime; await s.close();
    await pay(2); await c.deleteOne({ _id: "t1" }, MAJ); await c.replaceOne({ _id: 2 }, { b: D(7) }, MAJ);
    await cluster.members[0].kill(); cluster.members[0].start(); await cluster.writable(); await pay(3);
    for (const [name, how] of [["resumeAfter inside a transaction", { resumeAfter: token }], ["startAfter", { startAfter: token }], ["startAtOperationTime", { startAtOperationTime: middle }]]) await say(name, async () => { const x = c.watch([], { ...o, ...how }); try { return (await drain(x)).map(shape); } finally { await x.close(); } });
    await c.updateOne({ _id: 1 }, [{ $set: { b: { $add: ["$b", D("0.50")] }, l: { $slice: ["$l", 1] } } }], MAJ); await c.drop();
    await say("invalidate", async () => { const x = c.watch([], { ...o, resumeAfter: token }); try { return (await drain(x)).map(shape).slice(-3); } finally { await x.close(); } });
  },
  async bigTransaction({ client, db, say }) {
    const c = db.collection("big"); await db.createCollection("big"); await c.createIndex({ k: 1 }); const s = c.watch([{ $project: { "documentKey._id": 1, operationType: 1 } }]); await s.tryNext();
    const t = client.startSession(), pad = "x".repeat(1000);
    await say("30 MB in one transaction", () => t.withTransaction(async () => { for (let i = 0; i < 30; i++) await c.insertMany(Array.from({ length: 1000 }, (_, k) => ({ _id: i * 1000 + k, k: k % 7, pad })), { session: t }); return c.countDocuments({ k: 3 }, { session: t }); }));
    await say("others see all", () => c.countDocuments());
    let n = 0, last = -1, ordered = true; for (const end = Date.now() + 20000; n < 30000 && Date.now() < end;) { const e = await s.tryNext(); if (e) { n++; ordered &&= e.documentKey._id > last; last = e.documentKey._id; } }
    await say("events", async () => ({ n, ordered })); await s.close();
    await say("update all, abort", async () => { t.startTransaction(); await c.updateMany({}, { $set: { k: 9 } }, { session: t }); const n = await c.countDocuments({ k: 9 }, { session: t }); await t.abortTransaction(); return [n, await c.countDocuments({ k: 9 })]; });
    await t.endSession();
  },
  async forgottenTransaction({ client, db, cluster, say }) {
    const c = db.collection("f"), admin = client.db("admin"); await c.insertMany([{ _id: 1, b: 1 }, { _id: 2, b: 1 }], MAJ);
    await say("limit", async () => (await admin.command({ setParameter: 1, transactionLifetimeLimitSeconds: 2 })).ok);
    const t = client.startSession(); t.startTransaction(); await c.updateOne({ _id: 1 }, { $inc: { b: 5 } }, { session: t });
    await say("a write from outside waits until it expires", async () => { const at = Date.now(); const r = await c.updateOne({ _id: 1 }, { $inc: { b: 100 } }, { maxTimeMS: 20000 }); const ms = Date.now() - at; return { r: r.modifiedCount, about: ms > 500 && ms < 9000 ? "a few seconds" : ms }; });
    await say("it goes on", () => c.findOne({ _id: 2 }, { session: t })); await say("it commits", async () => { await t.commitTransaction(); return "ok"; }); await t.endSession();
    await admin.command({ setParameter: 1, transactionLifetimeLimitSeconds: 60 });
    const other = await new MongoClient(cluster.url).connect(), x = other.startSession(); x.startTransaction(); await other.db(db.databaseName).collection("f").updateOne({ _id: 2 }, { $inc: { b: 5 } }, { session: x });
    await say("blocked", () => c.updateOne({ _id: 2 }, { $inc: { b: 1 } }, { maxTimeMS: 200 }));
    await say("killSessions", async () => (await admin.command({ killSessions: [{ id: x.id.id }] })).ok); await say("free again", () => c.updateOne({ _id: 2 }, { $inc: { b: 1 } }, { maxTimeMS: 5000 }));
    await say("the killed one commits", async () => { await x.commitTransaction(); return "ok"; }); await other.close(); await say("left", () => c.find().sort({ _id: 1 }).toArray());
  },
  async sameWriteTwice({ client, db, cluster, say }) { // what a driver does when the answer got lost, by hand
    const c = db.collection("r"); await c.insertMany([1, 2, 3].map((_id) => ({ _id, b: D(10), n: 0 })), MAJ);
    const s = client.startSession(), lsid = s.id, txnNumber = (n) => Long.fromNumber(n), run = (cmd) => db.command({ ...cmd }).then(({ ok, n, nModified, value, retriedStmtIds, writeErrors, upserted, lastErrorObject }) => ({ ok, n, nModified, value, retriedStmtIds, writeErrors, upserted, lastErrorObject }));
    const raw = async (cmd) => { const k = await new MongoClient(cluster.url, { retryWrites: false }).connect(); try { const { ok, n, nModified, value, retriedStmtIds, upserted, lastErrorObject, writeErrors } = await k.db(db.databaseName).command({ ...cmd }, { session: undefined }); return { ok, n, nModified, value, retriedStmtIds, upserted, lastErrorObject, writeErrors }; } finally { await k.close(); } };
    const cmds = { update: { update: "r", updates: [{ q: { _id: 1 }, u: { $inc: { b: D("1.5"), n: 1 } } }, { q: { _id: 9 }, u: { $inc: { n: 1 } }, upsert: true }] }, insert: { insert: "r", documents: [{ _id: "i1" }, { _id: "i2" }] }, fam: { findAndModify: "r", query: { _id: 2 }, update: { $inc: { n: 1 } }, new: true }, famOld: { findAndModify: "r", query: { _id: 2 }, update: { $inc: { n: 1 } } }, famRemove: { findAndModify: "r", query: { _id: 3 }, remove: true }, del: { delete: "r", deletes: [{ q: { _id: "i1" }, limit: 1 }] } };
    let n = 1; for (const [k, cmd] of Object.entries(cmds)) { const x = { ...cmd, lsid, txnNumber: txnNumber(n++), writeConcern: { w: "majority" } }; await say(k, () => raw(x)); await say(`${k} again`, () => raw(x)); if (k === "fam" || k === "update") { await cluster.members[0].kill(); cluster.members[0].start(); await cluster.writable(); await say(`${k} again after a restart`, () => raw(x)); } }
    await say("an old number", () => raw({ ...cmds.fam, lsid, txnNumber: txnNumber(1) })); await say("left", () => c.find().sort({ _id: 1 }).toArray());
    const tx = { lsid, txnNumber: txnNumber(50), autocommit: false }, commit = { commitTransaction: 1, ...tx, writeConcern: { w: "majority" } }, adm = async (cmd) => { const k = await new MongoClient(cluster.url).connect(); try { return { ok: (await k.db("admin").command(cmd)).ok }; } finally { await k.close(); } };
    await say("begin", () => raw({ ...cmds.fam, ...tx, startTransaction: true })); await say("begin twice", () => raw({ ...cmds.fam, ...tx, startTransaction: true })); await say("begin a second time after that", () => raw({ ...cmds.fam, ...tx }));
    await say("commit", () => adm(commit)); await say("commit again", () => adm(commit)); await say("abort after commit", () => adm({ abortTransaction: 1, ...tx })); await cluster.members[0].kill(); cluster.members[0].start(); await cluster.writable(); await say("commit again after a restart", () => adm(commit)); await say("abort after commit and restart", () => adm({ abortTransaction: 1, ...tx })); await say("write in a committed one", () => raw({ ...cmds.fam, ...tx }));
    await say("end", () => c.find().sort({ _id: 1 }).toArray()); await s.endSession();
  },
  async schemaInTransactions({ client, db, say }) {
    const c = db.collection("s"); await c.insertOne({ _id: 1, v: 1 }, MAJ); const t = client.startSession();
    const inside = async (name, work) => { t.startTransaction(); await say(name, () => work()); await say(`${name}: commit`, async () => { await t.commitTransaction(); return "ok"; }); if (t.inTransaction()) await t.abortTransaction().catch(() => {}); };
    await inside("new collection by insert", async () => (await db.collection("new1").insertOne({ _id: 1 }, { session: t })).insertedId);
    await inside("create and index", async () => { await db.createCollection("new2", { session: t }); await db.collection("new2").createIndex({ a: 1 }, { session: t }); return (await db.collection("new2").insertOne({ _id: 1, a: 1 }, { session: t })).insertedId; });
    await inside("index on a filled one", () => c.createIndex({ v: 1 }, { session: t })); await inside("drop", () => c.drop({ session: t })); await inside("count command", async () => (await db.command({ count: "s" }, { session: t })).n);
    await inside("$out", () => c.aggregate([{ $out: "o" }], { session: t }).toArray()); await inside("$merge", () => c.aggregate([{ $merge: "o" }], { session: t }).toArray()); await inside("capped", async () => (await db.createCollection("cap", { capped: true, size: 4096, session: t })).collectionName); await inside("distinct", () => c.distinct("v", {}, { session: t })); await inside("listCollections", () => db.listCollections({}, { session: t }).toArray()); await inside("two databases", async () => { await c.updateOne({ _id: 1 }, { $inc: { v: 1 } }, { session: t }); return (await client.db(db.databaseName + "2").collection("z").insertOne({ _id: 1 }, { session: t })).insertedId; });
    await inside("client bulkWrite", async () => { const r = await client.bulkWrite([{ namespace: `${db.databaseName}.s`, name: "updateOne", filter: { _id: 1 }, update: { $inc: { v: 1 } } }, { namespace: `${db.databaseName}.new1`, name: "insertOne", document: { _id: 5 } }], { session: t }); return { m: r.matchedCount, i: r.insertedCount }; });
    await say("indexes", () => db.collection("new2").indexes()); await say("collections", async () => (await db.listCollections().toArray()).map((x) => [x.name, x.type]).sort()); await say("s", () => c.find().toArray());
    // others change the collection while a transaction has it
    t.startTransaction({ readConcern: { level: "snapshot" } }); await c.updateOne({ _id: 1 }, { $inc: { v: 10 } }, { session: t }); await say("index while a transaction writes", () => c.createIndex({ q: 1 }, { maxTimeMS: 300 })); await say("drop while a transaction writes", () => db.command({ drop: "s", maxTimeMS: 300 })); await say("commit after that", async () => { await t.commitTransaction(); return "ok"; });
    t.startTransaction({ readConcern: { level: "snapshot" } }); await db.collection("new1").findOne({}, { session: t }); await db.collection("later").insertOne({ _id: 1 }, MAJ); await say("a collection made after the snapshot, read", () => db.collection("later").find({}, { session: t }).toArray()); if (t.inTransaction()) await t.abortTransaction();
    t.startTransaction({ readConcern: { level: "snapshot" } }); await db.collection("new1").findOne({}, { session: t }); await c.createIndex({ v: -1 }); await c.updateOne({ _id: 1 }, { $set: { v: 1000 } }, MAJ); await say("an index made after the snapshot, hint", () => c.find({ v: { $gt: 0 } }, { session: t, hint: { v: -1 } }).toArray()); if (t.inTransaction()) await t.abortTransaction(); await t.endSession();
  },
  async pastBalances({ client, db, cluster, say }) {
    // KalkiDB keeps no history before somebody first asks for it (docs/replication.md), so ask once
    await db.collection("warm").insertOne({ _id: 1 }, MAJ); const w = client.startSession({ snapshot: true }); await db.collection("warm").findOne({}, { session: w }); await w.endSession();
    const c = db.collection("p"), times = []; await c.insertOne({ _id: 1, b: D("0"), tag: "a" }, MAJ); await c.createIndex({ tag: 1 });
    const now = async () => (await db.command({ find: "p", limit: 1 })).operationTime;
    for (let i = 1; i <= 5; i++) { await c.updateOne({ _id: 1 }, { $inc: { b: D("1.10") }, $set: { tag: `t${i}` } }, MAJ); await c.insertOne({ _id: `n${i}`, b: D(i), tag: "n" }, MAJ); times.push(await now()); }
    const at = (cmd, t) => db.command({ ...cmd, readConcern: { level: "snapshot", atClusterTime: t } }).then((r) => r.cursor?.firstBatch ?? r.values);
    const all = async (name) => { for (const [i, t] of times.entries()) { await say(`${name} find ${i}`, () => at({ find: "p", sort: { _id: 1 } }, t)); await say(`${name} by index ${i}`, () => at({ find: "p", filter: { tag: `t${i + 1}` } }, t)); await say(`${name} sum ${i}`, () => at({ aggregate: "p", pipeline: [{ $group: { _id: null, s: { $sum: "$b" }, n: { $sum: 1 } } }], cursor: {} }, t)); await say(`${name} distinct ${i}`, () => at({ distinct: "p", key: "tag" }, t)); } };
    await all("then"); await c.deleteMany({ _id: /^n/ }, MAJ); await c.updateOne({ _id: 1 }, { $set: { tag: "z" } }, MAJ); await all("after deletes"); await say("the future", () => at({ find: "p" }, new Timestamp({ t: Math.floor(Date.now() / 1000) + 5000, i: 1 }))); await say("zero", () => at({ find: "p" }, new Timestamp({ t: 0, i: 0 })));
    const s = client.startSession({ snapshot: true }), cur = c.find({}, { session: s, batchSize: 1 }); await cur.next(); await c.deleteMany({}, MAJ); await say("snapshot session goes on", async () => [await cur.toArray(), await c.countDocuments({}, { session: s })]); await s.endSession();
  },
  async cursors({ client, db, say }) {
    const c = db.collection("c"); await c.insertMany(Array.from({ length: 300 }, (_, i) => ({ _id: i, a: i % 10, b: D(i) })), MAJ); await c.createIndex({ a: 1, b: 1 }); const t = client.startSession();
    for (const level of ["snapshot", "local", "majority"]) { t.startTransaction({ readConcern: { level } }); const cur = c.find({ a: { $lt: 5 } }, { session: t, batchSize: 20, sort: { a: 1, b: 1 } }); const got = []; for (let i = 0; i < 25; i++) got.push((await cur.next())._id); await c.updateMany({ a: { $lt: 5 } }, { $inc: { a: 100 } }, MAJ); await c.deleteMany({ _id: { $gte: 290 } }, MAJ); await say(`cursor ${level}`, async () => [...got, ...(await cur.toArray()).map((x) => x._id)]); await say(`write what others changed ${level}`, async () => (await c.updateOne({ _id: 1 }, { $inc: { b: 1 } }, { session: t })).modifiedCount); if (t.inTransaction()) await t.abortTransaction(); await c.updateMany({ a: { $gte: 100 } }, { $inc: { a: -100 } }, MAJ); }
    t.startTransaction(); const r = await db.command({ find: "c", batchSize: 5 }, { session: t }); await say("getMore outside its transaction", () => db.command({ getMore: r.cursor.id, collection: "c" })); await say("getMore inside", async () => (await db.command({ getMore: r.cursor.id, collection: "c", batchSize: 3 }, { session: t })).cursor.nextBatch.length); await t.commitTransaction().catch(() => {}); await say("getMore after the end", () => db.command({ getMore: r.cursor.id, collection: "c" }, { session: t })); await t.endSession();
  },
  async upsertRace({ db, say }) {
    const c = db.collection("w"); await c.createIndex({ user: 1, day: 1 }, { unique: true });
    for (let round = 0; round < 40; round++) await say(`40 upserts of one daily limit, ${round}`, async () => { const r = await Promise.all(Array.from({ length: 40 }, () => attempt(() => c.updateOne({ $expr: { $eq: ["$user", "u"] }, day: round }, { $setOnInsert: { user: "u" }, $inc: { spent: D("0.10") } }, { upsert: true }).then((x) => "ok")))); return { answers: [...new Set(r.map((x) => JSON.stringify(x)))], doc: await c.findOne({ user: "u", day: round }, { projection: { _id: 0, user: 1, spent: 1 } }) }; });
    await say("a queue: each job once", async () => { const q = db.collection("q"); await q.insertMany(Array.from({ length: 200 }, (_, i) => ({ _id: i, state: "new", p: i % 3 }))); await q.createIndex({ state: 1, p: 1 }); const got = []; await Promise.all(Array.from({ length: 20 }, async () => { for (let x; (x = await q.findOneAndUpdate({ state: "new" }, { $set: { state: "taken" } }, { sort: { p: -1 } })); ) got.push(x._id); })); return [got.length, new Set(got).size]; });
  },
  async rules({ db, say }) {
    await db.createCollection("v", { validator: { $and: [{ $expr: { $gte: [{ $add: ["$b", "$o"] }, 0] } }, { cur: { $in: ["INR", "USD"] } }] } }); const c = db.collection("v"); await c.insertOne({ _id: 1, b: D(5), o: D(0), cur: "INR", l: [{ k: "a", v: D(1) }, { k: "b", v: D(2) }] });
    for (const [u, o] of [[{ $inc: { b: D(-6) } }], [{ $inc: { b: D(-5) } }], [{ $set: { cur: "GBP" } }], [{ $inc: { "l.$[x].v": D("0.10") } }, { arrayFilters: [{ "x.v": { $gte: D(2) } }] }], [{ $inc: { "l.$[].v": 1 } }], [{ $inc: { cur: 1 } }], [{ $set: { b: 1 }, $inc: { b: 1 } }], [{ $inc: { b: "1" } }], [[{ $set: { b: { $subtract: ["$b", { $sum: "$l.v" }] }, o: { $sum: "$l.v" } } }]], [{ $push: { l: { $each: [{ k: "c", v: D(0) }], $sort: { v: 1 }, $slice: -2 } } }], [{ $pull: { l: { v: { $lt: 1 } } } }], [{ $rename: { o: "p" } }]]) { await say(`update ${JSON.stringify(u)}`, () => c.updateOne({ _id: 1 }, u, o)); await say("is", () => c.findOne({ _id: 1 })); }
    await say("stricter later", async () => (await db.command({ collMod: "v", validator: { b: { $gt: 100 } }, validationLevel: "moderate" })).ok); await say("old bad document", () => c.updateOne({ _id: 1 }, { $set: { z: 1 } })); await say("new bad document", () => c.insertOne({ _id: 2, b: 1 })); await say("bypass", () => c.insertOne({ _id: 2, b: 1 }, { bypassDocumentValidation: true }));
    const i = db.collection("i"); await i.createIndex({ iban: 1 }, { unique: true, collation: { locale: "en", strength: 2 } }); await i.createIndex({ owner: 1, main: 1 }, { unique: true, partialFilterExpression: { main: true } }); await i.insertOne({ _id: 1, iban: "de12 AB", owner: 1, main: true });
    await say("iban in capitals", () => i.insertOne({ _id: 2, iban: "DE12 ab", owner: 2 })); await say("second main", () => i.insertOne({ _id: 3, iban: "x", owner: 1, main: true })); await say("not main", () => i.insertOne({ _id: 3, iban: "x", owner: 1, main: false })); await say("becomes main", () => i.updateOne({ _id: 3 }, { $set: { main: true } })); await say("swap in one bulk", () => i.bulkWrite([{ updateOne: { filter: { _id: 1 }, update: { $set: { main: false } } } }, { updateOne: { filter: { _id: 3 }, update: { $set: { main: true } } } }]).then((r) => r.modifiedCount)); await say("bulk with a mistake, unordered", () => i.bulkWrite([{ insertOne: { document: { _id: 9, iban: "n", owner: 9 } } }, { insertOne: { document: { _id: 9, iban: "m", owner: 9 } } }, { insertOne: { document: { _id: 10, iban: "o", owner: 9 } } }], { ordered: false })); await say("all", () => i.find().sort({ _id: 1 }).toArray());
  },
};

export async function edges({ ours, theirs, only = process.env.ONLY?.split(",") }) {
  const d = new Differences(Number(process.env.SHOW ?? 60)), kinds = {};
  for (const [name, scenario] of Object.entries(scenarios)) if (!only || only.includes(name)) {
    const run = async (cluster) => {
      const client = await cluster.connect(), db = client.db(`edge_${name}`), log = []; await db.dropDatabase(); await client.db(`edge_${name}2`).dropDatabase();
      const say = async (what, work) => { const a = await attempt(work); log.push([what, a]); return a; };
      try { await scenario({ client, db, cluster, say }); } catch (e) { log.push(["the scenario broke", { error: e.stack.split("\n").slice(0, 3).join(" ") }]); }
      await client.close(); return log;
    };
    const [a, b] = await Promise.all([run(ours), run(theirs)]); kinds[name] = b.length;
    for (let i = 0; i < Math.max(a.length, b.length); i++) d.check(`${name}: ${b[i]?.[0] ?? a[i]?.[0]}`, a[i]?.[1], b[i]?.[1]);
  }
  return { name: "corners", kinds, same: d.same, differences: d.list };
}
