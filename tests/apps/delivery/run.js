// Runs one fixed workload on both servers and compares every answer and what is stored afterwards.
//   node run.js [--mongodb URI] [--ours URI] [--orders 1500] [--seed 1] [--out differences.json]
const { MongoClient, Long, Decimal128 } = require("mongodb");
const { EJSON } = require("bson");
const { DeliveryApp, point, HOUR, DAY } = require("./app");
const arg = (n, d) => { const i = process.argv.indexOf("--" + n); return i < 0 ? d : process.argv[i + 1]; };
const URIS = { mongodb: arg("mongodb", "mongodb://127.0.0.1:27101/?directConnection=true"), kalkidb: arg("ours", "mongodb://127.0.0.1:27102/?directConnection=true") };
const ORDERS = +arg("orders", 1500), SEED = +arg("seed", 1), DB = arg("db", "delivery");
const CITIES = { BER: [13.4, 52.52], NYC: [-73.98, 40.75], FJI: [179.98, -17.8] }; // Fiji lies on the 180th meridian
const TZ = { BER: "Europe/Berlin", NYC: "America/New_York", FJI: "Pacific/Fiji" };
const START = new Date("2026-10-24T18:00:00Z"); // Berlin's clocks go back during the run

function random(seed) { return () => { seed = (seed + 0x6D2B79F5) | 0; let t = Math.imul(seed ^ (seed >>> 15), 1 | seed); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; }; }
const wrap = x => x > 180 ? x - 360 : x < -180 ? x + 360 : x;
const r6 = x => Math.round(x * 1e6) / 1e6;

async function workload(uri) {
  const client = await MongoClient.connect(uri), rnd = random(SEED), answers = [], times = {};
  await client.db(DB).dropDatabase();
  const app = new DeliveryApp(client, DB, START), int = n => Math.floor(rnd() * n), pick = a => a[int(a.length)];
  const step = async (name, f, unordered) => {
    const t = process.hrtime.bigint(); let v;
    try { v = await f(); } catch (e) { v = { error: e.code ?? e.name, codeName: e.codeName, message: e.message }; }
    (times[name.split("#")[0]] ??= []).push(Number(process.hrtime.bigint() - t) / 1e6);
    let list = Array.isArray(v) ? v.map(x => EJSON.stringify(x, { relaxed: false })) : [EJSON.stringify(v ?? null, { relaxed: false })];
    if (unordered) list.sort();
    answers.push([name, list]); return v;
  };
  const near = (city, km) => { const [x, y] = CITIES[city], d = km / 111; return point(r6(wrap(x + (rnd() - .5) * 2 * d / Math.cos(y * Math.PI / 180))), r6(y + (rnd() - .5) * 2 * d)); };

  await step("install", () => app.install());
  const zones = [];
  for (const city in CITIES) for (let i = 0; i < 12; i++) {
    const [cx, cy] = near(city, 8).coordinates, r = 0.01 + rnd() * 0.05, n = 4 + int(8), ring = [];
    for (let k = 0; k < n; k++) { const a = 2 * Math.PI * k / n, q = r * (0.6 + 0.4 * rnd()); ring.push([r6(wrap(cx + q * Math.cos(a) / Math.cos(cy * Math.PI / 180))), r6(cy + q * Math.sin(a))]); }
    ring.push(ring[0]);
    const holes = i % 3 ? [] : [[0, 1, 2, 3, 0].map(k => [r6(wrap(cx + r * .2 * Math.cos(k * Math.PI / 2))), r6(cy + r * .2 * Math.sin(k * Math.PI / 2))])];
    zones.push({ _id: zones.length, city, name: `${city}-${i}`, enabled: i !== 5, priority: int(4), fee: Decimal128.fromString((2 + i * .35).toFixed(2)), area: i % 4 === 3 ? { type: "MultiPolygon", coordinates: [[ring]] } : { type: "Polygon", coordinates: [ring, ...holes] } });
  }
  await step("zones.insert", () => app.zones.insertMany(zones));
  const drivers = [];
  for (let i = 0; i < 240; i++) { const city = pick(Object.keys(CITIES)); drivers.push({ _id: i, name: `Driver ${i}`, city, ...(i % 5 && { phone: `+49${1000 + i}` }), status: i % 11 ? "idle" : "offline", vehicle: { kind: pick(["bike", "scooter", "van"]), capacityKg: pick([8, 20.5, 400]) }, ...(i % 7 && { rating: r6(2 + 3 * rnd()) }), skills: ["cold", "fragile", "alcohol"].filter(() => rnd() < .4), loc: near(city, 9) }); }
  await step("drivers.insert", () => app.drivers.insertMany(drivers));
  await step("drivers.badStatus", () => app.drivers.insertOne({ _id: 900, name: "x", status: "asleep", vehicle: { kind: "bike", capacityKg: 5 }, loc: point(1, 1) }));
  await step("drivers.badLoc", () => app.drivers.insertOne({ _id: 901, name: "x", status: "idle", vehicle: { kind: "bike", capacityKg: 5 }, loc: point(200, 1) }));
  await step("drivers.samePhone", () => app.drivers.insertOne({ _id: 902, name: "x", status: "idle", phone: "+491001", vehicle: { kind: "bike", capacityKg: 5 }, loc: point(1, 1) }));

  let clock = +START, pid = 0; const open = [], placed = [];
  for (let i = 0; i < ORDERS; i++) {
    clock += int(5 * 60e3); const city = pick(Object.keys(CITIES)), at = new Date(clock);
    const o = await step("order.place", () => app.placeOrder({ _id: i, city, createdAt: at, kg: pick([.4, 1, 2.5, 7, 19.9]), items: Array.from({ length: 1 + int(4) }, () => ({ sku: "S" + int(25), qty: 1 + int(5), cents: 100 + int(5000) })), customer: { name: pick(["Zoë Müller", "Ravi Kumar", "Anna Schmidt", "John O'Neil"]), vip: rnd() < .1 }, pickup: { loc: near(city, 6) }, dropoff: { loc: near(city, 10) }, notes: pick(["ring the bell", "leave at the door", "fragile glass, call first", "", "third floor, no lift"]) }));
    placed.push(o); open.push(i);
    if (i % 4 === 0) {
      const batch = Array.from({ length: 40 }, () => { const d = pick(drivers); return { _id: pid++, driver: d._id, city: d.city, at: new Date(clock - int(20 * 60e3)), loc: near(d.city, 9), kmh: r6(rnd() * 60), bat: int(101) }; });
      await step("pings.ingest", async () => { const r = await app.ingest(batch); return [r.matchedCount, r.modifiedCount]; });
    }
    const c = await step("drivers.nearby", () => app.nearby(o.pickup.loc, { max: pick([1500, 4000, 25000]), kg: o.kg, minRating: pick([0, 3, 4]), ...(rnd() < .3 && { kinds: ["bike", "scooter"] }) }));
    if (Array.isArray(c) && c.length) await step("order.assign", () => app.assign(i, pick(c)._id, new Date(clock)));
    if (rnd() < .3) await step("order.pick", async () => (await app.orders.updateMany({ status: "assigned", "driver.at": { $lt: new Date(clock - 6e5) } }, { $set: { status: "picked" }, $push: { history: { s: "picked", at: new Date(clock) } } })).modifiedCount);
    if (open.length > 12) await step("order.deliver", () => app.deliver(open.splice(int(open.length), 1)[0], new Date(clock), { sig: "x$" + i }));
    if (rnd() < .05) await step("order.items", () => app.orders.updateOne({ _id: int(i + 1), "items.sku": "S3" }, { $inc: { "items.$[three].qty": 1, "items.$[big].cents": -1 } }, { arrayFilters: [{ "three.sku": "S3" }, { "big.cents": { $gt: 4000 } }] }));
    if (i % 10 === 0) await step("feed", () => app.events.insertOne({ _id: i, t: clock }));
  }

  for (let q = 0; q < 120; q++) {
    const city = pick(Object.keys(CITIES)), p = near(city, 12), km = pick([.5, 2, 7, 30]);
    await step("geo.nearSphere#" + q, () => app.orders.find({ "dropoff.loc": { $nearSphere: { $geometry: p, $maxDistance: km * 1000, $minDistance: 100 } } }).project({ code: 1 }).limit(25).toArray());
    await step("geo.circle#" + q, () => app.orders.find({ "dropoff.loc": { $geoWithin: { $centerSphere: [p.coordinates, km / 6378.1] } }, status: "delivered" }).project({ code: 1 }).toArray(), true);
    const z = pick(zones);
    await step("geo.zone#" + q, () => app.orders.find({ "dropoff.loc": { $geoWithin: { $geometry: z.area } } }).project({ code: 1 }).toArray(), true);
    await step("geo.zonePings#" + q, () => app.pings.countDocuments({ loc: { $geoWithin: { $geometry: z.area } } }));
    const b = near(city, 12).coordinates, a = p.coordinates;
    await step("geo.route#" + q, () => app.zones.find({ area: { $geoIntersects: { $geometry: { type: "LineString", coordinates: [a, b] } } } }).project({ name: 1 }).toArray(), true);
    await step("geo.zoneOf#" + q, () => app.zoneOf(p));
    await step("geo.pingNear#" + q, () => app.pings.aggregate([{ $geoNear: { near: p, distanceField: "d", maxDistance: km * 1000, key: "loc" } }, { $match: { "m.city": city } }, { $limit: 10 }, { $project: { d: { $round: ["$d", 2] } } }, { $sort: { d: 1, _id: 1 } }]).toArray());
    const d = int(240), f = +START + int(clock - START);
    await step("track#" + q, () => app.track(d, new Date(f), new Date(f + DAY)));
    await step("search#" + q, () => app.orders.find({ $text: { $search: pick(["bell", "muller", "glass -kumar", "\"no lift\"", "ravi door"]) }, city }).project({ score: { $meta: "textScore" }, code: 1 }).sort({ score: { $meta: "textScore" }, _id: 1 }).limit(15).toArray());
    await step("queue#" + q, () => app.orders.find({ status: { $in: pick([["new"], ["new", "picked"], ["delivered"]]) }, createdAt: { $lt: new Date(f) } }).sort({ createdAt: -1 }).skip(int(20)).limit(20).project({ code: 1, zone: 1, history: { $slice: -1 } }).toArray());
    await step("sku#" + q, () => app.orders.find({ items: { $elemMatch: { sku: "S" + int(25), qty: { $gte: 4 } } } }).project({ "items.$": 1 }).sort({ _id: 1 }).toArray());
  }
  await step("lastSeen", () => app.lastSeen());
  for (const c in TZ) for (const [n, [coll, p]] of Object.entries(app.reports(TZ[c]))) await step(`report.${n}#${c}`, () => coll.aggregate(p).toArray());
  for (let i = 0; i < 2; i++) await step("rollup", () => app.rollup("Europe/Berlin", new Date(+START + i * DAY)));
  await step("view", () => app.db.collection("open_orders").find({ waited: { $lt: -60 } }).sort({ createdAt: 1, _id: 1 }).toArray());
  // old data: pings by age, orders archived into another collection and removed
  await step("purge.pings", () => app.pings.deleteMany({ "m.driver": { $lt: 40 } }));
  await step("purge.archive", () => app.orders.aggregate([{ $match: { status: "delivered", createdAt: { $lt: new Date(+START + DAY) } } }, { $unset: ["items", "history"] }, { $merge: { into: "archive", on: "_id", whenMatched: "fail" } }]).toArray());
  await step("purge.orders", () => app.orders.deleteMany({ status: "delivered", createdAt: { $lt: new Date(+START + DAY) } }));
  await step("indexes", async () => { const r = []; for (const n of ["drivers", "orders", "zones", "pings", "offers"]) r.push(...(await app.db.collection(n).listIndexes().toArray())); return r; });
  await step("collections", () => app.db.listCollections().toArray().then(l => l.map(c => { if (c.info) delete c.info.uuid; return c; })), true);
  for (const n of ["drivers", "orders", "zones", "pings", "events", "daily", "counters", "payouts", "outbox", "archive"]) await step("stored." + n, async () => (await app.db.collection(n).find().sort({ _id: 1 }).toArray()).map(d => n === "pings" ? { _id: d._id, at: d.at, driver: d.m.driver, city: d.m.city, loc: d.loc, kmh: d.kmh, bat: d.bat } : d)); // MongoDB gives a measurement's fields in any order
  await client.close();
  return { answers, times };
}

(async () => {
  const [a, b] = await Promise.all([workload(URIS.mongodb), workload(URIS.kalkidb)]); // side by side, so the times are only a hint
  let same = 0; const diffs = [];
  for (let i = 0; i < Math.max(a.answers.length, b.answers.length); i++) {
    const [n, x] = a.answers[i] ?? [], [m, y] = b.answers[i] ?? [];
    if (n === m && x.length === y.length && x.every((v, k) => v === y[k])) { same++; continue; }
    const k = (x ?? []).findIndex((v, k) => v !== y?.[k]);
    diffs.push({ i, step: n, ours: m, rows: [x?.length, y?.length], at: k, mongodb: x?.[k < 0 ? x.length : k], kalkidb: y?.[k < 0 ? x.length : k] });
  }
  require("fs").writeFileSync(arg("out", "/tmp/delivery-differences.json"), JSON.stringify(diffs, null, 1));
  console.log(`${same} of ${a.answers.length} answers are the same, ${diffs.length} differ`);
  const by = {}; for (const d of diffs) (by[d.step?.split("#")[0]] ??= []).push(d);
  for (const n in by) { const d = by[n][0]; console.log(`\n${n}: ${by[n].length}, rows ${d.rows}\n  mongodb: ${String(d.mongodb).slice(0, 400)}\n  kalkidb: ${String(d.kalkidb).slice(0, 400)}`); }
  const errs = {}; for (const [n, l] of a.answers) if (l[0]?.startsWith('{"error"')) (errs[n.split("#")[0]] ??= new Set()).add(l[0].slice(0, 200));
  console.log("\nerrors on mongodb:", errs);
  if (process.argv.includes("--times")) for (const n in a.times) { const m = l => [...l].sort((x, y) => x - y)[l.length >> 1].toFixed(2); console.log(n.padEnd(18), "median ms", m(a.times[n]), m(b.times[n] ?? [0])); }
})();
