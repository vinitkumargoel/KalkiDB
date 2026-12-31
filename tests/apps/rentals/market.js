// The marketplace. It gets a database and does not know which server that is.
import { BSON } from "mongodb";
import { dec, DAY, plus } from "./lib.js";
import { START, DAYS, DIGITS } from "./data.js";
const { Int32 } = BSON;
export class Market {
  constructor(client, db, now = () => new Date()) { this.client = client; this.db = db; this.now = now; for (const c of ["listings", "nights", "bookings", "reviews", "rates", "regions", "payouts", "holds"]) this[c] = db.collection(c); }

  // ---- search: map, dates, price, amenities and words in one query
  where(q) {
    const f = { status: "live" };
    if (q.area) f.loc = { $geoWithin: { $geometry: q.area } };
    if (q.box) f.loc = { $geoWithin: { $box: q.box } };
    if (q.around) f.loc = { $geoWithin: { $centerSphere: [q.around.at, q.around.km / 6378.1] } };
    if (q.touches) f.zone = { $geoIntersects: { $geometry: q.touches } };
    if (q.words) f.$text = { $search: q.words, ...(q.language ? { $language: q.language } : {}) };
    if (q.price) f.usd = { $gte: q.price[0], $lte: q.price[1] };
    if (q.amenities?.length) f.amenities = { $all: q.amenities };
    if (q.anyOf?.length) f.$or = q.anyOf.map((a) => (typeof a === "string" ? { amenities: a } : a));
    if (q.guests) f.guests = { $gte: q.guests };
    if (q.types) f.type = { $in: q.types };
    if (q.attrs) for (const [k, v] of Object.entries(q.attrs)) f[`attrs.${k}`] = v;
    return f;
  }
  // leaves out what is taken in any of the nights, and gives the price of the stay by the rules of each night
  stay(from, nights) {
    const to = plus(from, nights);
    return [
      { $lookup: { from: "nights", let: { l: "$_id" }, pipeline: [{ $match: { $expr: { $eq: ["$listing", "$$l"] }, day: { $gte: from, $lt: to } } }, { $limit: 1 }, { $project: { _id: 1 } }], as: "taken" } },
      { $match: { taken: { $size: 0 } } }, { $unset: "taken" },
      { $set: { quote: { $reduce: { input: { $range: [0, nights] }, initialValue: dec(0), in: { $add: ["$$value", { $let: {
        vars: { d: { $dateAdd: { startDate: from, unit: "day", amount: "$$this" } } },
        in: { $round: [{ $multiply: [{ $toDecimal: "$price" }, { $reduce: { input: { $filter: { input: "$rules", as: "r", cond: { $and: [{ $lte: ["$$r.from", "$$d"] }, { $gt: ["$$r.to", "$$d"] }, { $gte: [nights, "$$r.min"] },
          { $or: [{ $ne: ["$$r.kind", "weekend"] }, { $in: [{ $dayOfWeek: { date: "$$d", timezone: "$tz" } }, [6, 7]] }] }] } } }, initialValue: dec(1), in: { $multiply: ["$$value", { $add: [1, { $divide: [{ $toDecimal: "$$this.pct" }, 100] }] }] } } }] }, { $cond: [{ $eq: ["$cur", "JPY"] }, 0, 2] }] } } }] } } } } },
    ];
  }
  sorts = { price: { usd: 1, _id: 1 }, dear: { usd: -1, _id: 1 }, new: { changed: -1, _id: -1 }, name: { name: 1, _id: 1 }, score: { score: { $meta: "textScore" }, _id: 1 }, city: { city: 1, price: 1, _id: 1 } };
  search(q) {
    const p = [];
    if (q.near) p.push({ $geoNear: { near: { type: "Point", coordinates: q.near.at }, key: q.near.key ?? "loc", distanceField: "far", ...(q.near.max ? { maxDistance: q.near.max } : {}), ...(q.near.min ? { minDistance: q.near.min } : {}), ...(q.near.at2 ? { includeLocs: "door" } : {}), query: this.where({ ...q, words: undefined }), spherical: true } }, { $set: { far: { $round: ["$far", 3] } } });
    else p.push({ $match: this.where(q) });
    if (q.words) p.push({ $set: { score: { $round: [{ $meta: "textScore" }, 9] } } });
    if (q.from) p.push(...this.stay(q.from, q.nights));
    if (q.after) p.push({ $match: q.after });
    p.push({ $sort: q.near ? { far: 1, _id: 1 } : q.sort === "score" ? { score: -1, _id: 1 } : this.sorts[q.sort ?? "price"] }, ...(q.skip ? [{ $skip: q.skip }] : []), { $limit: q.limit ?? 20 }, { $project: { about: 0, rules: 0, zone: 0 } });
    return this.listings.aggregate(p, { collation: q.locale && !q.words ? { locale: q.locale, strength: q.strength ?? 3, ...(q.numeric ? { numericOrdering: true } : {}) } : undefined, hint: q.hint }).toArray();
  }
  facets(q) {
    return this.listings.aggregate([{ $match: this.where(q) }, ...(q.from ? this.stay(q.from, q.nights) : []), { $facet: {
      n: [{ $count: "n" }], type: [{ $sortByCount: "$type" }, { $sort: { count: -1, _id: 1 } }], amenities: [{ $unwind: "$amenities" }, { $group: { _id: { $toLower: "$amenities" }, listings: { $addToSet: "$_id" } } }, { $project: { n: { $size: "$listings" } } }, { $sort: { n: -1, _id: 1 } }],
      price: [{ $bucket: { groupBy: "$usd", boundaries: [0, 50, 100, 200, 400, 1000], default: "more", output: { n: { $sum: 1 }, low: { $min: "$usd" }, beds: { $avg: "$beds" } } } }], spread: [{ $bucketAuto: { groupBy: "$usd", buckets: 5, granularity: "R20" } }],
      beds: [{ $group: { _id: { $ifNull: ["$beds", "?"] }, n: { $sum: 1 }, mid: { $median: { input: "$usd", method: "approximate" } } } }, { $sort: { _id: 1 } }], city: [{ $group: { _id: "$city", n: { $sum: 1 }, cheap: { $topN: { n: 2, sortBy: { usd: 1, _id: 1 }, output: ["$_id", "$usd"] } } } }, { $sort: { _id: 1 } }],
    } }], { collation: q.locale && !q.words ? { locale: q.locale, strength: 1 } : undefined }).toArray();
  }
  // pages go on from the last one that was seen
  page(q, last, size = 20) { const s = q.sort ?? "price", [k] = Object.keys(this.sorts[s]), up = this.sorts[s][k] > 0, idUp = this.sorts[s]._id > 0; return this.search({ ...q, limit: size, after: last && { $or: [{ [k]: { [up ? "$gt" : "$lt"]: last[k] } }, { [k]: last[k], _id: { [idUp ? "$gt" : "$lt"]: last._id } }] } }); }
  regionsOf(point) { return this.regions.find({ shape: { $geoIntersects: { $geometry: point } } }, { projection: { name: 1 }, sort: { _id: 1 } }).toArray(); }
  byRegion() { return this.regions.aggregate([{ $lookup: { from: "listings", let: { c: "$city" }, pipeline: [{ $match: { $expr: { $eq: ["$city", "$$c"] }, status: "live" } }, { $group: { _id: "$type", n: { $sum: 1 }, usd: { $avg: "$usd" } } }, { $sort: { _id: 1 } }], as: "l" } }, { $project: { shape: 0 } }, { $sort: { _id: 1 } }]).toArray(); }

  // ---- booking: a night is a document, and its unique key is what keeps two guests apart
  async book({ id, listing, guest, from, nights, cur }) {
    const s = this.client.startSession(), made = this.now();
    try {
      return await s.withTransaction(async () => {
        const old = await this.bookings.findOne({ _id: id }, { session: s }); if (old) return old;
        const [l] = await this.listings.aggregate([{ $match: { _id: listing, status: "live" } }, ...this.stay(from, nights)], { session: s }).toArray();
        if (!l) return { refused: "taken or not live" };
        const [rate] = await this.rates.find({ cur: l.cur, day: { $lte: from } }, { session: s }).sort({ day: -1 }).limit(1).toArray();
        const [pay] = await this.rates.find({ cur, day: { $lte: from } }, { session: s }).sort({ day: -1 }).limit(1).toArray();
        if (!rate || !pay) return { refused: "no rate" };
        await this.nights.insertMany(Array.from({ length: nights }, (_, k) => ({ _id: `${listing}:${Math.round((+from - +START) / DAY) + k}`, listing, day: plus(from, k), state: "booked", booking: id })), { session: s });
        await this.bookings.insertOne({ _id: id, listing, host: l.host, guest, from, to: plus(from, nights), nights, state: "confirmed", cur, made }, { session: s });
        await this.bookings.updateOne({ _id: id }, [{ $set: { quote: { $literal: l.quote }, usd: { $toDouble: { $round: [{ $divide: [l.quote, rate.rate] }, 2] } } } }, { $set: { paid: { $round: [{ $multiply: [{ $divide: ["$quote", rate.rate] }, pay.rate] }, DIGITS[cur] ?? 2] } } }], { session: s });
        await this.listings.updateOne({ _id: listing }, { $inc: { v: 1, "stars.nights": nights }, $set: { changed: made } }, { session: s });
        return this.bookings.findOne({ _id: id }, { session: s });
      });
    } catch (e) { if (e.code === 11000) return { refused: "somebody was faster" }; throw e; } finally { await s.endSession(); }
  }
  async cancel(id) {
    const s = this.client.startSession();
    try { return await s.withTransaction(async () => { const b = await this.bookings.findOneAndUpdate({ _id: id, state: "confirmed" }, { $set: { state: "cancelled", gone: this.now() } }, { session: s, returnDocument: "after" }); if (!b) return null; const d = await this.nights.deleteMany({ listing: b.listing, booking: id }, { session: s }); return { b, freed: d.deletedCount }; }); } finally { await s.endSession(); }
  }
  // moves a stay by some days: gives up nights and takes others in one step
  async move(id, by) {
    const s = this.client.startSession();
    try { return await s.withTransaction(async () => { const b = await this.bookings.findOne({ _id: id, state: "confirmed" }, { session: s }); if (!b) return null; await this.nights.deleteMany({ booking: id }, { session: s }); const from = plus(b.from, by);
      await this.nights.insertMany(Array.from({ length: b.nights }, (_, k) => ({ _id: `${b.listing}:${Math.round((+from - +START) / DAY) + k}`, listing: b.listing, day: plus(from, k), state: "booked", booking: id })), { session: s });
      return this.bookings.findOneAndUpdate({ _id: id }, [{ $set: { from: { $dateAdd: { startDate: "$from", unit: "day", amount: by } }, to: { $dateAdd: { startDate: "$to", unit: "day", amount: by } }, moves: { $concatArrays: [{ $ifNull: ["$moves", []] }, ["$from"]] } } }], { session: s, returnDocument: "after" }); }); }
    catch (e) { if (e.code === 11000) return { refused: "taken" }; throw e; } finally { await s.endSession(); }
  }
  block(listing, from, n) { return this.nights.bulkWrite(Array.from({ length: n }, (_, k) => ({ updateOne: { filter: { listing, day: plus(from, k) }, update: { $setOnInsert: { _id: `${listing}:${Math.round((+from - +START) / DAY) + k}`, state: "blocked" } }, upsert: true } })), { ordered: false }).then((x) => [x.upsertedCount, x.matchedCount, x.modifiedCount]); }

  // ---- calendars
  calendar(listing, from, n) { return this.nights.aggregate([{ $match: { listing, day: { $gte: from, $lt: plus(from, n) } } }, { $densify: { field: "day", range: { step: 1, unit: "day", bounds: [from, plus(from, n)] } } }, { $set: { state: { $ifNull: ["$state", "free"] } } }, { $sort: { day: 1 } }, { $group: { _id: { $dateToString: { date: "$day", format: "%G-W%V" } }, days: { $push: { d: "$day", s: "$state" } } } }, { $sort: { _id: 1 } }]).toArray(); }
  // free stretches of at least n nights: the gaps between what is taken
  gaps(ids, n) { return this.nights.aggregate([{ $match: { listing: { $in: ids } } }, { $setWindowFields: { partitionBy: "$listing", sortBy: { day: 1 }, output: { next: { $shift: { output: "$day", by: 1, default: plus(START, DAYS) } } } } }, { $set: { free: { $subtract: [{ $dateDiff: { startDate: "$day", endDate: "$next", unit: "day" } }, 1] } } }, { $match: { free: { $gte: n } } }, { $group: { _id: "$listing", gaps: { $push: { after: "$day", free: "$free" } }, most: { $max: "$free" } } }, { $set: { gaps: { $sortArray: { input: "$gaps", sortBy: { free: -1, after: 1 } } } } }, { $sort: { _id: 1 } }]).toArray(); }
  // how full each city is, by its own weeks
  occupancy() { return this.nights.aggregate([{ $match: { state: "booked" } }, { $lookup: { from: "listings", localField: "listing", foreignField: "_id", as: "l", pipeline: [{ $project: { city: 1, tz: 1 } }] } }, { $unwind: "$l" }, { $group: { _id: { city: "$l.city", week: { $dateTrunc: { date: "$day", unit: "week", timezone: "$l.tz", startOfWeek: "monday" } } }, n: { $sum: 1 }, l: { $addToSet: "$listing" } } }, { $set: { l: { $size: "$l" } } },
    { $setWindowFields: { partitionBy: "$_id.city", sortBy: { "_id.week": 1 }, output: { mean: { $avg: "$n", window: { range: [-2, 0], unit: "week" } }, rank: { $denseRank: {} }, trend: { $derivative: { input: "$n", unit: "week" }, window: { range: [-1, 0], unit: "week" } }, all: { $sum: "$n" } } } }, { $sort: { _id: 1 } }]).toArray(); }

  // ---- money
  payouts_(month) {
    return this.bookings.aggregate([{ $match: { state: "confirmed", to: { $gte: month, $lt: plus(month, 30) } } },
      { $lookup: { from: "rates", let: { c: "$cur", d: "$to" }, pipeline: [{ $match: { $expr: { $and: [{ $eq: ["$cur", "$$c"] }, { $lte: ["$day", "$$d"] }] } } }, { $sort: { day: -1 } }, { $limit: 1 }], as: "fx" } }, { $set: { fx: { $first: "$fx.rate" } } },
      { $group: { _id: { host: "$host", cur: "$cur" }, gross: { $sum: "$paid" }, usd: { $sum: { $divide: ["$paid", "$fx"] } }, n: { $count: {} }, nights: { $sum: "$nights" } } }, { $set: { fee: { $round: [{ $multiply: ["$gross", dec("0.03")] }, { $cond: [{ $eq: ["$_id.cur", "JPY"] }, 0, 2] }] }, month, usd: { $round: ["$usd", 2] } } }, { $set: { net: { $subtract: ["$gross", "$fee"] } } },
      { $merge: { into: "payouts", on: "_id", let: { n: "$n" }, whenMatched: [{ $set: { gross: "$$new.gross", net: "$$new.net", usd: "$$new.usd", runs: { $add: [{ $ifNull: ["$runs", 1] }, 1] }, was: { $cond: [{ $ne: ["$n", "$$n"] }, "$n", "$$REMOVE"] }, n: "$$n" } }], whenNotMatched: "insert" } }], { let: {} }).toArray();
  }
  statement(host) { return this.payouts.aggregate([{ $match: { "_id.host": host } }, { $group: { _id: null, by: { $push: { k: "$_id.cur", v: { $toString: "$net" } } }, usd: { $sum: "$usd" } } }, { $set: { by: { $arrayToObject: { $sortArray: { input: "$by", sortBy: { k: 1 } } } } } }]).toArray(); }

  // ---- reviews
  async review(v) {
    await this.reviews.insertOne(v);
    return this.listings.findOneAndUpdate({ _id: v.listing }, [{ $set: { "stars.n": { $add: ["$stars.n", 1] }, "stars.sum": { $add: ["$stars.sum", v.stars] }, "stars.last": { $slice: [{ $concatArrays: [[{ id: v._id, s: v.stars }], { $ifNull: ["$stars.last", []] }] }, 3] } } }, { $set: { "stars.mean": { $round: [{ $divide: ["$stars.sum", "$stars.n"] }, 1] } } }], { returnDocument: "after", projection: { stars: 1 } });
  }
  reviewsOf(q) { return this.reviews.find({ ...(q.listing != null ? { listing: q.listing } : {}), ...(q.lang ? { lang: q.lang } : {}), ...(q.title ? { title: q.title } : {}), ...(q.stars ? { stars: q.stars } : {}) }, { sort: { ...(q.by ?? { title: 1 }), _id: 1 }, collation: q.collation, limit: 40, projection: { title: 1, lang: 1, stars: 1 } }).toArray(); }
  findReviews(words, language) { return this.reviews.aggregate([{ $match: { $text: { $search: words, ...(language ? { $language: language } : {}) } } }, { $group: { _id: "$lang", n: { $sum: 1 }, best: { $top: { sortBy: { helpful: -1, _id: 1 }, output: { id: "$_id", s: { $round: [{ $meta: "textScore" }, 8] } } } } } }, { $sort: { _id: 1 } }]).toArray(); }
  ranking() { return this.reviews.aggregate([{ $group: { _id: "$listing", n: { $sum: 1 }, mean: { $avg: "$stars" }, dev: { $stdDevSamp: "$stars" }, langs: { $addToSet: "$lang" } } }, { $lookup: { from: "listings", localField: "_id", foreignField: "_id", as: "l" } }, { $replaceWith: { $mergeObjects: [{ $arrayElemAt: ["$l", 0] }, "$$ROOT"] } }, { $setWindowFields: { partitionBy: "$city", sortBy: { mean: -1 }, output: { place: { $rank: {} }, dense: { $denseRank: {} } } } }, { $match: { place: { $lte: 3 } } }, { $project: { city: 1, place: 1, dense: 1, n: 1, mean: 1, dev: 1, langs: { $sortArray: { input: "$langs", sortBy: 1 } } } }, { $sort: { city: 1, place: 1, _id: 1 } }]).toArray(); }

  // ---- what hosts change
  reprice(host, pct) { return this.listings.updateMany({ host, status: "live" }, [{ $set: { price: { $round: [{ $multiply: ["$price", { $add: [1, { $divide: [pct, 100] }] }] }, 2] }, usd: { $round: [{ $multiply: ["$usd", 1 + pct / 100] }, 2] }, changed: this.now(), v: { $add: ["$v", 1] } } }]).then((x) => [x.matchedCount, x.modifiedCount]); }
  editRules(id, kind, min) { return this.listings.findOneAndUpdate({ _id: id }, { $inc: { "rules.$[r].pct": 5, v: new Int32(1) }, $max: { "rules.$[r].min": min }, $set: { "rules.$[w].seen": true } }, { arrayFilters: [{ "r.kind": kind, "r.pct": { $lt: 50 } }, { "w.kind": "weekend" }], returnDocument: "after", projection: { rules: 1, v: 1 } }); }
  dropRules(id, before) { return this.listings.findOneAndUpdate({ _id: id }, { $pull: { rules: { to: { $lt: before } } }, $addToSet: { amenities: { $each: ["wifi", "bbq"] } }, $currentDate: {} }, { returnDocument: "after", projection: { rules: 1, amenities: 1 } }); }
}
