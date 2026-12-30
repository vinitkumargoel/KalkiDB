// Waits for a server and makes it a replica set of one member.
import { MongoClient } from "mongodb";
const port = process.argv[2] === "mongodb" ? 27501 : 27502, t = Date.now();
for (;;) {
  const c = new MongoClient(`mongodb://127.0.0.1:${port}/?directConnection=true`, { serverSelectionTimeoutMS: 400 });
  try {
    await c.connect();
    await c.db("admin").command({ replSetInitiate: { _id: "rs", members: [{ _id: 0, host: `127.0.0.1:${port}` }] } }).catch(() => {});
    while (!(await c.db("admin").command({ hello: 1 })).isWritablePrimary) await new Promise((r) => setTimeout(r, 30));
    console.log(process.argv[2], "ready after", Date.now() - t, "ms"); await c.close(); break;
  } catch (e) { await c.close(); if (Date.now() - t > 60000) throw e; await new Promise((r) => setTimeout(r, 50)); }
}
