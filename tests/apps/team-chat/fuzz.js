// Random changes to messages with nested arrays, and random questions about them, on both servers: answers, documents and change events must agree.
// node fuzz.js [seed] [steps]
import { ObjectId, Long, Double, Int32, Decimal128 } from "mongodb";
import { PORTS, connect, random, outcome, event, show, who, Report } from "./lib.js";
const seed = +(process.argv[2] ?? 1), steps = +(process.argv[3] ?? 6000), r = random(seed), report = new Report(), names = Object.keys(PORTS);
const c = [], cols = [], streams = [], dbn = `fuzz${seed}`;
for (const n of names) { const x = await connect(PORTS[n]); await x.db(dbn).dropDatabase(); c.push(x);
  const col = await x.db(dbn).createCollection("m", { changeStreamPreAndPostImages: { enabled: true } }); cols.push(col);
  await col.createIndexes([{ key: { "reactions.emoji": 1, "reactions.count": -1 } }, { key: { "reactions.users": 1 } }, { key: { mentions: 1, seq: -1 } }, { key: { "thread.latest.by": 1, seq: 1 } }, { key: { "meta.$**": 1 } }, { key: { seq: 1 } }]);
  const s = col.watch([], { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable", showExpandedEvents: true }); await s.tryNext(); streams.push(s); }
const sorted = (v) => (Array.isArray(v) ? v.map(sorted) : v && Object.getPrototypeOf(v) === Object.prototype ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, sorted(v[k])])) : v);
const U = ["u1", "u2", "u3", "u4", "u5"], E = [":a:", ":b:", ":c:"];
const num = () => r.pick([0, 1, 2, 3, 5, -1, new Double(1), new Double(2.5), Long.fromNumber(2), Long.fromNumber(3), new Double(-0), Decimal128.fromString("2"), new Double(NaN)]);
const odd = () => r.pick([null, "x", 7, true, [], {}, [1, [2]], { a: 1 }, new Date(5), num(), [null], "u1"]);
const reaction = () => (r.chance(0.04) ? odd() : { emoji: r.pick(E), users: r.some(U, r.int(4)), count: r.chance(0.1) ? num() : r.int(4), ...(r.chance(0.1) ? { by: r.some(U, 2).map((u) => ({ u, n: r.int(3) })) } : {}) });
const latest = () => ({ id: r.int(20), by: r.pick(U), seq: r.int(30) });
const doc = (_id) => ({ _id, seq: r.int(30), text: "t" + r.int(9), mentions: r.some(U, r.int(4)), reactions: Array.from({ length: r.int(5) }, reaction), ...(r.chance(0.6) ? { thread: { count: r.int(5), latest: Array.from({ length: r.int(4) }, latest), people: r.some(U, 2) } } : {}), ...(r.chance(0.5) ? { meta: { tags: r.some(["a", "b", "c"], 2), v: { n: num() }, "1": "one" } } : {}), ...(r.chance(0.1) ? { grid: [[1, 2], [3, [4, 5]]] } : {}) });
const path = () => r.pick(["reactions", "reactions.0", "reactions.1.users", "reactions.2.count", "reactions.0.users.1", "reactions.6", "reactions.$[].count", "reactions.$[].users", "reactions.$[r].count", "reactions.$[r].users", "reactions.$[r]", "reactions.$[r].by.$[b].n", "reactions.$[].by.$[b].n", "reactions.$", "reactions.$.count", "reactions.$.users", "thread.latest", "thread.latest.0.seq", "thread.latest.$[].seq", "thread.people", "thread.count", "thread", "meta.v.n", "meta.tags", "meta.1", "meta.1.0", "meta", "mentions", "mentions.3", "mentions.$[]", "grid.1.1.0", "grid.$[].0", "new.a.b", "new", "seq", "text"]);
const cond = () => r.pick([{ $gte: r.int(4) }, { $in: r.some(U, 2) }, r.pick(U), num(), { $ne: r.int(3) }, null, { $exists: false }, { $type: "number" }, { $not: { $lt: 2 } }]);
function push() {
  const o = { $each: Array.from({ length: r.int(4) }, () => r.pick([reaction, latest, () => r.pick(U), num, odd])()) };
  if (r.chance(0.5)) o.$slice = r.int(9) - 4; if (r.chance(0.4)) o.$position = r.int(9) - 4; if (r.chance(0.4)) o.$sort = r.pick([1, -1, { count: 1 }, { seq: -1, by: 1 }, { "users.0": -1 }, { emoji: 1 }]);
  return r.chance(0.3) ? r.pick(U) : o;
}
const ops = {
  $set: () => r.pick([odd, num, reaction, () => r.some(U, 3), () => r.int(5)])(), $unset: () => "", $inc: num, $mul: num, $min: () => r.pick([num, odd])(), $max: () => r.pick([num, odd])(),
  $push: push, $addToSet: () => (r.chance(0.5) ? r.pick([r.pick(U), num(), odd(), reaction()]) : { $each: [...r.some(U, 3), num(), num()] }), $pop: () => r.pick([1, -1]),
  $pull: () => r.pick([() => r.pick(U), () => ({ count: cond() }), () => ({ emoji: r.pick(E), count: cond() }), () => ({ $in: r.some(U, 2) }), num, () => ({ users: r.pick(U) }), () => ({ $gte: num() }), () => ({ $or: [{ seq: { $lt: 9 } }, { by: r.pick(U) }] })])(),
  $pullAll: () => [...r.some(U, 2), num()], $rename: () => r.pick(["new", "text2", "meta.t", "thread.x.y"]), $bit: () => ({ [r.pick(["and", "or", "xor"])]: r.pick([1, 6, Long.fromNumber(5)]) }), $currentDate: null,
};
delete ops.$currentDate;
const arr = (x) => ({ $cond: [{ $isArray: `$${x}` }, `$${x}`, []] });
const stage = () => r.pick([
  () => ({ $set: { reactions: { $filter: { input: arr("reactions"), cond: { $ne: ["$$this.emoji", r.pick(E)] } } } } }),
  () => ({ $set: { reactions: { $map: { input: arr("reactions"), in: { $cond: [{ $eq: [{ $type: "$$this" }, "object"] }, { $mergeObjects: ["$$this", { count: { $cond: [{ $isArray: "$$this.users" }, { $size: { $ifNull: ["$$this.users", []] } }, 0] } }] }, "$$this"] } } } } }),
  () => ({ $set: { mentions: { $slice: [arr("mentions"), 1 + r.int(3)] } } }), () => ({ $set: { mentions: { $concatArrays: [arr("mentions"), [r.pick(U)]] } } }), () => ({ $set: { "reactions.count": r.int(5) } }), () => ({ $set: { "reactions.users": { $literal: [] } } }),
  () => ({ $unset: r.pick(["reactions.by", "thread.latest", "meta.v", "meta.1", "text", ["seq", "reactions.count"]]) }), () => ({ $set: { "meta.v": { n: num() }, "thread.count": { $size: arr("reactions") } } }), () => ({ $set: { mentions: { $reverseArray: arr("mentions") } } }), () => ({ $set: { mentions: { $setUnion: [arr("mentions"), [r.pick(U)]] } } }),
  () => ({ $replaceWith: { $mergeObjects: ["$$ROOT", { seq: r.int(30), note: r.pick(["$text", "$$REMOVE", "$reactions.emoji"]) }] } }), () => ({ $set: { "thread.latest": { $sortArray: { input: arr("thread.latest"), sortBy: { seq: r.pick([1, -1]) } } } } }), () => ({ $project: { text: 0, "reactions.users": 0 } }), () => ({ $set: { reactions: { $slice: [arr("reactions"), 2] } } }),
])();
const leaf = () => r.pick([
  () => ({ "reactions.emoji": r.pick(E) }), () => ({ "reactions.users": cond() }), () => ({ "reactions.count": cond() }), () => ({ reactions: { $elemMatch: { emoji: r.pick(E), count: cond() } } }), () => ({ reactions: { $elemMatch: { users: r.pick(U), count: cond() } } }), () => ({ reactions: { $size: r.int(4) } }),
  () => ({ mentions: cond() }), () => ({ mentions: { $all: r.some(U, 2) } }), () => ({ "thread.latest.by": cond() }), () => ({ "thread.latest": { $elemMatch: { by: r.pick(U), seq: { $gt: r.int(30) } } } }), () => ({ seq: { $gte: r.int(20), $lt: 10 + r.int(20) } }), () => ({ "meta.v.n": cond() }), () => ({ "meta.tags": r.pick(["a", "b"]) }),
  () => ({ "reactions.users.0": r.pick(U) }), () => ({ "reactions.1.count": cond() }), () => ({ reactions: { $not: { $elemMatch: { count: { $gt: 1 } } } } }), () => ({ "meta.1": "one" }), () => ({ $expr: { $gt: [{ $size: arr("mentions") }, r.int(3)] } }),
])();
const filter = () => { const k = r(); return k < 0.5 ? leaf() : k < 0.75 ? { $and: [leaf(), leaf()] } : k < 0.92 ? { $or: [leaf(), leaf()] } : { $nor: [leaf(), leaf()] }; };
const NDOC = 40, all = async (kind, input, g) => { const [a, b] = await Promise.all(cols.map((x) => outcome(() => g(x)))); return report.check(!a.error && !b.error ? kind : a.error?.code === b.error?.code ? "only the words of an error" : `error codes ${a.error?.code}/${b.error?.code}`, input, a, b); };
for (let i = 0; i < NDOC; i++) { const d = doc(i); await all("insert", d, (x) => x.insertOne(d)); }
const resync = async (i) => { const d = await cols[0].findOne({ _id: i }); for (const x of cols) { await x.deleteOne({ _id: i }); if (d) await x.insertOne(d); } }; // on both, so that the streams stay alike
let seen = 0, mark = 0;
// What the streams tell about the change just made. A document written afterwards marks the end.
async function told(input, sure = true) {
  const end = `mark${mark++}`, got = await Promise.all(cols.map(async (x, i) => { await x.insertOne({ _id: end }); const l = []; for (;;) { const e = event(await streams[i].next()); if (e.documentKey?._id === end) return l; if (!String(e.documentKey?._id).startsWith("mark")) l.push(e); } }));
  // An update of many documents may take them in any order.
  for (const l of got) l.sort((a, b) => (show(a.documentKey) < show(b.documentKey) ? -1 : show(a.documentKey) > show(b.documentKey) ? 1 : 0));
  await Promise.all(cols.map((x) => x.deleteOne({ _id: end }))); seen += got[0].length; if (!sure) return;
  if (!report.check("number of events", input, got[0].length, got[1].length)) return;
  got[0].forEach((e, i) => { const { updateDescription: d, ...x } = e, { updateDescription: k, ...y } = got[1][i], more = { ...input, before: e.fullDocumentBeforeChange };
    report.check(show(sorted(x)) === show(sorted(y)) ? "event, order of fields only" : `event ${e.operationType}`, more, x, y); if (d || k) report.check("update description" + (show(k?.updatedFields) === "{}" && !k?.removedFields.length ? " empty" : ""), more, d, k); });
}
for (const x of cols) await x.deleteMany({ _id: "none" }); await told({});
for (let i = 0; i < steps; i++) {
  const _id = r.int(NDOC), k = r();
  if (k < 0.03) { const d = doc(_id); await all("replace", d, (x) => x.replaceOne({ _id }, d, { upsert: true })); }
  else if (k < 0.62) {
    let u, o = {}, kind; const q = { _id };
    if (k < 0.45) { u = {}; const used = []; for (let j = 0, n = r.chance(0.75) ? 1 : 2; j < n; j++) { const op = r.pick(Object.keys(ops)), p = path(); (u[op] ??= {})[p] = ops[op](); used.push(op); }
      kind = "update " + used.sort().join("+"); const s = show(u), af = []; if (s.includes("$[r]")) af.push(r.pick([{ "r.emoji": r.pick(E) }, { "r.count": cond() }, { "r.users": r.pick(U) }, { r: { $type: "object" } }])); if (s.includes("$[b]")) af.push({ "b.n": { $gte: 1 } }); if (af.length) o.arrayFilters = af;
      if (s.includes(".$\"") || s.includes(".$.")) Object.assign(q, r.pick([{ "reactions.emoji": r.pick(E) }, { reactions: { $elemMatch: { emoji: r.pick(E), count: { $gte: 1 } } } }, { "reactions.users": r.pick(U) }]));
    } else { u = Array.from({ length: 1 + r.int(2) }, stage); kind = "pipeline"; }
    const before = await cols[0].findOne({ _id });
    await all(kind, { q, u, o, before }, (x) => x.updateOne(q, u, o));
    if (!(await all("document after " + kind, { q, u, o, before }, (x) => x.findOne({ _id })))) await resync(_id); await told({ q, u, o });
  } else if (k < 0.72) { const q = filter(), o = { sort: r.pick([{ seq: 1, _id: 1 }, { "reactions.count": -1, _id: 1 }, { "thread.latest.seq": 1, _id: -1 }]), limit: r.pick([0, 3, 10]), skip: r.pick([0, 0, 2]), projection: r.pick([{}, { reactions: { $slice: [r.int(5) - 2, 2] } }, { reactions: { $elemMatch: { count: { $gte: 1 } } } }, { "reactions.users": 1 }, { "thread.latest": { $slice: -1 }, seq: 1 }, { n: { $size: arr("mentions") }, _id: 1 }]) };
    await all("find", { q, o }, (x) => x.find(q, o).toArray()); }
  else if (k < 0.78) { const q = filter(); await all("count", q, (x) => x.countDocuments(q)); }
  else if (k < 0.82) { const p = r.pick(["reactions.users", "reactions.count", "mentions", "meta.v.n", "thread.latest.by"]), q = r.chance(0.5) ? {} : filter(); await all("distinct", { p, q }, (x) => x.distinct(p, q)); }
  else if (k < 0.9) { const q = filter(), g = r.pick([
      [{ $unwind: { path: "$reactions", includeArrayIndex: "i", preserveNullAndEmptyArrays: r.chance(0.5) } }, { $group: { _id: "$reactions.emoji", n: { $sum: "$reactions.count" }, i: { $max: "$i" }, who: { $addToSet: "$reactions.users" } } }, { $set: { who: { $sortArray: { input: "$who", sortBy: 1 } } } }, { $sort: { _id: 1 } }],
      [{ $lookup: { from: "m", localField: "mentions", foreignField: "reactions.users", as: "x", pipeline: [{ $sort: { _id: 1 } }, { $project: { seq: 1 } }, { $limit: 3 }] } }, { $sort: { _id: 1 } }, { $project: { x: 1 } }],
      [{ $sort: { seq: -1, _id: 1 } }, { $group: { _id: { $size: arr("mentions") }, first: { $first: "$text" }, l: { $push: "$_id" }, t: { $topN: { n: 2, sortBy: { seq: 1, _id: 1 }, output: "$reactions.emoji" } } } }, { $sort: { _id: 1 } }],
      [{ $setWindowFields: { partitionBy: "$text", sortBy: { seq: 1, _id: 1 }, output: { a: { $push: "$seq", window: { documents: [-1, 1] } }, s: { $sum: "$thread.count", window: { range: [-5, 0] } } } } }, { $sort: { _id: 1 } }, { $project: { a: 1, s: 1 } }]]);
    if (g[0].$setWindowFields) g[0].$setWindowFields.sortBy = g[0].$setWindowFields.output.s && { seq: 1 }, g[0].$setWindowFields.output.a = { $min: "$_id", window: { range: [-2, 2] } };
    await all("aggregate", { q, g }, (x) => x.aggregate([{ $match: q }, ...g]).toArray()); }
  else if (k < 0.95) { const q = { $and: [filter(), { $expr: { $isArray: "$reactions" } }] }, u = r.pick([{ $inc: { "reactions.$[r].count": 1 } }, { $addToSet: { "reactions.$[r].users": r.pick(U) } }]), o = { arrayFilters: [{ "r.emoji": r.pick(E), "r.users": { $type: "array" }, "r.count": { $type: "number" } }] }; const docs = () => cols[0].find().sort({ _id: 1 }).toArray(), before = await docs();
    const [m, k2] = await Promise.all(cols.map((x) => outcome(() => x.updateMany(q, u, o)))), both = m.error && k2.error;
    // One that stops at an error has changed the documents it met before, and the order of those is up to the server.
    if (both) report.same++; else report.check(m.error || k2.error ? `updateMany fails on one only ${m.error?.code}/${k2.error?.code}` : "updateMany", { q, u, o }, m, k2);
    const after = await docs(), theirs = await cols[1].find().sort({ _id: 1 }).toArray();
    for (let j = 0; j < after.length; j++) if (both || m.error || k2.error ? show(after[j]) !== show(theirs[j]) : !report.check("document after updateMany", { q, u, o, before: before[j] }, after[j], theirs[j])) await resync(after[j]._id); await told({ q, u, o }, !both); }
  else { const q = { _id: NDOC + r.int(50), ...leaf() }, u = { [r.pick(["$set", "$setOnInsert"])]: { seq: r.int(30) }, $push: { "thread.people": r.pick(U) } }; await all("upsert", { q, u }, async (x) => [await x.updateOne(q, u, { upsert: true }), await x.findOneAndDelete({ _id: q._id })]); }
}
await all("everything", {}, (x) => x.find().sort({ _id: 1 }).toArray());
console.log(`seed ${seed}, ${seen} events`); for (let i = 0; i < 2; i++) console.log(`${names[i]}: ${await who(c[i])}`); report.print(1200);
for (const x of c) { await x.db(dbn).dropDatabase(); await x.close(); }
process.exit(report.kinds.size ? 1 : 0);
