// node --test packages/node/test/
// Checks the package, not the database: that arguments arrive, and that results and errors have the form of MongoDB's driver.
"use strict";
const { test, beforeEach, afterEach } = require("node:test");
const assert = require("node:assert/strict");
const { mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync, truncateSync, writeFileSync } = require("node:fs");
const { execFileSync, spawnSync } = require("node:child_process");
const { Worker } = require("node:worker_threads");
const { setTimeout: sleep } = require("node:timers/promises");
const path = require("node:path");
const { MongoClient, MongoServerError, MongoBulkWriteError, MongoAPIError, ObjectId, Long } = require("..");

let dir, client, c;
beforeEach(async () => {
  dir = mkdtempSync("/tmp/kalkidb-node-");
  client = await MongoClient.connect(`${dir}/db`, { transactions: true });
  c = client.db("shore").collection("birds");
});
afterEach(async () => {
  await client.close();
  rmSync(dir, { recursive: true });
});

test("insert", async () => {
  const d = { a: 1 };
  const r = await c.insertOne(d);
  assert.ok(r.insertedId instanceof ObjectId && r.insertedId === d._id);
  assert.deepEqual(await c.findOne(r.insertedId && { _id: r.insertedId }), d);
  const many = await c.insertMany([{ _id: 1 }, { _id: 2 }]);
  assert.deepEqual([many.insertedCount, many.insertedIds], [2, { 0: 1, 1: 2 }]);
  await assert.rejects(c.insertOne({ _id: 1 }), (e) => e instanceof MongoServerError && e.name === "MongoServerError" && e.code === 11000 && e.keyValue._id === 1 && /E11000/.test(e.message));
  await assert.rejects(c.insertMany([{ _id: 3 }, { _id: 1 }, { _id: 4 }], { ordered: false }), (e) => {
    assert.ok(e instanceof MongoBulkWriteError);
    assert.deepEqual([e.code, e.insertedCount, e.writeErrors.map((x) => x.index), e.insertedIds], [11000, 2, [1], { 0: 3, 2: 4 }]);
    return true;
  });
  await assert.rejects(c.insertMany([{ _id: 5 }, { _id: 1 }, { _id: 6 }]), (e) => e.insertedCount === 1 && assert.deepEqual(e.insertedIds, { 0: 5 }) === undefined);
  await assert.rejects(c.insertMany([]), MongoAPIError);
});

test("many documents", async () => {
  const r = await c.insertMany(Array.from({ length: 120_000 }, (_, _id) => ({ _id })));
  assert.equal(r.insertedCount, 120_000);
  assert.equal((await c.find().toArray()).length, 120_000);
  const big = "x".repeat(15_000_000);
  await c.insertMany([-1, -2, -3, -4, -5].map((_id) => ({ _id, big })));
  let n = 0;
  for await (const d of c.find({ _id: { $lt: 0 } })) n += d.big.length;
  assert.equal(n, 75_000_000);
});

test("update and delete", async () => {
  await c.insertMany([0, 1, 2, 3].map((_id) => ({ _id, g: _id % 2, l: [1, 5] })));
  assert.deepEqual(await c.updateOne({ _id: 1 }, { $set: { "l.$[x]": 0 } }, { arrayFilters: [{ x: 5 }] }), { acknowledged: true, matchedCount: 1, modifiedCount: 1, upsertedCount: 0, upsertedId: null });
  assert.equal((await c.updateMany({ g: 0 }, [{ $set: { n: { $add: ["$_id", 1] } } }])).modifiedCount, 2);
  assert.deepEqual(await c.updateOne({ _id: 9 }, { $set: { a: 1 } }, { upsert: true }), { acknowledged: true, matchedCount: 0, modifiedCount: 0, upsertedCount: 1, upsertedId: 9 });
  await c.replaceOne({ _id: 9 }, { b: 1 });
  assert.deepEqual(await c.findOne({ _id: 9 }), { _id: 9, b: 1 });
  await assert.rejects(c.updateOne({}, { a: 1 }), MongoAPIError);
  await assert.rejects(c.replaceOne({}, { $set: { a: 1 } }), MongoAPIError);
  await assert.rejects(c.updateOne({ _id: 1 }, { $inc: { l: 1 } }), { code: 14 });
  assert.deepEqual([await c.deleteOne({ g: 0 }), await c.deleteMany({})], [{ acknowledged: true, deletedCount: 1 }, { acknowledged: true, deletedCount: 4 }]);
});

test("findOneAnd", async () => {
  await c.insertMany([0, 1, 2].map((_id) => ({ _id, a: _id })));
  assert.equal((await c.findOneAndUpdate({}, { $inc: { a: 10 } }, { sort: { _id: -1 } })).a, 2);
  assert.deepEqual(await c.findOneAndUpdate({ _id: 2 }, { $inc: { a: 10 } }, { returnDocument: "after", projection: { _id: 0 } }), { a: 22 });
  assert.deepEqual(await c.findOneAndReplace({ _id: 1 }, { b: 1 }, { returnDocument: "after" }), { _id: 1, b: 1 });
  assert.deepEqual(await c.findOneAndDelete({ _id: 1 }), { _id: 1, b: 1 });
  assert.equal(await c.findOneAndDelete({ _id: 1 }), null);
  assert.equal((await c.findOneAndUpdate({ _id: 0 }, { $set: { a: 1 } }, { includeResultMetadata: true })).lastErrorObject.n, 1);
});

test("bulkWrite", async () => {
  const r = await c.bulkWrite([
    { insertOne: { document: { _id: 1 } } }, { insertOne: { document: { _id: 2 } } }, { updateOne: { filter: { _id: 1 }, update: { $set: { a: 1 } } } }, { updateMany: { filter: {}, update: { $inc: { b: 1 } } } },
    { replaceOne: { filter: { _id: 5 }, replacement: { c: 1 }, upsert: true } }, { deleteOne: { filter: { _id: 2 } } },
  ]);
  assert.deepEqual([r.insertedCount, r.matchedCount, r.modifiedCount, r.deletedCount, r.upsertedIds, r.insertedIds], [2, 3, 3, 1, { 4: 5 }, { 0: 1, 1: 2 }]);
  await assert.rejects(c.bulkWrite([{ insertOne: { document: { _id: 7 } } }, { insertOne: { document: { _id: 1 } } }, { insertOne: { document: { _id: 8 } } }]), { insertedCount: 1 });
  assert.equal(await c.findOne({ _id: 8 }), null);
});

test("cursors", async () => {
  await c.insertMany(Array.from({ length: 1000 }, (_, _id) => ({ _id, g: _id % 3 })));
  assert.deepEqual(await c.find({ g: 1 }).project({ g: 0 }).sort({ _id: -1 }).skip(1).limit(3).map((d) => d._id).toArray(), [994, 991, 988]);
  assert.equal((await c.find({}, { batchSize: 7 }).toArray()).length, 1000);
  const open = async () => (await client.db("admin").command({ serverStatus: 1 })).metrics.cursor.open.total;
  const cursor = c.find().batchSize(10);
  assert.equal((await cursor.next())._id, 0);
  assert.throws(() => cursor.limit(1), MongoAPIError);
  assert.equal(await open(), 1);
  await cursor.close();
  assert.equal(await open(), 0);
  for await (const _ of c.find().batchSize(10)) break;
  assert.equal(await open(), 0);
  assert.deepEqual(await c.aggregate([{ $group: { _id: "$g", n: { $sum: 1 } } }]).sort({ _id: 1 }).toArray(), [{ _id: 0, n: 334 }, { _id: 1, n: 333 }, { _id: 2, n: 333 }]);
  assert.deepEqual([await c.countDocuments({ g: 1 }), await c.countDocuments({ g: 1 }, { limit: 5 }), await c.countDocuments({ g: 7 }), await c.estimatedDocumentCount()], [333, 5, 0, 1000]);
  assert.deepEqual((await c.distinct("g")).sort(), [0, 1, 2]);
  await assert.rejects(c.aggregate([{ $nothing: 1 }]).toArray(), { code: 40324 });
  assert.ok((await c.find({ g: 1 }).explain()).queryPlanner);
});

test("toArray over many batches", async () => {
  await c.insertMany(Array.from({ length: 1000 }, (_, _id) => ({ _id })));
  const ids = async (cursor) => (await cursor.toArray()).map((d) => d._id);
  const from = (n) => Array.from({ length: 1000 - n }, (_, i) => n + i);
  // the cursor's own first batch stays as it was
  const whole = c.find().batchSize(3);
  await whole.hasNext();
  const first = whole.docs;
  assert.deepEqual(await ids(whole), from(0));
  assert.equal(first.length, 3);
  const cursor = c.find().batchSize(10);
  for (let i = 0; i < 14; i++) await cursor.next();
  assert.deepEqual(await ids(cursor), from(14));
  assert.deepEqual(await cursor.toArray(), []);
  assert.deepEqual(await c.find().batchSize(3).map((d) => d._id).toArray(), from(0));
  assert.deepEqual(await c.find({ _id: -1 }).batchSize(3).toArray(), []);
});

test("toArray fetches in batches, between which the program goes on", async (t) => {
  await c.insertMany(Array.from({ length: 100_000 }, (_, _id) => ({ _id, s: "bird" })));
  const run = client.run.bind(client);
  let asked = [];
  client.run = (db, command, ...more) => {
    if (command.getMore) asked.push(command.batchSize);
    return run(db, command, ...more);
  };
  let last, gap;
  const tick = () => {
    gap = Math.max(gap, performance.now() - last);
    last = performance.now();
  };
  const timer = setInterval(tick, 1);
  t.after(() => clearInterval(timer));
  await sleep(10);
  [last, gap] = [performance.now(), 0];
  const begin = last;
  assert.equal((await c.find().toArray()).length, 100_000);
  tick();
  assert.ok(gap < (performance.now() - begin) / 2, `${gap} ms without a timer`);
  assert.deepEqual([...new Set(asked)], [2000]);
  // the user's own size, and none where the program may write between batches or the cursor waits for more
  const sizes = async (f) => {
    asked = [];
    await f();
    return [...new Set(asked)];
  };
  assert.deepEqual(await sizes(() => c.find().batchSize(30_000).toArray()), [30_000]);
  assert.deepEqual(await sizes(() => c.aggregate([], { batchSize: 40_000 }).toArray()), [40_000]);
  assert.deepEqual(await sizes(async () => { for await (const _ of c.find()); }), [undefined]);
  await client.db("shore").createCollection("log", { capped: true, size: 100_000 });
  const log = client.db("shore").collection("log");
  await log.insertMany(Array.from({ length: 200 }, (_, _id) => ({ _id })));
  const tail = log.find({}, { tailable: true });
  assert.deepEqual(await sizes(async () => { for (let i = 0; i < 150; i++) await tail.next(); }), [undefined]);
  await tail.close();
});

test("the program goes on while a long query runs", async () => {
  await c.insertOne({});
  let ticks = 0;
  const t = setInterval(() => ticks++, 5);
  await assert.rejects(c.find({ $where: "while (true) {}" }).maxTimeMS(200).toArray(), { code: 50 });
  clearInterval(t);
  assert.ok(ticks > 15, `${ticks} ticks`);
});

test("the program goes on during many short commands", async (t) => {
  await c.insertOne({ _id: 1 });
  let n = 0;
  const timer = setInterval(() => n++, 5);
  t.after(() => clearInterval(timer));
  const refused = () => c.insertOne({ _id: 1 }).catch((e) => assert.equal(e.code, 11000));
  for (const f of [() => c.findOne({ _id: 1 }), refused, () => Promise.all([refused(), c.findOne({ _id: 1 })])]) {
    n = 0;
    for (const end = Date.now() + 300; Date.now() < end; ) await f();
    assert.ok(n > 15, `${n} ticks`);
  }
  // a test's clock, which nobody moves, does not stop it
  t.mock.timers.enable({ apis: ["setImmediate", "setTimeout", "Date"] });
  for (let i = 0; i < 2000; i++) await c.findOne({ _id: 1 });
});

test("answers come in the order of the calls", async (t) => {
  await c.insertOne({ _id: -1, n: 0 }); // makes the collection, which a thread does
  const all = Array.from({ length: 5000 }, (_, i) => i);
  let turns = 0;
  const turn = () => (turns++, (immediate = setImmediate(turn)));
  let immediate = setImmediate(turn);
  t.after(() => clearImmediate(immediate));
  for (const f of [(i) => c.findOne({ _id: i }), (i) => assert.rejects(c.findOne({ $no: i })), (i) => c.insertOne({ _id: i })]) {
    const order = [];
    turns = 0;
    await Promise.all(all.map((i) => f(i).then(() => order.push(i))));
    assert.deepEqual(order, all);
    assert.ok(turns > 0);
  }
  // they are carried out in that order, too
  assert.deepEqual((await c.find({ _id: { $gte: 0 } }, { hint: { $natural: 1 } }).toArray()).map((d) => d._id), all);
  const before = await Promise.all(all.map((i) => c.findOneAndUpdate({ _id: -1 }, { $inc: { n: 1 } })));
  assert.deepEqual(before.map((d) => d.n), all);
});

test("a transaction that waits for a timer, and one that waits for it", () => {
  // in a process of its own, which can be stopped if it hangs; it ends without closing
  const code = `const { MongoClient } = require(${JSON.stringify(path.join(__dirname, ".."))});
    (async () => { const client = await MongoClient.connect(${JSON.stringify(`${dir}/x`)}, { transactions: true }); const c = client.db("a").collection("b"); await c.insertOne({ _id: 1, n: 0 });
      const add = (wait) => client.withSession((session) => session.withTransaction(async () => { await c.updateOne({ _id: 1 }, { $inc: { n: 1 } }, { session }); if (wait) await new Promise((yes) => setTimeout(yes, 20)); }));
      await Promise.all([add(true), add(false)]); console.log((await c.findOne()).n); })()`;
  const r = spawnSync(process.execPath, ["-e", code], { encoding: "utf8", timeout: 5000, killSignal: "SIGKILL" });
  assert.deepEqual([r.stdout, r.stderr, r.status], ["2\n", "", 0]);
});

test("on disk", async () => {
  await client.db("shore").collection("birds", { writeConcern: { j: true } }).insertOne({ _id: 1 });
  assert.equal((await client.db("admin").command({ serverStatus: 1 })).wiredTiger.cache["tracked dirty bytes in the cache"], 0);
  await c.insertOne({ _id: 2 }, { writeConcern: { w: "majority" } });
  await client.flush();
});

test("collections and indexes", async () => {
  const db = client.db("shore");
  assert.equal(await c.createIndex({ g: 1, s: -1 }, { unique: true }), "g_1_s_-1");
  assert.deepEqual((await c.indexes()).map((i) => [i.name, i.unique]), [["_id_", undefined], ["g_1_s_-1", true]]);
  assert.equal(await c.indexExists("g_1_s_-1"), true);
  await c.dropIndex("g_1_s_-1");
  await db.createCollection("log", { capped: true, size: 1 << 20 });
  assert.equal(await db.collection("log").isCapped(), true);
  await assert.rejects(db.createCollection("log", { capped: true, size: 1 << 21 }), { code: 48 });
  await c.rename("gulls");
  assert.deepEqual((await db.collections()).map((x) => x.collectionName).sort(), ["gulls", "log"]);
  assert.equal(await db.dropCollection("gulls"), true);
  await db.dropDatabase();
  assert.deepEqual(await db.listCollections().toArray(), []);
});

test("options for BSON", async () => {
  await c.insertOne({ _id: 1, n: Long.fromString("9007199254740993"), u: undefined });
  const raw = client.db("shore").collection("birds", { promoteLongs: false });
  assert.equal((await raw.findOne()).n.toString(), "9007199254740993");
  assert.equal((await c.findOne({}, { useBigInt64: true })).n, 9007199254740993n);
  assert.equal((await c.findOne()).u, null);
  await c.insertOne({ _id: 2, u: undefined }, { ignoreUndefined: true });
  assert.ok(!("u" in (await c.findOne({ _id: 2 }))));
  assert.equal((await raw.find({}, { batchSize: 1 }).toArray()).length, 2);
});

test("transactions", async () => {
  await c.insertOne({ _id: 1, a: 0 });
  await client.withSession(async (session) => {
    session.startTransaction();
    await c.updateOne({ _id: 1 }, { $inc: { a: 1 } }, { session });
    assert.deepEqual([(await c.findOne()).a, (await c.findOne({}, { session })).a], [0, 1]);
    await session.commitTransaction();
    assert.equal((await c.findOne()).a, 1);
    await assert.rejects(session.withTransaction(async () => {
      await c.updateOne({ _id: 1 }, { $inc: { a: 1 } }, { session });
      throw new Error("no");
    }), { message: "no" });
    assert.equal((await c.findOne()).a, 1);
  });
  await Promise.all(Array.from({ length: 8 }, () => client.withSession((session) => session.withTransaction(async () => {
    const { a } = await c.findOne({ _id: 1 }, { session });
    await c.updateOne({ _id: 1 }, { $set: { a: a + 1 } }, { session });
  }))));
  assert.equal((await c.findOne()).a, 9);
});

test("change streams", async () => {
  const w = c.watch([], { maxAwaitTimeMS: 50 });
  assert.equal(await w.tryNext(), null);
  await c.insertOne({ _id: 1 });
  assert.deepEqual((await w.next()).fullDocument, { _id: 1 });
  const token = w.resumeToken;
  await w.close();
  await c.deleteOne({ _id: 1 });
  const events = client.watch([], { resumeAfter: token });
  const change = await new Promise((yes) => events.on("change", yes));
  assert.equal(change.operationType, "delete");
  await events.close();
  // more of them than threads that Node.js has, and files still work
  const many = Array.from({ length: 20 }, () => c.watch([], { maxAwaitTimeMS: 5000 }));
  const next = many.map((x) => x.next());
  await sleep(50);
  const begin = Date.now();
  await require("node:fs/promises").readFile(__filename);
  await c.insertOne({ _id: 3 });
  assert.equal((await Promise.all(next)).length, 20);
  assert.ok(Date.now() - begin < 1000);
  await Promise.all(many.map((x) => x.close()));
  // and more than the threads that work: what has to reach the disk doesn't wait for them
  const crowd = Array.from({ length: 200 }, () => client.db("shore").collection("quiet").watch([], { maxAwaitTimeMS: 5000 }));
  const heard = crowd.map((x) => x.next());
  await sleep(200);
  const start = Date.now();
  await c.insertOne({ _id: 4 }, { writeConcern: { j: true } });
  assert.ok(Date.now() - start < 1000, `${Date.now() - start} ms`);
  await client.db("shore").collection("quiet").insertOne({ _id: 1 });
  assert.equal((await Promise.all(heard)).length, 200);
  await Promise.all(crowd.map((x) => x.close()));
});

test("closing", async () => {
  await c.insertOne({ _id: 1 });
  const waits = assert.rejects(c.watch([], { maxAwaitTimeMS: 60_000 }).next());
  await sleep(50);
  const other = await MongoClient.connect(`${dir}/db`);
  await client.close();
  await waits;
  await assert.rejects(c.findOne(), MongoAPIError);
  assert.deepEqual(await other.db("shore").collection("birds").findOne(), { _id: 1 });
  const code = `require(${JSON.stringify(path.join(__dirname, ".."))}).MongoClient.connect(${JSON.stringify(`${dir}/db`)}).then(() => 0, (e) => { console.log(e.message); })`;
  assert.match(execFileSync(process.execPath, ["-e", code], { encoding: "utf8" }), /another server or application is using this directory/);
  await other.close();
  assert.equal(execFileSync(process.execPath, ["-e", code], { encoding: "utf8" }), "");
  await client.connect();
  assert.deepEqual(await c.findOne(), { _id: 1 });
});

test("a program that ends without closing", async () => {
  const code = `const { MongoClient } = require(${JSON.stringify(path.join(__dirname, ".."))});
    (async () => { const c = new MongoClient(${JSON.stringify(`${dir}/x`)}).db("a").collection("b"); await c.insertOne({ _id: 1 }); console.log((await c.countDocuments())); })()`;
  const r = spawnSync(process.execPath, ["-e", code], { encoding: "utf8", timeout: 5000 });
  assert.deepEqual([r.stdout, r.stderr, r.status], ["1\n", "", 0]);
  const again = new MongoClient(`${dir}/x`);
  assert.deepEqual(await again.db("a").collection("b").findOne(), { _id: 1 });
  await again.close();
});

test("worker threads", async () => {
  const code = `const { workerData, parentPort } = require("node:worker_threads"); const { MongoClient } = require(workerData.module);
    (async () => { const client = await MongoClient.connect(workerData.path); const c = client.db("shore").collection("birds");
      for (let i = 0; i < 200; i++) await c.insertOne({ _id: workerData.n + "-" + i }); if (workerData.n % 2) await client.close(); parentPort.postMessage(0); })()`;
  await Promise.all(Array.from({ length: 6 }, (_, n) => new Promise((yes, no) => new Worker(code, { eval: true, workerData: { n, path: `${dir}/db`, module: path.join(__dirname, "..") } }).on("exit", yes).on("error", no))));
  assert.equal(await c.countDocuments(), 1200);
});

test("worker threads that end in the middle of their work", async () => {
  const code = `const { workerData } = require("node:worker_threads"); const { MongoClient } = require(workerData.module);
    (async () => { const c = (await MongoClient.connect(workerData.path)).db("shore").collection("ends"); const large = "x".repeat(300000);
      for (let i = 0; i < 30; i++) c.insertOne({ large }).catch(() => {}); setTimeout(() => process.exit(), workerData.n % 7); })()`;
  const end = (n) => new Promise((yes, no) => new Worker(code, { eval: true, workerData: { n, path: `${dir}/ends`, module: path.join(__dirname, "..") } }).on("exit", yes).on("error", no));
  for (let n = 0; n < 60; n += 6) await Promise.all([0, 1, 2, 3, 4, 5].map((i) => end(n + i)));
  // ended from outside too, while slow commands are under way: Node.js then refuses what the package asks of it
  const busy = `const { workerData, parentPort } = require("node:worker_threads"); const { MongoClient } = require(workerData.module);
    (async () => { const c = (await MongoClient.connect(workerData.path)).db("shore").collection("busy"); const pad = "x".repeat(2000);
      for (;;) { await Promise.all([c.insertMany(Array.from({ length: 200 }, () => ({ pad }))), c.countDocuments({ pad: /y$/ }), c.insertOne({ pad }, { writeConcern: { j: true } })]); parentPort.postMessage(1); } })()`;
  const cut = (n) => new Promise((yes, no) => {
    const w = new Worker(busy, { eval: true, workerData: { path: `${dir}/ends${n}`, module: path.join(__dirname, "..") } });
    w.once("message", () => setTimeout(() => w.terminate(), n % 41)).on("exit", yes).on("error", no);
  });
  for (let n = 0; n < 120; n += 2) await Promise.all([cut(n), cut(n + 1)]);
  // their databases close when the last command has ended; the directory may only go after that
  const open = () => readdirSync("/proc/self/fd").some((f) => { try { return readlinkSync(`/proc/self/fd/${f}`).includes("/ends"); } catch { return false; } });
  for (let i = 0; i < 1000 && open(); i++) await new Promise((yes) => setTimeout(yes, 10));
  assert.equal(open(), false);
});

test("a data file that cannot be read", async () => {
  const big = "x".repeat(1000000);
  for (let i = 0; i < 7; i++) await c.insertMany(Array.from({ length: 10 }, () => ({ big })));
  await client.flush();
  const file = `${dir}/db/00000.seg`, whole = readFileSync(file);
  truncateSync(file, 8192);
  const failed = (e) => e instanceof MongoServerError && e.code === 39 && /00000.seg cannot be read/.test(e.message);
  await assert.rejects(c.find().toArray(), failed);
  await assert.rejects(c.insertOne({}), failed);
  await assert.rejects(client.flush(), failed);
  await client.close();
  writeFileSync(file, whole);
  await client.connect();
  assert.equal(await c.countDocuments(), 70);
});

test("errors when numbers stay objects", async () => {
  const other = await MongoClient.connect(`${dir}/other`, { transactions: true, promoteValues: false });
  try {
    await assert.rejects(other.db("shore").command({ nosuch: 1 }), (e) => e instanceof MongoServerError && e.code === 59);
    await other.db("shore").createCollection("log", { capped: true, size: 4096 });
    await assert.rejects(other.db("shore").createCollection("log", { capped: true, size: 8192 }), { code: 48 });
    assert.equal(Number((await other.db("admin").command({ ping: 1 })).ok), 1);
  } finally {
    await other.close();
  }
});

test("options of the command stay out of the index", async () => {
  await c.createIndex("a", { unique: true, writeConcern: { w: 1 }, w: 1, j: true, journal: true, comment: "x", maxTimeMS: 5000, promoteLongs: false });
  await c.createIndexes([{ key: { b: 1 }, comment: "x" }], { j: true });
  assert.deepEqual((await c.indexes()).map((i) => [i.name, i.unique]), [["_id_", undefined], ["a_1", true], ["b_1", undefined]]);
});

test("createCollection keeps write and BSON options and its session to itself", async () => {
  const db = client.db("shore");
  const session = client.startSession();
  const made = await db.createCollection("x", { session, readConcern: "majority", j: true, w: 1, journal: true, ignoreUndefined: true, promoteLongs: false });
  await session.endSession();
  await made.insertOne({ _id: 1, n: Long.fromNumber(5), u: undefined });
  const d = await made.findOne();
  assert.ok(Long.isLong(d.n) && !("u" in d));
});

test("readConcern as a string", async () => {
  await c.insertOne({ _id: 1 });
  const o = { readConcern: "majority" };
  assert.equal((await c.find({}, o).toArray()).length, 1);
  assert.equal((await c.findOne({}, o))._id, 1);
  assert.equal((await c.aggregate([], o).toArray()).length, 1);
  assert.equal(await c.countDocuments({}, o), 1);
  assert.deepEqual(await c.distinct("_id", {}, o), [1]);
});

test("a cursor's clone", async () => {
  await c.insertMany(Array.from({ length: 10 }, (_, _id) => ({ _id, a: _id })));
  const cursor = c.find({}, { sort: { a: 1 }, limit: 5, skip: 1, projection: { _id: 0 }, batchSize: 3 }).sort({ a: -1 }).limit(2).skip(0).project({ a: 0 });
  const copy = cursor.clone();
  assert.deepEqual(await copy.toArray(), [{ _id: 9 }, { _id: 8 }]);
  assert.deepEqual(await cursor.toArray(), [{ _id: 9 }, { _id: 8 }]);
});

test("insertMany of what is no document", async () => {
  for (const x of [null, undefined, 5]) await assert.rejects(c.insertMany([{ _id: 1 }, x]), MongoAPIError);
  await assert.rejects(c.bulkWrite([{ insertOne: { document: null } }]), MongoAPIError);
  await assert.rejects(c.bulkWrite([{ insertOne: null }]), MongoAPIError);
  assert.equal(await c.countDocuments(), 0);
  await c.bulkWrite([{ insertOne: { _id: 2 } }]);
  assert.deepEqual(await c.find().toArray(), [{ _id: 2 }]);
});

test("a kind of index in a pair", async () => {
  assert.equal(await c.createIndex(["loc", "2dsphere"]), "loc_2dsphere");
  assert.equal(await c.createIndex(["words", "text"]), "words_text");
  assert.equal(await c.createIndex([["p", "2d"]]), "p_2d");
  // a sort takes no such word: these are two fields
  await c.insertMany([{ _id: 1, a: 1, text: 2 }, { _id: 2, a: 1, text: 1 }]);
  assert.deepEqual(await c.find({}, { sort: ["a", "text"], projection: { _id: 1 } }).map((d) => d._id).toArray(), [2, 1]);
});

test("every name can be imported from an ES module", () => {
  const names = Object.keys(require(".."));
  assert.ok(names.length === 24 && names.includes("ObjectId"));
  const code = `import { ${names.join(", ")} } from ${JSON.stringify(`file://${require.resolve("..")}`)}; if ([${names.join(", ")}].some((x) => x === undefined)) throw Error("one is missing");`;
  const r = spawnSync(process.execPath, ["--input-type=module", "-e", code], { encoding: "utf8" });
  assert.equal(r.status, 0, r.stderr);
});
