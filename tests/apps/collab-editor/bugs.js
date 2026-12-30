// The smallest commands for each difference that this application found. node bugs.js: starts a new set of one member of each kind (ports 27110 and 27210) and prints both answers.
import { MongoClient } from "mongodb";
import { Set3 } from "./env.js";
const sets = [new Set3("kalkidb", 27110, 1), new Set3("mongodb", 27210, 1)], out = {}; let differ = 0;
for (const s of sets) {
  await s.start(); const c = await MongoClient.connect(s.uri), db = c.db("bugs"), r = out[s.kind] = {};
  const told = async (doc, update, arrayFilters) => { const t = db.collection("t"); await t.drop().catch(() => 0); await t.insertOne({ _id: 1, ...doc }); const w = t.watch(); await w.tryNext(); await t.updateOne({ _id: 1 }, update, { arrayFilters }); const e = await w.next(); await w.close(); return e.updateDescription; };
  // 1. $[] or $[x] matches several items, and one of them changes: MongoDB tells the whole item
  r["1 $[] with $set, one of two items changes"] = await told({ blocks: [{ id: "a", done: false }, { id: "b", done: true }] }, { $set: { "blocks.$[].done": true } });
  r["1 $[] with $unset"] = await told({ blocks: [{ id: "a", draft: 1 }, { id: "b" }] }, { $unset: { "blocks.$[].draft": 1 } });
  r["1 $[] with $pull"] = await told({ blocks: [{ id: "a", marks: ["b"] }, { id: "b", marks: [] }] }, { $pull: { "blocks.$[].marks": "b" } });
  r["1 $[x] with $max"] = await told({ blocks: [{ n: 1 }, { n: 2 }, { n: 3 }] }, { $max: { "blocks.$[x].n": 2 } }, [{ "x.n": { $lt: 3 } }]);
  // 2. an update that counts as a change but leaves the array as it was: MongoDB names the array
  r["2 $push with $slice that drops the new item"] = await told({ last: [1, 2] }, { $push: { last: { $each: [3], $slice: 2 } } });
  r["2 $push with $sort of a sorted array"] = await told({ last: [1, 2] }, { $push: { last: { $each: [], $sort: 1 } } });
  r["2 $unset of an item that is null"] = await told({ last: [null, 2] }, { $unset: { "last.0": 1 } });
  // 3. here MongoDB is the odd one: inserts that a driver may repeat have no txnNumber in their event, but its filter behaves as if they had
  { const t = db.collection("r"); await t.insertOne({ _id: 0 }); const w = t.watch(); await w.tryNext(); const resumeAfter = w.resumeToken; await w.close(); await t.insertOne({ _id: 1 }); const v = t.watch([{ $match: { txnNumber: { $exists: false } } }], { resumeAfter, maxAwaitTimeMS: 300 }); let e; for (let i = 0; i < 5 && !e; i++) e = await v.tryNext(); await v.close(); r["3 stream with {txnNumber: {$exists: false}} (MongoDB leaves out an event)"] = e ? "insert" : "nothing"; }
  await c.close(); s.stop();
}
for (const k in out.kalkidb) { const a = JSON.stringify(out.kalkidb[k]), b = JSON.stringify(out.mongodb[k]); if (a != b) differ++; console.log(`${a == b ? "same   " : "DIFFERS"} ${k}\n   kalkidb ${a}\n   mongodb ${b}`); }
process.exit(differ ? 1 : 0);
