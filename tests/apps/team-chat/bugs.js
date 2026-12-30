// What the team chat found, each as small as it gets: the command, and what each server answers. node bugs.js   (after servers.py)
import { PORTS, connect, outcome, who } from "./lib.js";
const c = []; for (const p of Object.values(PORTS)) c.push(await connect(p)); const label = await Promise.all(c.map(who)); let differ = 0;
async function compare(title, f) { const o = []; for (const x of c) { const db = x.db("chatbugs"); await db.dropDatabase(); o.push(JSON.stringify(await f(db))); } await Promise.all(c.map((x) => x.db("chatbugs").dropDatabase())); differ += o[0] !== o[1]; console.log(`\n${o[0] === o[1] ? "same  " : "DIFFER"} ${title}\n  ${label[0]}: ${o[0]}\n  ${label[1]}: ${o[1]}`); }
/** The updatedFields a stream tells of one update, and how many events a filter on them lets through. */
const told = (doc, update, options, filter) => async (db) => { const m = await db.createCollection("m"); await m.insertOne(doc); const all = m.watch(), some = m.watch([{ $match: filter }]); await all.tryNext(); await some.tryNext(); const r = await m.updateOne({ _id: doc._id }, update, options); const e = await all.next(); let n = 0; for (let i = 0; i < 3; i++) n += !!(await some.tryNext()); await all.close(); await some.close(); return { modified: r.modifiedCount, updatedFields: e.updateDescription.updatedFields, throughFilter: n }; };
const error = (doc, update) => async (db) => { await db.collection("m").insertOne(doc); const { error: e } = await outcome(() => db.collection("m").updateOne({ _id: 1 }, update)); return { code: e.code, msg: e.msg.split("caused by :: ").at(-1) }; };
const has = (k) => ({ $expr: { $in: [k, { $map: { input: { $objectToArray: { $ifNull: ["$updateDescription.updatedFields", {}] } }, in: "$$this.k" } }] } });

await compare("1a. $[r] matches two reactions and changes one of them", told({ _id: 1, reactions: [{ e: ":a:", users: ["ann"] }, { e: ":a:", users: [] }] }, { $addToSet: { "reactions.$[r].users": "ann" } }, { arrayFilters: [{ "r.e": ":a:" }] }, has("reactions.1")));
await compare("1b. the same with $[] and $max", told({ _id: 1, seen: [{ n: 1 }, { n: 5 }] }, { $max: { "seen.$[].n": 3 } }, {}, has("seen.0")));
await compare("2a. a list of the three newest, given an older one: $push with $sort and $slice changes nothing", told({ _id: 1, latest: [9, 8, 7] }, { $push: { latest: { $each: [1], $sort: -1, $slice: 3 } } }, {}, has("latest")));
await compare("2b. $sort of a list that is in order already", told({ _id: 1, latest: [9, 8, 7] }, { $push: { latest: { $each: [], $sort: -1 } } }, {}, has("latest")));
await compare("2c. $inc of NaN", told({ _id: 1, score: NaN }, { $inc: { score: 1 } }, {}, has("score")));
await compare("3a. two operators that both fail: which one is named, and its code", error({ _id: 1, text: "x", meta: { n: "y" } }, { $push: { text: 1 }, $inc: { "meta.n": 1 } }));
await compare("3b. the same document with its fields the other way round", error({ _id: 1, meta: { n: "y" }, text: "x" }, { $push: { text: 1 }, $inc: { "meta.n": 1 } }));
await compare("4. $rename of a path with $[] that another operator writes to as well", error({ _id: 1, reactions: [{ n: 1 }] }, { $push: { reactions: 1 }, $rename: { "reactions.$[].n": "x" } }));
for (const x of c) await x.close(); console.log(`\n${differ} differ`); process.exit(differ ? 1 : 0);
