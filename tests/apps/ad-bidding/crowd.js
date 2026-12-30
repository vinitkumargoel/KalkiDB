// crowd.js [port...]: how much longer a grouping takes when several clients ask for it at once (default: both servers of servers.sh, one after the other).
import { MongoClient } from "mongodb";
const ports = process.argv.length > 2 ? process.argv.slice(2) : [27140, 27141];
for (const port of ports) {
  const client = await MongoClient.connect(`mongodb://127.0.0.1:${port}/?directConnection=true`), db = client.db("ads_crowd"), c = db.collection("a"); await db.dropDatabase();
  for (let i = 0; i < 120; i++) await c.insertMany(Array.from({ length: 1000 }, (_, j) => ({ _id: i * 1000 + j, user: `u${j}`, device: ["phone", "tablet", "tv"][j % 3], country: ["IN", "US", "DE", "FR"][i % 4], price: j * 7 % 600 })));
  const best = (_id) => [{ $group: { _id, best: { $topN: { n: 3, sortBy: { price: -1 }, output: "$_id" } } } }];
  for (const [name, pipeline] of [["grouped by two fields", best({ d: "$device", c: "$country" })], ["grouped by one field ", best("$device")]]) {
    const time = async (n, rounds) => { const t = []; for (let i = 0; i < rounds; i++) { const from = performance.now(); await Promise.all(Array.from({ length: n }, () => c.aggregate(pipeline).toArray())); t.push(performance.now() - from); } t.sort((a, b) => a - b); return `${t[rounds >> 1].toFixed(0)} ms (slowest ${t.at(-1).toFixed(0)})`; };
    await time(1, 3); console.log(port, name, "| 1 at a time:", await time(1, 10), "| 2 at once:", await time(2, 15), "| 4 at once:", await time(4, 15));
  }
  await db.dropDatabase(); await client.close();
}
