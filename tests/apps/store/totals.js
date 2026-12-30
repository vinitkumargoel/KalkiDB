// Clients move stock between products while others add it all up in snapshots, by columns, by index and one by one. The sum never changes.
//   node totals.js mongodb|kalkidb [seconds]
import { connect, random } from "./common.js";
const which = process.argv[2] ?? "kalkidb", seconds = Number(process.argv[3] ?? 15), client = await connect(which), db = client.db("store_totals"), c = db.collection("stock"), N = 8000, SUM = N * 100;
await db.dropDatabase(); await c.createIndexes([{ key: { shop: 1, qty: 1 } }, { key: { bin: 1 } }]);
await c.insertMany(Array.from({ length: N }, (_, i) => ({ _id: i, shop: "s" + (i % 40), bin: i % 900, qty: 100, lots: [{ q: 60 }, { q: 40 }], note: i % 5 ? "x" : "long ".repeat(1200) })));
await db.collection("shops").insertMany(Array.from({ length: 40 }, (_, i) => ({ _id: "s" + i })));
const until = Date.now() + seconds * 1000, n = { moves: 0, conflicts: 0, reads: 0 }, bad = {};
const move = async (r) => { const s = client.startSession(); while (Date.now() < until) { const [a, b, q] = [r.int(0, N - 1), r.int(0, N - 1), r.int(1, 5)]; if (a === b) continue; s.startTransaction();
  try { await c.updateOne({ _id: a }, { $inc: { qty: -q, "lots.0.q": -q } }, { session: s }); await c.updateOne({ _id: b }, { $inc: { qty: q, "lots.0.q": q }, ...(r.chance(0.3) && { $set: { shop: "s" + r.int(0, 39) } }) }, { session: s }); await s.commitTransaction(); n.moves++; } catch (e) { n.conflicts++; await s.abortTransaction().catch(() => {}); } } };
const sum = { $group: { _id: null, t: { $sum: "$qty" }, n: { $sum: 1 } } }, by = [{ $group: { _id: "$shop", t: { $sum: "$qty" }, n: { $sum: 1 } } }, { $group: { _id: null, t: { $sum: "$t" }, n: { $sum: "$n" } } }];
const reads = { all: ["stock", [sum]], byShop: ["stock", by], byIndex: ["stock", [{ $match: { shop: { $gte: "" } } }, { $project: { _id: 0, shop: 1, qty: 1 } }, sum]], lots: ["stock", [{ $unwind: "$lots" }, { $group: { _id: null, t: { $sum: "$lots.q" }, n: { $sum: 0.5 } } }]],
  lookup: ["shops", [{ $lookup: { from: "stock", localField: "_id", foreignField: "shop", as: "s" } }, { $unwind: "$s" }, { $group: { _id: null, t: { $sum: "$s.qty" }, n: { $sum: 1 } } }]], facet: ["stock", [{ $facet: { a: [{ $match: { qty: { $gte: 100 } } }, sum], b: [{ $match: { qty: { $lt: 100 } } }, sum] } }, { $project: { x: { $concatArrays: ["$a", "$b"] } } }, { $unwind: "$x" }, { $group: { _id: null, t: { $sum: "$x.t" }, n: { $sum: "$x.n" } } }]] };
const read = async (r) => { while (Date.now() < until) { const k = r.pick(Object.keys(reads)), [coll, p] = reads[k], tx = r.chance(0.5), s = client.startSession(tx ? {} : { snapshot: true });
  try { if (tx) s.startTransaction({ readConcern: { level: "snapshot" } }); const [x] = await db.collection(coll).aggregate(p, { session: s }).toArray();
    const cur = r.chance(0.3) ? (await c.find({}, { session: s, batchSize: 500, projection: { qty: 1 } }).toArray()).reduce((t, d) => t + d.qty, 0) : SUM; if (tx) await s.commitTransaction(); n.reads++;
    if (x.t !== SUM || x.n !== N) bad[k + (tx ? " tx" : " snapshot")] = [(bad[k + (tx ? " tx" : " snapshot")]?.[0] ?? 0) + 1, x]; if (cur !== SUM) bad["cursor"] = [(bad.cursor?.[0] ?? 0) + 1, cur];
  } catch (e) { const m = "error " + (e.codeName ?? e.message); bad[m] = [(bad[m]?.[0] ?? 0) + 1]; } finally { await s.endSession(); } } };
await Promise.all([...Array(8).keys()].map((i) => move(random(i))).concat([...Array(8).keys()].map((i) => read(random(100 + i)))));
console.log(which, JSON.stringify(n), Object.keys(bad).length ? "BROKEN " + JSON.stringify(bad) : "every sum right"); await db.dropDatabase(); process.exit(Object.keys(bad).length ? 1 : 0);
