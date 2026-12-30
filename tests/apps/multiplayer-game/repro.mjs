// The differences found, each as small as it gets: node repro.mjs [number]     Ends with 1 while some are there.
import { open, show, failure, Rng } from "./lib.mjs";
const only = process.argv[2], sides = [["MongoDB", await open("mongodb")], ["KalkiDB", await open("kalkidb")]]; let left = 0;
const say = (x) => typeof x === "string" ? x : JSON.stringify(x), attempt = async (f) => { try { return await f(); } catch (e) { const x = failure(e); return `error ${x.failed}: ${x.text}`; } };
async function both(n, title, f) {
  if (only && n.split(".")[0] !== only) return; const out = []; for (const [, client] of sides) { const c = client.db("game_repro").collection("c"); await c.drop().catch(() => {}); out.push(say(await attempt(() => f(c)))); }
  const same = out[0] === out[1]; if (!same) left++; console.log(`${n} ${same ? "same     " : "DIFFERENT"} ${title}`); if (!same) sides.forEach(([w], i) => console.log(`      ${w}: ${out[i].slice(0, 400)}`));
}
const bags = { _id: 1, bags: [{ id: "main", items: [{ uid: "a", qty: 1 }, { uid: "b", qty: 2 }] }, { id: "stash", items: [{ uid: "c", qty: 3 }] }] };

// 1. Two fields of one index or sort go through the same list, one of them by a place in it and then through a second list
await both("1.1", "insert with an index on {'bags.0.items.uid': 1, 'bags.id': 1}", async (c) => { await c.createIndex({ "bags.0.items.uid": 1, "bags.id": 1 }); await c.insertOne(bags); return "inserted"; });
await both("1.2", "sort by {'bags.0.items.qty': 1, 'bags.id': 1}", async (c) => { await c.insertMany([bags, { _id: 2 }]); return (await c.find().sort({ "bags.0.items.qty": 1, "bags.id": 1 }).toArray()).map((d) => d._id); });
await both("1.3", "the other way round: KalkiDB takes an index that MongoDB refuses, {'bags.items.qty': 1, 'bags.0.items.0.qty': 1}", async (c) => { await c.createIndex({ "bags.items.qty": 1, "bags.0.items.0.qty": 1 }); await c.insertOne(bags); return "inserted"; });
// 2. A null that nothing in the filter allows
await both("2.1", "distinct('guild', {guild: {$exists: true}}) with a sparse index on {guild: 1, rating: -1}", async (c) => { await c.createIndex({ guild: 1, rating: -1 }, { sparse: true }); await c.insertMany([{ guild: "a", rating: 1 }, { rating: 2 }]); return c.distinct("guild", { guild: { $exists: true } }); });
// 3. Two paths of an update that meet in a list of a list, one by number and one by filter
await both("3.1", "$set 'bags.$[].items.0.new' and 'bags.$[b].items.$[i].qty'", async (c) => { await c.insertOne(bags); await c.updateOne({ _id: 1 }, { $set: { "bags.$[].items.0.new": true, "bags.$[b].items.$[i].qty": 9 } }, { arrayFilters: [{ "b.id": "main" }, { "i.uid": "b" }] }); return (await c.findOne()).bags; });
await both("3.2", "the same with a number error beside it: which error is told", async (c) => { await c.insertOne(bags); await c.updateOne({ _id: 1 }, { $set: { "bags.$[].items.0.new": true }, $inc: { "bags.$[b].items.$[].uid": 1 } }, { arrayFilters: [{ "b.id": "main" }] }); return "updated"; });
await both("3.3", "$set 'bags.$[].items.$[i].qty' and 'bags.$[b].items.$[i].qty' where no item fits i", async (c) => { await c.insertOne(bags); await c.updateOne({ _id: 1 }, { $set: { "bags.$[].items.$[i].qty": 8, "bags.$[b].items.$[i].qty": 9 } }, { arrayFilters: [{ "b.id": "main" }, { "i.uid": "none" }] }); return "updated"; });
// 4. A "$" below a filter that takes nothing
await both("4.1", "$set 'bags.$[b].items.$.qty' where no bag fits b, and the filter has no match in a list", async (c) => { await c.insertOne(bags); const r = await c.updateOne({ _id: 1 }, { $set: { "bags.$[b].items.$.qty": 9 } }, { arrayFilters: [{ "b.id": "none" }] }); return [r.matchedCount, r.modifiedCount]; });
// 5. Reports side by side
if (!only || only === "5") {
  const pipe = [{ $unwind: "$bags" }, { $unwind: "$bags.items" }, { $group: { _id: { d: "$bags.items.def", r: "$bags.items.rarity" }, n: { $sum: 1 } } }], res = [];
  for (const [w, client] of sides) { const c = client.db("game_repro").collection("inv"); await c.drop().catch(() => {}); const item = (i) => ({ uid: `u${i}`, def: `d${i * 7 % 60}`, rarity: "abcde"[i % 5], qty: 1, dur: { cur: 100, max: 100 }, affixes: [{ k: "str", v: 3 }], sockets: [{ gem: { def: "g1", lvl: 2, runes: [{ r: "ka", p: 3 }] } }] }); for (let k = 0; k < 20000; k += 1000) await c.insertMany([...Array(1000)].map((_, j) => ({ _id: k + j, bags: [{ id: "main", items: [0, 1, 2, 3].map((x) => item((k + j) * 9 + x)) }, { id: "craft", items: [...Array((k + j) % 9)].map((_, x) => item((k + j) * 9 + 4 + x)) }] })));
    const o = []; for (const many of [1, 4]) { let n = 0; const t = performance.now(); await Promise.all([...Array(many)].map(async () => { while (performance.now() - t < 4000) { await c.aggregate(pipe).toArray(); n++; } })); o.push(n / (performance.now() - t) * 1000); } res.push([w, o]); }
  console.log(`5.1 speed     items of 20,000 inventories by kind and rarity, reports a second with 1 and with 4 at once`); for (const [w, o] of res) console.log(`      ${w}: ${o.map((x) => x.toFixed(1)).join(" and ")}`);
}
// 6. KalkiDB alone: which index counts those ahead of a weak player. Chance decides, so several collections are tried
if (!only || only === "6") {
  const k = sides[1][1].db("game_repro"), R = new Rng(1), wrong = []; let slow = 0, fast = 0;
  for (let r = 0; r < 6; r++) { const c = k.collection(`standings${r}`); await c.createIndexes([{ key: { season: 1, points: -1, reachedAt: 1 }, name: "fits" }, { key: { season: 1, tier: 1, points: -1 }, name: "tier between" }]); for (let i = 0; i < 100000; i += 5000) await c.insertMany([...Array(5000)].map((_, j) => ({ _id: i + j, season: 1, points: R.int(5000), reachedAt: new Date(1.9e12 - R.int(1e9)), tier: "bronze" })));
    const f = { season: 1, points: { $gt: 50 } }, ms = async (o) => { const l = []; for (let i = 0; i < 9; i++) { const t = performance.now(); await c.countDocuments(f, o); l.push(performance.now() - t); } return l.sort((a, b) => a - b)[4]; };
    const p = (await c.find(f).explain()).queryPlanner.winningPlan; if (p.inputStage?.indexName === "tier between") { wrong.push(r); slow = await ms(); fast = await ms({ hint: "fits" }); } }
  console.log(`6.1 speed     count {season: 1, points: {$gt: 50}} on KalkiDB: the index with "tier" between was taken in ${wrong.length} of 6 collections${wrong.length ? `, ${slow.toFixed(1)} ms, and with a hint for the other ${fast.toFixed(1)} ms` : ""}`);
}
for (const [, c] of sides) await c.db("game_repro").dropDatabase(); console.log(left ? `${left} differences` : "no difference"); process.exit(left ? 1 : 0);
