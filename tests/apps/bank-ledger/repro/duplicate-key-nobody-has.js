// KalkiDB answers "duplicate key" (final) where MongoDB answers "write conflict" (try again), for a key that no document has.
//   node repro/duplicate-key-nobody-has.js mongodb://127.0.0.1:27017/?replicaSet=rs0      any KalkiDB or MongoDB with a replica set
//   node repro/duplicate-key-nobody-has.js                                                starts both and shows them side by side
import { MongoClient, Decimal128 } from "mongodb";
import { Cluster } from "../src/servers.js";
const MAJ = { writeConcern: { w: "majority" } };

async function show(name, url) {
  const client = await new MongoClient(url).connect(), db = client.db("repro_duplicate");
  await db.dropDatabase(); const locks = db.collection("locks"), accounts = db.collection("accounts");
  await db.createCollection("locks"); await accounts.insertOne({ _id: "acc1", balance: Decimal128.fromString("0") }, MAJ);

  // 1. The smallest case: A's snapshot is taken, B adds the key and removes it, A adds it
  const a = client.startSession(); a.startTransaction({ readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } });
  await accounts.findOne({ _id: "acc1" }, { session: a });
  await locks.insertOne({ _id: "pay:acc1" }, MAJ); await locks.deleteOne({ _id: "pay:acc1" }, MAJ);
  const answer = await locks.insertOne({ _id: "pay:acc1" }, { session: a }).then(() => "inserted", (e) => `${e.code} ${e.code === 112 ? "WriteConflict" : e.message}, labels [${e.errorLabels}]`);
  if (a.inTransaction()) await a.abortTransaction(); await a.endSession();
  console.log(`${name}\n  one step at a time: ${answer}\n  documents with that key: ${await locks.countDocuments({ _id: "pay:acc1" })}`);

  // 2. What it does to a bank: 20 deposits to one account at once, each holding a lock document inside its transaction. withTransaction()
  //    tries again after a conflict, so all must get through
  const failed = {}; let paid = 0;
  await Promise.all(Array.from({ length: 20 }, () => client.withSession(async (session) => {
    try {
      await session.withTransaction(async () => {
        await accounts.findOne({ _id: "acc1" }, { session });
        await locks.insertOne({ _id: "acc1" }, { session });
        await accounts.updateOne({ _id: "acc1" }, { $inc: { balance: Decimal128.fromString("10.00") } }, { session });
        await locks.deleteOne({ _id: "acc1" }, { session });
      }, { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } });
      paid++;
    } catch (e) { failed[e.message] = (failed[e.message] ?? 0) + 1; }
  })));
  console.log(`  20 deposits at once: ${paid} paid, balance ${(await accounts.findOne()).balance}, failed: ${JSON.stringify(failed)}`);
  await client.close();
}
if (process.argv[2]) await show(process.argv[2], process.argv[2]);
else for (const kind of ["kalkidb", "mongodb"]) { const c = await Cluster.start(kind); await show(kind, c.url); await c.finish(); }
process.exit(0);
