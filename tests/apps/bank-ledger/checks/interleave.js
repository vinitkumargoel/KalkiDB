// Three tellers whose transactions overlap, step by step in a random but fixed order, on both databases. Which one meets a conflict, what each
// can see, what a commit answers and what is left at the end must be the same.
import { Decimal128 } from "mongodb";
import { random } from "../src/random.js";
import { attempt, text, Differences } from "../src/compare.js";
const D = (s) => Decimal128.fromString(String(s));

export async function interleave({ ours, theirs, seedNumber = 1, rounds = 200, steps = 40, trace = false }) {
  const d = new Differences(Number(process.env.SHOW ?? 12)), clients = [await ours.connect(), await theirs.connect()], outcomes = {};
  let round = 0;
  for (; round < rounds; round++) {
    const r = random(seedNumber * 100000 + round), name = `inter${seedNumber}`, history = [];
    const ids = ["a", "b", "c", "d", "e"];
    const dbs = clients.map((c) => c.db(name));
    await Promise.all(dbs.map(async (db) => {
      await db.collection("accounts").drop().catch(() => {}); await db.collection("entries").drop().catch(() => {});
      await db.createCollection("accounts", { validator: { balance: { $gte: D(-1000) } } }); await db.createCollection("entries");
      await db.collection("accounts").createIndexes([{ key: { number: 1 }, unique: true }, { key: { status: 1, balance: 1 } }]);
      await db.collection("entries").createIndexes([{ key: { accountId: 1, seq: 1 }, unique: true }, { key: { tags: 1 } }]);
      await db.collection("accounts").insertMany(ids.slice(0, 4).map((x, i) => ({ _id: x, number: i, balance: D("100.00"), seq: 0, status: "active" })), { writeConcern: { w: "majority" } });
    }));
    const tellers = Array.from({ length: 3 }, () => ({ sessions: clients.map((c) => c.startSession()), open: false }));
    const both = async (what, work) => {
      history.push(what);
      const [a, b] = await Promise.all([0, 1].map((i) => attempt(() => work(dbs[i], i))));
      const k = `${what.split(" ")[1]} ${b?.error ?? "ok"}`; outcomes[k] = (outcomes[k] ?? 0) + 1;
      const same = d.check(`round ${round}: ${what}`, a, b);
      if (!same && d.list.length <= d.limit) console.log("  after:\n    " + history.slice(0, -1).join("\n    "));
      return same ? b : null;
    };
    let ok = true;
    for (let i = 0; i < steps && ok; i++) {
      const t = r.int(3), T = tellers[t], id = r.pick(ids), id2 = r.pick(ids), p = r.next(), amt = r.pick(["1.10", "-5", "0.001", "30.00", "-60.0"]);
      const o = (i) => (T.open ? { session: T.sessions[i] } : { maxTimeMS: 150, session: T.sessions[i] });
      const say = (s) => `${"T" + t}${T.open ? "*" : ""} ${s}`;
      let x;
      if (!T.open && p < 0.45) { const level = r.pick(["snapshot", "local", "majority"]); T.sessions.forEach((s) => s.startTransaction({ readConcern: { level }, writeConcern: { w: "majority" } })); T.open = true; history.push(`T${t} start ${level}`); continue; }
      if (T.open && p < 0.13) { x = await both(say("commit"), async (_, i) => { await T.sessions[i].commitTransaction(); return "committed"; }); T.open = false; if (r.chance(0.2) && x === "committed") await both(say("commit again"), async (_, i) => { await T.sessions[i].commitTransaction(); return "committed"; }); }
      else if (T.open && p < 0.17) { x = await both(say("abort"), async (_, i) => { await T.sessions[i].abortTransaction(); return "aborted"; }); T.open = false; }
      else {
        const q = r.int(16), n = r.int(6), tag = r.pick(["x", "y"]), many = r.pick([{}, { status: "active" }, { balance: { $gte: D(50) } }, { number: { $in: [n, 1] } }]);
        const ops = [
          ["read " + id, (db, o) => db.collection("accounts").findOne({ _id: id }, o)],
          ["list " + text(many), (db, o) => db.collection("accounts").find(many, o).sort({ _id: 1 }).toArray()],
          ["byindex", (db, o) => db.collection("accounts").find({ status: "active", balance: { $gt: D(20) } }, o).sort({ balance: -1, _id: 1 }).limit(3).toArray()],
          ["sum", (db, o) => db.collection("accounts").aggregate([{ $group: { _id: "$status", s: { $sum: "$balance" }, n: { $sum: 1 } } }, { $sort: { _id: 1 } }], o).toArray()],
          [`inc ${id} ${amt}`, (db, o) => db.collection("accounts").updateOne({ _id: id }, { $inc: { balance: D(amt), seq: 1 } }, o)],
          [`take ${id} ${amt}`, (db, o) => db.collection("accounts").findOneAndUpdate({ _id: id, balance: { $gte: D(40) } }, { $inc: { balance: D(amt) } }, { ...o, returnDocument: "after" })],
          [`noop ${id}`, (db, o) => db.collection("accounts").updateOne({ _id: id }, { $set: { status: "active" } }, o)],
          [`updatemany ${text(many)}`, (db, o) => db.collection("accounts").updateMany(many, [{ $set: { balance: { $round: [{ $multiply: ["$balance", D("1.015")] }, 2] } } }], o)],
          [`number ${id} ${n}`, (db, o) => db.collection("accounts").updateOne({ _id: id }, { $set: { number: n } }, o)],
          [`insert ${id} ${n}`, (db, o) => db.collection("accounts").insertOne({ _id: id, number: n, balance: D("10.0"), seq: 0, status: "new" }, o)],
          [`upsert ${id} ${n}`, (db, o) => db.collection("accounts").updateOne({ _id: id }, { $setOnInsert: { number: n, balance: D(0) }, $set: { status: "frozen" } }, { ...o, upsert: true })],
          [`delete ${id}`, (db, o) => db.collection("accounts").deleteOne({ _id: id }, o)],
          [`replace ${id} ${n}`, (db, o) => db.collection("accounts").replaceOne({ _id: id }, { number: n, balance: D("77.70"), seq: 5, status: "active" }, o)],
          [`entry ${id} ${n} ${tag}`, (db, o) => db.collection("entries").insertOne({ _id: `${id}/${n}/${tag}`, accountId: id, seq: n, tags: [tag, "all"], amount: D(amt) }, o)],
          [`entries ${tag}`, (db, o) => db.collection("entries").aggregate([{ $match: { tags: tag } }, { $sort: { _id: 1 } }, { $lookup: { from: "accounts", localField: "accountId", foreignField: "_id", as: "a" } }], o).toArray()],
          [`bulk ${id} ${id2}`, (db, o) => db.collection("accounts").bulkWrite([{ updateOne: { filter: { _id: id }, update: { $inc: { balance: D("-1.5") } } } }, { updateOne: { filter: { _id: id2 }, update: { $inc: { balance: D("1.50") } } } }, { deleteOne: { filter: { status: "new" } } }], o).then((r) => ({ m: r.matchedCount, u: r.modifiedCount, d: r.deletedCount }))],
        ];
        const [what, work] = ops[q];
        x = await both(say(what), (db, i) => work(db, o(i)));
        if (T.open && x?.error) { await Promise.all(T.sessions.map((s) => s.abortTransaction().catch(() => {}))); T.open = false; history.push(`T${t} (aborted by the error)`); }
      }
      if (x === null && d.list.at(-1)?.what.startsWith(`round ${round}:`)) ok = false;
    }
    await Promise.all(tellers.flatMap((T) => T.sessions.map(async (s) => { if (s.inTransaction()) await s.abortTransaction().catch(() => {}); await s.endSession(); })));
    if (ok) for (const c of ["accounts", "entries"]) await both(`T end of ${c}`, (db) => db.collection(c).find().sort({ _id: 1 }).toArray());
  }
  for (const c of clients) await c.close();
  return { name: `overlapping transactions, seed ${seedNumber}`, kinds: outcomes, same: d.same, differences: d.list };
}
