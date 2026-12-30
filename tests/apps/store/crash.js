// The same edits on both databases, while KalkiDB is killed in the middle of them. The driver repeats what was not answered, so each edit
// has to count exactly once. Then compares the data, the counts by index, and a change stream resumed from before.
//   CRASH="command that kills and restarts KalkiDB" node crash.js [seed] [rounds]
import { exec } from "node:child_process";
import { setup } from "./app/setup.js";
import { compare, connect, load, makeData, oid, random, show, dec } from "./common.js";
const seed = Number(process.argv[2] ?? 1), rounds = Number(process.argv[3] ?? 6), r = random(seed), dbName = "store_crash", SIZE = 4000;
const data = makeData(random(seed), { products: SIZE, orders: 6000, customers: 300, reviews: 0 }); const clients = [await connect("mongodb", true), await connect("kalkidb", true)], dbs = clients.map((c) => c.db(dbName));
for (const p of data.products) if (r.chance(0.3)) p.manual = "page ".repeat(r.int(900, 6000));
for (const d of dbs) { await setup(d); await d.command({ collMod: "products", validationLevel: "off" }); await load(d, data); }
const tokens = []; for (const d of dbs) { const s = d.watch(); await s.tryNext(); tokens.push(s.resumeToken); await s.close(); }
const except = new Set(); let bad = 0, unsure = 0, edits = 0; const say = (...x) => { bad++; console.log("DIFF", ...x); };
for (let round = 1; round <= rounds; round++) {
  const ids = r.some(Array.from({ length: SIZE }, (_, i) => i + 1), 1500), jobs = ids.map((i) => r.pick([
    ["products", { _id: oid(1, i) }, { $inc: { "variants.0.stock": 1, version: 1 } }], ["products", { _id: oid(1, i) }, { $set: { "spec.color": r.pick(["red", "blue"]) }, $push: { seen: round } }],
    ["products", { _id: oid(1, i) }, { $set: { manual: "new " .repeat(r.int(1, 5000)) } }], ["products", { _id: oid(1, i) }, [{ $set: { price: { $add: ["$price", dec("0.01")] } } }]],
    ["orders", { _id: oid(3, i) }, { $set: { status: r.pick(["paid", "delivered"]) }, $inc: { version: 1 } }], ["orders", { _id: oid(3, i) }, null], ["orders", { _id: oid(5, round * 10000 + i) }, { $inc: { n: 1 }, $setOnInsert: { number: round * 100000 + i } }]]));
  let done = 0; const lost = [];
  const go = async (d, list, at) => { const q = [...list]; await Promise.all(Array.from({ length: 24 }, async () => { let j; while ((j = q.pop())) { const c = d.collection(j[0]); try { if (j[2]) await c.updateOne(j[1], j[2], { upsert: j[1]._id.toHexString().startsWith("00000005") }); else await c.deleteOne(j[1]); } catch (e) { lost.push([j, e.message]); } if (++done === at) exec(process.env.CRASH); } })); };
  await go(dbs[1], jobs, r.int(50, 1300)); const skip = new Set(lost.map((l) => l[0])); unsure += lost.length; edits += jobs.length;
  if (lost.length) console.log("not repeated by the driver:", lost.length, lost[0][1]);
  await go(dbs[0], jobs.filter((j) => !skip.has(j)), -1); for (const j of skip) except.add(String(j[1]._id));
  for (const c of ["products", "orders"]) { const [a, b] = await Promise.all(dbs.map(async (d) => new Map((await d.collection(c).find().toArray()).map((x) => [String(x._id), x]))));
    let n = 0, first; for (const k of new Set([...a.keys(), ...b.keys()])) if (!except.has(k)) { const d = compare(a.get(k), b.get(k)); if (d) { n++; first ??= [k, d]; } } if (n) say(`round ${round}: ${n} documents of ${c}`, show(first).slice(0, 500));
    const v = await dbs[1].command({ validate: c, full: true }); if (!v.valid) say("validate", c, show(v.errors).slice(0, 500)); }
  if (!except.size) for (const [c, k] of [["orders", "status"], ["products", "category"], ["products", "spec.color"]]) { const q = [{ $sortByCount: "$" + k }, { $sort: { _id: 1 } }]; const [a, b] = await Promise.all(dbs.map((d) => d.collection(c).aggregate(q).toArray())); if (compare(a, b)) say("count by", k); }
}
const seen = []; for (const [i, d] of dbs.entries()) { await d.collection("the_end").insertOne({ _id: seed }); const s = d.watch([], { resumeAfter: tokens[i], batchSize: 1000 }), m = new Map(); let n = 0; for (;;) { const e = await s.next(); if (e.ns.coll === "the_end" && e.operationType === "insert") break; n++; const k = e.ns.coll + show(e.documentKey ?? 0); m.set(k, [...(m.get(k) ?? []), { t: e.operationType, u: e.updateDescription }]); } await s.close(); seen.push([n, m]); }
let ev = 0, one; if (!unsure) for (const k of new Set([...seen[0][1].keys(), ...seen[1][1].keys()])) { const d = compare(seen[0][1].get(k), seen[1][1].get(k)); if (d) { ev++; one ??= [k, d]; } } if (ev) say("events of", ev, "documents", show(one).slice(0, 600));
console.log(`seed ${seed}: ${rounds} kills, ${edits} edits, ${unsure} not answered, ${seen.map((x) => x[0])} events after resuming, ${bad} differences`); process.exit(bad ? 1 : 0);
