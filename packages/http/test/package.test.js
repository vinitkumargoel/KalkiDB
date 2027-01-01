// node --test packages/http/test/
// Checks the package against a server of its own: KALKIDB_BINARY, or target/release/kalkidb. A small proxy in between loses answers.
import { after, before, beforeEach, test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { createServer } from "node:net";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { make } from "../build.js";
import { BSON, Client, Long, MongoAPIError, MongoBulkWriteError, MongoServerError, NetworkError, ObjectId, connect } from "../index.js";

const at = (p) => fileURLToPath(new URL(p, import.meta.url));
const binary = process.env.KALKIDB_BINARY ?? at("../../../target/release/kalkidb");
const PW = "a password for tests";
const freePort = () => new Promise((yes) => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => yes(port)); }); });

/** A server whose door is open. `set`: it is a replica set of one. */
async function serve(set) {
  const dir = mkdtempSync("/tmp/kalkidb-http-");
  const [port, dash, door] = [await freePort(), await freePort(), await freePort()];
  let process_;
  const start = async (...more) => {
    process_ = spawn(binary, ["--dbpath", `${dir}/db`, "--port", port, "--dashboard", `127.0.0.1:${dash}`, "--http", `127.0.0.1:${door}`, "--auth", ...more], { env: { ...process.env, ...(more.length ? {} : { KALKIDB_ROOT_USERNAME: "admin", KALKIDB_ROOT_PASSWORD: PW }) }, stdio: ["ignore", "ignore", "pipe"] });
    let log = "";
    process_.stderr.on("data", (d) => (log += d));
    for (let i = 0; i < 500 && !log.includes("dashboard on"); i++) await sleep(20);
    assert.match(log, /dashboard on/);
  };
  const stop = () => new Promise((yes) => { process_.once("exit", yes); process_.kill(); });
  let cookie = "";
  const ask = async (path, doc) => {
    const r = await fetch(`http://localhost:${dash}/api/${path}`, { method: "POST", headers: { "Content-Type": "application/bson", cookie }, body: BSON.serialize(doc) });
    cookie = r.headers.get("set-cookie")?.split(";")[0] ?? cookie;
    const bytes = new Uint8Array(await r.arrayBuffer());
    const d = bytes.length ? BSON.deserialize(bytes) : {};
    assert.ok(r.status === 200 && d.ok !== 0, `${path}: ${r.status} ${JSON.stringify(d)}`);
    return d;
  };
  const signIn = () => ask("signin", { user: "admin", db: "admin", pwd: PW });
  await start();
  if (set) {
    await stop();
    writeFileSync(`${dir}/key`, "c2VjcmV0".repeat(8), { mode: 0o400 });
    await start("--replSet", "rs", "--keyFile", `${dir}/key`);
    await signIn();
    await ask("command", { replSetInitiate: { _id: "rs", members: [{ _id: 0, host: `localhost:${port}` }] }, $db: "admin" });
    for (let i = 0; i < 200 && !(await ask("command", { hello: 1, $db: "admin" })).isWritablePrimary; i++) await sleep(50);
  } else await signIn();
  const key = async (level = "manage", more) => (await ask("keys", { do: "new", label: "test", access: [{ db: "shop", level }], ...more })).key;
  return { url: `http://127.0.0.1:${door}`, key, end: async () => { await stop(); rmSync(dir, { recursive: true }); } };
}

/** Stands before a server, and does with each command what `next` says: "lose" the answer, answer "502", or pass it on. */
async function proxy(target) {
  const p = { next: [], commands: [], health: 0, headers: undefined };
  const server = http.createServer((q, a) => {
    const parts = [];
    q.on("data", (d) => parts.push(d)).on("end", async () => {
      const body = Buffer.concat(parts);
      const does = q.url === "/v1/command" || q.url === "/v1/batch" ? (p.commands.push(BSON.deserialize(body)), p.next.shift()) : (p.health++, undefined);
      p.headers = q.headers;
      if (does === "502") return a.writeHead(502, { "Content-Type": "text/html", "CF-Ray": "abc" }).end("<h1>Bad gateway</h1>");
      if (does === "302") return a.writeHead(302, { Location: "/login" }).end();
      const { host, connection, ...headers } = q.headers;
      const r = await fetch(target + q.url, { method: q.method, headers, ...(body.length ? { body } : {}) });
      const bytes = Buffer.from(await r.arrayBuffer());
      if (does === "lose") return q.socket.destroy();
      if (does === "half") return a.writeHead(200, { "Content-Type": "application/bson", "Content-Length": bytes.length }).write(bytes.subarray(0, 9), () => q.socket.destroy());
      a.writeHead(r.status, { "Content-Type": r.headers.get("content-type"), ...(r.headers.get("retry-after") ? { "Retry-After": r.headers.get("retry-after") } : {}) }).end(bytes);
    });
  }).listen(0, "127.0.0.1");
  await new Promise((yes) => server.once("listening", yes));
  p.url = `http://127.0.0.1:${server.address().port}`;
  p.end = () => { server.closeAllConnections(); server.close(); };
  return p;
}

let alone, set, key, setKey, c, before_, beforeSet;
before(async () => {
  [alone, set] = await Promise.all([serve(false), serve(true)]);
  [key, setKey, before_, beforeSet] = await Promise.all([alone.key(), set.key(), proxy(alone.url), proxy(set.url)]);
});
after(() => { before_.end(); beforeSet.end(); return Promise.all([alone.end(), set.end()]); });
beforeEach(async () => {
  c = connect(alone.url, key).db("shop").collection("orders");
  await c.deleteMany({});
});

test("driver.js and index.d.ts are those of packages/node", () => {
  for (const [name, text] of Object.entries(make())) assert.ok(readFileSync(at(`../${name}`), "utf8") === text, `${name} is old: run npm run build`);
});

test("write and read", async () => {
  const d = { n: 1, big: Long.fromString("9007199254740993"), at: new Date(5), b: new Uint8Array([1, 2]) };
  const { insertedId } = await c.insertOne(d);
  assert.ok(insertedId instanceof ObjectId);
  const got = await c.findOne({ _id: insertedId });
  assert.deepEqual([got.n, String(got.big), got.at, [...got.b.buffer]], [1, "9007199254740993", new Date(5), [1, 2]]);
  assert.deepEqual(await c.updateOne({ n: 1 }, { $inc: { n: 1 } }), { acknowledged: true, matchedCount: 1, modifiedCount: 1, upsertedCount: 0, upsertedId: null });
  assert.equal((await c.findOneAndUpdate({ n: 2 }, { $set: { n: 3 } }, { returnDocument: "after" })).n, 3);
  assert.equal((await c.deleteOne({ n: 3 })).deletedCount, 1);
});

test("many documents, in parts and pages", async () => {
  assert.equal((await c.insertMany(Array.from({ length: 5000 }, (_, _id) => ({ _id, g: _id % 7 })))).insertedCount, 5000);
  let n = 0;
  for await (const d of c.find({ g: { $lt: 3 } }).sort({ _id: 1 }).batchSize(100)) n += d._id >= 0;
  assert.equal(n, 2144);
  assert.equal((await c.find().toArray()).length, 5000);
  assert.deepEqual(await c.aggregate([{ $group: { _id: null, n: { $sum: 1 } } }]).toArray(), [{ _id: null, n: 5000 }]);
  assert.equal(await c.countDocuments({ g: 0 }), 715);
  const big = "x".repeat(9_000_000);
  await c.insertMany([-1, -2, -3].map((_id) => ({ _id, big }))); // 27 MB: two requests
  assert.equal(await c.countDocuments({ _id: { $lt: 0 } }), 3);
});

test("bulkWrite, indexes and errors", async () => {
  const r = await c.bulkWrite([{ insertOne: { document: { _id: 1 } } }, { updateMany: { filter: {}, update: { $set: { a: 1 } } } }, { deleteOne: { filter: { _id: 1 } } }]);
  assert.deepEqual([r.insertedCount, r.modifiedCount, r.deletedCount], [1, 1, 1]);
  assert.equal(await c.createIndex({ a: 1 }), "a_1");
  await c.insertOne({ _id: 1 });
  await assert.rejects(c.insertOne({ _id: 1 }), (e) => e instanceof MongoServerError && e.code === 11000 && e.keyValue._id === 1);
  await assert.rejects(c.insertMany([{ _id: 2 }, { _id: 1 }], { ordered: false }), (e) => e instanceof MongoBulkWriteError && e.insertedCount === 1);
  await assert.rejects(c.find({ $no: 1 }).toArray(), (e) => e instanceof MongoServerError && e.code === 2);
  assert.throws(() => c.watch(), MongoAPIError);
});

test("what a key may not do", async () => {
  const read = connect(alone.url, await alone.key("read")).db("shop").collection("orders");
  assert.equal(await read.countDocuments(), 0);
  await assert.rejects(read.insertOne({}), (e) => e instanceof MongoServerError && e.code === 13);
  await assert.rejects(connect(alone.url, key).db("other").collection("x").findOne(), (e) => e.code === 13);
  await assert.rejects(connect(alone.url, key.slice(0, -1) + "x").db("shop").collection("x").findOne(), (e) => e instanceof MongoServerError && e.code === 18);
});

test("a wrong address or key is told at once", () => {
  for (const [url, k] of [["db.example.com", "k"], ["mongodb://localhost", "k"], ["http://db.example.com", "k"], ["https://db.example.com", undefined], ["https://db.example.com", "a\nb"]]) assert.throws(() => connect(url, k), MongoAPIError, url);
  assert.equal(connect("https://db.example.com/", "k").url, "https://db.example.com");
  assert.ok(connect("http://10.0.0.1:30017", "k", { insecure: true }) instanceof Client);
});

test("a lost answer: writes are sent again when the server knows them again, and done once", async () => {
  const s = connect(beforeSet.url, setKey).db("shop").collection("lost");
  for (const how of ["lose", "half", "502"]) {
    await s.deleteMany({});
    beforeSet.next = [how];
    await s.insertOne({ _id: 1, n: 0 });
    beforeSet.next = [how, how];
    assert.equal((await s.updateOne({ _id: 1 }, { $inc: { n: 1 } })).modifiedCount, 1);
    beforeSet.next = [how];
    assert.equal((await s.findOneAndUpdate({ _id: 1 }, { $inc: { n: 1 } }, { returnDocument: "after" })).n, 2);
    beforeSet.next = [how];
    assert.equal((await s.deleteOne({ _id: 1 })).deletedCount, 1);
  }
  assert.equal(beforeSet.health, 1); // asked once for all of them
  await s.insertMany([{ _id: 1, n: 0 }, { _id: 2, n: 0 }]);
  beforeSet.next = ["lose"]; // changes many, so the server would do it again
  await assert.rejects(s.updateMany({}, { $inc: { n: 1 } }), (e) => e instanceof NetworkError && e.uncertain && /may have been done/.test(e.message));
  assert.deepEqual((await s.find().toArray()).map((d) => d.n), [1, 1]);
  beforeSet.next = ["lose", "lose", "lose"]; // more often than it tries
  await assert.rejects(s.updateOne({ _id: 1 }, { $inc: { n: 1 } }), (e) => e instanceof NetworkError && e.uncertain);
  assert.equal((await s.findOne({ _id: 1 })).n, 2);
});

test("a lost answer of a server that doesn't know writes again", async () => {
  const s = connect(before_.url, key).db("shop").collection("orders");
  before_.next = ["lose"];
  await assert.rejects(s.insertOne({ _id: 1 }), (e) => e instanceof NetworkError && e.uncertain);
  assert.equal(await s.countDocuments(), 1);
  before_.next = ["lose", "lose"];
  assert.deepEqual(await s.findOne(), { _id: 1 }); // reading again does no harm
  before_.next = ["502", "502", "502"];
  await assert.rejects(s.findOne(), (e) => e instanceof NetworkError && !e.uncertain && e.status === 502 && /cloudflared/.test(e.message) && /abc/.test(e.message));
  before_.next = ["302"];
  await assert.rejects(s.findOne(), (e) => e instanceof NetworkError && /service token/.test(e.message));
  await assert.rejects(connect("http://127.0.0.1:1", key).db("shop").collection("x").insertOne({}), NetworkError);
});

test("many at once never share a number", async () => {
  const s = connect(beforeSet.url, setKey).db("shop").collection("many");
  await s.insertOne({ _id: 1, n: 0 });
  beforeSet.next = Array.from({ length: 30 }, (_, i) => (i % 3 ? undefined : "lose"));
  beforeSet.commands = [];
  await Promise.all(Array.from({ length: 30 }, () => s.updateOne({ _id: 1 }, { $inc: { n: 1 } })));
  assert.equal((await s.findOne({ _id: 1 })).n, 30);
  const ids = new Set(beforeSet.commands.filter((d) => d.update).map((d) => `${d.lsid.id} ${d.txnNumber}`));
  assert.equal(ids.size, 30);
});

test("transactions", async () => {
  const client = connect(beforeSet.url, setKey);
  const t = client.db("shop").collection("moves");
  await t.insertMany([{ _id: "a", n: 5 }, { _id: "b", n: 0 }]);
  const move = (session) => session.withTransaction(async () => {
    await t.updateOne({ _id: "a" }, { $inc: { n: -1 } }, { session });
    await t.updateOne({ _id: "b" }, { $inc: { n: 1 } }, { session });
  });
  await client.withSession(async (session) => {
    await move(session);
    await t.insertOne({ _id: "c" }, { session }); // outside, with a number of its own
    beforeSet.next = [undefined, "lose"]; // the whole transaction runs again
    await move(session);
    beforeSet.next = [undefined, undefined, "lose"]; // the commit is sent again
    await move(session);
    await assert.rejects(session.withTransaction(async () => {
      await t.updateOne({ _id: "a" }, { $inc: { n: -1 } }, { session });
      throw Error("no");
    }), /no/);
  });
  assert.deepEqual((await t.find({ n: { $exists: true } }).sort({ _id: 1 }).toArray()).map((d) => d.n), [2, 3]);
});

test("several operations in one request", async () => {
  const client = connect(beforeSet.url, setKey);
  const s = client.db("shop").collection("batch");
  await s.insertOne({ _id: 0, n: 0 });
  const start = () => (beforeSet.commands = []);
  start();
  const [made, found, list, n] = await client.batch((c) => {
    const b = c.db("shop").collection("batch");
    return [b.insertOne({ n: 1 }), b.findOne({ _id: 0 }), b.find({}, { projection: { _id: 0 } }).sort({ n: 1 }).toArray(), b.countDocuments()];
  });
  assert.deepEqual([made.acknowledged, found, list, n, beforeSet.commands.length, beforeSet.commands[0].commands.length], [true, { _id: 0, n: 0 }, [{ n: 0 }, { n: 1 }], 2, 1, 4]);
  // up to the first that fails
  const b = await Promise.allSettled([0]).then(() => {
    let all;
    return client.batch((c) => (all = [c.db("shop").collection("batch").insertOne({ _id: 0 }), c.db("shop").collection("batch").insertOne({ _id: 5 })])).then(() => assert.fail(), (e) => Promise.allSettled(all).then((r) => [e, r[1].reason]));
  });
  assert.ok(b[0] instanceof MongoServerError && b[0].code === 11000 && b[1] instanceof MongoAPIError, b.join());
  assert.equal(await s.countDocuments({ _id: 5 }), 0);
  // a lost answer: sent again if each write is known again
  beforeSet.next = ["lose"];
  await client.batch((c) => [1, 2, 3].map((i) => c.db("shop").collection("batch").updateOne({ _id: 0 }, { $inc: { n: i } })));
  assert.equal((await s.findOne({ _id: 0 })).n, 6);
  beforeSet.next = ["lose"];
  await assert.rejects(client.batch((c) => [c.db("shop").collection("batch").updateMany({ _id: 0 }, { $inc: { n: 1 } })]), (e) => e instanceof NetworkError && e.uncertain);
  assert.equal((await s.findOne({ _id: 0 })).n, 7);
  // more than the first answer holds
  await s.insertMany(Array.from({ length: 500 }, (_, i) => ({ _id: 1000 + i })));
  const [long] = await client.batch((c) => [c.db("shop").collection("batch").find({ _id: { $gte: 1000 } }).toArray()]);
  assert.equal(long.length, 500);
  assert.deepEqual(await client.batch(() => []), []);
  await assert.rejects(client.batch(async (c) => { await c.db("shop").collection("batch").insertOne({ _id: "no" }); }), MongoAPIError);
  assert.equal(await s.countDocuments({ _id: "no" }), 0);
});

test("operations in one request are done in turn, also those of more than one command", async () => {
  const client = connect(beforeSet.url, setKey);
  const s = client.db("shop").collection("turns"), of = (c) => c.db("shop").collection("turns");
  await client.batch((c) => [
    of(c).bulkWrite([{ insertOne: { document: { _id: 1 } } }, { updateOne: { filter: { _id: 1 }, update: { $set: { by: "first" } } } }]),
    of(c).updateOne({ _id: 1 }, { $set: { by: "second" } }),
  ]);
  assert.equal((await s.findOne({ _id: 1 })).by, "second");
  // and none after one that fails
  await assert.rejects(client.batch((c) => [
    of(c).bulkWrite([{ insertOne: { document: { _id: 2 } } }, { insertOne: { document: { _id: 1 } } }, { deleteOne: { filter: { _id: 1 } } }]),
    of(c).insertOne({ _id: 3 }),
  ]));
  assert.deepEqual((await s.find().sort({ _id: 1 }).toArray()).map((d) => d._id), [1, 2]);
});

test("several operations as one transaction", async () => {
  const client = connect(beforeSet.url, setKey);
  const s = client.db("shop").collection("together");
  await s.insertMany([{ _id: "a", n: 5 }, { _id: "b", n: 0 }]);
  const move = (more = () => []) => client.batch((c) => {
    const t = c.db("shop").collection("together");
    return [t.updateOne({ _id: "a" }, { $inc: { n: -1 } }), t.updateOne({ _id: "b" }, { $inc: { n: 1 } }), ...more(t)];
  }, { transaction: true });
  beforeSet.commands = [];
  assert.equal((await move((t) => [t.find().toArray(), t.insertOne({ _id: "c" }), t.deleteOne({ _id: "c" })]))[2].length, 2);
  assert.equal(beforeSet.commands.length, 1); // five commands, one way there and back
  await assert.rejects(move((t) => [t.insertOne({ _id: "a" })]), (e) => e instanceof MongoServerError && e.code === 11000);
  await assert.rejects(move((t) => [t.bulkWrite([{ insertOne: { document: {} } }, { deleteOne: { filter: {} } }])]), MongoAPIError);
  await assert.rejects(move((t) => [t.updateOne({ _id: "a" }, { n: 100 })]), MongoAPIError); // wrong before anything is sent
  beforeSet.next = ["lose"]; // done, but nobody can tell
  await assert.rejects(move(), (e) => e instanceof NetworkError && e.uncertain);
  assert.deepEqual((await s.find().sort({ _id: 1 }).toArray()).map((d) => d.n), [3, 2]);
  await Promise.all(Array.from({ length: 12 }, () => move()));
  assert.deepEqual((await s.find().sort({ _id: 1 }).toArray()).map((d) => d.n), [-9, 14]);
  await assert.rejects(connect(alone.url, key).batch((c) => [c.db("shop").collection("x").insertOne({})], { transaction: true }), MongoServerError);
});

test("options of a batch, and signals", async () => {
  const client = connect(alone.url, key);
  let all;
  await c.insertOne({ _id: 1 });
  await assert.rejects(client.batch((b) => (all = [1, 2].map((_id) => b.db("shop").collection("orders").insertOne({ _id }))), { ordered: false }), (e) => e.code === 11000);
  assert.deepEqual((await Promise.allSettled(all)).map((r) => r.status), ["rejected", "fulfilled"]);
  assert.equal(await c.countDocuments(), 2);
  // it throws what went wrong, not that the others didn't run because of it
  const reads = [(x) => x.find({ $bad: 1 }).toArray(), (x) => x.find({ $bad: 1 }).next(), (x) => x.findOne({ $bad: 1 }), (x) => x.aggregate([{ $bad: 1 }]).toArray()];
  for (const f of reads) await assert.rejects(client.batch((b) => [f(b.db("shop").collection("orders")), b.db("shop").collection("orders").insertOne({})]), (e) => e instanceof MongoServerError && /\$bad/.test(e.message));
  assert.equal(await c.countDocuments(), 2);
  await assert.rejects(client.batch(() => [], { order: 1 }), /no option order/);
  await assert.rejects(client.batch(() => [], { ordered: false, transaction: true }), MongoAPIError);
  await assert.rejects(client.batch((b) => [b.db("shop").collection("orders").insertOne({})], { transaction: true }), /--replSet/);
  const silent = createServer().listen(0, "127.0.0.1");
  await new Promise((yes) => silent.once("listening", yes));
  const s = connect(`http://127.0.0.1:${silent.address().port}`, key).db("shop").collection("x");
  for (const f of [(o) => s.findOne({}, o), (o) => s.insertOne({}, o), (o) => s.find({}, o).toArray(), (o) => s.client.batch((b) => [b.db("a").collection("b").findOne()], o)]) {
    const start = Date.now();
    await assert.rejects(f({ signal: AbortSignal.timeout(50) }), { name: "TimeoutError" });
    assert.ok(Date.now() - start < 1000);
  }
  await assert.rejects(c.findOne({}, { signal: AbortSignal.abort(Error("enough")) }), /enough/);
  silent.close();
});

test("what is too large is refused before it is sent", async () => {
  const client = connect(before_.url, key);
  before_.commands = [];
  const x = "x".repeat(1_000_000);
  await assert.rejects(client.batch((b) => Array.from({ length: 40 }, () => b.db("shop").collection("orders").insertOne({ x }))), (e) => e instanceof MongoAPIError && /24 MB/.test(e.message));
  await assert.rejects(client.batch((b) => Array.from({ length: 101 }, () => b.db("shop").collection("orders").findOne())), /100 commands/);
  assert.equal(before_.commands.length, 0);
});

test("many slow commands at once, and more requests than the server takes", async () => {
  await c.insertMany(Array.from({ length: 40 }, (_, _id) => ({ _id })));
  const slow = () => c.aggregate([{ $match: { $expr: { $function: { body: "function() { const t = Date.now(); while (Date.now() - t < 5); return true }", args: [], lang: "js" } } } }]).toArray();
  assert.ok((await Promise.all(Array.from({ length: 80 }, slow))).every((r) => r.length === 40));
  // a signal also ends the wait for a server that is busy
  const tight = connect(alone.url, await alone.key("write", { limits: { once: 1 } })).db("shop").collection("orders");
  const long = Array.from({ length: 3 }, () => tight.aggregate([{ $limit: 1 }, { $match: { $expr: { $function: { body: "function() { const t = Date.now(); while (Date.now() - t < 1500); return true }", args: [], lang: "js" } } } }]).toArray());
  await new Promise((yes) => setTimeout(yes, 200));
  const start = Date.now();
  await assert.rejects(tight.insertOne({ _id: "never" }, { signal: AbortSignal.timeout(100) }), { name: "TimeoutError" });
  assert.ok(Date.now() - start < 1000);
  await Promise.all(long);
  assert.equal(await c.findOne({ _id: "never" }), null);
  // several clients, none of which waits for the others
  const all = await Promise.allSettled(Array.from({ length: 400 }, (_, i) => connect(alone.url, key).db("shop").collection("orders").insertOne({ _id: 1000 + i })));
  const failed = all.filter((r) => r.reason);
  assert.ok(failed.every((r) => !r.reason.uncertain), failed[0]?.reason);
  assert.equal(await c.countDocuments({ _id: { $gte: 1000 } }), 400 - failed.length);
});

test("one session for writes at once, and a commit that nobody confirms", async () => {
  const client = connect(beforeSet.url, setKey);
  const s = client.db("shop").collection("one session");
  await client.withSession(async (session) => {
    await Promise.all(Array.from({ length: 20 }, (_, _id) => s.insertOne({ _id }, { session })));
    session.startTransaction();
    await s.insertOne({ _id: "t" }, { session });
    beforeSet.next = ["lose", "lose", "lose"];
    await assert.rejects(session.commitTransaction(), (e) => e instanceof NetworkError && e.uncertain && e.hasErrorLabel("UnknownTransactionCommitResult"));
  });
  assert.equal(await s.countDocuments(), 21);
});

test("managing collections", async () => {
  const db = connect(alone.url, key).db("shop");
  const log = await db.createCollection("log", { capped: true, size: 4096, signal: new AbortController().signal });
  assert.equal(await log.isCapped(), true);
  await log.rename("log2");
  assert.ok((await db.collections()).some((c) => c.collectionName === "log2"));
  assert.equal((await db.stats()).db, "shop");
  await db.dropCollection("log2");
  const one = connect(alone.url, await alone.key("read", { access: [{ db: "shop", coll: "orders", level: "read" }] })).db("shop");
  await c.insertOne({});
  assert.deepEqual((await one.collections()).map((c) => c.collectionName), ["orders"]);
});

test("limits: it waits when the server says so, but not for long", async () => {
  const s = connect(alone.url, await alone.key("read", { limits: { minute: 3 } }), { retries: 0 }).db("shop").collection("orders");
  for (let i = 0; i < 3; i++) await s.findOne();
  await assert.rejects(s.findOne(), (e) => e instanceof MongoServerError && /3 commands a minute/.test(e.message));
});

test("headers, a fetch of one's own, and time", async () => {
  const calls = [];
  const s = connect(before_.url, key, { headers: { "CF-Access-Client-Id": "x.access" }, fetch: (url, init) => (calls.push(url), fetch(url, init)) }).db("shop").collection("orders");
  await s.findOne();
  assert.deepEqual([before_.headers["cf-access-client-id"], calls], ["x.access", [`${before_.url}/v1/command`]]);
  const silent = createServer().listen(0, "127.0.0.1");
  await new Promise((yes) => silent.once("listening", yes));
  await assert.rejects(connect(`http://127.0.0.1:${silent.address().port}`, key, { timeoutMS: 100 }).db("shop").collection("x").findOne(), (e) => e instanceof NetworkError && /too long/.test(e.message));
  silent.close();
});
