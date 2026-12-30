// The smallest cases of the differences that the store found. Prints MongoDB's answer beside KalkiDB's.   node repro.js
import { connect } from "./common.js";
const cases = {
  // MongoDB gives null for documents without the field when an index answers distinct, and so does KalkiDB, but not in a transaction or snapshot.
  async distinct(client, db) {
    const c = db.collection("products"), out = {};
    await c.createIndex({ category: 1 });
    await c.insertMany([{ _id: 1, category: "books" }, { _id: 2, category: "toys" }, { _id: 3, name: "no category yet" }]);
    out["distinct"] = await c.distinct("category");
    const s = client.startSession(); s.startTransaction();
    out["distinct in a transaction"] = await c.distinct("category", {}, { session: s });
    await s.abortTransaction();
    const w = client.startSession({ snapshot: true });
    out["distinct in a snapshot session"] = await c.distinct("category", {}, { session: w });
    return out;
  },
  // A $push that leaves the list as it was, because $slice cuts the new item off, still counts as an update. MongoDB's event names the field.
  async event(client, db) {
    const c = db.collection("orders"), out = {};
    await c.insertOne({ _id: 1, last3: [3, 2, 1], seen: 0 });
    const stream = c.watch(); await stream.tryNext();
    const r = await c.updateOne({ _id: 1 }, { $push: { last3: { $each: [0], $slice: 3 } } });
    out["modifiedCount"] = r.modifiedCount;
    out["updatedFields of the event"] = (await stream.next()).updateDescription.updatedFields;
    await c.updateOne({ _id: 1 }, { $push: { last3: { $each: [0], $slice: 3 } }, $inc: { seen: 1 } });
    out["... with another change"] = (await stream.next()).updateDescription.updatedFields;
    await stream.close(); return out;
  },
};
let differ = 0;
for (const [name, f] of Object.entries(cases)) {
  const got = {};
  for (const n of ["mongodb", "kalkidb"]) { const client = await connect(n), db = client.db("store_repro"); await db.dropDatabase(); got[n] = await f(client, db); await db.dropDatabase(); await client.close(); }
  for (const k in got.mongodb) { const [a, b] = ["mongodb", "kalkidb"].map((n) => JSON.stringify(got[n][k])); if (a !== b) differ++; console.log(a === b ? "same" : "DIFF", name + ":", k, "| MongoDB", a, "| KalkiDB", b); }
}
process.exit(differ ? 1 : 0);
