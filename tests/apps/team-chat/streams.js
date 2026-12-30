// Live updates in detail: stages behind the stream, images, large events in parts, going on from every token, transactions, and collections that go.
// node streams.js [seed]
import { PORTS, connect, random, outcome, event, show, who, Report } from "./lib.js";
const r = random(+(process.argv[2] ?? 1)), names = Object.keys(PORTS), report = new Report(), c = [], dbn = "live" + (process.argv[2] ?? 1); for (const n of names) c.push(await connect(PORTS[n]));
const U = ["u1", "u2", "u3"], big = "x".repeat(7e6);
// deeds: a list of steps, each alike on both; txn steps hold a list of their own
const deed = () => r.pick([
  () => ["insert", { _id: r.int(12), ch: r.pick(["a", "b"]), by: r.pick(U), text: "t" + r.int(5), reactions: [{ e: ":a:", users: r.some(U, 2) }] }], () => ["update", { _id: r.int(12) }, { $set: { text: "t" + r.int(5), "reactions.0.e": r.pick([":a:", ":b:"]) } }], () => ["update", { _id: r.int(12) }, { $push: { reactions: { e: ":c:", users: [r.pick(U)] } } }], () => ["update", { _id: r.int(12) }, [{ $set: { reactions: { $slice: ["$reactions", 1] }, "read.1": r.int(4) } }]],
  () => ["update", { _id: r.int(12) }, { $unset: { by: "" }, $inc: { n: 1 } }], () => ["update", { ch: r.pick(["a", "b"]) }, { $inc: { n: r.int(2) } }, { multi: true }], () => ["replace", { _id: r.int(12) }, { ch: r.pick(["a", "b"]), text: "new" }], () => ["delete", { _id: r.int(12) }], () => ["upsert", { _id: r.int(12) }, { $set: { ch: "c" } }], () => ["other", { _id: r.int(1e9), z: 1 }]])();
async function run(db, d, session) {
  const m = db.collection("m"), o = { session }; const [k, a, b, x] = d;
  return k === "insert" ? m.insertOne(a, o) : k === "update" ? (x?.multi ? m.updateMany(a, b, o) : m.updateOne(a, b, o)) : k === "replace" ? m.replaceOne(a, b, o) : k === "delete" ? m.deleteOne(a, o) : k === "upsert" ? m.updateOne(a, b, { ...o, upsert: true }) : k === "other" ? db.collection("n").insertOne(a, o) : ["command", "admin"].includes(k) ? (({ ok, nIndexesWas }) => ({ ok, nIndexesWas }))(await (k === "admin" ? db.admin() : db).command(a)) : null;
}
const stages = () => r.pick([
  [], [], [{ $match: { "fullDocument.ch": "a" } }], [{ $match: { operationType: { $in: ["update", "delete"] } } }], [{ $match: { "updateDescription.updatedFields.text": { $exists: true } } }], [{ $match: { "updateDescription.updatedFields.reactions.0.e": ":b:" } }], [{ $match: { $or: [{ "documentKey._id": { $lt: 5 } }, { "updateDescription.removedFields": "by" }] } }], [{ $match: { $expr: { $ne: ["$fullDocument.text", "$fullDocumentBeforeChange.text"] } } }],
  [{ $project: { operationType: 1, documentKey: 1, f: { $objectToArray: { $ifNull: ["$updateDescription.updatedFields", {}] } } } }], [{ $set: { mine: { $eq: ["$fullDocument.by", "u1"] } } }, { $unset: ["fullDocument.text", "updateDescription.truncatedArrays"] }], [{ $replaceRoot: { newRoot: { _id: "$_id", k: "$documentKey", t: "$operationType" } } }], [{ $addFields: { n: { $size: { $ifNull: ["$fullDocument.reactions", []] } } } }, { $match: { n: { $gt: 1 } } }], [{ $redact: { $cond: [{ $eq: ["$users", ["u1"]] }, "$$PRUNE", "$$DESCEND"] } }], [{ $match: { "ns.coll": "m", "fullDocumentBeforeChange.ch": "b" } }], [{ $match: { $nor: [{ operationType: "insert" }, { "documentKey._id": 3 }] } }]]);
const bare = (e) => { const x = event(e); for (const k of ["clusterTime", "wallTime", "commitTimestamp"]) delete x[k]; if (x.stateBeforeChange) delete x.stateBeforeChange.collectionOptions?.uuid; return x; };
for (let round = 0; round < 25; round++) {
  const images = r.chance(0.7), pipe = stages(), scope = r.pick(["coll", "coll", "db", "cluster"]), opts = { fullDocument: r.pick([undefined, "whenAvailable", "required"]), fullDocumentBeforeChange: r.pick([undefined, "whenAvailable", "required"]), showExpandedEvents: r.chance(0.4) || undefined };
  if (r.chance(0.2)) pipe.push({ $changeStreamSplitLargeEvent: {} });
  const plan = Array.from({ length: 25 }, () => (r.chance(0.2) ? ["txn", r.chance(0.75), Array.from({ length: 1 + r.int(5) }, deed)] : deed()));
  if (r.chance(0.3)) plan.splice(r.int(20), 0, ["insert", { _id: 50, ch: "a", big, n: 0 }], ["update", { _id: 50 }, { $set: { big: big + "y", n: 1 } }], ["update", { _id: 50 }, { $unset: { big: "" } }]);
  if (r.chance(0.4)) plan.push(r.pick([["command", { drop: "m" }], ["admin", { renameCollection: `${dbn}.m`, to: `${dbn}.m2` }], ["command", { dropDatabase: 1 }], ["command", { collMod: "m", changeStreamPreAndPostImages: { enabled: false } }]]), deed(), deed());
  const input = { images, pipe, scope, opts, round }, out = [];
  await Promise.all(c.map(async (x, i) => { const db = x.db(dbn); await db.dropDatabase(); await db.createCollection("m", { changeStreamPreAndPostImages: { enabled: images } }); await db.createCollection("n");
    await x.db(dbn + "x").collection("begin").insertOne({}); // so that the start lies after the collections were made
    const at = (await db.command({ ping: 1 })).operationTime, answers = [];
    for (const p of plan) answers.push(await outcome(async () => { if (p[0] !== "txn") return await run(db, p); return x.withSession(async (s) => { s.startTransaction(); const l = []; try { for (const d of p[2]) l.push(await run(db, d, s)); } catch (e) { await s.abortTransaction().catch(() => {}); throw e; } p[1] ? await s.commitTransaction() : await s.abortTransaction(); return l; }); }));
    const open = (more) => (scope === "coll" ? db.collection("m") : scope === "db" ? db : x).watch(scope === "cluster" ? [{ $match: { "ns.db": dbn } }, ...pipe] : pipe, { ...opts, maxAwaitTimeMS: 40, ...more });
    const read = async (more) => outcome(async () => { const s = open(more), l = [], tokens = []; let quiet = 0; try { while (quiet < 2) { const e = await s.tryNext(); if (e) { quiet = 0; tokens.push(e._id); l.push(bare(e)); if (e.operationType === "invalidate") break; } else quiet++; } } catch (e) { l.push({ stopped: e.code, name: e.codeName, }); } finally { await s.close(); } return { l, tokens }; });
    const whole = await read({ startAtOperationTime: at }), tokens = whole.ok?.tokens ?? [], again = [];
    for (const j of [0, Math.floor(tokens.length / 2), tokens.length - 1]) if (tokens[j] && whole.ok.l[j].operationType !== "invalidate") { const how = j % 2 ? "startAfter" : "resumeAfter", y = await read({ [how]: tokens[j] }); again.push([j, y.error ?? y.ok.l]); if (!y.error && show(y.ok.l) !== show(whole.ok.l.slice(j + 1)) && !whole.ok.l.at(-1)?.operationType?.startsWith("inval")) report.check(`${names[i]} alone: going on from a token gives something else`, input, whole.ok.l.slice(j + 1), y.ok.l); }
    out[i] = { answers, l: whole.error ?? whole.ok.l, again }; }));
  out[0].answers.forEach((e, j) => report.check("answer" + (e.error || out[1].answers[j].error ? " error" : ""), { step: plan[j], images }, e, out[1].answers[j]));
  const [a, b] = [out[0].l, out[1].l]; if (report.check("number of events", { input, a: a.map?.((e) => [e.operationType, e.documentKey, e.stopped]), b: b.map?.((e) => [e.operationType, e.documentKey, e.stopped]) }, a.length ?? a, b.length ?? b) && a.length) a.forEach((e, i) => report.check(`event ${e.operationType}`, input, e, b[i])); report.check("going on", input, out[0].again, out[1].again);
}
for (let i = 0; i < 2; i++) { console.log(`${names[i]}: ${await who(c[i])}`); await c[i].db(dbn).dropDatabase(); await c[i].db(dbn + "x").dropDatabase(); await c[i].close(); }
process.exit(report.print(1500) ? 1 : 0);
