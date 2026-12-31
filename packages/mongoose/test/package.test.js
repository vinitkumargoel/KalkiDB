// node --test packages/mongoose/test/
// Checks that nobody notices the package but by the clock: for Mongoose 9 and 8, the same operations through MongoDB's driver and the fast way
// have to give the same answers, errors and documents. Servers of its own: KALKIDB_BINARY, or target/release/kalkidb.
// ../suite.js runs Mongoose's own tests with it.
"use strict";
const { after, before, test } = require("node:test");
const assert = require("node:assert/strict");
const { spawn, execFileSync } = require("node:child_process");
const { mkdtempSync, rmSync } = require("node:fs");
const net = require("node:net");
const { setTimeout: sleep } = require("node:timers/promises");
const path = require("node:path");
const { speedUp, status } = require("../fast.js");

const binary = process.env.KALKIDB_BINARY ?? path.join(__dirname, "../../../target/release/kalkidb");
const freePort = () => new Promise((yes) => { const s = net.createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => yes(port)); }); });
const until = async (what, ms = 15_000) => {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(20)) if (await what()) return;
  assert.fail(`waited in vain for ${what}`);
};
/** A server in a directory of its own. */
async function serve(...args) {
  const dir = mkdtempSync("/tmp/kalkidb-mongoose-");
  const s = { dir, port: await freePort() };
  s.start = async () => {
    s.process = spawn(binary, ["--dbpath", `${dir}/db`, "--port", s.port, "--dashboard", "off", ...args.map((a) => a.replace("DIR", dir))], { stdio: ["ignore", "ignore", "pipe"] });
    let log = "";
    s.process.stderr.on("data", (d) => (log += d));
    await until(() => log.includes("ready in") || s.process.exitCode !== null);
    assert.match(log, /ready in/);
  };
  s.stop = (signal = "SIGKILL") => new Promise((yes) => {
    if (!s.process || s.process.exitCode !== null || s.process.signalCode !== null) return yes();
    s.process.once("exit", yes);
    s.process.kill(signal);
  });
  s.end = async () => { await s.stop(); rmSync(dir, { recursive: true }); };
  s.url = `mongodb://127.0.0.1:${s.port}`;
  return s;
}
/** Stands before a server. The connection on which `loses` finds its text breaks once the server has the command. */
async function relay(port) {
  const r = { loses: undefined, lost: 0 };
  const sockets = new Set();
  const server = net.createServer((from) => {
    const to = net.connect(port, "127.0.0.1");
    let lose = false;
    for (const s of [from, to]) {
      sockets.add(s);
      s.on("error", () => {});
      s.on("close", () => { from.destroy(); to.destroy(); sockets.delete(s); });
    }
    from.on("data", (d) => {
      if (r.loses && d.includes(r.loses)) {
        lose = true;
        r.loses = undefined;
        r.lost++;
      }
      to.write(d);
    });
    to.on("data", (d) => { if (lose) from.destroy(); else from.write(d); });
  });
  await new Promise((yes) => server.listen(0, "127.0.0.1", yes));
  r.url = `mongodb://127.0.0.1:${server.address().port}`;
  r.end = () => { server.close(); for (const s of sockets) s.destroy(); };
  return r;
}

let set;
before(async () => {
  set = await serve("--replSet", "rs");
  await set.start();
  const { MongoClient } = require("@kalkidb/client");
  const x = await MongoClient.connect(`${set.url}/?directConnection=true`);
  await x.db("admin").command({ replSetInitiate: { _id: "rs", members: [{ _id: 0, host: `127.0.0.1:${set.port}` }] } });
  await x.close();
});
after(() => set.end());

const open = async (t, m, url, options) => {
  const c = await m.createConnection(url, options).asPromise();
  t.after(() => c.close());
  return c;
};
const isReady = (c) => until(() => status(c).ready || (status(c).why ? assert.fail(status(c).why) : false));

for (const [version, name] of [["9", "mongoose"], ["8", "mongoose8"]]) {
  const m = require(name);
  speedUp(m);
  speedUp(m); // twice is once
  const { Schema, mongo } = m;
  const { ObjectId } = mongo;
  const id = (n) => new ObjectId(n.toString(16).padStart(24, "0"));
  const on = (what, f) => test(`Mongoose ${version}: ${what}`, f);

  /** What came out, with all that a program could tell apart. */
  const seen = (v) => {
    if (v instanceof Error) {
      const { errorResponse, ...own } = v;
      for (const k of ["$clusterTime", "operationTime", "opTime", "electionId"]) delete own[k];
      return { error: v.constructor.name, name: v.name, message: v.message, driver: v instanceof mongo.MongoError, server: v instanceof mongo.MongoServerError, labels: v.errorLabels, own: JSON.parse(JSON.stringify(own)) };
    }
    if (Array.isArray(v)) return v.map(seen);
    if (v instanceof Map) return ["Map", ...[...v].map(seen)];
    if (v !== null && typeof v === "object") {
      if (v._bsontype) return [v.constructor === mongo[v._bsontype], mongo.BSON.EJSON.stringify(v, { relaxed: false })];
      if (v instanceof Date || v instanceof RegExp || v instanceof Uint8Array) return v;
      const o = { $: v.constructor?.name };
      for (const k of Object.keys(v)) if (!["$clusterTime", "operationTime", "opTime", "electionId", "lastErrorObject"].includes(k)) o[k] = seen(v[k]);
      return o;
    }
    return v;
  };
  const birds = () => Array.from({ length: 30 }, (_, i) => ({ _id: id(i), n: i, name: `bird ${i}`, tags: ["a", `t${i % 3}`], at: new Date(1e12 + i), sub: { k: i % 5, s: null }, big: mongo.Long.fromString("9007199254740993"), dec: mongo.Decimal128.fromString("1.50"), bin: new mongo.Binary(Buffer.from([1, i])), re: /a.b/i, eggs: [{ n: i }, { n: i + 1 }] }));
  const F = { sort: { n: -1 }, projection: { name: 1, n: 1 } };
  // [a call on a collection, whether it goes the fast way]
  const CALLS = [
    [(c) => c.findOne(), 1], [(c) => c.findOne({ _id: id(3) }), 1], [(c) => c.findOne({ n: 99 }), 1], [(c) => c.findOne({ n: { $gt: 5 } }, F), 1], [(c) => c.findOne({ n: { $gt: 5 } }, { sort: new Map([["n", -1]]), skip: 2 }), 1],
    [(c) => c.findOne({}, { sort: "n", hint: { _id: 1 } }), 0], [(c) => c.findOne({}, { sort: { n: "desc" } }), 0], [(c) => c.findOne({}, { sort: [["n", -1]] }), 0], [(c) => c.findOne({}, { sort: { n: "up" } }), 0],
    [(c) => c.findOne({ n: { $nope: 1 } }), 1], [(c) => c.findOne([]), 0], [(c) => c.findOne("x"), 0], [(c) => c.findOne(id(4)), 0], [(c) => c.findOne(null), 0],
    [(c) => c.findOne({}, { hint: "none" }), 1], [(c) => c.findOne({ name: "BIRD 3" }, { collation: { locale: "en", strength: 2 } }), 1], [(c) => c.findOne({ $expr: { $eq: ["$n", "$$x"] } }, { let: { x: 7 } }), 1],
    [(c) => c.findOne({ n: 1 }, { readPreference: "secondaryPreferred" }), 0], [(c) => c.findOne({ n: 1 }, { readPreference: "primary", readConcern: { level: "majority" }, maxTimeMS: 5000, comment: "x" }), 1],
    [(c) => c.findOne({ n: 1 }, { promoteValues: false }), 0], [(c) => c.findOne({ n: 1 }, { useBigInt64: true }), 0], [(c) => c.findOne({ n: 1 }, { an_option_of_tomorrow: 1 }), 0],
    [(c) => c.find({ n: { $lt: 12 } }).toArray(), 1], [(c) => c.find({}, { limit: 5, skip: 3, ...F }).toArray(), 1], [(c) => c.find({}, { batchSize: 4 }).toArray(), 1], [(c) => c.find({}, { batchSize: 4, limit: 10 }).toArray(), 1], [(c) => c.find({}, { batchSize: 4, limit: 4 }).toArray(), 1],
    [(c) => c.find({}, { limit: -3 }).toArray(), 0], [(c) => c.find({}).sort({ n: -1 }).limit(3).skip(1).project({ n: 1 }).toArray(), 1], [(c) => c.find({}).sort("n", -1).limit(3).toArray(), 1], [(c) => c.find({}).map((d) => d.n).toArray(), 1],
    [(c) => c.find({ n: 3 }).allowDiskUse, 0], [(c) => c.find({ $bad: 1 }).toArray(), 1], [(c) => c.find([]).toArray(), 0],
    [async (c) => { const x = c.find({ n: { $lt: 3 } }); return [await x.toArray(), x.closed, Number(x.id), await x.toArray(), await x.next()]; }, 1],
    [async (c) => { const x = c.find({ n: { $lt: 5 } }).sort({ n: 1 }); return [await x.next(), await x.toArray(), x.closed]; }, 0],
    [async (c) => { const x = c.find({ n: { $lt: 5 } }); const y = x.clone(); await x.toArray(); x.rewind(); return [await x.toArray(), await y.toArray()]; }, 1],
    [async (c) => { let closed = 0; const x = c.find({ n: 1 }).on("close", () => closed++); await x.toArray(); return closed; }, 1],
    [async (c) => { const all = []; for await (const d of c.find({ n: { $lt: 5 } }, { batchSize: 2 })) all.push(d); return all; }, 0],
    [(c) => c.countDocuments(), 1], [(c) => c.countDocuments({ n: { $gt: 3 } }, { skip: 2, limit: 5 }), 1], [(c) => c.countDocuments({ n: 99 }), 1], [(c) => c.countDocuments({ $bad: 1 }), 1], [(c) => c.estimatedDocumentCount(), 1],
    [(c) => c.distinct("sub.k"), 1], [(c) => c.distinct("tags", { n: { $lt: 2 } }), 1], [(c) => c.distinct("n", { $bad: 1 }), 1],
    [(c) => c.aggregate([{ $match: { n: { $lt: 9 } } }, { $group: { _id: "$sub.k", n: { $sum: 1 } } }, { $sort: { _id: 1 } }]).toArray(), 1], [(c) => c.aggregate([{ $sort: { n: 1 } }], { batchSize: 7 }).toArray(), 1], [(c) => c.aggregate().limit(2).toArray(), 1],
    [(c) => c.aggregate([{ $nope: 1 }]).toArray(), 1], [(c) => c.aggregate([{ $limit: 2 }, { $out: "copy" }]).toArray(), 0],
    [(c) => c.insertOne({ _id: id(100), n: 100, u: undefined }), 1], [(c) => c.insertOne({ _id: id(100) }), 1], [(c) => c.insertOne({ _id: id(101), u: undefined, f() {} }, { ignoreUndefined: true }), 1], [(c) => c.insertOne({ _id: id(102), n: 3 }), 1],
    [async (c) => { const d = { n: 200 }; const r = await c.insertOne(d); await c.deleteOne({ n: 200 }); return [r.acknowledged, r.insertedId === d._id, d._id instanceof ObjectId]; }, 2],
    [(c) => c.insertOne(null), 0], [(c) => c.insertOne([]), 0], [(c) => c.insertOne({ _id: id(103) }, { writeConcern: { w: 0 } }).then((r) => sleep(50, r)), 0], [(c) => c.insertOne({ _id: id(104) }, { writeConcern: { w: "majority", wtimeout: 5000 } }), 1],
    [(c) => c.insertMany([{ _id: id(110) }, { _id: id(111) }]), 0], [(c) => c.insertMany([{ _id: id(112) }, { _id: id(110) }, { _id: id(113) }], { ordered: false }), 0], [(c) => c.bulkWrite([{ updateOne: { filter: { n: 1 }, update: { $set: { x: 1 } } } }, { deleteOne: { filter: { _id: id(113) } } }]), 0],
    [(c) => c.updateOne({ n: 1 }, { $set: { x: 1, u: undefined } }), 1], [(c) => c.updateOne({ n: 99 }, { $set: { x: 1 } }), 1], [(c) => c.updateOne({ _id: id(120) }, { $set: { x: 1 } }, { upsert: true }), 1], [(c) => c.updateOne({ n: 1 }, [{ $set: { x: { $add: ["$n", 1] } } }]), 1],
    [(c) => c.updateOne({ n: 1 }, { x: 1 }), 0], [(c) => c.updateOne({ n: 1 }, {}), 0], [(c) => c.updateOne({ n: 1 }, null), 0], [(c) => c.updateOne(null, { $set: { x: 1 } }), 0], [(c) => c.updateOne({ n: 1 }, { $set: { _id: 5 } }), 1], [(c) => c.updateOne({ n: 1 }, { $bad: { a: 1 } }), 1],
    [(c) => c.updateOne({ n: 1 }, { $set: undefined }, { ignoreUndefined: true }), 0], [(c) => c.updateOne({}, { $set: { last: 1 } }, { sort: { n: -1 } }), 1], [(c) => c.updateOne({ n: 2 }, { $set: { "eggs.$[e].n": 50 } }, { arrayFilters: [{ "e.n": 3 }] }), 1],
    [(c) => c.updateMany({ n: { $lt: 4 } }, { $inc: { n: 0, y: 1 } }), 1], [(c) => c.replaceOne({ n: 5 }, { n: 5, z: 1 }), 1], [(c) => c.replaceOne({ n: 5 }, { $set: { n: 5 } }), 0],
    [(c) => c.deleteOne({ n: 6 }), 1], [(c) => c.deleteMany({ n: { $in: [7, 8] } }), 1], [(c) => c.deleteOne({ $bad: 1 }), 1], [(c) => c.deleteMany({ n: 99 }, { hint: { _id: 1 } }), 1],
    [(c) => c.findOneAndUpdate({ n: 9 }, { $set: { x: 9 } }), 1], [(c) => c.findOneAndUpdate({ n: 9 }, { $inc: { x: 1 } }, { returnDocument: "after", projection: { x: 1 } }), 1], [(c) => c.findOneAndUpdate({ n: 99 }, { $set: { x: 9 } }), 1],
    [(c) => c.findOneAndUpdate({ _id: id(130) }, { $set: { x: 9 } }, { upsert: true, returnDocument: "after", includeResultMetadata: true }), 1], [(c) => c.findOneAndUpdate({ n: 9 }, { x: 1 }), 0], [(c) => c.findOneAndUpdate({ n: 9 }, { $bad: 1 }), 1], [(c) => c.findOneAndUpdate({}, { $set: { q: 1 } }, F), 1],
    [(c) => c.findOneAndReplace({ n: 10 }, { n: 10, r: 1 }, { returnDocument: "after" }), 1], [(c) => c.findOneAndReplace({ n: 10 }, { $set: { r: 1 } }), 0], [(c) => c.findOneAndDelete({ n: 11 }), 1], [(c) => c.findOneAndDelete({ n: 11 }), 1], [(c) => c.findOneAndDelete({}, { sort: { n: 1 }, includeResultMetadata: true }), 1],
    [(c) => c.find().sort({ _id: 1 }).toArray(), 1],
  ];

  on("the same answers and errors as from MongoDB's driver", async (t) => {
    // with monitorCommands all goes through the driver
    const [slow, fast] = [await open(t, m, `${set.url}/slow${version}`, { monitorCommands: true }), await open(t, m, `${set.url}/fast${version}`)];
    await isReady(fast);
    assert.deepEqual(status(slow), { ready: false, why: "monitorCommands", fast: 0, driver: {} });
    const [a, b] = [slow, fast].map((c) => c.db.collection("birds"));
    for (const c of [a, b]) {
      await c.deleteMany({});
      await c.insertMany(birds());
    }
    for (const [call, way] of CALLS) {
      const told = (c) => (async () => call(c))().catch((e) => e).then(seen);
      const want = await told(a);
      const n = status(fast).fast;
      const got = await told(b);
      const plain = (x) => JSON.parse(JSON.stringify(x, (_, v) => (typeof v === "string" ? v.replaceAll(`fast${version}`, "DB").replaceAll(`slow${version}`, "DB") : typeof v === "bigint" ? `${v}n` : v)) ?? "null");
      assert.deepEqual(plain(got), plain(want), String(call));
      if (way) assert.ok(status(fast).fast > n, `should be fast: ${call}`);
      else assert.equal(status(fast).fast, n, `should be the driver's: ${call}`);
    }
    assert.equal(status(slow).fast, 0);
  });

  on("models: checks, hooks, virtuals, arrays, versions, populate", async (t) => {
    const c = await open(t, m, `${set.url}/models${version}`);
    await isReady(c);
    await c.dropDatabase();
    const heard = [];
    const author = new Schema({ name: { type: String, required: true, unique: true, trim: true }, tags: [String], address: new Schema({ city: String }) }, { timestamps: true, optimisticConcurrency: true });
    author.pre("save", function () { heard.push(`before ${this.name}`); });
    author.post("save", (d) => { heard.push(`after ${d.name}`); });
    author.pre("findOneAndUpdate", () => { heard.push("update"); });
    author.virtual("loud").get(function () { return this.name.toUpperCase(); });
    author.virtual("books", { ref: "Book", localField: "_id", foreignField: "author" });
    author.methods.greet = function () { return `I am ${this.name}`; };
    author.statics.named = function (name) { return this.findOne({ name }); };
    const Author = c.model("Author", author), Book = c.model("Book", new Schema({ title: String, author: { type: Schema.Types.ObjectId, ref: "Author" }, pages: Number }));
    await Promise.all([Author.init(), Book.init()]);
    const before = status(c).fast;
    const ann = await Author.create({ name: " Ann ", tags: ["x"], address: { city: "Pune" } });
    await Book.create([{ title: "One", author: ann, pages: "5" }, { title: "Two", author: ann, pages: 7 }]);
    await assert.rejects(Author.create({ tags: [] }), (e) => e instanceof m.Error.ValidationError && e.errors.name.kind === "required");
    await assert.rejects(Author.create({ name: "Ann" }), (e) => e instanceof mongo.MongoServerError && e.code === 11000 && e.keyValue.name === "Ann");
    await assert.rejects(Book.findOne({ pages: "many" }), m.Error.CastError);
    const a = await Author.named("Ann");
    assert.ok(a instanceof Author && a._id instanceof m.Types.ObjectId && a.createdAt instanceof Date);
    assert.deepEqual([a.loud, a.greet(), a.address.city, a.isNew], ["ANN", "I am Ann", "Pune", false]);
    const old = await Author.findById(ann.id);
    a.tags.push("y", "z");
    a.tags.pull("x");
    await a.save();
    assert.deepEqual((await Author.findOne().lean()).tags, ["y", "z"]);
    old.name = "Old";
    await assert.rejects(old.save(), m.Error.VersionError);
    assert.deepEqual((await Book.find().sort("title").populate("author")).map((b) => [b.title, b.author.name, b.pages]), [["One", "Ann", 5], ["Two", "Ann", 7]]);
    assert.deepEqual((await Author.findOne().populate({ path: "books", options: { sort: { title: -1 } } })).books.map((b) => b.title), ["Two", "One"]);
    assert.equal((await Author.findOneAndUpdate({ name: "Ann" }, { $set: { "address.city": "Goa" } }, { new: true })).address.city, "Goa");
    assert.deepEqual(await Book.aggregate([{ $group: { _id: null, pages: { $sum: "$pages" } } }]), [{ _id: null, pages: 12 }]);
    assert.equal(await Book.countDocuments({ pages: { $gt: 5 } }), 1);
    await a.deleteOne();
    assert.equal(await Author.exists({ name: "Ann" }), null);
    assert.deepEqual(heard, ["before Ann", "after Ann", "before Ann", "before Ann", "after Ann", "before Old", "update"]);
    assert.ok(status(c).fast > before + 15);
  });

  on("transactions, sessions and change streams", async (t) => {
    const c = await open(t, m, `${set.url}/sessions${version}`);
    await isReady(c);
    const A = c.model("Account", new Schema({ _id: String, n: Number }));
    await A.deleteMany({});
    await A.create([{ _id: "a", n: 100 }, { _id: "b", n: 0 }]);
    const stream = A.watch();
    const first = new Promise((yes) => stream.once("change", yes));
    await sleep(300);
    await Promise.all(Array.from({ length: 10 }, () => c.transaction(async (session) => {
      await A.updateOne({ _id: "a" }, { $inc: { n: -1 } }, { session });
      await A.updateOne({ _id: "b" }, { $inc: { n: 1 } }, { session });
    })));
    await assert.rejects(c.transaction(async (session) => {
      await A.deleteMany({}, { session });
      assert.equal(await A.countDocuments({}, { session }), 0);
      assert.equal(await A.countDocuments(), 2); // nobody else sees it
      throw new RangeError("no");
    }), RangeError);
    assert.deepEqual((await A.find().sort("_id")).map((d) => d.n), [90, 10]);
    assert.equal((await first).operationType, "update");
    await stream.close();
  });

  on("files in GridFS", async (t) => {
    const c = await open(t, m, `${set.url}/files${version}`);
    await isReady(c);
    const files = new mongo.GridFSBucket(c.db, { chunkSizeBytes: 1000 });
    const data = Buffer.from(Array.from({ length: 10_500 }, (_, i) => i % 251));
    const up = files.openUploadStream("one");
    await require("node:stream/promises").pipeline([data], up);
    assert.deepEqual(Buffer.concat(await files.openDownloadStream(up.id).toArray()), data);
    assert.equal((await files.find({ filename: "one" }).toArray())[0].length, data.length);
    await files.delete(up.id);
    await assert.rejects(files.openDownloadStream(up.id).toArray(), /FileNotFound/);
  });

  on("an answer that is lost", async (t) => {
    const r = await relay(set.port);
    t.after(() => r.end());
    const c = await open(t, m, `${r.url}/lost${version}?directConnection=true`);
    await isReady(c);
    const B = c.model("B", new Schema({ _id: Number, n: Number }));
    await B.deleteMany({});
    await B.create({ _id: 1, n: 0 });
    // both are done again, the write only once
    r.loses = "findme";
    assert.equal(await B.findOne({ _id: 1 }).comment("findme").then((d) => d._id), 1);
    r.loses = "writeme";
    await B.updateOne({ _id: 1 }, { $inc: { n: 1 } }, { comment: "writeme" });
    assert.equal(r.lost, 2);
    assert.equal((await B.findById(1)).n, 1);
    // but not this one, of which the server doesn't know whether it was done
    r.loses = "allofthem";
    await assert.rejects(B.updateMany({}, { $inc: { n: 1 } }, { comment: "allofthem" }), (e) => e instanceof mongo.MongoNetworkError && e.name === "MongoNetworkError");
    assert.equal((await B.findById(1)).n, 2);
  });

  on("the server goes and comes back", async (t) => {
    const s = await serve();
    t.after(() => s.end());
    await s.start();
    const c = await open(t, m, `${s.url}/gone`, { heartbeatFrequencyMS: 500, serverSelectionTimeoutMS: 10_000 });
    const events = [];
    for (const e of ["disconnected", "reconnected"]) c.on(e, () => events.push(e));
    await isReady(c);
    const B = c.model("B", new Schema({ _id: String }));
    const sure = new Set();
    let stop = false;
    const work = Array.from({ length: 10 }, async (_, w) => {
      for (let i = 0; !stop; i++) {
        const _id = `${w} ${i}`;
        await B.create({ _id }).then(() => sure.add(_id), (e) => { if (!(e instanceof mongo.MongoError)) throw e; });
        if (i % 20 === 0) await sleep(1);
      }
    });
    await until(() => sure.size > 100);
    await s.stop();
    await until(() => c.readyState === 0);
    await s.start();
    const n = sure.size;
    await until(() => c.readyState === 1 && status(c).ready && sure.size > n + 100);
    stop = true;
    await Promise.all(work);
    assert.deepEqual(events, ["disconnected", "reconnected"]);
    const there = new Set((await B.find().lean()).map((d) => d._id));
    assert.deepEqual([...sure].filter((k) => !there.has(k)), []);
  });

  on("signing in, and encryption", async (t) => {
    const s = await serve("--auth", "--tlsMode", "requireTLS", "--tlsCertificateKeyFile", "DIR/both.pem", "--tlsCAFile", "DIR/cert.pem", "--tlsAllowConnectionsWithoutCertificates");
    t.after(() => s.end());
    execFileSync("openssl", ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost", "-keyout", `${s.dir}/key.pem`, "-out", `${s.dir}/cert.pem`], { stdio: "ignore" });
    execFileSync("sh", ["-c", `cat ${s.dir}/key.pem ${s.dir}/cert.pem > ${s.dir}/both.pem`]);
    await s.start();
    const url = `mongodb://localhost:${s.port}/safe`;
    const tls = { tls: true, tlsCAFile: `${s.dir}/cert.pem` };
    const first = await m.createConnection(url, tls).asPromise();
    await first.getClient().db("admin").command({ createUser: "ada", pwd: "p@ss: wörd/%", roles: ["root"] });
    await first.close();
    for (const how of [{ user: "ada", pass: "p@ss: wörd/%", ...tls }, { auth: { username: "ada", password: "p@ss: wörd/%" }, tls: true, tlsAllowInvalidCertificates: true, authMechanism: "SCRAM-SHA-256" }]) {
      const c = await open(t, m, url, { authSource: "admin", ...how });
      await isReady(c);
      const B = c.model("B", new Schema({ n: Number }));
      await B.create({ n: 1 });
      assert.equal((await B.findOne()).n, 1);
      assert.ok(status(c).fast >= 2);
    }
    await assert.rejects(m.createConnection(url, { ...tls, user: "ada", pass: "no", authSource: "admin" }).asPromise(), (e) => /[Aa]uthentication failed/.test(e.message));
  });

  on("many at a time get each their own answer, and long results are whole", async (t) => {
    const c = await open(t, m, `${set.url}/many${version}`);
    await isReady(c);
    const B = c.model("B", new Schema({ _id: Number, t: String }));
    await B.deleteMany({});
    await B.insertMany(Array.from({ length: 5000 }, (_, i) => ({ _id: i, t: "x".repeat(i % 100) })));
    await Promise.all(Array.from({ length: 3000 }, async (_, i) => assert.equal((await B.findById(i)).t.length, i % 100)));
    assert.deepEqual((await B.find().sort("_id").lean()).map((d) => d._id), Array.from({ length: 5000 }, (_, i) => i));
    assert.equal((await B.find().sort("_id").limit(3500).lean()).length, 3500);
  });

  on("connections that close, and open again", async () => {
    const c = m.createConnection(`${set.url}/close${version}`);
    const B = c.model("B", new Schema({ n: Number })); // before it is open: Mongoose waits with it
    await B.deleteMany({});
    await isReady(c);
    const other = c.useDb(`other${version}`, { useCache: true });
    const O = other.model("O", new Schema({ n: Number }));
    await O.deleteMany({});
    await O.create({ n: 5 });
    assert.equal((await O.findOne()).n, 5);
    assert.equal(c.getClient().db(`other${version}`).databaseName, `other${version}`);
    await c.close();
    assert.equal(c.readyState, 0);
    assert.equal(status(c).why, "no connection");
    await c.openUri(`${set.url}/close${version}`);
    await isReady(c);
    await B.create({ n: 1 });
    assert.equal(await B.countDocuments(), 1);
    await c.destroy();
  });
}

test("a program changes one import, or none, and ends once it has disconnected", () => {
  const work = (imports) => `${imports}
    await mongoose.connect(process.argv[1]);
    const B = mongoose.model("B", new Schema({ n: Number }));
    await B.deleteMany({});
    while (!status(mongoose.connection).ready) await new Promise((yes) => setTimeout(yes, 5));
    await B.create({ n: 1 });
    console.log((await B.findOne()).n, status(mongoose.connection).fast, mongoose === again);
    await mongoose.disconnect();`;
  const run = (code, ...options) => execFileSync(process.execPath, [...options, "--input-type=module", "-e", code, `${set.url}/program`], { cwd: __dirname, timeout: 20_000 }).toString().trim();
  const S = 'import { status } from "@kalkidb/mongoose/fast"; import again from "mongoose";';
  assert.equal(run(work(`import mongoose, { Schema } from "@kalkidb/mongoose"; ${S}`)), "1 2 true");
  assert.equal(run(work(`import "@kalkidb/mongoose"; import mongoose, { Schema } from "mongoose"; ${S}`)), "1 2 true");
  assert.equal(run(work(`import mongoose, { Schema } from "mongoose"; ${S}`), "--import", "@kalkidb/mongoose"), "1 2 true");
});
