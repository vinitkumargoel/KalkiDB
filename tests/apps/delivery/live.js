// What a fixed workload can't compare answer by answer: many dispatchers at once, live updates and expiry. Each server is
// held to rules that must be true of any correct one.   node live.js [--only contention,stream,expiry] [--mongodb URI] [--ours URI]
const { MongoClient } = require("mongodb");
const { EJSON } = require("bson");
const { DeliveryApp, point } = require("./app");
const arg = (n, d) => { const i = process.argv.indexOf("--" + n); return i < 0 ? d : process.argv[i + 1]; };
const URIS = { mongodb: arg("mongodb", "mongodb://127.0.0.1:27101/?directConnection=true"), kalkidb: arg("ours", "mongodb://127.0.0.1:27102/?directConnection=true") };
const ONLY = arg("only", "contention,moving,stream,expiry").split(","), sleep = ms => new Promise(r => setTimeout(r, ms)), T = new Date("2026-10-24T18:00:00Z");
const order = (i, city = "BER") => ({ _id: i, city, createdAt: new Date(+T + i * 1000), kg: 1 + i % 5, items: [{ sku: "S1", qty: 1, cents: 100 }], customer: { name: "A" }, pickup: { loc: point(13.4, 52.5) }, dropoff: { loc: point(13.4 + (i % 50) / 1000, 52.5) }, notes: "x" });
const driver = (i, o = {}) => ({ _id: i, name: "D" + i, status: "idle", vehicle: { kind: "van", capacityKg: 12 }, loc: point(13.4 + i / 1000, 52.5), active: [], loadKg: 0, ...o });

async function contention(app, say) {
  await app.drivers.insertMany(Array.from({ length: 30 }, (_, i) => driver(i)));
  await app.zones.insertOne({ _id: 1, city: "BER", name: "all", enabled: true, priority: 1, area: { type: "Polygon", coordinates: [[[13, 52], [14, 52], [14, 53], [13, 53], [13, 52]]] } });
  const N = 600, errors = {}, note = e => { const k = `${e.code ?? e.name} ${e.message.slice(0, 80)}`; errors[k] = (errors[k] ?? 0) + 1; }, t = Date.now(); let next = 0, won = 0, lost = 0, delivered = 0;
  // 24 clerks place orders and 48 dispatchers fight over them; every order is offered to two dispatchers at the same time
  await Promise.all(Array.from({ length: 24 }, async () => { while (next < N) { const i = next++; await app.placeOrder(order(i)).catch(note); const a = i % 30, b = (i * 7) % 30;
    const r = await Promise.all([a, b].map(d => app.assign(i, d, new Date()).catch(e => (note(e), null)))); won += r.filter(x => x !== null).length; lost += r.filter(x => x === null).length;
    await app.offers.updateOne({ order: i % 40, driver: a }, { $inc: { n: 1 } }, { upsert: true }).catch(note);
    if (i % 2 && r.some(x => x !== null)) await Promise.all([1, 2].map(() => app.deliver(i, new Date(+T + i * 60000), {}).then(x => { if (x !== null) delivered++; }).catch(note))); // the driver taps twice
    await Promise.all([0, 1, 2].map(k => app.drivers.updateOne({ _id: a }, [{ $set: { seq: { $add: [{ $ifNull: ["$seq", 0] }, 1] } } }]).catch(note)));
  } }));
  const orders = await app.orders.find().toArray(), drivers = await app.drivers.find().toArray(), broken = [];
  const rule = (n, ok) => { if (!ok) broken.push(n); };
  const byId = new Map(orders.map(o => [o._id, o])), held = drivers.flatMap(d => d.active.map(o => [o, d._id]));
  rule("an order is with one driver at most", new Set(held.map(h => h[0])).size === held.length);
  rule("driver and order agree", held.every(([o, d]) => byId.get(o).driver?.id === d && byId.get(o).status === "assigned") && orders.filter(o => o.status === "assigned").length === held.length);
  rule("load is the sum of the orders", drivers.every(d => d.loadKg === d.active.reduce((s, o) => s + byId.get(o).kg, 0) && d.loadKg <= 12 && d.active.length <= 3));
  rule("one message per assignment", await app.outbox.countDocuments() === won && orders.filter(o => o.status !== "new").length === won);
  rule("codes have no gaps and no doubles", new Set(orders.map(o => o.code)).size === N && (await app.counters.findOne({ _id: "order:BER" })).n === N);
  rule("delivered once", (await app.payouts.aggregate([{ $group: { _id: null, n: { $sum: "$n" } } }]).toArray())[0]?.n === delivered && orders.filter(o => o.status === "delivered").length === delivered);
  rule("no lost update", drivers.reduce((s, d) => s + (d.seq ?? 0), 0) === 3 * N);
  rule("upserts made no doubles", (await app.offers.aggregate([{ $group: { _id: null, n: { $sum: "$n" } } }]).toArray())[0].n === N);
  say(`contention: ${won} assigned, ${lost} refused, ${delivered} delivered in ${Date.now() - t} ms; errors ${JSON.stringify(errors)}; broken rules: ${broken.join("; ") || "none"}`);
}

// 100 drivers move all the time while customers look at the map. Nobody may see a driver twice, miss one, or get one that doesn't fit the question.
async function moving(app, say) {
  const N = 100, c = app.drivers, until = Date.now() + 8000, odd = {}, count = k => { odd[k] = (odd[k] ?? 0) + 1; }; let moves = 0, looks = 0;
  await c.insertMany(Array.from({ length: N }, (_, i) => driver(i, { v: 0 })));
  const spot = () => point(13.4 + Math.random() / 5, 52.5 + Math.random() / 5), west = { type: "Polygon", coordinates: [[[13.3, 52.4], [13.5, 52.4], [13.5, 52.8], [13.3, 52.8], [13.3, 52.4]]] };
  const loop = async f => { while (Date.now() < until) await f(); };
  await Promise.all([...Array.from({ length: 12 }, () => loop(async () => { const p = spot(); await c.updateOne({ _id: Math.floor(Math.random() * N) }, { $set: { loc: p, status: p.coordinates[0] < 13.5 ? "idle" : "busy" }, $inc: { v: 1 } }); moves++; })),
    ...Array.from({ length: 4 }, () => loop(async () => {
      const near = (await c.aggregate([{ $geoNear: { near: point(13.4, 52.5), key: "loc", distanceField: "d" } }]).toArray()); looks++;
      if (new Set(near.map(x => x._id)).size < near.length) count("near: a driver twice"); if (new Set(near.map(x => x._id)).size < N) count("near: a driver missing"); if (near.some((x, i) => i && x.d < near[i - 1].d)) count("near: not in order");
      const zone = await c.find({ loc: { $geoWithin: { $geometry: west } } }).toArray(); if (zone.some(x => x.loc.coordinates[0] > 13.5)) count("zone: a driver outside"); if (new Set(zone.map(x => x._id)).size < zone.length) count("zone: a driver twice");
      const idle = await c.find({ status: "idle" }).toArray(); if (idle.some(x => x.status !== "idle" || x.loc.coordinates[0] >= 13.5)) count("status: does not fit"); if (new Set(idle.map(x => x._id)).size < idle.length) count("status: a driver twice");
      const s = app.client.startSession({ snapshot: true }); const all = await c.find({ loc: { $near: { $geometry: point(13.4, 52.5) } } }, { session: s }).toArray(); await s.endSession(); if (new Set(all.map(x => x._id)).size !== N || all.length !== N) count("snapshot: wrong number");
    }))]);
  const v = (await c.aggregate([{ $group: { _id: null, v: { $sum: "$v" } } }]).toArray())[0].v;
  say(`moving: ${moves} moves (${v} stored), ${looks} looks; ${JSON.stringify(odd)}`);
}

async function stream(app, say) {
  await app.drivers.insertMany([driver(1), driver(2)]);
  const plain = e => { const { _id, clusterTime, wallTime, collectionUUID, lsid, txnNumber, ...x } = e; return EJSON.stringify(x, { relaxed: false }).replace(/"uuid":\{[^}]*\}\}/, "").replace(/"purgeAt":\{[^}]*\}\}/, ""); };
  const all = app.orders.watch([], { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable", showExpandedEvents: true });
  const late = app.orders.watch([{ $match: { $or: [{ "updateDescription.updatedFields.status": { $exists: true } }, { operationType: "insert" }] } }, { $project: { "fullDocument.code": 1, "fullDocument.status": 1, operationType: 1, "updateDescription.updatedFields.status": 1, "updateDescription.truncatedArrays": 1 } }], { fullDocument: "updateLookup" });
  const seen = [], tokens = [], status = []; let stop = false;
  const read = async (s, f) => { while (!stop) { const e = await s.tryNext(); if (e) f(e); } };
  await all.tryNext(); await late.tryNext();
  const readers = [read(all, e => { seen.push(plain(e)); tokens.push(e._id); }), read(late, e => status.push(e))];
  for (let i = 0; i < 12; i++) { await app.placeOrder(order(i)); await app.assign(i, 1 + i % 2, T); if (i % 3 === 0) await app.deliver(i, new Date(+T + 9e5), { by: i }); }
  await app.orders.updateMany({ _id: { $lt: 4 } }, { $push: { history: { $each: [{ s: "x" }], $slice: -2 } }, $unset: { notes: 1 }, $set: { "items.0.qty": 9 } });
  await app.orders.updateOne({ _id: 5 }, [{ $set: { items: { $slice: ["$items", 0] }, "dropoff.loc.coordinates": [1, 2] } }]);
  await app.orders.replaceOne({ _id: 6 }, { ...order(6), code: "again", status: "new" }); await app.orders.deleteMany({ _id: { $gte: 10 } });
  await app.orders.createIndex({ kg: 1 }); await app.orders.dropIndex("kg_1"); await app.db.command({ collMod: "orders", index: { name: "purge", expireAfterSeconds: 60 } });
  await sleep(1500); stop = true; await Promise.all(readers); await all.close(); await late.close();
  const again = app.orders.watch([], { resumeAfter: tokens[7], fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable", showExpandedEvents: true }), rest = [];
  for (let e, n = 0; n < 3 && rest.length < seen.length;) if ((e = await again.tryNext())) rest.push(plain(e)); else n++;
  await again.close();
  say(`stream: ${seen.length} events, ${status.length} filtered, resumed ${rest.length}; the rest is the same after resuming: ${rest.join() === seen.slice(8).join()}`);
  return [...seen, ...status.map(plain)];
}

async function expiry(app, say) {
  const db = app.db, now = Date.now(), old = new Date(now - 3600e3), soon = new Date(now + 3600e3), left = {};
  await app.client.db("admin").command({ setParameter: 1, ttlMonitorSleepSecs: 1 });
  const p = db.collection("oldpings"); await p.createIndexes([{ key: { at: 1 }, expireAfterSeconds: 60, partialFilterExpression: { keep: false }, name: "ttl" }, { key: { loc: "2dsphere" } }]);
  const docs = [{ at: old, keep: false }, { at: old, keep: true }, { at: old }, { at: soon, keep: false }, { at: [soon, old], keep: false }, { at: [soon, soon], keep: false }, { at: +old, keep: false }, { keep: false }, { at: null, keep: false }, { at: [], keep: false }, { at: "x", keep: false }, { at: new Date(-1e12), keep: false }, { at: [5, old], keep: false }].map((d, i) => ({ _id: i, loc: point(i, 1), ...d }));
  await p.insertMany(docs);
  const ts = await db.createCollection("oldts", { timeseries: { timeField: "at", metaField: "m", granularity: "seconds" }, expireAfterSeconds: 86400 }), day = 864e5;
  await ts.insertMany([-9, -3, -1.5, -.5, 0].map((d, i) => ({ _id: i, at: new Date(now + d * day), m: i % 2 })));
  const part = await db.createCollection("parts", { timeseries: { timeField: "at", metaField: "m", granularity: "seconds" } });
  await part.createIndex({ at: 1 }, { expireAfterSeconds: 3600, partialFilterExpression: { m: 1 } }).catch(e => say("partial expiry: " + e.message));
  await part.insertMany([-9, -3, -1.5, 0].flatMap((d, i) => [0, 1].map(m => ({ _id: i * 2 + m, at: new Date(now + d * day), m }))));
  const cl = await db.createCollection("cl", { clusteredIndex: { key: { _id: 1 }, unique: true }, expireAfterSeconds: 60 });
  await cl.insertMany([{ _id: old }, { _id: soon }, { _id: 5 }, { _id: "x" }]);
  const cm = db.collection("cm"); await cm.createIndex({ at: 1 }, { name: "a" }); await cm.insertMany([{ _id: 1, at: old }, { _id: 2, at: soon }]);
  await db.command({ collMod: "cm", index: { name: "a", expireAfterSeconds: 10 } });
  await sleep(6000);
  for (const n of ["oldpings", "oldts", "parts", "cl", "cm"]) left[n] = (await db.collection(n).find().sort({ _id: 1 }).toArray()).map(d => d._id instanceof Date ? (+d._id < now ? "old" : "soon") : d._id);
  left.near = (await p.find({ loc: { $near: { $geometry: point(0, 1) } } }).toArray()).map(d => d._id);
  say("expiry: left " + JSON.stringify(left)); return [JSON.stringify(left)];
}

(async () => {
  const PARTS = { contention, moving, stream, expiry }, out = {};
  await Promise.all(Object.entries(URIS).map(async ([n, uri]) => {
    const client = await MongoClient.connect(uri, { maxPoolSize: 200 }); out[n] = {};
    for (const p of ONLY) { const db = "delivery_live_" + p; await client.db(db).dropDatabase(); const app = new DeliveryApp(client, db, T); await app.install(); out[n][p] = await PARTS[p](app, m => console.log(n.padEnd(8), m)).catch(e => console.log(n, p, "failed:", e)); }
    await client.close();
  }));
  for (const p of ONLY) { const x = out.mongodb[p], y = out.kalkidb[p]; if (!x || !y) continue; let d = 0; for (let i = 0; i < Math.max(x.length, y.length); i++) if (x[i] !== y[i] && d++ < 6) console.log(`${p} differs at ${i}\n  mongodb: ${x[i]?.slice(0, 1200)}\n  kalkidb: ${y[i]?.slice(0, 1200)}`); console.log(`${p}: ${d} of ${x.length} differ`); }
})();
