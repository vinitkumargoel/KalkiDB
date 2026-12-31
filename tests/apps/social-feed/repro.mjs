// The differences the social feed found, each as small as it gets. Prints both answers. node repro.mjs
import { connect, attempt, differ, canon } from "./lib.mjs";
const both = await connect(), dbs = [both.mongodb, both.kalkidb].map((s) => s.client.db("social_repro")), T = { $meta: "textScore" }, G = { $meta: "geoNearDistance" }, S = { $meta: "score" }, hit = { $match: { $text: { $search: "apple" } } }, near = { $geoNear: { near: { type: "Point", coordinates: [0, 0] }, key: "loc" } };
for (const d of dbs) { await d.dropDatabase(); await d.collection("p").insertMany([{ _id: 1, t: "apple pear plum fig", n: 0 }, { _id: 2, t: "apple apple apple", n: 5 }, { _id: 3, t: "apple apple pear", n: 10 }, { _id: 4, t: "pear", n: 9 }].map((x) => ({ ...x, loc: { type: "Point", coordinates: [x._id, 0] } }))); await d.collection("p").createIndex({ t: "text" }); await d.collection("p").createIndex({ loc: "2dsphere" }); await d.collection("w").insertMany(["一", "丁", "七", "上"].map((w, _id) => ({ _id, w }))); }
const show = { $project: { score: S } }, best = { $sort: { score: S, _id: 1 } };
const cases = [
  ["1 $rankFusion: a $text input is ranked without its text score", [{ $rankFusion: { input: { pipelines: { words: [hit, { $sort: { s: T } }] } } } }, best, show]],
  ["1 ... also with a second input, as in a search that mixes words and likes", [{ $rankFusion: { input: { pipelines: { words: [hit, { $sort: { s: T } }], likes: [{ $sort: { n: -1 } }] } } } }, best, show]],
  ["1 ... with $limit the best match is missing", [{ $rankFusion: { input: { pipelines: { words: [hit, { $sort: { s: T } }, { $limit: 1 }] } } } }, best, show]],
  ["2 $scoreFusion: a $text input is refused", [{ $scoreFusion: { input: { pipelines: { words: [hit] }, normalization: "none" } } }, best, show]],
  ["2 ... and with $score of the text score it fails", [{ $scoreFusion: { input: { pipelines: { words: [hit, { $score: { score: T, normalization: "none" } }] }, normalization: "none" } } }, best, show]],
  ["3 $redact doesn't see the text score, and drops everything", [hit, { $set: { s: T } }, { $redact: { $cond: [{ $gt: [T, 1] }, "$$KEEP", "$$PRUNE"] } }, { $sort: { _id: 1 } }, { $project: { _id: 1 } }]],
  ["3 ... nor the distance of $geoNear", [near, { $redact: { $cond: [{ $gt: [G, 200000] }, "$$KEEP", "$$PRUNE"] } }, { $sort: { _id: 1 } }, { $project: { _id: 1 } }]],
  ["4 $densify: new documents get the text score of a neighbour", [hit, { $densify: { field: "n", range: { step: 2, bounds: [0, 11] } } }, { $project: { n: 1, s: T } }, { $sort: { n: 1 } }]],
  ["4 ... so a sort by relevance puts them among the best", [hit, { $densify: { field: "n", range: { step: 2, bounds: [0, 11] } } }, { $sort: { s: T, n: 1 } }, { $project: { _id: 1, n: 1 } }]],
  ["5 the text score is gone after $score", [hit, { $score: { score: "$n", normalization: "none" } }, { $sort: { _id: 1 } }, { $project: { s: T, score: S } }]],
  ["6 $unionWith of a text search and a $geoNear: reading the text score fails", [hit, { $unionWith: { coll: "p", pipeline: [near, { $sort: { _id: -1 } }, { $limit: 1 }] } }, { $group: { _id: null, n: { $sum: 1 }, best: { $max: T } } }]],
  ["6 ... and the other way round, reading the distance", [near, { $limit: 1 }, { $unionWith: { coll: "p", pipeline: [{ $match: { $text: { $search: "pear" }, _id: 4 } }] } }, { $group: { _id: null, n: { $sum: 1 }, far: { $max: G } } }]],
  ["7 the locale zh@collation=stroke is refused", [{ $sort: { w: 1 } }], "w", { collation: { locale: "zh@collation=stroke" } }],
];
let n = 0; for (const [name, p, c = "p", o = {}] of cases) { const [a, b] = await Promise.all(dbs.map((d) => attempt(() => d.collection(c).aggregate(p, o).toArray()))), k = differ(a, b), say = (x) => (x.failed ? `error ${x.v.error}: ${x.v.message}` : JSON.stringify(x.v)); if (k !== "same") n++; console.log(`${k === "same" ? "same     " : "DIFFERENT"} ${name}\n   db.${c}.aggregate(${JSON.stringify(p)})\n   mongodb ${say(a).slice(0, 330)}\n   kalkidb ${say(b).slice(0, 330)}`); }
console.log(n, "of", cases.length, "differ"); for (const d of dbs) await d.dropDatabase(); for (const s of Object.values(both)) await s.client.close();
