// One seeded history of the editor, by one client, on one server: every answer, every stored document and every event of the change streams goes to a list.
// compare.js holds the lists of KalkiDB and MongoDB beside each other, and both beside the model.
import crypto from "node:crypto";
import zlib from "node:zlib";
import { MongoClient, Binary, Long, Decimal128, GridFSBucket, ObjectId, Timestamp, BSON } from "mongodb";
import { rng, randomOp, apply, toUpdate, transform, words, len } from "./model.js";
const { EJSON } = BSON;
const D = n => new Date(1.79e12 + n * 1000);
export const PIPE = [{ $match: { "ns.coll": { $nin: ["outbox"] } } }];
// hides what may differ between two servers: times, tokens, session ids, uuids
export function plain(x) {
  const seen = new Map();
  return JSON.parse(EJSON.stringify(x, (k, v) => ["clusterTime", "_id_token", "wallTime", "lsid", "txnNumber", "collectionUUID", "uuid", "operationTime", "$clusterTime", "electionId", "opTime", "ui"].includes(k) ? undefined : v, 0, { relaxed: false }));
}
const strip = e => { const { _id, ...rest } = e; return plain(rest); };
export async function replay(uri, seed, steps, { blob = 300000 } = {}) {
  const r = rng(seed), log = [], note = (what, v) => log.push([what, plain(v)]), bad = [];
  const client = await MongoClient.connect(uri), db = client.db("replay" + seed);
  await db.dropDatabase();
  const docs = await db.createCollection("docs", { changeStreamPreAndPostImages: { enabled: true } });
  const ops = db.collection("ops"), com = await db.createCollection("comments", { validator: { $jsonSchema: { bsonType: "object", required: ["d", "from", "to"], properties: { from: { bsonType: "int", minimum: 0 }, to: { bsonType: "int" } } } } });
  const snaps = db.collection("snapshots"), folders = db.collection("folders"), users = db.collection("users");
  await docs.createIndexes([{ key: { "acl.p": 1, updatedAt: -1 } }, { key: { "blocks.id": 1 } }, { key: { title: 1 }, collation: { locale: "en", strength: 2 } }, { key: { title: "text", "blocks.text": "text" }, weights: { title: 5 } }, { key: { "attrs.$**": 1 } }]);
  await ops.createIndexes([{ key: { d: 1, rev: 1 }, unique: true }, { key: { client: 1, cseq: 1 }, unique: true, partialFilterExpression: { client: { $exists: true } } }]);
  await com.createIndexes([{ key: { d: 1, block: 1, from: 1 } }]); // one index only: with a second one the servers may choose differently, and then change the matches in another order
  await snaps.createIndex({ d: 1, rev: -1 });
  const FO = Array.from({ length: 12 }, (_, i) => ({ _id: "f" + i, parent: i ? "f" + (i >> 1) : null, grants: r.chance(0.5) ? [{ p: "g" + r.int(3), role: r.pick(["view", "edit", "own"]) }] : [] }));
  await folders.insertMany(FO); await users.insertMany(Array.from({ length: 8 }, (_, i) => ({ _id: "u" + i, name: words(r, 1), groups: ["g" + i % 3, "g" + r.int(3)] })));
  const streams = {
    all: db.watch(PIPE, { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable", showExpandedEvents: true }),
    lookup: docs.watch([{ $match: { $or: [{ operationType: { $ne: "update" } }, { "updateDescription.updatedFields.rev": { $mod: [2, 0] } }] } }, { $project: { "fullDocument.blocks": 0 } }], { fullDocument: "required" }),
    fields: docs.watch([{ $match: { operationType: "update" } }, { $set: { f: { $objectToArray: "$updateDescription.updatedFields" } } }, { $project: { "f.k": 1, documentKey: 1, "updateDescription.truncatedArrays": 1, "updateDescription.removedFields": 1 } }]),
    split: db.watch([...PIPE, { $changeStreamSplitLargeEvent: {} }], { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable" }),
  };
  for (const s of Object.values(streams)) await s.tryNext();
  const M = new Map(), hist = new Map(); let seqs = {}, clock = 0;
  const commit = async (id, list, who, viaTxn) => { // list: operations made on the newest revision
    const m = M.get(id), at = D(++clock), run = async session => {
      for (const o of list) {
        const [u, arrayFilters] = toUpdate(o, r.int(2)), rev = m.rev + 1;
        const meta = { rev, updatedAt: at, ["stats.by." + who]: 1 };
        let res;
        if (Array.isArray(u)) { u[0].$set.rev = { $add: ["$rev", 1] }; u.push({ $set: { updatedAt: at, stats: { $mergeObjects: ["$stats", { by: { $mergeObjects: ["$stats.by", { [who]: { $add: [{ $ifNull: ["$stats.by." + who, 0] }, 1] } }] } }] }, tail: { $slice: [{ $concatArrays: ["$tail", [{ rev: { $add: ["$rev", 0] }, who, t: { $literal: o.t } }]] }, -5] } } });
          res = await docs.findOneAndUpdate({ _id: id, rev: m.rev }, u, { session, returnDocument: r.pick(["before", "after"]), projection: r.pick([{ rev: 1, tail: { $slice: -2 }, "stats.by": 1 }, { blocks: { $elemMatch: { id: o.b } }, rev: 1 }, { "blocks.text": 0 }]) });
        } else {
          u.$inc = { rev: 1, ["stats.by." + who]: 1 }; u.$set = { ...u.$set, updatedAt: at }; (u.$push ??= {}).tail = { $each: [{ rev, who, t: o.t }], $slice: -5 };
          res = await docs.updateOne({ _id: id, rev: m.rev }, u, { session, arrayFilters });
        }
        note("edit", res);
        await ops.insertOne({ _id: `${id}/${rev}`, d: id, rev, who, client: "c" + who, cseq: seqs[who] = (seqs[who] || 0) + 1, at, o }, { session });
        if (o.t == "text") { // comments move with the text
          const n = len(o.ins) - o.del;
          note("anchors", await com.bulkWrite([
            { updateMany: { filter: { d: id, block: o.b, from: { $gte: o.pos + o.del } }, update: [{ $set: { from: { $toInt: { $add: ["$from", n] } }, to: { $toInt: { $add: ["$to", n] } } } }] } },
            { updateMany: { filter: { d: id, block: o.b, from: { $lt: o.pos + o.del }, to: { $gt: o.pos } }, update: { $set: { stale: true }, $inc: { touched: 1 } } } }], { session }));
        }
        m.blocks = apply(m.blocks, o); m.rev++; m.by[who] = (m.by[who] || 0) + 1; hist.get(id).push({ o, who });
      }
    };
    if (viaTxn) { const s = client.startSession(); try { await s.withTransaction(run); } finally { await s.endSession(); } } else await run();
  };
  const check = async id => {
    const m = M.get(id), d = await docs.findOne({ _id: id }); note("doc", d); if (!d) throw new Error(`${uri}: ${id} is not there; last: ` + JSON.stringify(log.slice(-6)).slice(0, 1500));
    const a = EJSON.stringify(d.blocks), b = EJSON.stringify(m.blocks);
    if (a != b || d.rev != m.rev) bad.push({ id, rev: d.rev, model: m.rev, stored: a.slice(0, 300), expected: b.slice(0, 300) });
  };
  const err = async (what, f) => { try { const v = await f(); note(what, v); return v; } catch (e) { note(what + "!", { code: e.code, name: e.codeName, msg: String(e.message).replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, "UUID"), writeErrors: e.writeErrors?.map?.(w => ({ i: w.index, c: w.code, m: w.errmsg })), labels: e.errorLabels, info: e.errInfo }); } };
  for (let step = 0; step < steps; step++) {
    const ids = [...M.keys()]; let id = ids.length && r.pick(ids); const k = r(), who = "u" + r.int(8);
    if (!id || (k < 0.05 && ids.length < 12)) {
      const n = "d" + step, blocks = []; for (let i = 0; i < 3 + r.int(12); i++) blocks.push({ id: `${n}b${i}`, kind: "p", text: words(r, r.int(40)), n: 0, marks: [], attrs: {} });
      M.set(n, { blocks, rev: 0, by: {} }); hist.set(n, []);
      M.get(n).base = blocks; id = n;
      note("create", await docs.insertOne({ _id: n, folder: "f" + r.int(12), title: words(r, 2), rev: 0, acl: [{ p: "u" + r.int(8), role: "own" }, { p: "g" + r.int(3), role: r.pick(["view", "edit"]) }], blocks, stats: { by: {} }, tail: [], updatedAt: D(++clock) }));
    } else if (k < 0.5) {
      const list = []; let b = M.get(id).blocks; for (let i = 0; i <= r.int(6); i++) { const o = randomOp(r, b, `${step}n${i}`); list.push(o); b = apply(b, o); }
      await commit(id, list, who, r.chance(0.6));
    } else if (k < 0.6) { // two people offline from the same revision, one merges after the other
      const start = M.get(id).blocks, mine = [], theirs = []; let a = start, b = start;
      for (let i = 0; i < 4; i++) { const o = randomOp(r, a, `${step}m${i}`); mine.push(o); a = apply(a, o); }
      for (let i = 0; i < 4; i++) { const o = randomOp(r, b, `${step}t${i}`); theirs.push(o); b = apply(b, o); }
      await commit(id, mine, who, true); let t = theirs; for (const p of mine) t = t.map(o => transform(o, p));
      const cut = []; let cur = M.get(id).blocks; for (const o of t) { const x = { ...o }; if (x.t == "text") { const bl = cur.find(z => z.id == x.b); if (!bl) continue; const n = len(bl.text); x.pos = Math.min(x.pos, n); x.del = Math.min(x.del, n - x.pos); } cut.push(x); cur = apply(cur, x); }
      await commit(id, cut, "u" + r.int(8), true);
      // the answer was lost, so the client sends its batch again
      const again = await ops.find({ d: id }).sort({ rev: -1 }).limit(3).toArray();
      await err("resend", () => ops.insertMany([...again, { _id: "x" + step, note: "new" }], { ordered: r.chance(0.5) }));
    } else if (k < 0.68) {
      const b = r.pick(M.get(id).blocks), from = r.int(20);
      await err("comment", () => com.insertOne({ _id: "c" + step, d: id, block: b?.id ?? null, from: r.chance(0.9) ? from : -1, to: from + 5, thread: [{ by: who, text: words(r, 4), at: D(clock) }] }));
      note("reply", await com.updateMany({ d: id, "thread.by": who }, { $push: { thread: { $each: [{ by: "u" + r.int(8), text: words(r, 3), at: D(clock) }], $position: r.int(3), $slice: 8 } }, $addToSet: { watchers: { $each: [who, "u" + r.int(8)] } } }));
      note("react", await com.updateOne({ d: id, "thread.by": who }, { $inc: { "thread.$.likes": 1 }, $bit: { flags: { or: 1 << r.int(6) } } }));
      note("resolve", await com.findOneAndUpdate({ d: id, resolved: { $exists: false } }, { $set: { resolved: { by: who, at: D(clock) } }, $unset: { watchers: 1 } }, { sort: { from: -1, _id: 1 }, returnDocument: "after" }));
    } else if (k < 0.74) { // a snapshot, made by the database
      await docs.aggregate([{ $match: { _id: id } }, { $project: { _id: { $concat: ["$_id", "@", { $toString: "$rev" }] }, d: "$_id", rev: 1, words: { $sum: { $map: { input: "$blocks", as: "b", in: { $size: { $regexFindAll: { input: "$$b.text", regex: "\\p{L}+" } } } } } }, plain: { $reduce: { input: "$blocks", initialValue: "", in: { $concat: ["$$value", { $cond: [{ $eq: ["$$value", ""] }, "", "\n"] }, "$$this.text"] } } }, blocks: 1 } },
        { $merge: { into: "snapshots", on: "_id", whenMatched: "keepExisting" } }]).toArray();
      const z = zlib.deflateRawSync(EJSON.stringify(M.get(id).blocks));
      note("packed", await snaps.updateOne({ _id: `${id}@${M.get(id).rev}` }, { $set: { packed: new Binary(z), sum: new Binary(crypto.createHash("md5").update(z).digest(), 5) } }));
      note("snap", await snaps.find({ d: id }).sort({ rev: -1 }).limit(2).toArray());
      note("thin", await snaps.deleteMany({ d: id, rev: { $lt: M.get(id).rev - 40, $not: { $mod: [10, 0] } } }));
    } else if (k < 0.82) { // binary parts
      const buf = crypto.createHash("sha256").update(String(step)).digest(), big = Buffer.alloc(1000 + r.int(blob), buf);
      note("attach", await docs.updateOne({ _id: id }, { $set: { ["files.f" + r.int(4)]: { name: "x.png", bytes: new Binary(big), n: Long.fromNumber(big.length), cost: Decimal128.fromString("1.10") } } }));
      note("sizes", await docs.aggregate([{ $match: { _id: id } }, { $project: { size: { $bsonSize: "$$ROOT" }, files: { $map: { input: { $objectToArray: "$files" }, as: "f", in: { k: "$$f.k", s: { $binarySize: "$$f.v.bytes" } } } } } }]).toArray());
      if (r.chance(0.4)) note("detach", await docs.updateOne({ _id: id }, { $unset: { ["files.f" + (2 + r.int(2))]: 1 }, $rename: { "files.f0": "files.f1" } }));
    } else if (k < 0.86) { // who may see what: folders inherit
      note("access", await docs.aggregate([{ $match: { _id: { $in: ids } } }, { $graphLookup: { from: "folders", startWith: "$folder", connectFromField: "parent", connectToField: "_id", as: "up", depthField: "depth" } },
        { $lookup: { from: "users", let: { acl: "$acl", up: { $reduce: { input: "$up.grants", initialValue: [], in: { $concatArrays: ["$$value", "$$this"] } } } }, pipeline: [{ $set: { g: { $filter: { input: { $concatArrays: ["$$acl", "$$up"] }, cond: { $in: ["$$this.p", { $concatArrays: ["$groups", ["$_id"]] }] } } } } }, { $match: { "g.0": { $exists: true } } }, { $project: { best: { $max: { $map: { input: "$g", in: { $indexOfArray: [["view", "edit", "own"], "$$this.role"] } } } } } }, { $sort: { _id: 1 } }], as: "who" } },
        { $project: { who: 1, depth: { $max: "$up.depth" } } }, { $sort: { _id: 1 } }]).toArray());
      note("history", await ops.aggregate([{ $match: { d: id } }, { $setWindowFields: { partitionBy: "$who", sortBy: { rev: 1 }, output: { nth: { $documentNumber: {} }, gap: { $shift: { output: "$rev", by: -1, default: 0 } }, last3: { $push: "$o.t", window: { documents: [-2, 0] } } } } }, { $sort: { rev: -1 } }, { $limit: 20 }, { $project: { o: 0 } }]).toArray());
      note("contributors", await ops.aggregate([{ $match: { d: id } }, { $group: { _id: { who: "$who", t: "$o.t" }, n: { $sum: 1 }, last: { $top: { sortBy: { rev: -1 }, output: ["$rev", "$at"] } }, chars: { $sum: { $strLenCP: { $ifNull: ["$o.ins", ""] } } } } }, { $sort: { "_id.who": 1, "_id.t": 1 } }]).toArray());
    } else if (k < 0.92) { // lists and searches
      const w = r.pick(["alpha", "zebra", "жук", "naive", "\"quick brown\"", "alpha -beta"]);
      note("search", await docs.find({ $text: { $search: w } }, { projection: { score: { $meta: "textScore" }, _id: 1 } }).sort({ score: { $meta: "textScore" }, _id: 1 }).toArray());
      note("mine", await docs.find({ "acl.p": { $in: [who, "g1"] }, updatedAt: { $lt: D(clock) } }, { projection: { title: 1, acl: { $elemMatch: { p: "g1" } } } }).sort({ updatedAt: -1, _id: 1 }).limit(5).toArray());
      note("titles", await docs.find({}, { projection: { title: 1 } }).collation({ locale: "en", strength: 2 }).sort({ title: 1, _id: 1 }).toArray());
      note("block", await docs.find({ "blocks.id": M.get(id).blocks[0]?.id }, { projection: { "blocks.$": 1 } }).toArray());
      note("facet", await com.aggregate([{ $facet: { open: [{ $match: { resolved: null } }, { $count: "n" }], by: [{ $unwind: "$thread" }, { $sortByCount: "$thread.by" }, { $sort: { count: -1, _id: 1 } }], span: [{ $bucket: { groupBy: "$from", boundaries: [0, 5, 10, 100000], default: "other", output: { n: { $sum: 1 } } } }] } }]).toArray());
    } else if (k < 0.95) { // back to an old version, which replaces the whole document
      const h = hist.get(id), to = r.int(h.length + 1), m = M.get(id); let b = m.base; for (const x of h.slice(0, to)) b = apply(b, x.o ?? b);
      if (h.some(x => x.restore)) { await check(id); continue; }
      const d = await docs.findOne({ _id: id });
      note("restore", await docs.replaceOne({ _id: id, rev: m.rev }, { ...d, rev: m.rev + 1, blocks: b })); m.blocks = b; m.rev++; h.push({ restore: true });
      await ops.insertOne({ _id: `${id}/${m.rev}`, d: id, rev: m.rev, who, at: D(clock), o: { t: "restore", to } });
    } else if (k < 0.97) { // a changed mind: everything in this transaction is undone
      const s = client.startSession(); s.startTransaction();
      await docs.updateOne({ _id: id }, { $set: { blocks: [], title: "gone" } }, { session: s }); await ops.deleteMany({ d: id }, { session: s }); note("inside", await docs.findOne({ _id: id }, { session: s, projection: { files: 0 } })); await s.abortTransaction(); await s.endSession();
    } else if (ids.length > 6) { const s = client.startSession(); await s.withTransaction(async () => { note("delete", [await docs.deleteOne({ _id: id }, { session: s }), await com.deleteMany({ d: id }, { session: s }), await snaps.deleteMany({ d: id }, { session: s })]); }); await s.endSession(); M.delete(id); continue; }
    await check(id);
  }
  for (const c of ["docs", "ops", "comments", "snapshots"]) note("all " + c, await db.collection(c).find().sort({ _id: 1 }).toArray());
  await db.collection("end").insertOne({ _id: "end" }); await docs.insertOne({ _id: "end", rev: 0 });
  await docs.updateOne({ _id: "end" }, { $set: { rev: 2 } });
  const events = {}, tokens = {};
  for (const [n, s] of Object.entries(streams)) {
    const l = events[n] = [], t = tokens[n] = [], until = e => e.documentKey?._id == "end" && e.ns?.coll != "end" && e.operationType == "update" || e.documentKey?._id == "end" && n == "fields";
    for (;;) { const e = await s.next(); l.push(strip(e)); t.push(e._id); if (until(e)) break; } await s.close();
  }
  return { log, bad, events, tokens, client, db };
}
