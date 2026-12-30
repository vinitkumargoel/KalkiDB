// The application: drivers, orders, zones, location pings, assignment, reports and expiry. It knows nothing about which server it talks to.
const { ObjectId, Long, Decimal128 } = require("mongodb");

const HOUR = 3600e3, DAY = 24 * HOUR;
const point = (lng, lat) => ({ type: "Point", coordinates: [lng, lat] });

class DeliveryApp {
  constructor(client, dbName, start) {
    this.client = client;
    this.db = client.db(dbName);
    this.start = start;
    for (const c of ["drivers", "orders", "zones", "pings", "events", "daily", "counters", "offers", "payouts", "outbox"]) this[c] = this.db.collection(c);
  }

  async install() {
    const db = this.db;
    await db.createCollection("drivers", {
      validator: { $jsonSchema: {
        bsonType: "object", required: ["name", "status", "vehicle", "loc"],
        properties: {
          status: { enum: ["idle", "offered", "busy", "offline"] },
          vehicle: { bsonType: "object", required: ["kind", "capacityKg"], properties: { kind: { enum: ["bike", "scooter", "van"] }, capacityKg: { bsonType: ["int", "double"], minimum: 1 } } },
          active: { bsonType: "array", maxItems: 3, uniqueItems: true },
          rating: { bsonType: ["double", "int"], minimum: 0, maximum: 5 },
        } } },
    });
    await db.createCollection("orders", { changeStreamPreAndPostImages: { enabled: true } });
    await db.createCollection("pings", { timeseries: { timeField: "at", metaField: "m", granularity: "seconds" } });
    await db.createCollection("events", { capped: true, size: 4 << 20, max: 5000 });
    await db.createCollection("customers", { collation: { locale: "en", strength: 2 } });
    await this.drivers.createIndexes([
      { key: { loc: "2dsphere", status: 1 }, name: "near" },
      { key: { status: 1, "vehicle.kind": 1, rating: -1 }, name: "pick" },
      { key: { phone: 1 }, name: "phone", unique: true, partialFilterExpression: { phone: { $type: "string" } } },
      { key: { skills: 1 }, name: "skills" },
    ]);
    await this.orders.createIndexes([
      { key: { code: 1 }, unique: true, name: "code" },
      { key: { status: 1, createdAt: -1 }, name: "queue" },
      { key: { "driver.id": 1, status: 1 }, name: "byDriver", partialFilterExpression: { status: { $in: ["assigned", "picked"] } } },
      { key: { "dropoff.loc": "2dsphere" }, name: "drop" },
      { key: { "pickup.loc": "2dsphere", createdAt: -1 }, name: "pick" },
      { key: { "items.sku": 1, "items.qty": 1 }, name: "sku" },
      { key: { notes: "text", "customer.name": "text" }, weights: { "customer.name": 5 }, name: "search" },
      { key: { purgeAt: 1 }, expireAfterSeconds: 0, name: "purge" },
    ]);
    await this.zones.createIndexes([{ key: { area: "2dsphere" }, name: "area" }, { key: { city: 1, name: 1 }, unique: true, name: "name" }]);
    await this.pings.createIndex({ "m.driver": 1, at: -1 });
    await this.pings.createIndex({ loc: "2dsphere" });
    await this.offers.createIndex({ order: 1, driver: 1 }, { unique: true });
    await db.createCollection("open_orders", { viewOn: "orders", pipeline: [{ $match: { status: { $in: ["new", "assigned", "picked"] } } }, { $project: { code: 1, status: 1, zone: 1, createdAt: 1, waited: { $dateDiff: { startDate: "$createdAt", endDate: this.start, unit: "minute" } } } }] });
  }

  // --- orders ---
  async nextCode(city) {
    const c = await this.counters.findOneAndUpdate({ _id: `order:${city}` }, { $inc: { n: 1 } }, { upsert: true, returnDocument: "after" });
    return `${city}-${String(c.n).padStart(6, "0")}`;
  }

  zoneOf(loc) {
    return this.zones.find({ area: { $geoIntersects: { $geometry: loc } }, enabled: true }).project({ name: 1, fee: 1, priority: 1 }).sort({ priority: -1, _id: 1 }).toArray();
  }

  async placeOrder(o) {
    const zones = await this.zoneOf(o.dropoff.loc);
    const code = o.code ?? await this.nextCode(o.city);
    const total = o.items.reduce((s, i) => s + i.qty * i.cents, 0);
    const doc = { ...o, code, zone: zones[0]?.name ?? null, zones: zones.map(z => z.name), status: "new", fee: zones[0]?.fee ?? Decimal128.fromString("9.90"), totalCents: Long.fromNumber(total), history: [{ s: "new", at: o.createdAt }] };
    await this.orders.insertOne(doc);
    return doc;
  }

  nearby(loc, { max = 5000, kinds, minRating = 0, kg = 0, limit = 5 } = {}) {
    return this.drivers.aggregate([
      { $geoNear: { near: loc, key: "loc", distanceField: "dist", maxDistance: max, spherical: true, query: { status: "idle", "vehicle.capacityKg": { $gte: kg }, ...(kinds && { "vehicle.kind": { $in: kinds } }) } } },
      { $match: { $or: [{ rating: { $gte: minRating } }, { rating: { $exists: false } }] } },
      { $addFields: { load: { $size: { $ifNull: ["$active", []] } } } },
      { $set: { score: { $round: [{ $add: [{ $divide: ["$dist", 100] }, { $multiply: ["$load", 7] }, { $multiply: [-2, { $ifNull: ["$rating", 3] }] }] }, 4] } } },
      { $sort: { score: 1, _id: 1 } }, { $limit: limit },
      { $project: { name: 1, dist: { $round: ["$dist", 3] }, score: 1, "vehicle.kind": 1 } },
    ]).toArray();
  }

  // Takes a driver for an order, both or neither. Returns the driver's id, or null when somebody was faster.
  async assign(orderId, driverId, at) {
    const session = this.client.startSession();
    try {
      return await session.withTransaction(async () => {
        const order = await this.orders.findOneAndUpdate({ _id: orderId, status: "new" }, { $set: { status: "assigned", driver: { id: driverId, at } }, $push: { history: { s: "assigned", at } } }, { session, returnDocument: "after" });
        if (!order) return null;
        const driver = await this.drivers.findOneAndUpdate(
          { _id: driverId, status: { $in: ["idle", "busy"] }, $expr: { $and: [{ $lt: [{ $size: { $ifNull: ["$active", []] } }, 3] }, { $gte: ["$vehicle.capacityKg", { $add: [{ $ifNull: ["$loadKg", 0] }, order.kg] }] }] } },
          [{ $set: { active: { $concatArrays: [{ $ifNull: ["$active", []] }, [orderId]] }, loadKg: { $add: [{ $ifNull: ["$loadKg", 0] }, order.kg] } } }, { $set: { status: { $cond: [{ $gte: [{ $size: "$active" }, 1] }, "busy", "idle"] } } }],
          { session, returnDocument: "after" });
        if (!driver) { await session.abortTransaction(); return null; }
        await this.outbox.insertOne({ _id: `a:${orderId}`, order: orderId, driver: driverId, at }, { session });
        return driverId;
      });
    } finally { await session.endSession(); }
  }

  async deliver(orderId, at, proof) {
    const session = this.client.startSession();
    try {
      return await session.withTransaction(async () => {
        const o = await this.orders.findOneAndUpdate({ _id: orderId, status: { $in: ["assigned", "picked"] } },
          [{ $set: { status: "delivered", deliveredAt: at, proof: { $literal: proof }, minutes: { $divide: [{ $subtract: [at, "$createdAt"] }, 60000] }, history: { $concatArrays: ["$history", [{ s: "delivered", at }]] }, purgeAt: { $dateAdd: { startDate: at, unit: "month", amount: 13 } } } }],
          { session, returnDocument: "after" });
        if (!o) { await session.abortTransaction(); return null; }
        await this.drivers.updateOne({ _id: o.driver.id }, [{ $set: { active: { $setDifference: ["$active", [orderId]] }, loadKg: { $subtract: ["$loadKg", o.kg] }, done: { $add: [{ $ifNull: ["$done", 0] }, 1] } } }, { $set: { status: { $cond: [{ $eq: ["$active", []] }, "idle", "busy"] } } }], { session });
        await this.payouts.updateOne({ _id: { driver: o.driver.id, day: at.toISOString().slice(0, 10) } }, { $inc: { n: 1, fees: o.fee }, $max: { last: at }, $min: { first: at }, $push: { top: { $each: [{ code: o.code, c: o.totalCents }], $sort: { c: -1, code: 1 }, $slice: 3 } } }, { session, upsert: true });
        return o.driver.id;
      });
    } finally { await session.endSession(); }
  }

  // --- pings ---
  async ingest(batch) {
    await this.pings.insertMany(batch.map(p => ({ _id: p._id, at: p.at, m: { driver: p.driver, city: p.city }, loc: p.loc, kmh: p.kmh, bat: p.bat })), { ordered: false });
    // Late pings must not move a driver back.
    return this.drivers.bulkWrite(batch.map(p => ({ updateOne: { filter: { _id: p.driver }, update: [{ $set: { loc: { $cond: [{ $gt: [p.at, { $ifNull: ["$seenAt", new Date(0)] }] }, p.loc, "$loc"] }, seenAt: { $max: ["$seenAt", p.at] }, pings: { $add: [{ $ifNull: ["$pings", 0] }, 1] } } }] } })), { ordered: false });
  }

  track(driver, from, to) {
    return this.pings.aggregate([
      { $match: { "m.driver": driver, at: { $gte: from, $lt: to } } },
      { $setWindowFields: { partitionBy: "$m.driver", sortBy: { at: 1 }, output: {
        prev: { $shift: { output: "$loc.coordinates", by: -1 } },
        avg5: { $avg: "$kmh", window: { range: [-5, 0], unit: "minute" } },
        rate: { $derivative: { input: "$bat", unit: "hour" }, window: { range: [-15, 0], unit: "minute" } },
        km: { $integral: { input: "$kmh", unit: "hour" }, window: { documents: ["unbounded", "current"] } },
        n: { $documentNumber: {} } } } },
      { $set: { moved: { $cond: [{ $isArray: "$prev" }, { $round: [{ $sqrt: { $add: [{ $pow: [{ $subtract: [{ $arrayElemAt: ["$loc.coordinates", 0] }, { $arrayElemAt: ["$prev", 0] }] }, 2] }, { $pow: [{ $subtract: [{ $arrayElemAt: ["$loc.coordinates", 1] }, { $arrayElemAt: ["$prev", 1] }] }, 2] }] } }, 9] }, null] }, avg5: { $round: ["$avg5", 6] }, km: { $round: ["$km", 6] }, rate: { $round: ["$rate", 6] } } },
      { $project: { _id: 0, at: 1, n: 1, moved: 1, avg5: 1, km: 1, rate: 1 } }, { $sort: { at: 1, n: 1 } },
    ]).toArray();
  }

  lastSeen() {
    return this.pings.aggregate([{ $sort: { "m.driver": 1, at: -1 } }, { $group: { _id: "$m.driver", at: { $first: "$at" }, loc: { $first: "$loc" }, kmh: { $first: "$kmh" } } }, { $sort: { _id: 1 } }]).toArray();
  }

  // --- reports ---
  reports(tz) {
    const s = this.start, day = { $dateTrunc: { date: "$createdAt", unit: "day", timezone: tz } };
    return {
      perDay: [this.orders, [{ $group: { _id: { day, zone: "$zone" }, n: { $sum: 1 }, cents: { $sum: "$totalCents" }, fee: { $sum: "$fee" }, avg: { $avg: "$minutes" }, late: { $sum: { $cond: [{ $gt: ["$minutes", 60] }, 1, 0] } } } }, { $sort: { "_id.day": 1, "_id.zone": 1 } }]],
      perHourFilled: [this.orders, [{ $match: { city: "BER" } }, { $group: { _id: { $dateTrunc: { date: "$createdAt", unit: "hour", timezone: tz } }, n: { $sum: 1 } } }, { $densify: { field: "_id", range: { step: 1, unit: "hour", bounds: "full" } } }, { $fill: { sortBy: { _id: 1 }, output: { n: { value: 0 } } } }, { $setWindowFields: { sortBy: { _id: 1 }, output: { roll: { $sum: "$n", window: { range: [-3, 0], unit: "hour" } }, ema: { $expMovingAvg: { input: "$n", N: 4 } } } } }, { $set: { h: { $dateToString: { date: "$_id", timezone: tz, format: "%Y-%m-%d %H:%M %z %G-W%V-%u" } } } }]],
      weekly: [this.orders, [{ $group: { _id: { $dateTrunc: { date: "$createdAt", unit: "week", startOfWeek: "monday", timezone: tz } }, p: { $percentile: { input: "$minutes", p: [0.5, 0.9, 0.99], method: "approximate" } }, m: { $median: { input: "$minutes", method: "approximate" } }, sd: { $stdDevSamp: "$minutes" } } }, { $sort: { _id: 1 } }]],
      board: [this.orders, [{ $match: { status: "delivered" } }, { $group: { _id: "$driver.id", n: { $sum: 1 }, m: { $avg: "$minutes" }, worst: { $topN: { n: 2, sortBy: { minutes: -1, code: 1 }, output: ["$code", "$minutes"] } } } }, { $setWindowFields: { sortBy: { n: -1 }, output: { rank: { $rank: {} }, dense: { $denseRank: {} } } } }, { $lookup: { from: "drivers", localField: "_id", foreignField: "_id", as: "d", pipeline: [{ $project: { _id: 0, name: 1, "vehicle.kind": 1 } }] } }, { $unwind: { path: "$d", preserveNullAndEmptyArrays: true } }, { $sort: { rank: 1, _id: 1 } }]],
      facets: [this.orders, [{ $facet: { bySize: [{ $bucket: { groupBy: "$kg", boundaries: [0, 1, 5, 20], default: "big", output: { n: { $sum: 1 }, codes: { $minN: { n: 2, input: "$code" } } } } }], byPrice: [{ $bucketAuto: { groupBy: "$totalCents", buckets: 5, granularity: "R5" } }], sku: [{ $unwind: { path: "$items", includeArrayIndex: "i" } }, { $group: { _id: "$items.sku", q: { $sum: "$items.qty" }, i: { $max: "$i" } } }, { $sort: { q: -1, _id: 1 } }, { $limit: 5 }], status: [{ $sortByCount: "$status" }, { $sort: { count: -1, _id: 1 } }] } }]],
      zoneLoad: [this.zones, [{ $lookup: { from: "orders", let: { z: "$name", p: "$priority" }, pipeline: [{ $match: { $expr: { $in: ["$$z", "$zones"] } } }, { $group: { _id: "$status", n: { $sum: 1 }, w: { $sum: { $multiply: ["$kg", "$$p"] } } } }, { $sort: { _id: 1 } }], as: "load" } }, { $project: { name: 1, load: { $arrayToObject: { $map: { input: "$load", in: { k: "$$this._id", v: { n: "$$this.n", w: { $round: ["$$this.w", 6] } } } } } } } }, { $sort: { name: 1 } }]],
      pingHours: [this.pings, [{ $group: { _id: { d: "$m.city", h: { $dateTrunc: { date: "$at", unit: "hour", binSize: 6, timezone: tz } } }, n: { $sum: 1 }, max: { $max: "$kmh" }, min: { $min: "$bat" }, avg: { $avg: "$kmh" } } }, { $sort: { _id: 1 } }]],
      idleGaps: [this.pings, [{ $setWindowFields: { partitionBy: "$m.driver", sortBy: { at: 1 }, output: { before: { $shift: { output: "$at", by: -1 } } } } }, { $set: { gap: { $dateDiff: { startDate: "$before", endDate: "$at", unit: "second" } } } }, { $match: { gap: { $gt: 300 } } }, { $group: { _id: "$m.driver", gaps: { $sum: 1 }, longest: { $max: "$gap" } } }, { $sort: { _id: 1 } }]],
      statusTimes: [this.orders, [{ $match: { "history.2": { $exists: true } } }, { $project: { code: 1, steps: { $map: { input: { $range: [1, { $size: "$history" }] }, in: { s: { $getField: { field: "s", input: { $arrayElemAt: ["$history", "$$this"] } } }, m: { $dateDiff: { startDate: { $arrayElemAt: ["$history.at", { $subtract: ["$$this", 1] }] }, endDate: { $arrayElemAt: ["$history.at", "$$this"] }, unit: "minute" } } } } } } }, { $unwind: "$steps" }, { $group: { _id: "$steps.s", m: { $avg: "$steps.m" }, mx: { $max: "$steps.m" }, n: { $count: {} } } }, { $sort: { _id: 1 } }]],
      calendar: [this.orders, [{ $project: { p: { $dateToParts: { date: "$createdAt", timezone: tz, iso8601: true } } } }, { $group: { _id: { y: "$p.isoWeekYear", w: "$p.isoWeek", d: "$p.isoDayOfWeek" }, n: { $sum: 1 } } }, { $sort: { _id: 1 } }]],
    };
  }

  rollup(tz, since) {
    return this.orders.aggregate([
      { $match: { createdAt: { $gte: since } } },
      { $group: { _id: { day: { $dateToString: { date: "$createdAt", timezone: tz, format: "%Y-%m-%d" } }, city: "$city" }, orders: { $sum: 1 }, cents: { $sum: "$totalCents" } } },
      { $merge: { into: "daily", whenMatched: [{ $set: { orders: "$$new.orders", cents: "$$new.cents", runs: { $add: [{ $ifNull: ["$runs", 0] }, 1] } } }], whenNotMatched: "insert" } },
    ]).toArray();
  }
}
module.exports = { DeliveryApp, point, HOUR, DAY, ObjectId };
