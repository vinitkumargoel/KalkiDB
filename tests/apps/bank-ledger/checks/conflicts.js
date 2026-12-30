// A payment key or an account number that somebody else wrote, changed or removed after a transaction began: every history of up to three
// steps, then the transaction uses the same key. "Duplicate key" is final for an application, "write conflict" means try again.
import { attempt, Differences } from "../src/compare.js";

function histories(present, length, other) { // valid sequences of steps on one key
  // a number, unlike an _id, can also be given up by a document that stays, and be taken back
  const next = (p, h) => p ? ["update", "delete", ...(other ? ["give up"] : [])] : h.at(-1) === "give up" ? ["take back"] : ["insert"];
  const out = [[]];
  for (let n = 0, last = [[[], present]]; n < length; n++) {
    last = last.flatMap(([h, p]) => next(p, h).map((s) => [[...h, s], s === "insert" || s === "update" || s === "take back"]));
    out.push(...last.map(([h]) => h));
  }
  return out;
}
export async function conflicts({ ours, theirs, length = 3 }) {
  const d = new Differences(Number(process.env.SHOW ?? 15)), clients = [await ours.connect(), await theirs.connect()], kinds = {}, harm = [];
  let n = 0;
  await Promise.all(clients.map(async (c) => { const db = c.db("conflicts"); await db.dropDatabase(); await db.createCollection("k"); await db.collection("k").createIndex({ number: 1 }, { unique: true }); await db.collection("k").insertOne({ _id: "other", number: "other", v: 0 }); }));
  for (const field of ["_id", "number"]) for (const present of [false, true]) for (const steps of histories(present, length, field === "number")) for (const how of ["one by one", "in a committed transaction", "in an open transaction", "in an aborted transaction"]) for (const use of ["insert", "upsert", "change to it", "insert outside"]) {
    if (!steps.length && how !== "one by one") continue;
    if (field === "_id" && use === "change to it") continue;
    const K = `K${n++}`, doc = field === "_id" ? { _id: K, number: K, v: 0 } : { _id: `x${K}`, number: K, v: 0 }, mine = field === "_id" ? { _id: K, number: `m${K}`, v: 9 } : { _id: `m${K}`, number: K, v: 9 };
    const run = async (client) => {
      const c = client.db("conflicts").collection("k"), majority = { writeConcern: { w: "majority" } };
      if (present) await c.insertOne({ ...doc }, majority);
      await c.updateOne({ _id: "other" }, { $set: { number: "other" } }, majority);
      const t = client.startSession(), o = client.startSession();
      const step = (s, x) => s === "insert" ? c.insertOne({ ...doc }, x) : s === "delete" ? c.deleteOne({ _id: doc._id }, x) : s === "give up" || s === "take back" ? c.updateOne({ _id: doc._id }, { $set: { number: s === "give up" ? `g${K}` : K } }, x) : c.updateOne({ _id: doc._id }, { $inc: { v: 1 } }, x);
      t.startTransaction({ readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } });
      try {
        await c.findOne({ _id: "nothing" }, { session: t }); // the snapshot begins here
        if (how === "one by one") for (const s of steps) await step(s, majority);
        else { o.startTransaction({ writeConcern: { w: "majority" } }); for (const s of steps) await step(s, { session: o }); if (how === "in a committed transaction") await o.commitTransaction(); if (how === "in an aborted transaction") await o.abortTransaction(); }
        const x = use === "insert outside" ? { maxTimeMS: 60 } : { session: t };
        const answer = await attempt(async () => {
          if (use === "upsert") { const r = await c.updateOne({ [field]: K }, { $set: { v: 9 }, $setOnInsert: field === "_id" ? { number: `m${K}` } : { _id: `m${K}` } }, { ...x, upsert: true }); return { m: r.matchedCount, up: r.upsertedCount }; }
          if (use === "change to it") return (await c.updateOne({ _id: "other" }, { $set: { number: K } }, x)).modifiedCount;
          await c.insertOne({ ...mine }, x); return "ok";
        });
        const visible = await attempt(() => c.countDocuments({ [field]: K }));
        return { answer: answer?.error ? { error: answer.error, labels: answer.labels } : answer, visible, commit: answer?.error || use === "insert outside" ? undefined : await attempt(async () => { await t.commitTransaction(); return "ok"; }) };
      } finally { for (const s of [t, o]) { if (s.inTransaction()) await s.abortTransaction().catch(() => {}); await s.endSession(); } await c.deleteMany({ $or: [{ [field]: K }, { number: { $in: [K, `m${K}`, `g${K}`] } }] }); await c.updateOne({ _id: "other" }, { $set: { number: "other" } }, { upsert: true }); }
    };
    const [a, b] = await Promise.all(clients.map((c) => run(c)));
    const what = `${field}: ${present ? "there" : "not there"} at the start, others ${steps.join(", ") || "do nothing"} ${how}, then ${use}`;
    d.check(what, a, b); const k = `${use} KalkiDB ${JSON.stringify(a.answer)} MongoDB ${JSON.stringify(b.answer)}`; if (JSON.stringify(a) !== JSON.stringify(b)) kinds[k] = (kinds[k] ?? 0) + 1;
    if (a.answer?.error === 11000 && a.visible === 0 && !present) harm.push(what);
  }
  for (const c of clients) await c.close();
  if (harm.length) console.log(`KalkiDB says "duplicate key" for a key that nobody has and that the transaction never saw, ${harm.length} times:\n  ${harm.join("\n  ")}`);
  return { name: `keys that others used meanwhile, ${n} histories`, kinds, same: d.same, differences: d.list };
}
