// Outline documents: blocks in blocks, odd field names, large texts and binaries, changed by every kind of update, alone, in lists and in transactions.
// node tree.js <seed> <steps> [seeds]: both servers must answer the same, tell the same changes, and the change told must lead from the image before to the one after.
import { MongoClient, Binary, Long, Decimal128, Double, Int32 } from "mongodb";
import { plain } from "./replay.js";
import { diff } from "./compare-lists.js";
import { rng, words } from "./model.js";
const uris = { kalkidb: process.env.K || "mongodb://127.0.0.1:27100/?replicaSet=rs", mongodb: process.env.M || "mongodb://127.0.0.1:27200/?replicaSet=rs" };
const NAMES = ["k", "0", "1", "a.b", "$x", "", "z z", "kids", "ü", "10"];
const val = (r, d = 0) => { const k = r.int(d > 2 ? 9 : 13); return [() => r.int(5), () => words(r, r.int(6)), () => null, () => new Double(r.int(4)), () => Long.fromNumber(r.int(5)), () => Decimal128.fromString(r.pick(["1", "1.0", "NaN", "-0"])), () => new Binary(Buffer.alloc(r.int(3000), r.int(255)), r.pick([0, 0, 5, 128])), () => words(r, 200 + r.int(400)), () => r.chance(0.5), () => Array.from({ length: r.int(5) }, () => val(r, d + 1)), () => node(r, d + 1), () => node(r, d + 1), () => ({ [r.pick(["k", "0", "1", "ü"])]: val(r, d + 1) })][k](); };
let id = 0; const node = (r, d = 0) => ({ id: "n" + (id++ % 40), t: words(r, r.int(8)), kids: d > 3 ? [] : Array.from({ length: r.int(4) }, () => node(r, d + 1)), m: Array.from({ length: r.int(4) }, () => r.int(9)), o: { k: r.int(5), 1: r.int(3) } });
const path = (r, depth = 1 + r.int(4)) => { let p = r.pick(["kids", "kids", "o", "m", "bag", "big"]); for (let i = 1; i < depth; i++) p += "." + r.pick(["0", "1", "2", "5", "kids", "kids", "o", "m", "k", "t"]); return p; };
const fpath = r => { const af = []; const d = 1 + r.int(3), p = Array.from({ length: d }, (_, i) => { const k = r(); if (k < 0.4) return "kids.$[]"; const n = "f" + i; af.push(r.pick([{ [n + ".id"]: { $gte: "n" + r.int(30) } }, { [n + ".m"]: r.int(9) }, { [n + ".o.k"]: { $lt: 3 } }, { $or: [{ [n + ".t"]: /alpha/ }, { [n + ".kids.0"]: { $exists: false } }] }])); return `kids.$[${n}]`; }).join("."); return [p + "." + r.pick(["t", "o.k", "o.1", "m", "o.new", "x"]), af.length ? af : undefined]; };
function update(r) {
  const k = r.int(20), p = path(r), [fp, af] = fpath(r), pick = l => r.pick(l);
  switch (k) {
    case 0: return [{ $set: { [p]: val(r) } }]; case 1: return [{ $set: { [fp]: val(r) } }, af]; case 2: return [{ $unset: { [p]: 1 } }];
    case 3: return [{ $push: { [pick(["kids", "m", "kids.0.kids", "kids.1.m"])]: { $each: [val(r), node(r, 3)], $position: r.int(6) - 2, ...(r.chance(0.4) ? { $slice: r.int(12) - 6 } : {}), ...(r.chance(0.3) ? { $sort: pick([1, -1, { id: 1 }, { "o.k": -1, t: 1 }]) } : {}) } } }];
    case 4: return [{ $pull: { [pick(["kids", "kids.0.kids", "kids.$[].kids"])]: pick([{ id: "n" + r.int(40) }, { "o.k": { $gte: 3 } }, { m: { $size: 0 } }, { kids: { $elemMatch: { "o.k": 1 } } }]) } }];
    case 5: return [{ $inc: { [fp.replace(/\.[^.\]]*$/, ".o.k")]: r.int(3) - 1 }, $set: { "o.k": r.int(9) } }, af]; case 6: return [{ $pop: { [pick(["kids", "m", "kids.0.m"])]: pick([1, -1]) } }];
    case 7: return [{ $rename: { [pick(["t", "o", "bag.k", "x"])]: pick(["x", "bag.moved", "t", "o.o"]) } }]; case 8: return [{ $addToSet: { [pick(["m", "kids.1.m"])]: { $each: [r.int(9), r.int(9), new Double(1), Long.fromNumber(1)] } } }];
    case 9: return [{ $set: { "big": { text: words(r, 3000 + r.int(9000)), bin: new Binary(Buffer.alloc(r.int(60000), r.int(255))) } } }]; case 10: return [{ $set: { ["big.parts." + r.int(6)]: words(r, r.int(900)), "o.k": 1 } }];
    case 11: return [[{ $replaceWith: { $setField: { field: { $literal: pick(NAMES) }, input: "$$ROOT", value: { $literal: val(r) } } } }]]; case 12: return [[{ $replaceWith: { $unsetField: { field: { $literal: pick(NAMES) }, input: "$$ROOT" } } }]];
    case 13: return [[{ $set: { bag: { $setField: { field: { $literal: pick(NAMES) }, input: { $cond: [{ $eq: [{ $type: "$bag" }, "object"] }, "$bag", {}] }, value: { $literal: val(r) } } } } }]];
    case 14: return [[{ $set: { kids: pick([{ $reverseArray: { $cond: [{ $isArray: "$kids" }, "$kids", []] } }, { $sortArray: { input: { $cond: [{ $isArray: "$kids" }, "$kids", []] }, sortBy: { id: 1 } } }, { $map: { input: { $cond: [{ $isArray: "$kids" }, "$kids", []] }, in: { $cond: [{ $eq: [{ $type: "$$this" }, "object"] }, { $mergeObjects: ["$$this", { o: { k: { $size: { $ifNull: ["$$this.kids", []] } } } }] }, "$$this"] } } }]), t: { $concat: [{ $toString: { $ifNull: [{ $cond: [{ $eq: [{ $type: "$t" }, "string"] }, "$t", "?"] }, ""] } }, "!"] } } }, { $unset: ["x", "bag.a", "big.parts.1"] }]];
    case 15: return [{ $set: { "big.text": words(r, 3000 + r.int(9000)) }, $unset: { "big.parts.0": 1 } }]; case 16: return [{ $bit: { "o.k": { xor: r.int(8) } }, $max: { "o.1": r.int(9) }, $min: { "o.0": r.int(9) }, $mul: { "o.z": 2 } }];
    case 17: return [{ $set: { "kids.$[a].kids.$[b].t": words(r, 3), "kids.$[a].m.$[c]": 0 } }, [{ "a.o.k": { $lte: 3 } }, { "b.id": { $ne: "n3" } }, { c: { $gt: 4 } }]];
    case 18: return [{ $pullAll: { m: [r.int(9), r.int(9)] }, $push: { "kids.0.m": r.int(9) } }]; default: return [{ $set: { "kids.0.t": words(r, 5), "kids.0.o": { k: r.int(9) }, "kids.1.kids": [], ["bag." + pick(["0", "00", "7", "k"])]: val(r) } }];
  }
}
// The document that the change described by an event makes of the image before it. Field names with dots and the like are told by disambiguatedPaths.
export function replayed(e) {
  const d = structuredClone(e.fullDocumentBeforeChange), u = e.updateDescription, parts = p => (u.disambiguatedPaths?.[p] ?? p.split(".")).map(x => typeof x == "object" ? Number(x.$numberInt) : x);
  const at = l => l.slice(0, -1).reduce((x, k) => x?.[k], d);
  for (const t of u.truncatedArrays) { const l = parts(t.field), o = at(l); if (Array.isArray(o?.[l.at(-1)])) o[l.at(-1)].length = Number(t.newSize.$numberInt); else return "no array at " + t.field; }
  for (const p of u.removedFields) { const l = parts(p), o = at(l); if (o == null) return "nothing to remove at " + p; delete o[l.at(-1)]; }
  for (const [p, v] of Object.entries(u.updatedFields)) { const l = parts(p), o = at(l); if (o == null) return "no place for " + p; o[l.at(-1)] = v; }
  const sort = x => Array.isArray(x) ? x.map(sort) : x && typeof x == "object" ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => a < b ? -1 : 1).map(([k, v]) => [k, sort(v)])) : x;
  return JSON.stringify(sort(d)) == JSON.stringify(sort(e.fullDocument)) ? null : "gives another document: " + diff(sort(d), sort(e.fullDocument)).slice(0, 3).join("; ");
}
export async function history(uri, seed, steps) {
  const r = rng(seed), c = await MongoClient.connect(uri), db = c.db("tree" + seed), log = []; id = 0; await db.dropDatabase();
  const t = await db.createCollection("t", { changeStreamPreAndPostImages: { enabled: true } }); await t.createIndexes([{ key: { "kids.id": 1 } }, { key: { "kids.kids.o.k": 1, "o.k": -1 } }, { key: { "$**": 1 }, wildcardProjection: { bag: 1, m: 1 } }, { key: { m: 1 } }]);
  const w = db.watch([], { fullDocument: "required", fullDocumentBeforeChange: "whenAvailable", showExpandedEvents: true }), look = t.watch([], { fullDocument: "updateLookup" }); await w.tryNext(); await look.tryNext();
  await t.insertMany(Array.from({ length: 8 }, (_, i) => ({ _id: i, ...node(r), ...(i % 2 ? { big: { text: words(r, 4000), parts: ["a", "b", "c"] } } : {}) })));
  const err = e => ({ code: e.code, msg: e.errmsg ?? e.message, w: e.writeErrors?.map?.(x => [x.index, x.code, x.errmsg]) });
  const filt = () => r.pick([{ _id: r.int(8) }, { _id: { $in: [r.int(8), r.int(8)] } }, { "kids.id": "n" + r.int(40) }, { "kids.kids.o.k": r.int(4) }, { m: { $gt: 6 } }]);
  for (let n = 0; n < steps; n++) {
    const k = r(), sess = r.chance(0.3) ? c.startSession() : undefined, one = async () => { const [u, arrayFilters] = update(r), f = filt(); try {
      if (k < 0.5) log.push(["updateMany", plain(f), plain(u), plain(await t.updateMany(f, u, { arrayFilters, session: sess, ...(r.chance(0.3) ? { hint: { _id: 1 } } : {}) }))]);
      else if (k < 0.8) log.push(["findOneAndUpdate", plain(f), plain(u), plain(await t.findOneAndUpdate({ _id: r.int(8) }, u, { arrayFilters, session: sess, returnDocument: r.pick(["before", "after"]), projection: r.pick([{ big: 0 }, { "kids.kids": 1 }, { kids: { $slice: [1, 2] } }, { "kids.o.1": 0, big: 0 }]) }))]);
      else { const l = Array.from({ length: 1 + r.int(5) }, () => { const [update_, a] = update(r); return { updateOne: { filter: { _id: r.int(8) }, update: update_, ...(a ? { arrayFilters: a } : {}) } }; }); log.push(["bulk", plain(l), plain(await t.bulkWrite(l, { ordered: r.chance(0.5), session: sess }))]); }
    } catch (e) { log.push(["error", plain(f), plain(u), err(e)]); return false; } return true; };
    if (sess) { sess.startTransaction(); let ok = true; for (let i = 0; ok && i <= r.int(4); i++) ok = await one(); try { if (ok && r.chance(0.85)) await sess.commitTransaction(); else await sess.abortTransaction(); } catch (e) { log.push(["commit", err(e)]); } await sess.endSession(); } else await one();
    if (n % 10 == 9) { log.push(["state", plain(await t.find().sort({ _id: 1 }).toArray())]); for (const f of [{ "kids.id": { $gt: "n2" } }, { "kids.kids.o.k": { $gte: 1 } }, { "bag.k": { $exists: true } }, { m: { $elemMatch: { $gt: 2, $lt: 6 } } }]) log.push(["find", plain(f), (await t.find(f, { projection: { _id: 1 } }).sort({ _id: 1 }).toArray()).map(d => plain(d._id))]); }
    if (n % 25 == 24) { const i = r.int(8); await t.deleteOne({ _id: i }); await t.replaceOne({ _id: i }, node(r), { upsert: true }); }
  }
  await t.insertOne({ _id: "end" }); const events = []; for (; ;) { const e = await w.next(); if (e.documentKey?._id == "end") break; const { _id, ...x } = e; events.push(plain(x)); } await w.close(); const looked = []; for (; ;) { const e = await look.next(); if (e.documentKey?._id == "end") break; const { _id, ...x } = e; looked.push(plain(x)); } await look.close();
  const v = await db.command({ validate: "t", full: true }); log.push(["valid", v.valid, v.errors, Object.entries(v.keysPerIndex).filter(x => x[0] != "$**_1").sort()]); await c.close(); return { log, events, looked };
}
if (process.argv[1].endsWith("tree.js")) {
  const [seed, steps, seeds = 1] = process.argv.slice(2).map(Number); let faults = 0;
  for (let s = seed; s < seed + seeds; s++) {
    const r = {}; for (const n in uris) r[n] = await history(uris[n], s, steps); const seen = {};
    for (const part of ["log", "events", "looked"]) { if (r.kalkidb[part].length != r.mongodb[part].length) (seen[part + " count"] ??= []).push([r.kalkidb[part].length, r.mongodb[part].length]); r.kalkidb[part].forEach((x, i) => { const y = r.mongodb[part][i], d = diff(x, y); if (d.length) (seen[part + " " + (x[0] ?? x.operationType)] ??= []).push({ i, d: d.slice(0, 3), x: part == "log" ? JSON.stringify(x.slice(1, 3)).slice(0, 500) : "" }); }); }
    for (const n in uris) r[n].events.forEach((e, i) => { if (e.operationType == "update") { const x = replayed(e); if (x) (seen[`${n}: a change that does not lead to the new document`] ??= []).push({ i, x, u: JSON.stringify(e.updateDescription).slice(0, 500) }); } });
    const kinds = Object.keys(seen); faults += kinds.length; console.log(`seed ${s}: ${r.kalkidb.log.length} answers, ${r.kalkidb.events.length} events, ${r.kalkidb.log.filter(x => x[0] == "error").length} refused`, kinds.length ? "" : "same"); for (const k of kinds) console.log(`  ${k}: ${seen[k].length}\n    ${JSON.stringify(seen[k][0]).slice(0, 1300)}`);
  }
  process.exit(faults ? 1 : 0);
}
