// Waits until the server on a port answers, and makes it a replica set of one.
import { MongoClient } from "mongodb";
const port = process.argv[2], host = `127.0.0.1:${port}`, end = Date.now() + 60_000;
for (;;) try {
  const client = await MongoClient.connect(`mongodb://${host}/?directConnection=true`, { serverSelectionTimeoutMS: 500 }), admin = client.db("admin");
  await admin.command({ replSetInitiate: { _id: "ads", members: [{ _id: 0, host }] } }).catch(() => {});
  while (!(await admin.command({ hello: 1 })).isWritablePrimary) await new Promise((r) => setTimeout(r, 30));
  console.log(`${port} is ready, version ${(await admin.command({ buildInfo: 1 })).version}`);
  process.exit(0);
} catch (e) { if (Date.now() > end) { console.error(e.message); process.exit(1); } await new Promise((r) => setTimeout(r, 100)); }
