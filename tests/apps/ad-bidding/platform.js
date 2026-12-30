// The ad platform. It gets a database and a clock and does not know which server it talks to.
import { Decimal128, Double } from "mongodb";
const D = (x) => Decimal128.fromString(String(x));
export const COUNTRIES = ["US", "DE", "FR", "IN", "BR", "JP", "GB", "AE"], DEVICES = ["phone", "tablet", "desktop", "tv"], SIZES = [[300, 250], [728, 90], [160, 600], [320, 50], [970, 250]],
  SEGMENTS = Array.from({ length: 60 }, (_, i) => `s${i}`), CATEGORIES = ["news", "sport", "games", "food", "cars", "travel", "adult", "finance"], MINUTE = 60_000, HOUR = 3_600_000, DAY = 86_400_000;
const CITIES = [[-74, 40.7], [13.4, 52.5], [2.35, 48.86], [77.2, 28.6], [-46.6, -23.5], [139.7, 35.7], [-0.12, 51.5], [55.3, 25.2]];
const day = (t) => new Date(t).toISOString().slice(0, 10), minute = (t) => new Date(Math.floor(t / MINUTE) * MINUTE);

export async function schema(db) {
  await db.createCollection("campaigns", { changeStreamPreAndPostImages: { enabled: true }, validationLevel: "strict", validator: { $and: [
    { $jsonSchema: { bsonType: "object", required: ["adv", "status", "budget", "bid"], properties: {
      status: { enum: ["active", "paused", "ended", "exhausted"] }, bid: { bsonType: "int", minimum: 1 },
      budget: { bsonType: "object", required: ["total", "spent", "held"], properties: { spent: { bsonType: ["int", "long"], minimum: 0 }, held: { bsonType: ["int", "long"], minimum: 0 } } } } } },
    { $expr: { $lte: [{ $add: ["$budget.spent", "$budget.held"] }, "$budget.total"] } }] } });
  await db.createCollection("traffic", { timeseries: { timeField: "at", metaField: "m", granularity: "minutes" } });
  await db.createCollection("dashboard", { viewOn: "stats", pipeline: [
    { $group: { _id: { camp: "$_id.camp", day: { $dateTrunc: { date: "$_id.t", unit: "day" } } }, imps: { $sum: "$imps" }, clicks: { $sum: "$clicks" }, convs: { $sum: "$convs" }, spend: { $sum: "$spend" }, value: { $sum: "$value" } } },
    { $set: { ctr: { $cond: [{ $gt: ["$imps", 0] }, { $round: [{ $divide: [{ $ifNull: ["$clicks", 0] }, "$imps"] }, 5] }, null] } } }] });
  const ix = { rules: [{ key: { active: 1, "geo.in": 1, bid: -1 }, name: "geo" }, { key: { active: 1, "segs.any": 1, bid: -1 }, name: "seg", partialFilterExpression: { active: true } }, { key: { camp: 1, _id: 1 }, name: "camp" }, { key: { area: "2dsphere" }, name: "area", sparse: true },
      { key: { active: 1, "attrs.$**": 1 }, name: "attrs" }, { key: { "sizes.w": 1, "sizes.h": 1 }, name: "size" }, { key: { ext: 1 }, name: "ext", unique: true, partialFilterExpression: { ext: { $exists: true } } }],
    campaigns: [{ key: { adv: 1, status: 1 }, name: "adv" }, { key: { status: 1, end: 1 }, name: "end" }],
    auctions: [{ key: { user: 1, at: -1 }, name: "user" }, { key: { at: 1 }, name: "at" }, { key: { "bids.camp": 1, at: 1 }, name: "bidders" }, { key: { state: 1, holdUntil: 1 }, name: "holds", partialFilterExpression: { state: "held" } }],
    clicks: [{ key: { auction: 1, nonce: 1 }, name: "once", unique: true }, { key: { user: 1, at: -1 }, name: "user" }],
    conversions: [{ key: { order: 1 }, name: "order", unique: true }, { key: { state: 1, at: 1 }, name: "todo" }], credits: [{ key: { camp: 1, at: 1 }, name: "camp" }],
    caps: [{ key: { until: 1 }, name: "expiry", expireAfterSeconds: 0 }], stats: [{ key: { "_id.camp": 1, "_id.t": 1 }, name: "camp" }] };
  for (const [c, indexes] of Object.entries(ix)) await db.collection(c).createIndexes(indexes);
}

/** Advertisers, campaigns, targeting rules and users, the same for the same random numbers. */
export function invent(r, { campaigns, rules, users, now }) {
  const out = { advertisers: [], campaigns: [], rules: [], users: [] };
  for (let i = 0; i < Math.ceil(campaigns / 5); i++) out.advertisers.push({ _id: i, name: `Advertiser ${i}`, cats: r.some(CATEGORIES, r.int(1, 2)), balance: D(`${r.int(50, 5000)}.${r.int(10, 99)}`), blocked: r.some(CATEGORIES, r.int(0, 2)) });
  for (let i = 0; i < campaigns; i++) out.campaigns.push({ _id: i, adv: r.int(0, out.advertisers.length - 1), status: r.chance(.9) ? "active" : "paused", bid: r.int(20, 900), start: new Date(now - r.int(-1, 20) * DAY), end: r.chance(.8) ? new Date(now + r.int(1, 40) * DAY) : null,
    budget: { total: r.int(300, 60_000), spent: 0, held: 0, daily: r.chance(.7) ? r.int(200, 9000) : null }, cap: r.chance(.7) ? { n: r.int(1, 5), ms: r.pick([HOUR, DAY, 7 * DAY]) } : null, pace: r.pick(["even", "asap"]), goal: r.pick(["reach", "clicks", "sales"]), days: {}, v: 0 });
  for (let i = 0; i < rules; i++) out.rules.push(rule(r, i, campaigns));
  for (let i = 0; i < users; i++) out.users.push({ _id: `u${i}`, segs: r.some(SEGMENTS, r.int(0, 14)).sort(), age: r.chance(.8) ? r.int(13, 90) : null, seen: new Date(now), ...(r.chance(.1) && { optOut: true }) });
  return out;
}
export function rule(r, _id, campaigns) {
  const city = r.pick(CITIES), size = r.int(1, 30) / 10;
  return { _id, camp: r.int(0, campaigns - 1), active: r.chance(.93), bid: r.int(20, 900), geo: { in: r.chance(.8) ? r.some(COUNTRIES, r.int(1, 4)) : [], out: r.some(COUNTRIES, r.int(0, 1)) },
    ...(r.chance(.75) && { devices: r.some(DEVICES, r.int(1, 3)) }), segs: { any: r.chance(.7) ? r.some(SEGMENTS, r.int(1, 8)) : [], all: r.some(SEGMENTS, r.chance(.3) ? r.int(1, 2) : 0), none: r.some(SEGMENTS, r.int(0, 3)) },
    sizes: r.some(SIZES, r.int(1, 3)).map(([w, h]) => ({ w, h, ...(r.chance(.2) && { boost: r.int(1, 5) / 4 }) })), hours: r.chance(.5) ? Array.from({ length: 24 }, (_, h) => h).filter((h) => h % 24 >= r.int(0, 8)) : null,
    age: r.pick([null, { min: 18 }, { min: 18, max: 35 }, { min: 30, max: 65 }, { max: 25 }]), attrs: Object.fromEntries(r.some(["lang", "os", "isp", "deal", "brand"], r.int(0, 3)).map((k) => [k, r.pick(["a", "b", "c", 1, 2, null, ["a", "b"], { x: 1 }])])),
    ...(r.chance(.15) && { area: { type: "Polygon", coordinates: [[[city[0] - size, city[1] - size], [city[0] + size, city[1] - size], [city[0] + size, city[1] + size], [city[0] - size, city[1] + size], [city[0] - size, city[1] - size]]] } }),
    ...(r.chance(.4) && { ext: `x-${_id}` }) };
}
export function request(r, users, at) {
  const c = r.int(0, COUNTRIES.length - 1), [w, h] = r.pick(SIZES);
  return { at: new Date(at), user: `u${r.skewed(users)}`, country: COUNTRIES[c], loc: [CITIES[c][0] + r.int(-30, 30) / 10, CITIES[c][1] + r.int(-30, 30) / 10], device: r.pick(DEVICES), w, h, floor: r.int(10, 200), cat: r.pick(CATEGORIES), attrs: { lang: r.pick(["a", "b", "c"]), os: r.pick(["a", 1, 2]) } };
}
const within = (field, value) => ({ $or: [{ [field]: value }, { [field]: { $size: 0 } }] });

export class Platform {
  constructor(db, { session } = {}) { this.db = db; this.o = session ? { session } : {}; }
  c(name) { return this.db.collection(name); }

  /** What a rule must say to fit a request. */
  filter(q, user) {
    const hour = q.at.getUTCHours(), segs = user?.segs ?? [], age = user?.age ?? null;
    return { active: true, bid: { $gte: q.floor }, "geo.out": { $ne: q.country }, "segs.none": { $nin: segs }, sizes: { $elemMatch: { w: q.w, h: q.h } }, "attrs.os": { $in: [q.attrs.os, null] },
      $and: [within("geo.in", q.country), { $or: [{ devices: { $exists: false } }, { devices: q.device }] }, { $or: [{ "segs.any": { $in: segs } }, { "segs.any": [] }] }, { "segs.all": { $not: { $elemMatch: { $nin: segs } } } },
        { $or: [{ hours: null }, { hours: hour }] }, { $or: [{ area: { $exists: false } }, { area: { $geoIntersects: { $geometry: { type: "Point", coordinates: q.loc } } } }] },
        { $or: age === null ? [{ age: null }] : [{ age: null }, { $and: [{ $or: [{ "age.min": { $lte: age } }, { "age.min": { $exists: false } }] }, { $or: [{ "age.max": { $gte: age } }, { "age.max": { $exists: false } }] }] }] }] };
  }
  /** The best offers: one for each campaign that can still pay, whose cap is not reached and whose advertiser does not block the page. */
  candidates(q, user, limit = 8) {
    return this.c("rules").aggregate([
      { $match: this.filter(q, user) },
      { $set: { score: { $multiply: ["$bid", { $ifNull: [{ $let: { vars: { s: { $first: { $filter: { input: "$sizes", cond: { $and: [{ $eq: ["$$this.w", q.w] }, { $eq: ["$$this.h", q.h] }] } } } } }, in: "$$s.boost" } }, 1] }] } } },
      { $sort: { score: -1, _id: 1 } }, { $group: { _id: "$camp", rule: { $first: "$_id" }, score: { $first: "$score" }, bid: { $first: "$bid" }, fits: { $sum: 1 } } },
      { $lookup: { from: "campaigns", localField: "_id", foreignField: "_id", let: { bid: "$bid" }, as: "c", pipeline: [
        { $match: { status: "active", start: { $lte: q.at }, $or: [{ end: null }, { end: { $gt: q.at } }], $expr: { $and: [{ $lte: [{ $add: ["$budget.spent", "$budget.held", "$$bid"] }, "$budget.total"] },
          { $or: [{ $eq: ["$budget.daily", null] }, { $lte: [{ $add: [{ $ifNull: [{ $getField: { field: day(q.at), input: "$days" } }, 0] }, "$$bid"] }, "$budget.daily"] }] }] } } },
        { $lookup: { from: "advertisers", localField: "adv", foreignField: "_id", as: "a", pipeline: [{ $match: { blocked: { $ne: q.cat } } }, { $project: { cats: 1 } }] } }, { $match: { "a.0": { $exists: true } } }, { $project: { cap: 1, pace: 1, adv: 1, cats: { $first: "$a.cats" } } }] } },
      { $unwind: "$c" }, { $lookup: { from: "caps", let: { k: { u: q.user, c: "$_id" }, n: "$c.cap.n" }, as: "cap", pipeline: [{ $match: { $expr: { $and: [{ $eq: ["$_id", "$$k"] }, { $gte: ["$n", "$$n"] }] }, until: { $gt: q.at } } }] } },
      { $match: { cap: [] } }, { $setWindowFields: { sortBy: { score: -1, _id: 1 }, output: { place: { $sum: 1, window: { documents: ["unbounded", "current"] } }, second: { $shift: { output: "$score", by: 1, default: q.floor } } } } },
      { $limit: limit }, { $project: { cap: 0 } }], this.o).toArray();
  }
  /** Holds money for a win. The filter and the change are one step, so a budget can never be overdrawn. */
  hold(camp, price, at) {
    const d = day(at);
    return this.c("campaigns").findOneAndUpdate({ _id: camp, status: "active", $expr: { $and: [{ $lte: [{ $add: ["$budget.spent", "$budget.held", price] }, "$budget.total"] }, { $or: [{ $eq: ["$budget.daily", null] }, { $lte: [{ $add: [{ $ifNull: [{ $getField: { field: d, input: "$days" } }, 0] }, price] }, "$budget.daily"] }] }] } },
      [{ $set: { "budget.held": { $add: ["$budget.held", price] }, days: { $setField: { field: d, input: "$days", value: { $add: [{ $ifNull: [{ $getField: { field: d, input: "$days" } }, 0] }, price] } } }, v: { $add: ["$v", 1] } } }],
      { returnDocument: "after", projection: { budget: 1, v: 1 }, ...this.o });
  }
  /** Counts one more view, unless the user has seen the campaign often enough. A window that has passed starts again. */
  async cap(user, camp, cap, at) {
    const _id = { u: user, c: camp };
    try {
      return await this.c("caps").findOneAndUpdate({ _id, $or: [{ until: { $lte: at } }, { n: { $lt: cap.n } }] },
        [{ $set: { n: { $cond: [{ $gt: ["$until", at] }, { $add: ["$n", 1] }, 1] }, until: { $cond: [{ $gt: ["$until", at] }, "$until", { $dateAdd: { startDate: at, unit: "millisecond", amount: cap.ms } }] } } }], { upsert: true, returnDocument: "after", ...this.o });
    } catch (e) { if (e.code === 11000) return null; throw e; }
  }
  /** One request: match, auction, budget, cap, and the record of it. */
  async bid(id, q) {
    const user = await this.c("users").findOne({ _id: q.user, optOut: { $ne: true } }, this.o), offers = await this.candidates(q, user), tried = [];
    let won = null;
    for (const o of offers) {
      const price = Math.min(o.bid, Math.ceil(Number(o.second)) + 1);
      if (!await this.hold(o._id, price, q.at)) { tried.push({ camp: o._id, bid: o.bid, why: "budget" }); continue; }
      if (o.c.cap && !await this.cap(q.user, o._id, o.c.cap, q.at)) { await this.release(o._id, price, q.at); tried.push({ camp: o._id, bid: o.bid, why: "cap" }); continue; }
      won = { camp: o._id, rule: o.rule, price }; tried.push({ camp: o._id, bid: o.bid, why: "won" }); break;
    }
    const doc = { _id: id, at: q.at, user: q.user, q: { country: q.country, device: q.device, cat: q.cat, w: q.w, h: q.h }, bids: tried.concat(offers.slice(tried.length).map((o) => ({ camp: o._id, bid: o.bid, why: "lost" }))), state: won ? "held" : "none", ...(won && { won, holdUntil: new Date(+q.at + 10 * MINUTE) }) };
    await this.c("auctions").insertOne(doc, this.o);
    return doc;
  }
  release(camp, price, at) { return this.c("campaigns").updateOne({ _id: camp }, { $inc: { "budget.held": -price, [`days.${day(at)}`]: -price, v: 1 } }, this.o); }
  /** The ad was shown. Beacons come twice, late or never. */
  async shown(id, at) {
    const a = await this.c("auctions").findOneAndUpdate({ _id: id, state: "held" }, { $set: { state: "shown", shownAt: at }, $unset: { holdUntil: 1 } }, { returnDocument: "after", ...this.o });
    if (!a) return null;
    await this.c("campaigns").updateOne({ _id: a.won.camp }, [{ $set: { "budget.held": { $subtract: ["$budget.held", a.won.price] }, "budget.spent": { $add: ["$budget.spent", a.won.price] }, status: { $cond: [{ $gte: [{ $add: ["$budget.spent", a.won.price, 20] }, "$budget.total"] }, "exhausted", "$status"] }, v: { $add: ["$v", 1] } } }], this.o);
    return a;
  }
  /** Gives back what was held for ads that nobody saw. */
  async expire(now) {
    const lost = await this.c("auctions").find({ state: "held", holdUntil: { $lte: now } }, this.o).sort({ holdUntil: 1, _id: 1 }).limit(50).toArray(), free = [];
    for (const a of lost) if ((await this.c("auctions").updateOne({ _id: a._id, state: "held" }, { $set: { state: "lost" }, $unset: { holdUntil: 1 } }, this.o)).modifiedCount) free.push(a);
    if (free.length) await this.c("campaigns").bulkWrite(free.map((a) => ({ updateOne: { filter: { _id: a.won.camp }, update: { $inc: { "budget.held": -a.won.price, [`days.${day(a.at)}`]: -a.won.price, v: 1 } } } })), { ordered: false, ...this.o });
    return free.map((a) => a._id);
  }
  /** Counters by minute, written as bulk upserts from a buffer of events. */
  count(events) {
    return this.c("stats").bulkWrite(events.map((e) => ({ updateOne: { filter: { _id: { camp: e.camp, t: minute(e.at) } }, upsert: true, update: { $inc: { [e.what]: 1, ...(e.spend && { spend: e.spend }), ...(e.value && { value: e.value }) }, $max: { last: e.at }, $min: { first: e.at }, $addToSet: { countries: e.country }, $setOnInsert: { v: 1 } } } })), { ordered: false, ...this.o });
  }
  click(c) { return this.c("clicks").insertOne(c, this.o); }

  /** Gives each new sale to the clicks and views before it, by three models, also when they arrived after it. */
  attribute(now, { clickDays = 7, viewHours = 24 } = {}) {
    return this.c("conversions").aggregate([
      { $match: { state: "new", at: { $lte: now } } },
      { $lookup: { from: "clicks", localField: "user", foreignField: "user", let: { at: "$at" }, as: "clicks", pipeline: [{ $match: { $expr: { $and: [{ $lte: ["$at", "$$at"] }, { $gte: ["$at", { $dateSubtract: { startDate: "$$at", unit: "day", amount: clickDays } }] }] } } }, { $project: { _id: 0, id: "$_id", camp: 1, at: 1, kind: "click" } }] } },
      { $lookup: { from: "auctions", let: { u: "$user", at: "$at" }, as: "views", pipeline: [{ $match: { $expr: { $and: [{ $eq: ["$user", "$$u"] }, { $lte: ["$at", "$$at"] }, { $gt: ["$at", { $dateSubtract: { startDate: "$$at", unit: "hour", amount: viewHours } }] }] }, state: "shown" } }, { $project: { _id: 0, id: "$_id", camp: "$won.camp", at: 1, kind: "view" } }] } },
      { $set: { path: { $sortArray: { input: { $cond: [{ $gt: [{ $size: "$clicks" }, 0] }, "$clicks", "$views"] }, sortBy: { at: 1, id: 1 } } } } }, { $match: { "path.0": { $exists: true } } },
      { $set: { n: { $size: "$path" }, path: { $map: { input: { $range: [0, { $size: "$path" }] }, as: "i", in: { $mergeObjects: [{ $arrayElemAt: ["$path", "$$i"] }, { i: "$$i", weight: { $pow: [2, { $divide: [{ $subtract: [{ $getField: { field: "at", input: { $arrayElemAt: ["$path", "$$i"] } } }, "$at"] }, DAY] }] } }] } } } } },
      { $set: { all: { $sum: "$path.weight" } } }, { $unwind: "$path" },
      { $group: { _id: { order: "$order", camp: "$path.camp" }, at: { $first: "$at" }, value: { $first: "$value" }, kind: { $first: "$path.kind" }, touches: { $sum: 1 }, last: { $max: { $eq: ["$path.i", { $subtract: ["$n", 1] }] } }, linear: { $sum: { $divide: [1, "$n"] } }, decay: { $sum: { $divide: ["$path.weight", "$all"] } } } },
      { $project: { camp: "$_id.camp", at: 1, kind: 1, touches: 1, last: { $cond: ["$last", "$value", D(0)] }, linear: { $round: [{ $multiply: ["$value", { $toDecimal: { $round: ["$linear", 8] } }] }, 4] }, decay: { $round: [{ $multiply: ["$value", { $toDecimal: { $round: ["$decay", 8] } }] }, 4] } } },
      { $merge: { into: "credits", on: "_id", let: { n: "$$ROOT" }, whenMatched: [{ $set: { touches: "$$n.touches", linear: "$$n.linear", decay: "$$n.decay", last: "$$n.last", again: { $add: [{ $ifNull: ["$again", 0] }, 1] } } }], whenNotMatched: "insert" } }], this.o).toArray();
  }

  /** The live reports. Each gives rows in a fixed order. */
  reports(now) {
    const agg = (c, p, o) => () => this.c(c).aggregate(p, { ...this.o, ...o }).toArray(), since = new Date(+now - DAY);
    return {
      board: agg("dashboard", [{ $lookup: { from: "campaigns", localField: "_id.camp", foreignField: "_id", as: "c", pipeline: [{ $project: { _id: 0, adv: 1, "budget.total": 1 } }] } }, { $set: { c: { $first: "$c" } } }, { $match: { "_id.day": { $gte: since } } }, { $sort: { spend: -1, _id: 1 } }, { $limit: 25 }]),
      pacing: agg("stats", [{ $match: { "_id.t": { $gte: since } } }, { $group: { _id: { camp: "$_id.camp", h: { $dateTrunc: { date: "$_id.t", unit: "hour" } } }, spend: { $sum: "$spend" } } }, { $densify: { field: "_id.h", partitionByFields: ["_id.camp"], range: { step: 1, unit: "hour", bounds: "partition" } } },
        { $setWindowFields: { partitionBy: "$_id.camp", sortBy: { "_id.h": 1 }, output: { sum: { $sum: "$spend", window: { documents: ["unbounded", "current"] } }, trend: { $avg: "$spend", window: { range: [-3, 0], unit: "hour" } }, ema: { $expMovingAvg: { input: { $ifNull: ["$spend", 0] }, N: 3 } } } } },
        { $set: { trend: { $round: ["$trend", 6] }, ema: { $round: ["$ema", 6] } } }, { $sort: { "_id.camp": 1, "_id.h": 1 } }]),
      whyLost: agg("auctions", [{ $match: { at: { $gte: since } } }, { $unwind: "$bids" }, { $group: { _id: { camp: "$bids.camp", why: "$bids.why" }, n: { $sum: 1 }, high: { $max: "$bids.bid" } } }, { $group: { _id: "$_id.camp", by: { $push: { k: "$_id.why", v: "$n" } }, n: { $sum: "$n" }, high: { $max: "$high" } } }, { $set: { by: { $arrayToObject: { $sortArray: { input: "$by", sortBy: { k: 1 } } } } } }, { $sort: { n: -1, _id: 1 } }]),
      prices: agg("auctions", [{ $match: { state: { $in: ["held", "shown"] } } }, { $group: { _id: { d: "$q.device", c: "$q.country" }, n: { $count: {} }, p: { $percentile: { input: "$won.price", p: [0.5, 0.9, 0.99], method: "approximate" } }, avg: { $avg: "$won.price" }, top: { $topN: { n: 3, sortBy: { "won.price": -1, _id: 1 }, output: ["$_id", "$won.price"] } } } }, { $sort: { _id: 1 } }]),
      funnel: agg("auctions", [{ $facet: { states: [{ $sortByCount: "$state" }, { $sort: { count: -1, _id: 1 } }], sizes: [{ $group: { _id: { w: "$q.w", h: "$q.h" }, n: { $sum: 1 } } }, { $sort: { _id: 1 } }], price: [{ $match: { won: { $exists: true } } }, { $bucket: { groupBy: "$won.price", boundaries: [0, 50, 100, 200, 400, 1000], default: "more", output: { n: { $sum: 1 }, sum: { $sum: "$won.price" } } } }], cats: [{ $bucketAuto: { groupBy: "$at", buckets: 5 } }] } }]),
      reach: agg("auctions", [{ $match: { state: "shown" } }, { $group: { _id: { c: "$won.camp", u: "$user" }, n: { $sum: 1 } } }, { $group: { _id: "$_id.c", users: { $sum: 1 }, views: { $sum: "$n" }, max: { $max: "$n" } } }, { $set: { freq: { $round: [{ $divide: ["$views", "$users"] }, 4] } } }, { $sort: { _id: 1 } }]),
      sales: agg("credits", [{ $group: { _id: { camp: "$camp", kind: "$kind" }, last: { $sum: "$last" }, linear: { $sum: "$linear" }, decay: { $sum: "$decay" }, n: { $sum: 1 } } }, { $lookup: { from: "campaigns", localField: "_id.camp", foreignField: "_id", as: "c" } }, { $project: { last: 1, linear: 1, decay: 1, n: 1, roas: { $let: { vars: { s: { $first: "$c.budget.spent" } }, in: { $cond: [{ $gt: ["$$s", 0] }, { $round: [{ $divide: ["$last", "$$s"] }, 4] }, null] } } } } }, { $sort: { _id: 1 } }]),
      overlap: agg("rules", [{ $match: { active: true, "segs.any.1": { $exists: true } } }, { $unwind: "$segs.any" }, { $group: { _id: "$segs.any", camps: { $addToSet: "$camp" } } }, { $set: { camps: { $sortArray: { input: "$camps", sortBy: 1 } } } }, { $sort: { _id: 1 } }, { $limit: 20 }]),
      traffic: agg("traffic", [{ $match: { at: { $gte: since } } }, { $group: { _id: { c: "$m.country", t: { $dateTrunc: { date: "$at", unit: "minute", binSize: 15 } } }, n: { $sum: "$n" }, ms: { $max: "$ms" } } }, { $sort: { _id: 1 } }]),
    };
  }
  /** Rules that must always hold. Gives what is broken. */
  async audit(session) {
    const o = session ? { session } : this.o, bad = [];
    for (const c of await this.c("campaigns").aggregate([
      { $lookup: { from: "auctions", localField: "_id", foreignField: "won.camp", as: "w", pipeline: [{ $group: { _id: "$state", sum: { $sum: "$won.price" } } }] } },
      { $set: { byState: { $arrayToObject: { $map: { input: "$w", in: { k: "$$this._id", v: "$$this.sum" } } } }, days: { $sum: { $map: { input: { $objectToArray: "$days" }, in: "$$this.v" } } }, over: { $anyElementTrue: { $map: { input: { $objectToArray: "$days" }, in: { $and: [{ $ne: ["$budget.daily", null] }, { $gt: ["$$this.v", "$budget.daily"] }] } } } } } },
      { $match: { $expr: { $or: ["$over", { $gt: [{ $add: ["$budget.spent", "$budget.held"] }, "$budget.total"] }, { $ne: ["$budget.spent", { $ifNull: ["$byState.shown", 0] }] }, { $ne: ["$budget.held", { $ifNull: ["$byState.held", 0] }] }, { $ne: ["$days", { $add: ["$budget.spent", "$budget.held"] }] }] } } }], o).toArray()) bad.push({ campaign: c._id, budget: c.budget, byState: c.byState, days: c.days });
    return bad;
  }
}
export { D, Double, day, minute };
