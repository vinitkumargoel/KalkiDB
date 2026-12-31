// Each new difference on its own, in its smallest form. node repro.js [number]      ends with 1 while there are differences
import { connect, attempt, canon } from "./lib.js";
import { ring } from "./data.js";
import { rng } from "./lib.js";
const only = process.argv[2], s = await connect("rentals_repro"), names = ["mongodb", "kalkidb"]; let open = 0;
await Promise.all(names.map((n) => s[n].db.dropDatabase()));
const show = (l) => canon(l).replace(/\{"\$number(?:Int|Double|Long)":"([^"]+)"\}/g, "$1").slice(0, 260);
async function step(no, title, f, same = (a, b) => show(a) === show(b)) {
  if (only && only !== String(no)) return; const o = [];
  for (const n of names) { const x = await attempt(() => f(s[n].db)); o.push(x.failed ? { error: x.v.error, message: x.v.message } : x.v); }
  const ok = same(...o); if (!ok) open++; console.log(`\n${no}. ${title}: ${ok ? "same" : "DIFFERENT"}\n   MongoDB  ${show(o[0])}\n   KalkiDB  ${show(o[1])}`);
}
const median = async (f, n = 7) => { const l = []; for (let i = 0; i < n; i++) { const t = performance.now(); await f(); l.push(performance.now() - t); } return +l.sort((a, b) => a - b)[n >> 1].toFixed(1); };
const at = (x, y) => ({ type: "Point", coordinates: [x, y] }), near = { $geoNear: { near: at(2, 2), key: "at", distanceField: "far", maxDistance: 1000 } };
await Promise.all(names.map(async (n) => { const d = s[n].db; await d.collection("homes").insertMany([{ _id: 1, name: "far away", price: 10, at: at(1, 1) }, { _id: 2, name: "right here", price: 99, at: at(2, 2) }, { _id: 3, name: "a draft", price: 50, status: "draft", at: at(2, 2) }]); await d.collection("homes").createIndex({ at: "2dsphere" }); await d.createCollection("shown", { viewOn: "homes", pipeline: [{ $match: { status: { $ne: "draft" } } }, { $set: { nice: true } }] }); await d.createCollection("matched", { viewOn: "homes", pipeline: [{ $match: { status: { $ne: "draft" } } }] }); }));

// 1. MongoDB refuses $geoNear on a view. KalkiDB drops the stage when the view has any stage but $match: every document of the view comes back,
// in no order of distance and without it, though only number 2 is within 1 km. On a view that only has $match (1f) it gives what one would expect
await step("1a", "$geoNear on a view", (d) => d.collection("shown").aggregate([near]).toArray());
await step("1b", "the same, a key without an index", (d) => d.collection("shown").aggregate([{ $geoNear: { ...near.$geoNear, key: "nothing" } }, { $count: "n" }]).toArray());
await step("1c", "the same in $lookup", (d) => d.collection("homes").aggregate([{ $match: { _id: 1 } }, { $project: { _id: 1 } }, { $lookup: { from: "shown", pipeline: [near, { $project: { _id: 1 } }], as: "x" } }]).toArray());
await step("1d", "the same in $unionWith", (d) => d.collection("homes").aggregate([{ $limit: 1 }, { $project: { _id: 1 } }, { $unionWith: { coll: "shown", pipeline: [near, { $project: { _id: 1 } }] } }]).toArray());
await step("1e", "the same before $out, which stores the wrong documents", async (d) => { await d.collection("shown").aggregate([near, { $out: "copied" }]).toArray(); return d.collection("copied").countDocuments(); });
await step("1f", "$geoNear on a view with nothing but $match", (d) => d.collection("matched").aggregate([near]).toArray());

// 2. Shapes have many keys in a 2dsphere index. KalkiDB reads and tests the document once for each key that fits, MongoDB once
await step(2, "20,000 areas, $geoIntersects with an area of the map", async (d) => {
  const r = rng(1), c = d.collection("areas"), l = Array.from({ length: 20000 }, (_, i) => ({ _id: i, a: { type: "Polygon", coordinates: [ring(r, [10 + r() * 0.6, 50 + r() * 0.4], 0.05, 6)] }, about: "x".repeat(300) })); await c.insertMany(l); await c.createIndex({ a: "2dsphere" });
  const f = { a: { $geoIntersects: { $geometry: { type: "Polygon", coordinates: [[[10.1, 50.1], [10.4, 50.1], [10.4, 50.3], [10.1, 50.3], [10.1, 50.1]]] } } } }, e = (await c.find(f).explain("executionStats")).executionStats; return { found: e.nReturned, keys: e.totalKeysExamined, documentsRead: e.totalDocsExamined, ms: await median(() => c.countDocuments(f)) }; }, (a, b) => b.documentsRead < 2 * a.documentsRead);

// 3. A word that is excluded makes KalkiDB stem every word of what was found, which is slow in every language but English
for (const [no, language, words] of [["3a", "turkish", "deniz güzel ev çiçek şehir iyi"], ["3b", "french", "plage élève château forêt calme cœur"], ["3c", "german", "ruhig schöne häuser garten küche straße"], ["3d", "english", "beach quiet garden running water beautiful"]])
  await step(no, `text search in ${language} with an excluded word, 3,000 found`, async (d) => { const c = d.collection("t_" + language), w = words.split(" "); await c.insertMany(Array.from({ length: 3000 }, (_, k) => ({ language, text: `zzz ${Array.from({ length: 12 }, (_, j) => w[(k * 7 + j * j * 3 + (k % 5)) % 6]).join(" ")}` }))); await c.createIndex({ text: "text" }); const n = (q) => () => c.countDocuments({ $text: { $search: q, $language: "none" } }); return { found: await n("zzz -nothere")(), "zzz, ms": await median(n("zzz")), "zzz -nothere, ms": await median(n("zzz -nothere")) }; }, (a, b) => b["zzz -nothere, ms"] < 1.5 * a["zzz -nothere, ms"]);

// 4. The details follow the order in which the inputs were written. MongoDB sorts them by name
await step("4a", "order of scoreDetails of $rankFusion", (d) => d.collection("homes").aggregate([{ $rankFusion: { input: { pipelines: { price: [{ $sort: { price: 1 } }], name: [{ $sort: { name: 1 } }] } }, scoreDetails: true } }, { $limit: 1 }, { $project: { d: { $meta: "scoreDetails" } } }]).toArray().then((l) => l[0].d.details.map((x) => x.inputPipelineName)));
await step("4b", "order of scoreDetails of $scoreFusion", (d) => d.collection("homes").aggregate([{ $scoreFusion: { input: { pipelines: { price: [{ $score: { score: "$price" } }], id: [{ $score: { score: "$_id" } }] }, normalization: "none" }, scoreDetails: true } }, { $limit: 1 }, { $project: { d: { $meta: "scoreDetails" } } }]).toArray().then((l) => l[0].d.details.map((x) => x.inputPipelineName)));

await step(5, "$indexStats on a view (and $planCacheStats, $listCatalog)", (d) => d.collection("shown").aggregate([{ $indexStats: {} }, { $project: { name: 1 } }]).toArray());
await step("6a", "$text without a text index beside a condition that nothing meets", (d) => d.collection("homes").find({ $text: { $search: "x" }, price: { $in: [] } }).toArray());
await step("6b", "$near without a geo index, beside a range that is empty and has an index", async (d) => { await d.collection("bare").insertOne({ price: 1 }); await d.collection("bare").createIndex({ city: 1, price: 1 }); return d.collection("bare").find({ at: { $near: [1, 1] }, city: "x", price: { $gte: 5, $lt: 1 } }).toArray(); });
// 7. MongoDB refuses to index some outlines with several corners at a pole. That it searches them in another way was known
await step(7, "an outline with two corners at the south pole", (d) => d.collection("homes").insertOne({ _id: 9, at: { type: "Polygon", coordinates: [[[10, -90], [12, -90], [12, -88], [11, -88], [10, -88], [10, -90]]] } }).then(() => "stored"));
console.log(`\n${open} differ`); process.exit(open ? 1 : 0);
