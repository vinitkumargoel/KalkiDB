// Many pings while customers look at the map, then reports over all of them and the removal of the old half. One server at a time.
//   node load.js [--pings 400000] [--rate 5000]     Compares the answers and prints how long each step took.
const { MongoClient } = require("mongodb"), { EJSON } = require("bson"), { DeliveryApp, point } = require("./app");
const arg = (n, d) => { const i = process.argv.indexOf("--" + n); return i < 0 ? d : process.argv[i + 1]; };
const URIS = { mongodb: arg("mongodb", "mongodb://127.0.0.1:27101/?directConnection=true"), kalkidb: arg("ours", "mongodb://127.0.0.1:27102/?directConnection=true") };
const N = +arg("pings", 400000), RATE = +arg("rate", 0), // --rate: both get the same number of pings per second
  T = new Date("2026-10-24T18:00:00Z"), hash = i => { i = Math.imul(i ^ (i >>> 15), 0x2c1b3c6d); i = Math.imul(i ^ (i >>> 12), 0x297a2d39); return ((i ^ (i >>> 15)) >>> 0) / 4294967296; };
const ping = i => ({ _id: i, driver: i % 500, city: ["BER", "NYC"][i % 2], at: new Date(+T + Math.floor(i / 500) * 30000 + i % 500), loc: point(13 + Math.round(hash(i) * 1e6) / 1e6, 52 + Math.round(hash(i + 1e8) * 1e6) / 1e6), kmh: Math.round(hash(i + 2e8) * 600) / 10, bat: i % 101 });
(async () => {
  const out = {};
  for (const [n, uri] of Object.entries(URIS)) {
    const client = await MongoClient.connect(uri, { maxPoolSize: 40 }), o = out[n] = {}; await client.db("delivery_load").dropDatabase();
    const app = new DeliveryApp(client, "delivery_load", T); await app.install();
    const step = async (k, f) => { const t = Date.now(); const v = await f().catch(e => ({ error: e.message })); o[k] = [Date.now() - t, EJSON.stringify(v)]; };
    await app.drivers.insertMany(Array.from({ length: 500 }, (_, i) => ({ _id: i, name: "D" + i, status: "idle", vehicle: { kind: "van", capacityKg: 100 }, loc: point(13.5, 52.5) })));
    const begun = Date.now(); let next = 0, busy = true; const looks = [];
    const writers = Array.from({ length: 8 }, async () => { while (next < N) { const a = next; next += 500; if (RATE) await new Promise(r => setTimeout(r, begun + a / RATE * 1000 - Date.now())); await app.ingest(Array.from({ length: Math.min(500, N - a) }, (_, k) => ping(a + k))); } });
    const readers = Array.from({ length: 4 }, async () => { while (busy) { const t = performance.now(); await app.nearby(point(13 + Math.random(), 52 + Math.random()), { max: 20000 }); looks.push(performance.now() - t); await new Promise(r => setTimeout(r, 5)); } });
    await step("ingest", async () => { await Promise.all(writers); }); busy = false; await Promise.all(readers); looks.sort((a, b) => a - b);
    o.looks = [`${looks.length}, median ${looks[looks.length >> 1].toFixed(1)} ms, 99% ${looks[Math.floor(looks.length * .99)].toFixed(1)} ms`, ""];
    await step("drivers", () => app.drivers.find().sort({ _id: 1 }).toArray());
    await step("lastSeen", () => app.lastSeen());
    for (const k of ["pingHours", "idleGaps"]) await step(k, () => { const [c, p] = app.reports("Europe/Berlin")[k]; return c.aggregate(p, { allowDiskUse: true }).toArray(); });
    await step("track", () => app.track(7, T, new Date(+T + 864e5)));
    await step("inZone", () => app.pings.countDocuments({ loc: { $geoWithin: { $centerSphere: [[13.5, 52.5], .001] } } }));
    await step("nearPings", () => app.pings.aggregate([{ $geoNear: { near: point(13.5, 52.5), key: "loc", distanceField: "d", maxDistance: 1000 } }, { $sort: { d: 1, _id: 1 } }, { $limit: 20 }, { $project: { x: "$d" } }]).toArray());
    await step("grid", () => app.pings.aggregate([{ $group: { _id: { x: { $floor: { $multiply: [{ $arrayElemAt: ["$loc.coordinates", 0] }, 20] } }, y: { $floor: { $multiply: [{ $arrayElemAt: ["$loc.coordinates", 1] }, 20] } } }, n: { $sum: 1 }, v: { $max: "$kmh" } } }, { $sort: { n: -1, _id: 1 } }]).toArray());
    await step("removeOld", async () => (await app.pings.deleteMany({ at: { $lt: new Date(+T + N / 1000 * 30000) } })).deletedCount);
    await step("left", () => app.pings.countDocuments({})); await client.close();
  }
  for (const k in out.mongodb) { const [a, x] = out.mongodb[k], [b, y] = out.kalkidb[k]; console.log(k.padEnd(10), "mongodb", a, "kalkidb", b, k === "looks" ? "" : "ms", x === y ? "same" : `DIFFERENT\n  ${x.slice(0, 500)}\n  ${y.slice(0, 500)}`); }
})();
