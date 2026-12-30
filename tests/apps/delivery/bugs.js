// The smallest way to show each bug that this application found.   node bugs.js [--mongodb URI] [--ours URI]
const { MongoClient } = require("mongodb");
const arg = (n, d) => { const i = process.argv.indexOf("--" + n); return i < 0 ? d : process.argv[i + 1]; };
const URIS = { mongodb: arg("mongodb", "mongodb://127.0.0.1:27101/?directConnection=true"), kalkidb: arg("ours", "mongodb://127.0.0.1:27102/?directConnection=true") };
const T = Date.parse("2026-10-24T18:00:00Z"), H = 3600e3, point = (x, y) => ({ type: "Point", coordinates: [x, y] });
const BUGS = {
  async "distinct on a time series with an index gives a null that nobody stored"(db) {
    const c = await db.createCollection("a", { timeseries: { timeField: "at", metaField: "m" } });
    await c.insertMany([{ at: new Date(T), m: { driver: 1 } }, { at: new Date(T), m: { city: "BER" } }]);
    const before = await c.distinct("m.driver"); await c.createIndex({ "m.driver": 1 });
    return { withoutIndex: before, withIndex: await c.distinct("m.driver") };
  },
  async "a driver who moves while the search is read keeps the old place in the order"(db) {
    const c = db.collection("b"), out = {}; await c.createIndex({ loc: "2dsphere" });
    for (const kind of ["$geoNear", "$near"]) {
      await c.deleteMany({}); await c.insertMany([1, 2, 3, 4].map(i => ({ _id: i, loc: point(i / 1000, 0) })));
      const cur = kind === "$near" ? c.find({ loc: { $near: { $geometry: point(0, 0) } } }, { batchSize: 1 }) : c.aggregate([{ $geoNear: { near: point(0, 0), key: "loc", distanceField: "metres" } }], { batchSize: 1 });
      const got = [await cur.next()]; await c.updateOne({ _id: 2 }, { $set: { loc: point(1, 0) } }); // from 222 m to 111 km
      got.push(...await cur.toArray()); out[kind] = got.map(d => `${d._id}: ${Math.round(d.metres ?? d.loc.coordinates[0] * 111319)} m`);
    }
    return out;
  },
};
(async () => { for (const [name, f] of Object.entries(BUGS)) { console.log("\n" + name); for (const [n, uri] of Object.entries(URIS)) { const c = await MongoClient.connect(uri), db = c.db("delivery_bugs"); await db.dropDatabase(); console.log(" ", n.padEnd(8), JSON.stringify(await f(db))); await c.close(); } } })();
