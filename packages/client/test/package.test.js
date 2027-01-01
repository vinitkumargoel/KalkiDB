// node --test packages/client/test/
// Checks the package against servers of its own: KALKIDB_BINARY, or target/release/kalkidb. A relay in between loses connections and holds
// up answers.
"use strict";
const { after, before, beforeEach, test } = require("node:test");
const assert = require("node:assert/strict");
const { spawn, execFileSync } = require("node:child_process");
const { mkdtempSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const net = require("node:net");
const { setTimeout: sleep } = require("node:timers/promises");
const path = require("node:path");
const { make } = require("../build.js");
const { read } = require("../address.js");
const { MongoClient, MongoAPIError, MongoBulkWriteError, MongoNetworkError, MongoServerError, MongoServerSelectionError, MongoWaitQueueTimeoutError, BSON, Binary, Long } = require("..");

const binary = process.env.KALKIDB_BINARY ?? path.join(__dirname, "../../../target/release/kalkidb");
const PW = "p@ss: wörd/%";
const freePort = () => new Promise((yes) => { const s = net.createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => yes(port)); }); });
const until = async (what, ms = 10_000) => {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(20)) if (await what()) return;
  assert.fail(`waited in vain for ${what}`);
};

/** A server in a directory of its own. */
async function serve(...args) {
  const dir = mkdtempSync("/tmp/kalkidb-client-");
  const s = { dir, args, port: await freePort() };
  s.start = async (env = {}) => {
    s.process = spawn(binary, ["--dbpath", `${dir}/db`, "--port", s.port, "--dashboard", "off", ...args], { env: { ...process.env, ...env }, stdio: ["ignore", "ignore", "pipe"] });
    let log = "";
    s.process.stderr.on("data", (d) => (log += d));
    await until(() => log.includes("ready in") || s.process.exitCode !== null);
    assert.match(log, /ready in/);
  };
  s.stop = (signal = "SIGTERM") => new Promise((yes) => {
    if (s.process.exitCode !== null || s.process.signalCode !== null) return yes();
    s.process.once("exit", yes);
    s.process.kill(signal);
  });
  s.end = async () => { await s.stop("SIGKILL"); rmSync(dir, { recursive: true }); };
  s.url = `mongodb://127.0.0.1:${s.port}`;
  return s;
}
/** Stands before a server. `sees(command, socket)` is told of each command; if it gives back "lose", the connection breaks once the server has
 * answered it, and with "cut" before the server gets it. */
async function relay(port) {
  const r = { commands: [], connections: 0, sees: undefined, deaf: false };
  const sockets = new Set();
  const server = net.createServer((from) => {
    r.connections++;
    const to = net.connect(port, "127.0.0.1");
    let lose = false, had = Buffer.alloc(0);
    for (const s of [from, to]) {
      sockets.add(s);
      s.on("error", () => {});
      s.on("close", () => { from.destroy(); to.destroy(); sockets.delete(s); });
    }
    from.on("data", (d) => {
      if (r.deaf) return;
      had = Buffer.concat([had, d]);
      while (had.length >= 4 && had.length >= had.readInt32LE(0)) {
        const m = had.subarray(0, had.readInt32LE(0));
        had = had.subarray(m.length);
        const c = BSON.deserialize(m.subarray(21, 21 + m.readInt32LE(21)));
        r.commands.push(c);
        const does = r.sees?.(c, from);
        if (does === "cut") return from.destroy();
        if (does === "lose") lose = true;
        to.write(m);
      }
    });
    to.on("data", (d) => (lose ? from.destroy() : r.deaf || from.write(d)));
  }).listen(0, "127.0.0.1");
  await new Promise((yes) => server.once("listening", yes));
  r.url = `mongodb://127.0.0.1:${server.address().port}`;
  r.cut = () => sockets.forEach((s) => s.destroy());
  r.end = () => { r.cut(); server.close(); };
  return r;
}

let alone, set, client, c;
before(async () => {
  alone = await serve();
  set = await serve("--replSet", "rs");
  await Promise.all([alone.start(), set.start()]);
  const direct = await MongoClient.connect(`${set.url}/?directConnection=true`);
  await direct.db("admin").command({ replSetInitiate: { _id: "rs", members: [{ _id: 0, host: `127.0.0.1:${set.port}` }] } });
  await until(async () => (await direct.db("admin").command({ hello: 1 })).isWritablePrimary);
  await direct.close();
  client = await MongoClient.connect(alone.url);
});
after(async () => {
  await client?.close();
  await Promise.all([alone?.end(), set?.end()]);
});
beforeEach(async () => {
  c = client.db("shore").collection("birds");
  await client.db("shore").dropDatabase();
});
const open = async (t, url, options) => {
  const x = await MongoClient.connect(url, options);
  t.after(() => x.close());
  return x;
};
const between = async (t, s) => {
  const r = await relay(s.port);
  t.after(() => r.end());
  return r;
};

test("driver.js and the types are those of packages/node", () => {
  for (const [name, text] of Object.entries(make())) assert.equal(readFileSync(path.join(__dirname, "..", name), "utf8"), text, `run: node build.js`);
});

test("addresses", () => {
  const s = read("mongodb://ada:p%40ss%3A@db1,[::1]:27018,DB1:27017/shop?replicaSet=rs&TLS=true&w=majority&journal=true&compressors=zlib");
  assert.deepEqual([s.hosts, s.user, s.password, s.db, s.authSource, s.replicaSet, s.writeConcern], [["db1:27017", "[::1]:27018"], "ada", "p@ss:", "shop", "shop", "rs", { w: "majority", j: true }]);
  assert.ok(s.secure);
  assert.equal(read("mongodb://h/shop?authSource=admin").authSource, "admin");
  assert.equal(read("mongodb://h", { auth: { username: "a", password: "b" } }).user, "a");
  assert.equal(read("mongodb://h?maxPoolSize=5", { maxPoolSize: 7 }).maxPoolSize, 7);
  for (const bad of ["http://h", "mongodb://", "mongodb+srv://h", "mongodb://h:0", "mongodb://h:99999", "mongodb://a%zz:b@h", "mongodb://ada@h", "mongodb://h/?readPreference=secondary", "mongodb://h/?tls=perhaps", "mongodb://h/?frobnicate=1", "mongodb://h/?authMechanism=GSSAPI", "mongodb://h/?maxPoolSize=0", "mongodb://a,b/?directConnection=true", "mongodb://h/?tls=false&tlsInsecure=true"]) {
    assert.throws(() => new MongoClient(bad), MongoAPIError, bad);
  }
  assert.throws(() => new MongoClient("mongodb://h", { serverApi: "1" }), /doesn't know the option serverApi/);
});

test("what the methods give back", async () => {
  const d = { a: 1 };
  assert.equal((await c.insertOne(d)).insertedId, d._id);
  assert.deepEqual(await c.findOne({ a: 1 }), d);
  assert.equal((await c.insertMany([{ _id: 1, n: Long.fromNumber(5) }, { _id: 2, b: new Binary(Buffer.from("xy")) }])).insertedCount, 2);
  assert.equal((await c.updateOne({ _id: 1 }, { $set: { x: 1 } })).modifiedCount, 1);
  assert.equal((await c.findOneAndUpdate({ _id: 1 }, { $inc: { x: 1 } }, { returnDocument: "after" })).x, 2);
  assert.equal((await c.deleteOne({ _id: 2 })).deletedCount, 1);
  assert.deepEqual(await c.aggregate([{ $group: { _id: null, n: { $sum: 1 } } }]).toArray(), [{ _id: null, n: 2 }]);
  assert.equal(await c.countDocuments(), 2);
  await c.createIndex({ x: 1 });
  assert.equal((await c.listIndexes().toArray()).length, 2);
  await assert.rejects(c.insertOne({ _id: 1 }), (e) => e instanceof MongoServerError && e.code === 11000);
  await assert.rejects(c.insertMany([{ _id: 7 }, { _id: 1 }]), MongoBulkWriteError);
  await assert.rejects(client.db("shore").command({ aggregate: "birds" }), MongoServerError);
  assert.equal(new MongoClient("mongodb://h/shop").db().databaseName, "shop");
});

test("a filter with an object that says itself what is sent, such as a document of Mongoose", async (t) => {
  const x = (await open(t, alone.url)).db("shore").collection("own");
  await x.insertOne({ _id: 1, sub: { n: 1 } });
  const sub = { toBSON: () => ({ n: 1 }) };
  sub.self = sub;
  assert.equal((await x.findOne({ sub }))._id, 1);
  assert.equal((await x.findOne({ $or: [{ sub }, { _id: 2 }] }))._id, 1);
});

test("large documents and long results", async () => {
  const big = "ö".repeat(7_500_000);
  await c.insertMany([1, 2, 3, 4, 5].map((_id) => ({ _id, big })));
  let n = 0;
  for await (const d of c.find()) n += d.big === big;
  assert.equal(n, 5);
  await c.deleteMany({});
  await c.insertMany(Array.from({ length: 120_000 }, (_, _id) => ({ _id })));
  const all = await c.find().sort({ _id: 1 }).toArray();
  assert.ok(all.length === 120_000 && all.every((d, i) => d._id === i));
});

test("many at a time get each their own answer", async () => {
  await c.insertMany(Array.from({ length: 2000 }, (_, _id) => ({ _id, text: "x".repeat(_id % 700) })));
  await Promise.all(Array.from({ length: 200 }, async (_, w) => {
    for (let i = 0; i < 50; i++) {
      const id = (w * 37 + i * 101) % 2000;
      const [one, , failed] = await Promise.all([c.findOne({ _id: id }), c.insertOne({ _id: `${w} ${i}` }), c.insertOne({ _id: id }).catch((e) => e.keyValue._id)]);
      assert.ok(one._id === id && one.text.length === id % 700 && failed === id);
    }
  }));
  assert.equal(await c.countDocuments(), 12_000);
});

test("quick commands share few connections and writes", async (t) => {
  const r = await between(t, alone);
  const x = (await open(t, r.url)).db("shore").collection("birds");
  await c.insertOne({ _id: 1 });
  for (let i = 0; i < 10; i++) await x.findOne({ _id: 1 });
  const was = r.connections;
  await Promise.all(Array.from({ length: 5000 }, () => x.findOne({ _id: 1 })));
  assert.ok(r.connections - was <= 2, `${was} connections, then ${r.connections}`);
});

test("a slow query holds up nobody", async (t) => {
  await c.insertMany(Array.from({ length: 3000 }, (_, _id) => ({ _id })));
  const x = (await open(t, alone.url)).db("shore").collection("birds");
  for (let i = 0; i < 10; i++) await x.findOne({ _id: 1 });
  const slow = () => x.find({ $where: "for (var i = 0; i < 2000; i++); return false" }).toArray();
  const began = performance.now();
  await slow();
  const once = performance.now() - began;
  assert.ok(once > 30, `not slow enough to say anything: ${once} ms`);
  let running = true;
  const all = Promise.all([slow(), slow(), slow()]).then(() => (running = false));
  let most = 0, n = 0;
  while (running) {
    const t = performance.now();
    await x.findOne({ _id: 1 });
    most = Math.max(most, performance.now() - t);
    n++;
  }
  await all;
  assert.ok(n > 20 && most < once * 0.8, `${n} reads beside queries of ${once} ms, the slowest took ${most} ms`);
});

test("a write that waits for a transaction doesn't hold up that transaction", async (t) => {
  const x = await open(t, set.url, { sharedConnections: 1 });
  const b = x.db("shore").collection("waits");
  await b.deleteMany({});
  await b.insertOne({ _id: 1, n: 0 });
  await x.withSession(async (s) => {
    s.startTransaction();
    await b.updateOne({ _id: 1 }, { $inc: { n: 1 } }, { session: s });
    const others = Array.from({ length: 150 }, () => b.updateOne({ _id: 1 }, { $inc: { n: 1 } }, { writeConcern: { w: 1 } })); // more than there are connections
    await sleep(100);
    await b.updateOne({ _id: 1 }, { $inc: { n: 1 } }, { session: s });
    await s.commitTransaction();
    await Promise.all(others);
  });
  assert.equal((await b.findOne({ _id: 1 })).n, 152);
});

test("transactions", async (t) => {
  const x = await open(t, set.url);
  const b = x.db("shore").collection("accounts");
  await b.deleteMany({});
  await b.insertMany([{ _id: "a", n: 1000 }, { _id: "b", n: 0 }]);
  await Promise.all(Array.from({ length: 20 }, () => x.withSession((s) => s.withTransaction(async () => {
    await b.updateOne({ _id: "a" }, { $inc: { n: -1 } }, { session: s });
    await b.updateOne({ _id: "b" }, { $inc: { n: 1 } }, { session: s });
  }))));
  assert.deepEqual((await b.find().sort({ _id: 1 }).toArray()).map((d) => d.n), [980, 20]);
  await assert.rejects(x.withSession((s) => s.withTransaction(async () => {
    await b.deleteMany({}, { session: s });
    throw new RangeError("no");
  })), RangeError);
  assert.equal(await b.countDocuments(), 2);
});

test("sessions that have ended leave their names to later ones", async (t) => {
  const x = await open(t, set.url), b = x.db("shore").collection("names"), names = new Set();
  await b.deleteMany({});
  for (let i = 0; i < 30; i++) {
    await x.withSession(async (s) => {
      names.add(s.id.id.toString());
      const add = () => b.insertOne({ i }, { session: s });
      if (i % 3) return s.withTransaction(add);
      s.startTransaction();
      await add();
      await s.abortTransaction();
    });
  }
  assert.equal(names.size, 1);
  assert.equal(await b.countDocuments(), 20);
  const two = [x.startSession(), x.startSession()];
  assert.notEqual(two[0].id.id.toString(), two[1].id.id.toString());
  // one whose commit got no answer may still be at it
  const run = x.run, name = two[0].id.id.toString();
  two[0].startTransaction();
  await b.insertOne({ i: 99 }, { session: two[0] });
  x.run = () => Promise.reject(new Error("lost"));
  await assert.rejects(two[0].commitTransaction());
  x.run = run;
  await Promise.all(two.map((s) => s.endSession()));
  assert.ok(Array.from({ length: 3 }, () => x.startSession().id.id.toString()).every((n) => n !== name));
});

test("a commit says so when it was not confirmed, and is asked for again", async (t) => {
  const x = await open(t, set.url), b = x.db("shore").collection("commits"), run = x.run;
  await b.deleteMany({});
  let answers = [], sent = [];
  x.run = async function (db, c, ...more) {
    if (!c.commitTransaction) return run.call(this, db, c, ...more);
    sent.push(c);
    const a = answers.shift();
    if (a instanceof Error) throw a;
    return { ...(await run.call(this, db, c, ...more)), ...a };
  };
  const late = { writeConcernError: { code: 64, errmsg: "waiting for replication timed out" } };
  const unknown = Object.assign(new MongoServerError({ code: 91, errmsg: "shutting down", errorLabels: ["UnknownTransactionCommitResult"] }));
  await x.withSession(async (s) => {
    answers = [late];
    s.startTransaction({ writeConcern: { w: 1, wtimeoutMS: 1000 } });
    await b.insertOne({ _id: 1 }, { session: s });
    await assert.rejects(s.commitTransaction(), (e) => e.code === 64 && e.hasErrorLabel("UnknownTransactionCommitResult"));
    assert.deepEqual(sent.at(-1).writeConcern, { w: 1, wtimeout: 1000 });
    await s.commitTransaction();
    assert.equal(sent.at(-1).writeConcern.w, "majority");
    for (const a of [[late], [unknown, unknown]]) {
      answers = [...a];
      let runs = 0;
      await s.withTransaction(async () => { runs++; await b.updateOne({ _id: 2 }, { $inc: { n: 1 } }, { session: s, upsert: true }) });
      assert.deepEqual([runs, answers.length], [1, 0]);
    }
    sent = [];
    s.startTransaction();
    await s.commitTransaction();
    await s.commitTransaction(); // nothing was in it, and nothing is sent
    assert.equal(sent.length, 0);
  });
  assert.deepEqual(await b.find().sort({ _id: 1 }).toArray(), [{ _id: 1 }, { _id: 2, n: 2 }]);
});

test("a change that is not one statement says so too when it was not confirmed", async (t) => {
  const x = await open(t, set.url), db = x.db("shore"), b = db.collection("unsure"), run = x.run;
  const late = { writeConcernError: { code: 64, errmsg: "waiting for replication timed out" } };
  await b.deleteMany({});
  await b.insertOne({ _id: 1 });
  x.run = async function (...a) { return { ...(await run.apply(this, a)), ...late } };
  const all = {
    insert: () => b.insertOne({ _id: 2 }), many: () => b.bulkWrite([{ insertOne: { document: { _id: 3 } } }]), update: () => b.updateOne({}, { $set: { a: 1 } }), delete: () => b.deleteOne({ _id: 3 }),
    findOneAndUpdate: () => b.findOneAndUpdate({}, { $set: { a: 2 } }), findOneAndReplace: () => b.findOneAndReplace({}, { a: 2 }), findOneAndDelete: () => b.findOneAndDelete({ _id: 9 }),
    createIndex: () => b.createIndex({ a: 1 }), dropIndex: () => b.dropIndex("a_1"), out: () => b.aggregate([{ $out: "unsure2" }]).toArray(), create: () => db.createCollection("unsure3"),
    rename: () => db.collection("unsure3").rename("unsure4"), drop: () => db.dropCollection("unsure4"), dropDatabase: () => x.db("unsure").dropDatabase(),
  };
  for (const [what, f] of Object.entries(all)) await assert.rejects(f(), (e) => e.code === 64, what);
});

test("a lost answer: reads are sent again, writes to a single server are not", async (t) => {
  const r = await between(t, alone);
  const x = (await open(t, r.url)).db("shore").collection("birds");
  await x.insertOne({ _id: 1, n: 0 });
  let once = true;
  r.sees = (m) => m.find && once && ((once = false), "lose");
  assert.equal((await x.findOne({ _id: 1 }))._id, 1);
  assert.equal(once, false);
  once = true;
  r.sees = (m) => m.update && once && ((once = false), "lose");
  await assert.rejects(x.updateOne({ _id: 1 }, { $inc: { n: 1 } }), (e) => e instanceof MongoNetworkError && e.uncertain && /may have been done/.test(e.message));
  assert.equal((await c.findOne({ _id: 1 })).n, 1);
  r.sees = (m) => m.find && "cut";
  await assert.rejects(x.findOne({ _id: 1 }), (e) => e instanceof MongoNetworkError && !e.uncertain);
  r.sees = undefined;
  assert.equal((await x.findOne({ _id: 1 })).n, 1);
});

test("a replica set does a write once whose answer was lost", async (t) => {
  const r = await between(t, set);
  const x = (await open(t, `${r.url}/?directConnection=true`)).db("shore").collection("once");
  await x.deleteMany({});
  await x.insertOne({ _id: 1, n: 0 });
  let k = 0;
  const seen = new Set();
  r.sees = (m) => {
    if (!m.txnNumber) return;
    const id = `${m.lsid.id} ${m.txnNumber}`;
    if (!seen.has(id) && seen.add(id).size % 5 === 0 && ++k) return "lose";
  };
  await Promise.all(Array.from({ length: 100 }, () => x.updateOne({ _id: 1 }, { $inc: { n: 1 } })));
  await Promise.all(Array.from({ length: 50 }, (_, i) => x.insertOne({ _id: 100 + i })));
  assert.equal(k, 30);
  r.sees = undefined;
  assert.equal((await x.findOne({ _id: 1 })).n, 100);
  assert.equal(await x.countDocuments(), 51);
});

test("the server goes and comes back", async (t) => {
  const s = await serve();
  t.after(() => s.end());
  await s.start();
  const x = await open(t, s.url);
  const b = x.db("shore").collection("birds");
  let stop = false;
  const sure = new Set();
  const work = Array.from({ length: 30 }, async (_, w) => {
    for (let i = 0; !stop; i++) {
      try {
        await b.insertOne({ _id: `${w} ${i}` });
        sure.add(`${w} ${i}`);
        assert.equal((await b.findOne({ _id: `${w} ${i}` }))._id, `${w} ${i}`);
      } catch (e) {
        if (!(e instanceof MongoNetworkError)) throw e;
      }
      if (i % 50 === 0) await sleep(1);
    }
  });
  for (let k = 0; k < 3; k++) {
    await sleep(200);
    const n = sure.size;
    await s.stop("SIGKILL");
    await sleep(100);
    await s.start();
    await until(() => sure.size > n + 100);
  }
  stop = true;
  await Promise.all(work);
  const there = new Set((await b.find().toArray()).map((d) => d._id));
  assert.deepEqual([...sure].filter((id) => !there.has(id)), []);
});

test("no server", async () => {
  const port = await freePort();
  const began = Date.now();
  await assert.rejects(MongoClient.connect(`mongodb://127.0.0.1:${port}`, { serverSelectionTimeoutMS: 300 }), (e) => e instanceof MongoServerSelectionError && /ECONNREFUSED/.test(e.message));
  assert.ok(Date.now() - began < 2000);
  const x = new MongoClient(`mongodb://127.0.0.1:${port}`, { serverSelectionTimeoutMS: 100 });
  await assert.rejects(x.db("a").collection("b").insertOne({}), (e) => e instanceof MongoServerSelectionError && !e.uncertain);
  await assert.rejects(MongoClient.connect(`${alone.url}/?replicaSet=rs`, { serverSelectionTimeoutMS: 200 }), /not in a replica set/);
});

test("addresses that can't be read are told of without the password", () => {
  for (const url of ["mongodb://ada:S3cr3t/pw@db1:27017/", "mongodb://ada:S3cr3t?pw@db1:27017/", "mongodb://ada:1234/S3cr3t@db1:27017/", "mongodb://ada:1234/S3cr3t=pw@db1:27017/", "mongodb://ada:1234?S3cr3t=pw@db1:27017/", "mongodb://ada:1234/S3cr3t?pw=x@db1:27017/"]) {
    assert.throws(() => new MongoClient(url), (e) => e instanceof MongoAPIError && !/S3cr3t|1234|pw/.test(e.message), url);
  }
});

/** Somebody who says what `says` gives for each command. */
const fake = async (t, says, port = 0) => {
  const seen = [], sockets = new Set();
  const server = net.createServer((c) => {
    let had = Buffer.alloc(0);
    sockets.add(c);
    c.on("error", () => {}).on("close", () => sockets.delete(c));
    c.on("data", (d) => {
      had = Buffer.concat([had, d]);
      while (had.length >= 4 && had.length >= had.readInt32LE(0)) {
        const m = had.subarray(0, had.readInt32LE(0));
        had = had.subarray(m.length);
        const command = BSON.deserialize(m.subarray(21, 21 + m.readInt32LE(21)));
        seen.push(Object.keys(command)[0]);
        const body = Buffer.from(BSON.serialize({ ok: 1, ...says(command) })), head = Buffer.alloc(21);
        [head.length + body.length, 0, m.readInt32LE(4), 2013].forEach((n, i) => head.writeInt32LE(n, 4 * i));
        c.write(Buffer.concat([head, body]));
      }
    });
  }).listen(port, "127.0.0.1");
  await new Promise((yes) => server.once("listening", yes));
  t.after(() => { sockets.forEach((c) => c.destroy()); server.close(); });
  return { seen, url: `mongodb://127.0.0.1:${server.address().port}` };
};
const HELLO = { isWritablePrimary: true, helloOk: true, maxWireVersion: 25, minWireVersion: 0, maxBsonObjectSize: 16e6, maxMessageSizeBytes: 48e6, maxWriteBatchSize: 1e5, logicalSessionTimeoutMinutes: 30 };

test("a server that can't show who it is gets no commands", async (t) => {
  const s = await fake(t, () => ({ ...HELLO, arbiterOnly: true, n: 1 }));
  const x = new MongoClient(s.url.replace("//", "//ada:pw@"), { serverSelectionTimeoutMS: 500 });
  t.after(() => x.close());
  await assert.rejects(x.db("shop").collection("c").insertOne({ card: 1 }));
  assert.ok(!s.seen.includes("insert"), s.seen.join());
});

test("a server that names members which can't be read", { timeout: 10_000 }, async (t) => {
  const s = await fake(t, () => ({ ...HELLO, setName: "rs", hosts: ["::1:27017"], primary: "::1:27017", n: 1 }));
  const x = await open(t, s.url, { replicaSet: "rs", serverSelectionTimeoutMS: 1000 });
  assert.ok((await x.db("shop").collection("c").insertOne({})).acknowledged);
});

test("what was cancelled while there was no server is not sent later", async (t) => {
  const port = await freePort();
  const x = new MongoClient(`mongodb://127.0.0.1:${port}/`, { serverSelectionTimeoutMS: 5000 });
  t.after(() => x.close());
  const stop = new AbortController();
  const waits = assert.rejects(x.db("shop").command({ dropDatabase: 1 }, { signal: stop.signal }), RangeError);
  await sleep(100);
  stop.abort(new RangeError("enough"));
  await waits;
  const s = await fake(t, () => HELLO, port);
  await x.db("shop").command({ ping: 1 });
  assert.ok(!s.seen.includes("dropDatabase"), s.seen.join());
});

test("a cursor that is given up is closed at the server, too", async () => {
  const count = async () => Number((await client.db("admin").command({ serverStatus: 1 })).metrics.cursor.open.total);
  await c.insertMany(Array.from({ length: 400 }, (_, i) => ({ i })));
  const before = await count();
  for (let k = 0; k < 10; k++) {
    const stop = new AbortController();
    await assert.rejects(async () => { for await (const _ of c.find({}, { batchSize: 5, signal: stop.signal })) stop.abort(new RangeError("enough")); }, RangeError);
  }
  await until(async () => (await count()) <= before);
});

test("a server without room for one more connection goes on with those that are there", async (t) => {
  const s = await serve("--maxConns", "5");
  t.after(() => s.end());
  await s.start();
  const x = await open(t, s.url, { heartbeatFrequencyMS: 200, serverSelectionTimeoutMS: 3000 });
  const b = x.db("shore").collection("birds");
  await b.insertMany(Array.from({ length: 4 }, (_, i) => ({ i })));
  const all = await Promise.allSettled(Array.from({ length: 10 }, () => b.find({ $where: "sleep(500) || true" }).toArray()));
  assert.ok(all.filter((r) => r.status === "fulfilled").length >= 1);
  assert.deepEqual(all.filter((r) => /lost/.test(r.reason?.message)).map((r) => r.reason.message), []);
});

test("a server that no longer answers is noticed", async (t) => {
  const r = await between(t, alone);
  const x = (await open(t, r.url, { heartbeatFrequencyMS: 200, connectTimeoutMS: 300, serverSelectionTimeoutMS: 500 })).db("shore").collection("birds");
  await x.insertOne({ _id: 1 });
  r.deaf = true;
  await assert.rejects(x.insertOne({ _id: 2 }), (e) => e instanceof MongoNetworkError && e.uncertain);
  r.deaf = false;
  assert.equal((await x.findOne({ _id: 1 }))._id, 1);
});

test("another member becomes the primary", async (t) => {
  const members = await Promise.all([serve("--replSet", "three"), serve("--replSet", "three"), serve("--replSet", "three")]);
  t.after(() => Promise.all(members.map((m) => m.end())));
  await Promise.all(members.map((m) => m.start()));
  const first = await MongoClient.connect(`${members[0].url}/?directConnection=true`);
  await first.db("admin").command({ replSetInitiate: { _id: "three", settings: { heartbeatIntervalMillis: 300, electionTimeoutMillis: 1000 }, members: members.map((m, _id) => ({ _id, host: `127.0.0.1:${m.port}` })) } });
  await first.close();
  // by the address of one that may not be the primary
  const x = await open(t, `${members[2].url}/?replicaSet=three`);
  const b = x.db("shore").collection("moves");
  await b.insertOne({ _id: -1 });
  const seen = [];
  const stream = b.watch();
  await stream.tryNext();
  const reading = (async () => { for await (const e of stream) if (seen.push(e.documentKey._id) === 60) break; })();
  for (let i = 0; i < 30; i++) await b.insertOne({ _id: i });
  const { primary } = await x.db("admin").command({ hello: 1 });
  await members.find((m) => primary.endsWith(`:${m.port}`)).stop("SIGKILL");
  for (let i = 30; i < 60; i++) await b.insertOne({ _id: i }); // no error: sent again, and done once
  await reading;
  assert.deepEqual(seen, Array.from({ length: 60 }, (_, i) => i));
  assert.equal(await b.countDocuments(), 61);
});

test("signing in, and encryption", async (t) => {
  const s = await serve("--auth", "--tlsMode", "requireTLS", "--tlsAllowConnectionsWithoutCertificates", "--tlsCertificateKeyFile", "", "--tlsCAFile", "");
  t.after(() => s.end());
  execFileSync("openssl", ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost", "-keyout", `${s.dir}/key`, "-out", `${s.dir}/cert`], { stdio: "ignore" });
  writeFileSync(`${s.dir}/pem`, readFileSync(`${s.dir}/key`, "utf8") + readFileSync(`${s.dir}/cert`, "utf8"));
  [s.args[5], s.args[7]] = [`${s.dir}/pem`, `${s.dir}/cert`];
  await s.start({ KALKIDB_ROOT_USERNAME: "a,d=a", KALKIDB_ROOT_PASSWORD: PW });
  const url = `mongodb://localhost:${s.port}/shop?authSource=admin&tlsCAFile=${s.dir}/cert`;
  const auth = { username: "a,d=a", password: PW };
  const x = await open(t, url, { auth });
  await x.db().collection("orders").insertOne({ _id: 1 });
  assert.equal(x.db().databaseName, "shop");
  await x.db("admin").command({ createUser: "old", pwd: PW, roles: ["readAnyDatabase"], mechanisms: ["SCRAM-SHA-1"] });
  const encoded = encodeURIComponent(PW);
  const old = await open(t, url.replace("//", `//old:${encoded}@`));
  assert.equal(await old.db().collection("orders").countDocuments(), 1);
  await Promise.all(Array.from({ length: 200 }, () => old.db().collection("orders").findOne({ _id: 1 })));
  await assert.rejects(old.db().collection("orders").insertOne({}), (e) => e instanceof MongoServerError && e.code === 13);
  const began = Date.now();
  await assert.rejects(MongoClient.connect(url, { auth: { ...auth, password: "wrong" } }), (e) => e instanceof MongoServerError && e.code === 18);
  assert.ok(Date.now() - began < 5000, "a wrong password is not tried again and again");
  await assert.rejects(MongoClient.connect(`mongodb://127.0.0.1:${s.port}/?tls=true`, { auth, serverSelectionTimeoutMS: 300 }), MongoServerSelectionError); // nobody vouches for it
});

test("limits, signals and closing", async (t) => {
  const x = await open(t, alone.url, { maxPoolSize: 2, waitQueueTimeoutMS: 50 });
  const sleepy = () => x.db("shore").collection("birds").aggregate([{ $match: { $expr: { $function: { body: "function () { sleep(400); return true }", args: [], lang: "js" } } } }, { $out: "elsewhere" }]).toArray();
  await c.insertOne({ _id: 1 });
  const three = await Promise.allSettled([sleepy(), sleepy(), sleepy()]);
  assert.equal(three.filter((r) => r.reason instanceof MongoWaitQueueTimeoutError).length, 1);

  const stop = new AbortController();
  const waits = assert.rejects(c.find({ $where: "sleep(300) || true" }, { signal: stop.signal }).toArray(), RangeError);
  setTimeout(() => stop.abort(new RangeError("enough")), 20);
  await waits;
  assert.equal((await c.findOne({ _id: 1 }))._id, 1);

  const y = await MongoClient.connect(alone.url);
  const ends = assert.rejects(y.db("shore").collection("birds").find({ $where: "sleep(300) || true" }).toArray(), /closed/);
  await sleep(50);
  await y.close();
  await ends;
  await assert.rejects(y.db("shore").collection("birds").findOne(), MongoAPIError);
  await y.connect();
  assert.equal(await y.db("shore").collection("birds").countDocuments(), 1);
  await y.close();
});

test("a program ends once it has closed its client", () => {
  const program = `const { MongoClient } = require(${JSON.stringify(path.join(__dirname, ".."))}); (async () => { const c = await MongoClient.connect(${JSON.stringify(alone.url)}); await Promise.all(Array.from({ length: 50 }, (_, i) => c.db("shore").collection("x").insertOne({ i }))); await c.close(); })();`;
  execFileSync(process.execPath, ["-e", program], { timeout: 10_000 });
});
