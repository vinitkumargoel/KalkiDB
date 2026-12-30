// Several clients whose transactions overlap, step by step in the same order on both databases, with random commands inside them,
// and a change stream that watches everything. Compares every answer, every event and the data.   node sessions.js [seed] [seconds]
import { setup } from "./app/setup.js";
import { commands } from "./commands.js";
import { attempt, compare, connect, harmless, load, makeData, makeOrder, makeProduct, oid, random, show } from "./common.js";
const seed = Number(process.argv[2] ?? 1), seconds = Number(process.argv[3] ?? 40), SIZE = Number(process.env.SIZE ?? 400), r = random(seed), dbName = "store_tx" + seed;
const data = makeData(random(seed), { products: SIZE, orders: SIZE * 2, customers: 300, reviews: 0 }), { names, filter, sortBy, pipeline, edit } = commands(r, data, SIZE);
const clients = [await connect("mongodb", true), await connect("kalkidb", true)], dbs = clients.map((c) => c.db(dbName));
for (const d of dbs) { await setup(d); await d.command({ collMod: "products", validationLevel: "off", changeStreamPreAndPostImages: { enabled: true } }); await load(d, data); }
const events = [[], []], ends = [];
for (const [i, d] of dbs.entries()) { const s = d.watch([], { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable", showExpandedEvents: true, batchSize: 500 }); await s.tryNext(); ends.push((async () => { for (;;) { const e = await s.next(); if (e.ns?.coll === "the_end") return s.close(); events[i].push(e); } })()); }
const S = [0, 1, 2].map(() => ({ s: clients.map((c) => c.startSession({ causalConsistency: false })), open: false, dirty: false }));
const kinds = new Map(), small = {}, log = []; let n = 0, committed = 0, failed = 0;
const bag = (x) => x.ok && Array.isArray(x.ok) ? { ok: x.ok.map(show).sort() } : x;
async function both(what, f, loose) {
  const [a, b] = await Promise.all([0, 1].map((i) => attempt(() => f(dbs[i], i)))); n++; log.push(what); if (log.length > 12) log.shift();
  let d = compare(a, b); if (d && loose) d = compare(bag(a), bag(b));
  const h = d && (harmless(a, b) ?? harmless(bag(a), bag(b))); if (h) small[h] = (small[h] ?? 0) + 1;
  else if (d) { const k = what.op + "|" + (d.path ?? "").replace(/\d+/g, "N"), e = kinds.get(k) ?? { times: 0, what, d, a: a.error ?? a.ok?.length ?? a.ok, b: b.error ?? b.ok?.length ?? b.ok, before: log.slice(0, -1) }; e.times++; kinds.set(k, e); }
  return a;
}
let fresh = 0; const until = Date.now() + seconds * 1000;
while (Date.now() < until && kinds.size < 12) {
  const t = r.pick([null, ...S, ...S]), who = t ? S.indexOf(t) : -1, k = r.f();
  if (t && !t.open) { if (r.chance(0.5)) { t.s.forEach((s) => s.startTransaction({ readConcern: { level: "snapshot" } })); t.open = true; } else continue; }
  const o = (i) => (t ? { session: t.s[i] } : {}), c = r.pick(["products", "orders"]), base = { who, c };
  if (t && k < 0.12) { const go = r.chance(0.7); const x = await both({ ...base, op: go ? "commit" : "abort" }, (_, i) => t.s[i][go ? "commitTransaction" : "abortTransaction"]().then(() => 1)); if (go && x.ok) committed++; t.open = false; continue; }
  let x;
  if (k < 0.5 && (t || !S.some((s) => s.open))) {
    const w = r.f();
    if (w < 0.6) { let [f, u, op] = edit(c); if (f._id === undefined) f = { _id: c === "products" ? oid(1, r.int(1, 30)) : oid(3, r.int(1, 30)) }; else if (r.chance(0.6)) f = { _id: c === "products" ? oid(1, r.int(1, 30)) : oid(3, r.int(1, 30)) };
      x = r.chance(0.5) ? await both({ ...base, op: "update", f, u, o: op }, (d, i) => d.collection(c).updateOne(f, u, { ...op, ...o(i) }).then((y) => ({ m: y.matchedCount, n: y.modifiedCount })))
        : await both({ ...base, op: "findAndModify", f, u, o: op }, (d, i) => d.collection(c).findOneAndUpdate(f, u, { ...op, ...o(i), returnDocument: "after" })); }
    else if (w < 0.72) { const id = r.chance(0.3) ? r.int(1, 30) : 50000 + ++fresh, doc = c === "products" ? makeProduct(r, id) : makeOrder(r, id, data.products, 300); x = await both({ ...base, op: "insert", id }, (d, i) => d.collection(c).insertOne(doc, o(i)).then(() => 1)); }
    else if (w < 0.82) { const f = { _id: c === "products" ? oid(1, r.int(1, 30)) : oid(3, r.int(1, 30)) }; x = await both({ ...base, op: "delete", f }, (d, i) => d.collection(c).deleteOne(f, o(i)).then((y) => y.deletedCount)); }
    else if (w < 0.92) { const ids = r.some(Array.from({ length: 40 }, (_, i) => i + 1), 4), us = ids.map(() => { let e = edit(c); return e; }), ordered = r.chance(0.5);
      const ops = ids.map((id, j) => { const _id = c === "products" ? oid(1, id) : oid(3, id); return r.pick([{ updateOne: { filter: { _id }, update: us[j][1], ...us[j][2] } }, { deleteOne: { filter: { _id } } }, { updateOne: { filter: { _id: oid(9, id) }, update: { $set: { status: "x" }, $setOnInsert: c === "products" ? { sku: "N" + id, "variants": [{ code: "N" + id }] } : { number: id } }, upsert: true } }, { insertOne: { document: c === "products" ? makeProduct(r, id) : makeOrder(r, id, data.products, 300) } }]); });
      x = await both({ ...base, op: "bulk", ops, ordered }, (d, i) => d.collection(c).bulkWrite(ops, { ordered, ...o(i) }).then((y) => [y.insertedCount, y.matchedCount, y.modifiedCount, y.deletedCount, y.upsertedCount], (e) => { const y = e.result; if (!y || t) throw e; return [e.code, y.insertedCount, y.matchedCount, y.modifiedCount, y.deletedCount, y.upsertedCount, e.writeErrors?.map?.((q) => [q.index, q.code])]; })); }
    else if (!t) { const p = [{ $match: filter("orders") }, { $sort: { _id: 1 } }, { $unwind: "$items" }, { $group: { _id: "$items.sku", units: { $sum: "$items.qty" }, last: { $max: "$placedAt" } } }, { $merge: { into: "sales", whenMatched: [{ $set: { units: { $add: ["$units", "$$new.units"] }, last: { $max: ["$last", "$$new.last"] } } }], whenNotMatched: "insert" } }]; x = await both({ ...base, op: "merge", p }, (d) => d.collection("orders").aggregate(p).toArray()); }
    else continue;
  } else if (k < 0.7) { const f = filter(c), q = { sort: { ...sortBy(c), _id: 1 }, limit: r.pick([1, 10, 1000]) }; x = await both({ ...base, op: "find", f, q }, (d, i) => d.collection(c).find(f, { ...q, batchSize: r.pick([2, 100]), ...o(i) }).toArray()); }
  else if (k < 0.85) { const p = pipeline(c); x = await both({ ...base, op: "aggregate", p }, (d, i) => d.collection(c).aggregate(p, o(i)).toArray(), true); }
  else if (k < 0.92) { const p = [{ $match: filter("orders") }, { $sort: { _id: 1 } }, { $limit: 20 }, { $lookup: { from: "products", localField: "items.sku", foreignField: "sku", as: "p", pipeline: [{ $sort: { _id: 1 } }, { $project: { name: 1, variants: 1 } }] } }]; x = await both({ ...base, op: "lookup", p }, (d, i) => d.collection("orders").aggregate(p, o(i)).toArray()); }
  else if (k < 0.96) { const w = r.pick(["running", "cotton steel", '"solid classic"']); x = await both({ ...base, op: "text", w }, (d, i) => d.collection("products").find({ $text: { $search: w } }, { projection: { s: { $meta: "textScore" } }, ...o(i) }).sort({ s: { $meta: "textScore" }, _id: 1 }).toArray()); }
  else { const x1 = r.pick(names[c]), f = filter(c); x = await both({ ...base, op: "distinct", x1, f }, (d, i) => d.collection(c).distinct(x1, f, o(i)), true); }
  // an error ends the transaction on both; otherwise compare what each leaves behind
  if (t && x?.error) { failed++; await both({ ...base, op: "abort after " + x.error.code }, (_, i) => t.s[i].abortTransaction().then(() => 1)); t.open = false; }
}
for (const t of S) if (t.open) await both({ op: "last commit" }, (_, i) => t.s[i].commitTransaction().then(() => 1));
for (const d of dbs) await d.collection("the_end").insertOne({ _id: 1 });
await Promise.race([Promise.all(ends), new Promise((q) => setTimeout(q, 15000))]);
for (const c of ["products", "orders", "sales"]) { const [a, b] = await Promise.all(dbs.map((d) => d.collection(c).find().sort({ _id: 1 }).toArray())); for (let i = 0; i < Math.max(a.length, b.length); i++) { const d = compare(a[i], b[i]); if (d && !harmless(a[i], b[i])) { kinds.set("data " + c, { times: 1, what: { op: "data " + c }, d }); break; } } }
// Events of one document have to come in the same order; those of several documents of one command may not.
const per = events.map((l) => { const m = new Map(); for (const e of l) { const { _id, clusterTime, wallTime, lsid, txnNumber, collectionUUID, ...x } = e, k = x.ns?.coll + show(x.documentKey ?? 0); m.set(k, [...(m.get(k) ?? []), { ...x, tx: !!txnNumber, names: Object.keys(e) }]); } return m; });
for (const [k, a] of per[0]) { const b = per[1].get(k) ?? []; for (let i = 0; i < Math.max(a.length, b.length); i++) { const d = compare(a[i], b[i]); if (d && !harmless(a[i], b[i])) { const q = "event " + (d.path ?? "").replace(/\d+/g, "N"); const e = kinds.get(q) ?? { times: 0, what: { op: "event", k, i, type: a[i]?.operationType }, d, a: a[i]?.updateDescription, b: b[i]?.updateDescription }; e.times++; kinds.set(q, e); break; } } }
if (per[1].size !== per[0].size) kinds.set("documents with events", { times: 1, what: {}, d: { mongodb: per[0].size, kalkidb: per[1].size } });
console.log(`seed ${seed}: ${n} steps, ${committed} transactions committed, ${failed} ended by an error, ${events.map((e) => e.length)} events, ${kinds.size} kinds of difference, besides ${show(small)}`);
for (const e of kinds.values()) console.log("DIFF x" + e.times, show(e.what).slice(0, 700), "\n    ", show(e.d).slice(0, 700), "\n    ", show(e.a ?? "").slice(0, 400), show(e.b ?? "").slice(0, 400), process.env.LOG ? "\n" + (e.before ?? []).map((x) => "      " + show(x).slice(0, 300)).join("\n") : "");
for (const d of dbs) await d.dropDatabase(); process.exit(kinds.size ? 1 : 0);
