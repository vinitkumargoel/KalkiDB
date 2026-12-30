// The fraud platform: payments become events, events become projections, and every payment is scored from what the database knows at that moment.
import { createHash } from "node:crypto";
import { DAY, HOUR, MIN, CITIES, canon, dec, long } from "./util.js";
import { km, toExpr } from "./rules.js";

const TX = { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } };
export class Platform {
  constructor(client, name) { this.client = client; this.db = client.db(name); this.retries = 0; }
  c(n) { return this.db.collection(n); }

  async setup(rules, accounts) {
    const { db } = this; await db.dropDatabase();
    await db.createCollection("events", { validator: { $jsonSchema: { bsonType: "object", required: ["_id", "stream", "v", "type", "at", "body"], properties: { v: { bsonType: "long", minimum: 1 }, type: { enum: ["AccountOpened", "PaymentMade", "PaymentScored", "CaseOpened", "CaseMoved", "NoteAdded", "LimitChanged", "Chargeback"] }, body: { bsonType: "object" } } } } });
    await this.c("events").createIndexes([{ key: { stream: 1, v: 1 }, unique: true }, { key: { type: 1, at: 1 } }]);
    await this.c("payments").createIndexes([{ key: { acct: 1, ts: -1 } }, { key: { device: 1, ts: 1 }, sparse: true }, { key: { loc: "2dsphere", ts: 1 } }, { key: { "merchant.id": 1 }, partialFilterExpression: { cents: { $gt: 5000 } } }]);
    await db.createCollection("cases", { changeStreamPreAndPostImages: { enabled: true }, collation: { locale: "en", strength: 2 }, validator: { $or: [{ state: { $in: ["open", "review", "escalated"] } }, { state: "closed", verdict: { $in: ["fraud", "clean"] } }] } });
    await this.c("cases").createIndexes([{ key: { acct: 1 }, unique: true, partialFilterExpression: { open: true }, name: "one_open" }, { key: { state: 1, priority: -1, due: 1 } }, { key: { "notes.text": "text", title: "text" }, weights: { title: 5 }, default_language: "english", collation: { locale: "simple" } }]);
    await this.c("links").createIndexes([{ key: { a: 1 } }, { key: { b: 1 } }]);
    await this.c("zones").createIndex({ area: "2dsphere" });
    await db.createCollection("metrics", { timeseries: { timeField: "ts", metaField: "k", granularity: "minutes" } });
    await db.createCollection("riskyAccounts", { viewOn: "accounts", pipeline: [{ $match: { spent: { $gt: 0 } } }, { $set: { ratio: { $round: [{ $divide: ["$alerts", { $max: ["$payments", 1] }] }, 4] } } }, { $match: { ratio: { $gt: 0.1 } } }] });
    await this.c("rules").insertMany(rules);
    await this.c("counters").insertOne({ _id: "events", n: long(0) });
    await this.c("zones").insertMany(CITIES.map(([n, cc, x, y], i) => { const w = 0.2, ring = [[x - w, y - w], [x + w, y - w], [x + w, y + w], [x - w, y + w], [x - w, y - w]]; return { _id: n, cc, risk: i * 3, area: i % 3 ? { type: "Polygon", coordinates: [ring] } : { type: "MultiPolygon", coordinates: [[ring]] } }; }));
    for (let i = 0; i < accounts; i++) await this.append(`acct:a${i}`, 0, [{ type: "AccountOpened", at: new Date(Date.UTC(2026, 1, 1) + i * MIN), body: { acct: `a${i}`, home: CITIES[i % 10][1], limit: dec(50000 + i * 100) } }]);
  }

  async tx(f) { // the retry loop of the drivers' guide, counted
    const s = this.client.startSession();
    try { return await s.withTransaction(async () => { this.retries++; return f(s); }, TX); } finally { this.retries--; await s.endSession(); }
  }
  /** Adds events after version `v` of a stream, numbered over all streams, and changes the projections in the same transaction. */
  append(stream, v, events, also) {
    return this.tx(async (session) => {
      const { n } = await this.c("counters").findOneAndUpdate({ _id: "events" }, { $inc: { n: long(events.length) } }, { session, returnDocument: "after" });
      const first = Number(n) - events.length + 1;
      const docs = events.map((e, i) => ({ _id: long(first + i), stream, v: long(v + i + 1), ...e }));
      await this.c("events").insertMany(docs, { session });
      for (const e of docs) await project(this.db, "", e, session);
      if (also) await also(session);
      return docs;
    });
  }
  async version(stream, session) { return Number((await this.c("events").find({ stream }, { session }).sort({ v: -1 }).limit(1).toArray())[0]?.v ?? 0); }

  /** Everything known about a payment before it is accepted. One pipeline for velocity, one for places, one for linked accounts. */
  async features(p) {
    const since = new Date(+p.ts - 7 * DAY), win = (ms) => ({ $sum: { $cond: [{ $gte: ["$ts", new Date(+p.ts - ms)] }, 1, 0] } });
    const [vel] = await this.c("payments").aggregate([{ $match: { acct: p.acct, ts: { $gte: since, $lt: p.ts } } }, { $facet: {
      sums: [{ $group: { _id: null, h1: win(HOUR), h6: win(6 * HOUR), d1: win(DAY), n: { $sum: 1 }, avg: { $avg: "$cents" }, sd: { $stdDevSamp: "$cents" }, spent: { $sum: "$amount" }, shops: { $addToSet: "$merchant.id" }, cc: { $addToSet: "$merchant.country" } } },
        { $set: { shops: { $size: "$shops" }, cc: { $sortArray: { input: "$cc", sortBy: 1 } }, z: { $cond: [{ $gt: ["$sd", 0] }, { $divide: [{ $subtract: [p.cents, "$avg"] }, "$sd"] }, null] } } }],
      last: [{ $sort: { ts: -1, _id: 1 } }, { $limit: 1 }, { $project: { _id: 1, ts: 1, km: km("$loc.coordinates", { $literal: p.loc.coordinates }) } }, { $set: { speed: { $divide: ["$km", { $max: [{ $divide: [{ $dateDiff: { startDate: "$ts", endDate: p.ts, unit: "second" } }, 3600] }, 0.01] }] } } }],
      burst: [{ $setWindowFields: { partitionBy: "$card", sortBy: { ts: 1 }, output: { n: { $count: {}, window: { range: [-3, 0], unit: "hour" } }, ema: { $expMovingAvg: { input: "$cents", N: 4 } } } } }, { $group: { _id: "$card", peak: { $max: "$n" }, ema: { $last: "$ema" } } }, { $sort: { _id: 1 } }],
    } }]).toArray();
    const zones = await this.c("zones").find({ area: { $geoIntersects: { $geometry: p.loc } } }).project({ risk: 1 }).sort({ _id: 1 }).toArray();
    const near = await this.c("payments").aggregate([{ $geoNear: { near: p.loc, key: "loc", distanceField: "m", maxDistance: 5000, query: { ts: { $gte: new Date(+p.ts - DAY) }, acct: { $ne: p.acct } }, spherical: true } }, { $group: { _id: null, n: { $sum: 1 }, accts: { $addToSet: "$acct" }, min: { $min: "$m" } } }, { $project: { _id: 0, n: 1, accts: { $size: "$accts" }, min: { $round: ["$min", 2] } } }]).toArray();
    const [g] = p.device ? await this.c("links").aggregate([{ $match: { a: p.device } }, { $graphLookup: { from: "links", startWith: "$b", connectFromField: "b", connectToField: "a", as: "net", maxDepth: 4, depthField: "hop", restrictSearchWithMatch: { n: { $gte: 1 } } } },
      { $unwind: "$net" }, { $group: { _id: "$net.b", hop: { $min: "$net.hop" } } }, { $group: { _id: null, accts: { $sum: { $cond: [{ $regexMatch: { input: "$_id", regex: /^a/ } }, 1, 0] } }, all: { $sum: 1 }, far: { $max: "$hop" } } }]).toArray() : [];
    const s = vel.sums[0] ?? {}, l = vel.last[0];
    return { h1: s.h1 ?? 0, h6: s.h6 ?? 0, d1: s.d1 ?? 0, n: s.n ?? 0, shops: s.shops ?? 0, cc: s.cc ?? [], z: s.z == null ? null : +s.z.toPrecision(9), spent: s.spent ?? dec(0), speed: l ? Math.round(l.speed * 100) / 100 : null, burst: Math.max(0, ...vel.burst.map((b) => b.peak)), ema: vel.burst.map((b) => +b.ema.toPrecision(9)),
      zone: Math.max(0, ...zones.map((x) => x.risk)), crowd: near[0] ?? null, ring: g ? { accts: g.accts, all: g.all, far: g.far } : null };
  }
  /** The rules come from the database and become one expression that the server works out over the payment and its features. */
  async score(p, x) {
    const rules = await this.c("rules").find({ on: true }).sort({ _id: 1 }).toArray();
    const [o] = await this.db.aggregate([{ $documents: [{ $literal: { ...p, x } }] }, { $project: { hits: { $filter: { input: rules.map((q) => ({ $cond: [toExpr(q.when), { id: q._id, w: q.weight }, null] })), as: "h", cond: { $ne: ["$$h", null] } } } } },
      { $set: { score: { $min: [100, { $sum: "$hits.w" }] } } }, { $set: { action: { $switch: { branches: [{ case: { $gte: ["$score", 60] }, then: "block" }, { case: { $gte: ["$score", 35] }, then: "review" }], default: "allow" } } } }]).toArray();
    return { score: o.score, action: o.action, rules: o.hits.map((h) => h.id) };
  }
  async pay(p) {
    const x = await this.features(p), d = await this.score(p, x), stream = `acct:${p.acct}`;
    for (;;) {
      const v = await this.version(stream);
      try {
        return await this.append(stream, v, [{ type: "PaymentMade", at: p.ts, body: p }, { type: "PaymentScored", at: p.ts, body: { payment: p._id, acct: p.acct, ...d, x } }], async (session) => {
          if (d.action !== "allow") await this.alert(p, d, session);
        }).then(async () => { await this.c("metrics").insertOne({ ts: p.ts, k: { cat: p.channel, action: d.action }, score: d.score }); return d; });
      } catch (e) { if (e.code !== 11000) throw e; this.clashes = (this.clashes ?? 0) + 1; }
    }
  }
  /** One open case for each account, whoever finds the second alert. */
  alert(p, d, session) {
    return this.c("cases").updateOne({ acct: p.acct, open: true }, [{ $set: { _id: { $ifNull: ["$_id", `case-${p._id}`] }, title: { $ifNull: ["$title", { $concat: ["Case of ", p.acct, " in ", { $ifNull: [p.merchant?.country ?? null, "??"] }] }] }, state: { $ifNull: ["$state", "open"] }, opened: { $ifNull: ["$opened", p.ts] }, due: { $min: ["$due", { $dateAdd: { startDate: p.ts, unit: "hour", amount: d.action === "block" ? 4 : 48 } }] },
      priority: { $max: ["$priority", d.score] }, total: { $add: [{ $ifNull: ["$total", dec(0)] }, p.amount] }, alerts: { $concatArrays: [{ $ifNull: ["$alerts", []] }, [{ p: p._id, s: d.score, rules: d.rules, seen: false }]] }, notes: { $ifNull: ["$notes", []] } } }], { upsert: true, session });
  }
  /** An analyst takes the most urgent case, works through its alerts and moves it on. */
  async work(who, now, r) {
    const c = await this.c("cases").findOneAndUpdate({ open: true, state: { $in: ["open", "escalated"] }, $or: [{ lease: { $exists: false } }, { lease: { $lt: now } }] }, { $set: { owner: who, state: "review", lease: new Date(+now + HOUR) }, $inc: { taken: 1 } }, { sort: { priority: -1, due: 1, _id: 1 }, returnDocument: "after" });
    if (!c) return null;
    await this.c("cases").updateOne({ _id: c._id }, { $set: { "alerts.$[a].seen": true, "alerts.$[a].by": who }, $push: { notes: { $each: [{ by: who, at: now, text: r.pick(["Customer denies the payment, card stolen in Paris", "Device shared by several accounts, looks like a ring", "Called the customer, travelling for work", "Chargeback received, refund made"]) }], $slice: -5, $sort: { at: 1 } } } }, { arrayFilters: [{ "a.s": { $gte: 40 }, "a.seen": false }] });
    const to = r.pick(["closed", "escalated", "open", "bad"]);
    try { await this.c("cases").updateOne({ _id: c._id, owner: who }, to === "closed" ? { $set: { state: "closed", verdict: r.pick(["fraud", "clean"]) }, $unset: { open: "", lease: "" } } : { $set: { state: to }, $unset: { lease: "" } }); } catch (e) { return `${c._id} refused ${e.code} ${JSON.stringify(e.errInfo?.details ?? null)}`; }
    return `${c._id} ${to} ${c.taken}`;
  }
}

/** One event into the projections. The same function serves live writes and rebuilds, with another prefix. */
export async function project(db, pre, e, session) {
  const c = (n) => db.collection(pre + n), b = e.body, o = { session, upsert: true };
  if (e.type === "AccountOpened") await c("accounts").insertOne({ _id: b.acct, home: b.home, limit: b.limit, spent: dec(0), payments: 0, alerts: 0, seen: long(0), days: {}, recent: [] }, { session });
  else if (e.type === "PaymentMade") {
    await c("payments").insertOne(b, { session });
    const day = b.ts.toISOString().slice(0, 10);
    await c("accounts").updateOne({ _id: b.acct, seen: { $lt: e._id } }, { $inc: { spent: b.amount, payments: 1, [`days.${day}.n`]: 1, [`days.${day}.cents`]: b.cents }, $set: { seen: e._id }, $max: { biggest: b.cents, last: b.ts }, $min: { first: b.ts }, $push: { recent: { $each: [{ p: b._id, c: b.cents, ts: b.ts }], $sort: { c: -1, p: 1 }, $slice: 5 } }, $addToSet: { countries: b.merchant?.country ?? "??", ...(Array.isArray(b.flags) ? { flags: { $each: b.flags } } : {}) } }, { session });
    const pairs = [[b.acct, b.card], [b.card, b.acct], ...(b.device ? [[b.acct, b.device], [b.device, b.acct]] : []), [b.acct, b.ip], [b.ip, b.acct]];
    await c("links").bulkWrite(pairs.map(([a, z]) => ({ updateOne: { filter: { _id: `${a}>${z}` }, update: { $setOnInsert: { a, b: z, first: b.ts }, $inc: { n: 1 }, $max: { last: b.ts } }, upsert: true } })), { session, ordered: true });
    await c("hours").updateOne({ _id: { cat: b.merchant?.cat ?? null, h: new Date(Math.floor(+b.ts / HOUR) * HOUR) } }, [{ $set: { n: { $add: [{ $ifNull: ["$n", 0] }, 1] }, cents: { $add: [{ $ifNull: ["$cents", 0] }, b.cents] }, top: { $slice: [{ $sortArray: { input: { $concatArrays: [{ $ifNull: ["$top", []] }, [{ c: b.cents, p: b._id }]] }, sortBy: { c: -1, p: 1 } } }, 3] } } }], o);
  } else if (e.type === "PaymentScored") {
    await c("payments").updateOne({ _id: b.payment }, { $set: { score: b.score, action: b.action, rules: b.rules } }, { session });
    await c("accounts").updateOne({ _id: b.acct }, [{ $set: { seen: e._id, alerts: { $add: ["$alerts", { $cond: [b.action !== "allow", 1, 0] }] }, trust: { $round: [{ $add: [{ $multiply: [{ $ifNull: ["$trust", 50] }, 0.9] }, { $multiply: [{ $subtract: [100, b.score] }, 0.1] }] }, 6] } } }], { session });
  }
}
export const PROJECTIONS = ["accounts", "payments", "links", "hours"];
export async function rebuild(db, pre, { upTo } = {}) {
  for (const n of PROJECTIONS) await db.collection(pre + n).drop().catch(() => {});
  let n = 0; for await (const e of db.collection("events").find(upTo ? { _id: { $lte: upTo } } : {}).sort({ _id: 1 }).batchSize(500)) { await project(db, pre, e); n++; } return n;
}
export async function digest(db, pre = "", o = {}) {
  const out = {};
  for (const n of PROJECTIONS) { const h = createHash("sha256"); let k = 0; for await (const d of db.collection(pre + n).find().sort({ _id: 1 })) { if (Array.isArray(d.countries)) d.countries.sort(); h.update(canon(d, o)); k++; } out[n] = `${k} ${h.digest("hex").slice(0, 16)}`; }
  return out;
}
