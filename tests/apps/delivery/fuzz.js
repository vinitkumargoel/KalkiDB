// Random questions of the kinds a delivery service asks, each put to both servers. Prints every kind of difference with the command.
//   node fuzz.js [--mongodb URI] [--ours URI] [--seed 1] [--rounds 1500] [--only geo,windows,...]
const { MongoClient, Decimal128, Long } = require("mongodb");
const { EJSON } = require("bson");
const arg = (n, d) => { const i = process.argv.indexOf("--" + n); return i < 0 ? d : process.argv[i + 1]; };
const A = arg("mongodb", "mongodb://127.0.0.1:27101/?directConnection=true"), B = arg("ours", "mongodb://127.0.0.1:27102/?directConnection=true");
const TXN = process.argv.includes("--txn"), SEED = +arg("seed", 1), ROUNDS = +arg("rounds", 1500), ONLY = arg("only", "")?.split(",").filter(Boolean), DB = "delivery_fuzz_" + arg("tag", SEED);
let s0 = SEED * 7919; const rnd = () => { s0 = (s0 + 0x6D2B79F5) | 0; let t = Math.imul(s0 ^ (s0 >>> 15), 1 | s0); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
const int = n => Math.floor(rnd() * n), pick = a => a[int(a.length)], maybe = (p, o) => rnd() < p ? o : {}, r = (x, n = 6) => Math.round(x * 10 ** n) / 10 ** n;
const wrap = x => x > 180 ? x - 360 : x < -180 ? x + 360 : x, clampLat = y => Math.max(-90, Math.min(90, y));
const BASE = Date.parse("2026-10-24T18:00:00Z"), at = ms => new Date(BASE + ms), H = 3600e3;
const TZS = ["Europe/Berlin", "America/New_York", "Asia/Kolkata", "Australia/Lord_Howe", "Pacific/Apia", "+05:45", "UTC", "America/Sao_Paulo"], UNITS = ["millisecond", "second", "minute", "hour", "day", "week", "month", "quarter", "year"];

// --- shapes, around a few places that are awkward: the 180th meridian, a pole, the equator
const PLACES = [[13.4, 52.52], [13.4, 52.52], [179.99, -17.8], [0, 0], [20, 89.9]];
const pos = (c, d) => [r(wrap(c[0] + (rnd() - .5) * d)), r(clampLat(c[1] + (rnd() - .5) * d))];
const pt = p => ({ type: "Point", coordinates: p });
function ring(c, d) { const n = 3 + int(7), q = []; for (let k = 0; k < n; k++) { const a = 2 * Math.PI * k / n, m = d * (.3 + .7 * rnd()); q.push([r(wrap(c[0] + m * Math.cos(a))), r(clampLat(c[1] + m * Math.sin(a)))]); } q.push(q[0]); return q; }
const hole = (c, d) => [0, 1, 2, 3, 0].map(k => [r(wrap(c[0] + d * Math.cos(k * Math.PI / 2))), r(clampLat(c[1] + d * Math.sin(k * Math.PI / 2)))]);
function shape(c, d) {
  const k = int(8), m = pos(c, d);
  if (k === 0) return pt(m);
  if (k === 1) return { type: "LineString", coordinates: Array.from({ length: 2 + int(4) }, () => pos(c, d)) };
  if (k === 2) return { type: "MultiPoint", coordinates: Array.from({ length: 1 + int(3) }, () => pos(c, d)) };
  if (k === 3) return { type: "MultiPolygon", coordinates: [[ring(m, d / 5)], [ring([wrap(m[0] + d), m[1]], d / 5)]] };
  if (k === 4) return { type: "GeometryCollection", geometries: [pt(m), { type: "LineString", coordinates: [m, pos(c, d)] }] };
  if (k === 5) return { type: "MultiLineString", coordinates: [[m, pos(c, d)], [pos(c, d), pos(c, d)]] };
  return { type: "Polygon", coordinates: [ring(m, d / 3), ...(k === 7 && m[1] < 80 ? [hole(m, d / 30)] : [])] };
}
const area = (c, d) => { let g; do g = shape(c, d); while (!/Polygon/.test(g.type)); return g; };

const value = () => pick([null, undefined, 0, 1, 2, 3, 2.5, -1, Long.fromNumber(3), Decimal128.fromString("2.5"), "a", "b", "", true, [1, 2], [], [3, "a"], { a: 1 }, at(0), NaN]);
const cond = () => pick([() => value(), () => ({ $gt: value() ?? 1 }), () => ({ $lte: value() ?? 2 }), () => ({ $in: [value() ?? null, value() ?? 1] }), () => ({ $ne: value() ?? null }), () => ({ $exists: rnd() < .5 }), () => ({ $gte: int(3), $lt: 1 + int(3) }), () => ({ $not: { $gt: int(3) } }), () => ({ $nin: [int(3), null] }), () => ({ $elemMatch: { $gte: int(3) } }), () => ({ $size: int(3) }), () => ({ $type: pick(["number", "string", "array", "null"]) })])();
const filter = d => { const f = {}; for (let i = 0; i < 1 + int(3); i++) { const k = pick(["status", "kg", "driver.id", "items.sku", "items.qty", "n", "tags"]), c = k === "status" ? pick(["new", "done", { $in: ["new", "picked"] }, { $ne: "done" }, { $gt: "m" }]) : k === "items.sku" ? pick(["S1", { $in: ["S1", "S2"] }, { $gte: "S2" }, /^S[12]/]) : cond(); if (c !== undefined) f[k] = c; } if (d > 0 && rnd() < .4) f[pick(["$or", "$and", "$nor"])] = [filter(d - 1), filter(d - 1)]; if (d > 0 && rnd() < .15) f.items = { $elemMatch: { sku: pick(["S1", "S2", "S3"]), qty: { $gte: int(4) } } }; return f; };

const KINDS = {
  geo: { async setup(db) {
    const docs = []; for (let i = 0; i < 500; i++) { const c = pick(PLACES); docs.push({ _id: i, loc: pt(pos(c, pick([.02, .2, 3]))), g: rnd() < .1 ? undefined : shape(c, pick([.05, .5])), stops: Array.from({ length: int(4) }, () => ({ p: pt(pos(c, .3)), done: rnd() < .5 })), xy: [r(rnd() * 100 - 50), r(rnd() * 100 - 50)], kind: pick(["bike", "van", "scooter"]), n: int(20) }); }
    return async d => { const c = d.collection("geo"); await c.insertMany(docs, { ignoreUndefined: true }); await c.createIndexes([{ key: { loc: "2dsphere", kind: 1 } }, { key: { kind: 1, g: "2dsphere" } }, { key: { g: "2dsphere" } }, { key: { "stops.p": "2dsphere" } }, { key: { xy: "2d", n: 1 } }]); await d.collection("geo0").insertMany(docs, { ignoreUndefined: true }); };
  }, ask() {
    const c = pick(PLACES), d = pick([.02, .2, 2, 30]), p = pt(pos(c, d)), f = pick(["loc", "g", "stops.p"]), extra = { ...maybe(.3, { kind: pick(["bike", { $in: ["van", "bike"] }, { $ne: "van" }]) }), ...maybe(.2, { n: { $lt: int(20) } }) }, coll = pick(["geo", "geo", "geo0"]);
    const dist = { ...maybe(.8, { maxDistance: pick([0, 100, 3000, 50000, 2e6, 3e7]) }), ...maybe(.3, { minDistance: pick([0, 50, 3000]) }) };
    return pick([
      () => ({ c: coll, find: { [f]: { $geoWithin: { $geometry: area(c, d) } }, ...extra }, any: 1 }),
      () => ({ c: coll, find: { [f]: { $geoIntersects: { $geometry: shape(c, d) } }, ...extra }, any: 1 }),
      () => ({ c: coll, find: { [f]: { $geoWithin: { $centerSphere: [p.coordinates, pick([1e-6, 1e-4, .01, .5, 2, 3.2])] } }, ...extra }, any: 1 }),
      () => ({ c: "geo", find: { [f]: { [pick(["$near", "$nearSphere"])]: { $geometry: p, ...Object.fromEntries(Object.entries(dist).map(([k, v]) => ["$" + k, v])) } }, ...extra }, project: { _id: 1 }, near: 1 }),
      () => ({ c: "geo", agg: [{ $geoNear: { near: p, key: f, distanceField: "d", ...dist, query: extra } }, { $limit: 7 }, { $project: { _id: 0, d: 1 } }] }), // which of equally near ones comes first is open
      () => ({ c: "geo", agg: [{ $geoNear: { near: p, key: f, distanceField: "d.m", ...dist, query: extra, ...maybe(.4, { includeLocs: "d.at" }), ...maybe(.3, { distanceMultiplier: .001 }) } }, { $project: { d: 1 } }], near: 1 }),
      () => ({ c: pick(["geo", "geo0"]), find: { xy: { $geoWithin: pick([{ $box: [[-20, -20], [int(40), int(40)]] }, { $center: [[int(40) - 20, int(40) - 20], int(30)] }, { $polygon: [[-10, -10], [int(50), -10], [int(30), int(50)]] }]) }, ...extra }, any: 1 }),
      () => ({ c: "geo", agg: [{ $geoNear: { near: [int(40) - 20, int(40) - 20], key: "xy", distanceField: "d", spherical: rnd() < .3, ...maybe(.5, { maxDistance: pick([.1, 5, 20]) }), query: extra } }, { $project: { d: 1 } }], near: 1 }),
      () => ({ c: "geo", find: { $or: [{ loc: { $geoWithin: { $geometry: area(c, d) } } }, { g: { $geoIntersects: { $geometry: p } } }], ...extra }, any: 1 }),
      () => ({ c: "geo", find: { stops: { $elemMatch: { p: { $geoWithin: { $centerSphere: [p.coordinates, .002] } }, done: true } } }, any: 1 }),
      () => ({ c: coll, find: { [f]: { $not: { $geoWithin: { $geometry: area(c, d) } } }, ...extra }, any: 1 }),
      () => ({ c: "geo", agg: [{ $geoNear: { near: p, key: f, distanceField: "d", ...dist, query: extra } }, { $group: { _id: "$kind", n: { $sum: 1 } } }, { $sort: { _id: 1 } }] }),
      ...(c[1] > 80 ? [] : [() => ({ c: "geo", write: pick([{ updateMany: [{ _id: { $gte: int(500), $lt: 500 }, n: int(20) }, { $set: { [f === "stops.p" ? "loc" : f]: pt(pos(c, d)), kind: pick(["bike", "van"]) } }] }, { updateMany: [{ [f]: { $geoWithin: { $centerSphere: [p.coordinates, .01] } } }, { $inc: { n: 1 } }] }, { updateMany: [{ n: int(20) }, { $push: { stops: { $each: [{ p, done: true }], $slice: -3 } } }] }, { deleteMany: [{ loc: { $geoWithin: { $geometry: area(c, .05) } }, n: int(20) }] }, { insertOne: [{ _id: 1000 + int(1e6), loc: p, g: area(c, d / 9), stops: [{ p }], kind: "van", n: int(20) }] }]), all: { loc: 1, g: 1, stops: 1, n: 1, kind: 1 } })]),
    ])();
  } },
  windows: { async setup() {
    const docs = Array.from({ length: 160 }, (_, i) => ({ _id: i, d: int(5), at: at(int(60 * 60) * 60e3 * (rnd() < .5 ? 1 : 7)), v: rnd() < .1 ? pick([null, "x", undefined]) : pick([int(50), r(rnd() * 9, 2)]), w: int(30), dec: Decimal128.fromString(r(rnd() * 5, 2).toFixed(2)) }));
    return d => d.collection("windows").insertMany(docs, { ignoreUndefined: true });
  }, ask() {
    const date = rnd() < .6, unit = pick(["minute", "hour", "day", "week", "month"]), lo = -int(4), range = [pick(["unbounded", "current", lo]), pick(["unbounded", "current", int(4)])], win = rnd() < .5 ? { documents: range } : date ? { range, unit } : { range }, inp = pick(["$v", "$w", "$dec"]);
    const op = pick([...["$sum", "$avg", "$min", "$max", "$push", "$first", "$last", "$stdDevPop", "$stdDevSamp", "$addToSet"].map(k => ({ [k]: inp })), { $count: {} }, { $minN: { input: inp, n: 2 } }, { $lastN: { input: inp, n: 3 } }, { $median: { input: inp, method: "approximate" } }, { $topN: { n: 2, sortBy: { w: -1, _id: 1 }, output: "$_id" } }, { $covariancePop: ["$w", inp] }]);
    const solo = pick([{ $rank: {} }, { $denseRank: {} }, { $documentNumber: {} }, { $shift: { output: inp, by: int(5) - 2, default: "none" } }, { $expMovingAvg: { input: inp, alpha: .3 } }, { $locf: inp }, { $linearFill: "$w" }]);
    const out = { a: { ...op, window: win }, b: solo, ...(date && { c: { [pick(["$derivative", "$integral"])]: { input: "$w", unit: pick(["second", "minute", "hour", "day"]) }, window: rnd() < .5 ? { range: [-3, 0], unit: pick(["hour", "day"]) } : { documents: ["unbounded", "current"] } } }) };
    const rank = /Rank|rank/.test(Object.keys(solo)[0]);
    return { c: "windows", agg: [{ $setWindowFields: { ...maybe(.7, { partitionBy: "$d" }), sortBy: date ? (rank || win.range || out.c ? { at: 1 } : { at: 1, _id: 1 }) : (rank || win.range ? { w: 1 } : { w: 1, _id: 1 }), output: out } }, { $project: { a: 1, b: 1, c: 1 } }, { $sort: { _id: 1 } }], sets: "$addToSet" in op };
  } },
  dates: { async setup() {
    const docs = Array.from({ length: 80 }, (_, i) => ({ _id: i, a: at(int(24 * 900) * H - 400 * 24 * H + int(1e7)), b: at(int(24 * 40) * H + int(1e7)), n: int(40) - 20, tz: pick(TZS) }));
    return d => d.collection("dates").insertMany(docs);
  }, ask() {
    const unit = pick(UNITS), tz = pick([pick(TZS), "$tz"]), sow = maybe(.5, { startOfWeek: pick(["mon", "sunday", "Fri"]) }), wk = unit === "week" ? sow : {};
    return { c: "dates", agg: [pick([
      () => ({ $project: { v: { $dateTrunc: { date: "$a", unit, binSize: 1 + int(9), timezone: tz, ...wk } } } }),
      () => ({ $project: { v: { $dateDiff: { startDate: "$a", endDate: "$b", unit, timezone: tz, ...wk } } } }),
      () => ({ $project: { v: { [pick(["$dateAdd", "$dateSubtract"])]: { startDate: "$a", unit, amount: "$n", timezone: tz } } } }),
      () => ({ $project: { v: { $dateToString: { date: "$a", timezone: tz, format: pick(["%Y-%m-%dT%H:%M:%S.%L%z", "%G-%V-%u %Z %j", "%d %b %B %w %U %%"]) } } } }),
      () => ({ $project: { v: { $dateFromParts: { year: 2026, month: { $add: [10, { $mod: ["$n", 14] }] }, day: "$n", hour: { $multiply: ["$n", 3] }, minute: "$n", timezone: tz } } } }),
      () => ({ $group: { _id: { $dateTrunc: { date: "$a", unit, binSize: 1 + int(3), timezone: pick(TZS), ...wk } }, n: { $sum: 1 } } }),
    ])(), { $sort: { _id: 1 } }] };
  } },
  gaps: { async setup() {
    const docs = Array.from({ length: 60 }, (_, i) => ({ _id: i, d: int(3), at: at(int(48) * H), ...(rnd() < .6 && { v: int(20) }), k: int(30) }));
    return d => d.collection("gaps").insertMany(docs);
  }, ask() {
    const num = rnd() < .3, part = maybe(.6, { partitionByFields: ["d"] });
    return { c: "gaps", agg: [{ $densify: { field: num ? "k" : "at", ...part, range: num ? { step: pick([1, 2.5, 7]), bounds: pick(["full", [0, 20], ...(part.partitionByFields ? ["partition"] : [])]) } : { step: 1 + int(5), unit: pick(["hour", "hour", "day"]), bounds: pick(["full", [at(0), at(20 * H)], ...(part.partitionByFields ? ["partition"] : [])]) } } }, { $fill: { ...maybe(.7, { partitionByFields: ["d"] }), sortBy: num ? { k: 1, _id: 1 } : { at: 1, _id: 1 }, output: { v: pick([{ method: "locf" }, { value: -1 }]) } } }, { $project: { _id: 1, d: 1, at: 1, k: 1, v: 1 } }], any: 1 };
  } },
  series: { async setup() {
    const docs = Array.from({ length: 1500 }, (_, i) => ({ _id: i, at: at(int(72 * 60) * 60e3 * (i % 100 ? 1 : pick([50, -9000]))), m: i % 40 ? { driver: int(12), ...(rnd() < .5 && { city: pick(["BER", "NYC"]) }) } : pick([undefined, null, 5, [1, 2]]), v: rnd() < .08 ? pick([null, "x", undefined, [1, 9]]) : pick([int(90), r(rnd() * 9, 3)]), loc: rnd() < .8 ? pt(pos(PLACES[0], .2)) : undefined, bat: int(100) }));
    return async d => { await d.createCollection("series", { timeseries: { timeField: "at", metaField: "m", granularity: SEED % 2 ? "minutes" : "seconds" } }); for (let i = 0; i < docs.length; i += 300) await d.collection("series").insertMany(docs.slice(i, i + 300), { ignoreUndefined: true }); await d.collection("series").createIndexes([{ key: { "m.driver": 1, at: 1 } }, { key: { bat: 1 } }, { key: { loc: "2dsphere" } }]); };
  }, ask() {
    const f = { ...maybe(.6, { "m.driver": pick([int(12), { $in: [1, 2, 3] }, { $gte: int(12) }, null, { $exists: false }]) }), ...maybe(.5, { at: { [pick(["$gte", "$gt"])]: at(int(72) * H), ...maybe(.5, { [pick(["$lt", "$lte"])]: at(int(90) * H) }) } }), ...maybe(.4, { v: pick([{ $gt: int(90) }, { $lt: 3 }, null, "x", { $type: "array" }, { $ne: 5 }]) }), ...maybe(.2, { bat: { $lt: int(100) } }), ...maybe(.1, { m: pick([5, null, [1, 2], 1]) }) };
    const acc = { n: { $sum: 1 }, mx: { $max: "$v" }, mn: { $min: "$v" }, s: { $sum: "$bat" }, ...maybe(.4, { t: { $max: "$at" } }) };
    return pick([
      () => ({ c: "series", find: f, any: 1, project: { v: 1, at: 1 } }),
      () => ({ c: "series", agg: [{ $match: f }, { $group: { _id: pick(["$m.driver", "$m", "$m.city", null, { $dateTrunc: { date: "$at", unit: "hour", binSize: 1 + int(12) } }]), ...acc } }, { $sort: { _id: 1 } }] }),
      () => ({ c: "series", agg: [{ $match: f }, { $sort: { "m.driver": 1, at: pick([1, -1]), _id: 1 } }, { $group: { _id: "$m.driver", a: { $first: "$v" }, b: { $last: "$_id" } } }, { $sort: { _id: 1 } }] }),
      () => ({ c: "series", agg: [{ $match: f }, { $sort: { at: pick([1, -1]), _id: 1 } }, { $limit: 1 + int(30) }, { $project: { at: 1 } }] }),
      () => ({ c: "series", find: { loc: { $geoWithin: { $geometry: area(PLACES[0], .2) } }, ...f }, any: 1, project: { bat: 1 } }),
      () => ({ c: "series", agg: [{ $match: f }, { $count: "n" }] }),
      () => ({ c: "series", distinct: pick(["m.driver", "m.city", "v"]), q: f }),
      () => ({ c: "series", agg: [{ $match: f }, { $group: { _id: "$m.driver", top: { $topN: { n: 2, sortBy: { at: -1, _id: 1 }, output: ["$_id", "$v"] } } } }, { $sort: { _id: 1 } }] }),
      () => ({ c: "series", write: rnd() < .5 ? { deleteMany: [f] } : { updateMany: [{ "m.driver": int(12) }, { $set: { "m.city": pick(["BER", "FJI"]) } }] }, rare: .15, all: { _id: 1, m: 1, at: 1 } }),
    ])();
  } },
  orders: { async setup() {
    const docs = Array.from({ length: 1200 }, (_, i) => { const o = { _id: i, status: pick(["new", "picked", "done"]), n: value(), kg: pick([null, undefined, 0.4, 1, 2.5, 7, Long.fromNumber(3), "heavy"]), driver: pick([undefined, null, { id: int(4) }, { id: null }, { id: [1, 3] }, [{ id: 1 }, { id: 2 }]]), items: Array.from({ length: int(4) }, () => ({ sku: pick(["S1", "S2", "S3"]), qty: int(5) })), tags: pick([undefined, [], [1], [1, 2], ["a", [1]], 2]) }; for (const k in o) if (o[k] === undefined) delete o[k]; return o; });
    return async d => { const c = d.collection("orders"); await c.insertMany(docs); await c.createIndexes([{ key: { status: 1, n: -1 } }, { key: { "driver.id": 1, status: 1 } }, { key: { "items.sku": 1, "items.qty": 1 } }, { key: { kg: 1, n: 1 }, partialFilterExpression: { status: { $in: ["new", "picked"] } }, name: "part" }, { key: { n: 1 }, sparse: true, name: "sparse" }, { key: { tags: 1, kg: -1 } }]); await d.collection("orders0").insertMany(docs); };
  }, ask() {
    const f = filter(1), n = rnd();
    if (n < .55) return { c: "orders", find: f, any: 1, project: pick([{ _id: 1 }, { status: 1 }, { items: 1, n: 1 }, { "driver.id": 1 }]) };
    if (n < .65) return { c: "orders", find: f, sort: pick([{ n: 1, _id: 1 }, { status: 1, n: -1, _id: 1 }, { kg: -1, _id: 1 }, { "items.qty": 1, _id: 1 }, { "driver.id": 1, _id: -1 }]), limit: pick([0, 5, 40]), project: { _id: 1 } };
    if (n < .7) return { c: "orders", distinct: pick(["n", "kg", "status", "items.sku", "driver.id", "tags"]), q: f };
    if (n < .8) return { c: "orders", agg: [{ $match: f }, { $sort: { _id: 1 } }, { $group: { _id: pick(["$status", "$n", "$items.sku", "$driver.id"]), n: { $sum: 1 }, k: { $sum: "$kg" }, m: { $max: "$n" } } }], any: 1 };
    const up = pick([{ $inc: { "items.$[i].qty": 1 } }, { $push: { items: { $each: [{ sku: "S2", qty: int(5) }], $sort: { qty: -1 }, $slice: pick([3, -3]) } } }, { $pull: { items: { qty: { $lt: int(4) } } } }, { $set: { "driver.id": int(5), n: value() ?? 7 } }, { $unset: { n: 1 } }, { $addToSet: { tags: { $each: [1, 7] } } }, { $pop: { items: 1 } }, { $rename: { kg: "n" } }, { $mul: { kg: 2 } }, { $max: { n: value() ?? 4 } },
      [{ $set: { n: { $size: { $ifNull: ["$items", []] } }, items: { $filter: { input: "$items", cond: { $gt: ["$$this.qty", 0] } } } } }], [{ $set: { status: { $switch: { branches: [{ case: { $eq: ["$status", "new"] }, then: "picked" }], default: "done" } } } }], [{ $unset: ["kg", "driver"] }], { $currentDate: {}, $set: { status: pick(["new", "picked"]) } }]);
    return { c: "orders", rare: .4, write: { updateMany: [{ _id: { $gte: int(1200), $lt: int(1200) + 60 }, ...(rnd() < .4 && filter(0)) }, up, ...(up.$inc ? [{ arrayFilters: [{ "i.qty": { $gt: int(4) } }] }] : [])] }, all: { items: 1, n: 1, kg: 1, status: 1, driver: 1, tags: 1 } };
  } },
};
// Time series the way devices write them: the place in the metadata, all kinds of indexes, joins, and questions that one index entry can answer
KINDS.devices = { async setup() {
  const docs = Array.from({ length: 1200 }, (_, i) => ({ _id: i, at: at(int(96 * 60) * 60e3), m: pick([undefined, null, "x", ...Array(17).fill(0)]) === 0 ? { id: int(15), kind: pick(["bike", "van", null, undefined]), depot: rnd() < .8 ? pt(pos(PLACES[0], .3)) : undefined, tags: pick([undefined, [], ["a"], ["a", "b"]]), hw: { v: pick([1, 2, "2", null]) } } : pick([null, undefined, 7]), t: rnd() < .1 ? pick([null, undefined, "x"]) : int(60) - 10, w: { a: pick([1, 2, null, undefined]), b: int(9) } }));
  const idx = [{ key: { "m.id": 1, at: pick([1, -1]) } }, { key: { "m.kind": 1, "m.id": -1, at: -1 } }, { key: { "m.depot": "2dsphere" } }, { key: { "m.tags": 1 } }, { key: { "m.hw.v": 1, t: 1 } }, { key: { at: -1, "m.id": 1 } }, { key: { t: 1 } }, { key: { "w.a": 1, at: 1 } }, { key: { "m.id": 1 }, partialFilterExpression: { "m.kind": "van" }, name: "vans" }, { key: { m: 1 } }].filter(() => rnd() < .6);
  return async d => { await d.createCollection("devices", { timeseries: { timeField: "at", metaField: "m", ...(SEED % 3 ? { granularity: "minutes" } : { bucketMaxSpanSeconds: 7200, bucketRoundingSeconds: 7200 }) } }); for (let i = 0; i < docs.length; i += 200) await d.collection("devices").insertMany(docs.slice(i, i + 200), { ignoreUndefined: true }); await d.collection("devices").createIndexes(idx.length ? idx : [{ key: { "m.id": 1 } }]); await d.collection("depots").insertMany(Array.from({ length: 15 }, (_, i) => ({ _id: i, kind: i % 2 ? "bike" : "van" }))); await d.createCollection("late", { viewOn: "devices", pipeline: [{ $match: { at: { $gte: at(40 * H) } } }] }); };
}, ask() {
  const p = () => pick([() => ({ "m.id": pick([int(15), { $gt: int(15) }, { $in: [1, 2] }, null, { $ne: 3 }]) }), () => ({ "m.kind": pick(["van", "bike", null, { $exists: false }, { $ne: null }]) }), () => ({ at: { $gte: at(int(96) * H), $lt: at(int(120) * H) } }), () => ({ at: { [pick(["$lt", "$lte", "$eq", "$gt"])]: at(int(96) * H) } }), () => ({ t: pick([{ $gt: 40 }, { $lt: 0 }, null, "x", { $exists: false }, 5]) }), () => ({ "w.a": pick([1, null, { $exists: true }, { $gt: 1 }]) }), () => ({ "m.tags": pick(["a", [], { $all: ["a", "b"] }, { $size: 1 }, null]) }), () => ({ "m.hw.v": pick([1, "2", { $type: "string" }, null]) }), () => ({ "m.depot": { $geoWithin: { $geometry: area(PLACES[0], .3) } } }), () => ({ m: pick([null, 7, { $type: "object" }, { $exists: false }]) }), () => ({ $expr: { $gt: ["$t", "$m.id"] } })])();
  const f = rnd() < .25 ? {} : { ...p(), ...maybe(.5, p()), ...maybe(.15, { $or: [p(), p()] }) }, path = pick(["m.id", "m.kind", "m.tags", "m.hw.v", "m.hw", "t", "w.a", "at", "m"]), dir = pick([1, -1]), c = pick(["devices", "devices", "late"]);
  return pick([
    () => ({ c, distinct: path, q: f }),
    () => ({ c, agg: [{ $match: f }, { $group: { _id: "$" + path } }], any: 1 }),
    () => ({ c, agg: [{ $match: f }, { $sort: { "m.id": dir, at: pick([1, -1]), _id: 1 } }, { $group: { _id: "$m.id", v: { [pick(["$first", "$last"])]: "$t" }, x: { [pick(["$first", "$last"])]: "$_id" } } }], any: 1 }),
    () => ({ c, agg: [{ $match: f }, { $group: { _id: "$m.kind", a: { $min: "$at" }, b: { $max: "$at" }, c: { $avg: "$t" }, d: { $min: "$w.a" }, e: { $max: "$w" }, n: { $count: {} } } }], any: 1 }),
    () => ({ c, find: f, any: 1 }),
    () => ({ c, find: f, sort: pick([{ at: dir, _id: 1 }, { "m.id": dir, at: 1, _id: 1 }, { "m.id": 1, _id: dir }, { t: dir, _id: 1 }]), limit: 1 + int(40), project: pick([{ _id: 1 }, { t: 1, "m.id": 1 }]) }),
    () => ({ c: "devices", agg: [{ $geoNear: { near: pt(pos(PLACES[0], .3)), key: "m.depot", distanceField: "d", ...maybe(.6, { maxDistance: pick([500, 9000]) }), ...maybe(.3, { minDistance: 1000 }) } }, { $match: f }, { $project: { d: 1 } }], near: 1 }),
    () => ({ c: "depots", agg: [{ $lookup: { from: c, localField: "_id", foreignField: "m.id", as: "x", pipeline: [{ $match: f }, { $sort: { at: -1, _id: 1 } }, { $limit: 3 }, { $project: { t: 1 } }] } }, { $sort: { _id: 1 } }] }),
    () => ({ c, agg: [{ $match: f }, { $lookup: { from: "depots", localField: "m.id", foreignField: "_id", as: "dep" } }, { $match: { "dep.kind": "van" } }, { $count: "n" }] }),
    () => ({ c, agg: [{ $match: f }, { $set: { t: { $add: [{ $cond: [{ $isNumber: "$t" }, "$t", 0] }, 1] }, "m.id": 5 } }, { $match: { t: { $gt: 20 }, "m.id": 5 } }, { $project: { t: 1, m: 1 } }], any: 1 }),
    () => ({ c, agg: [{ $match: f }, { $unionWith: { coll: "depots", pipeline: [{ $match: { kind: "van" } }] } }, { $group: { _id: { $type: "$kind" }, n: { $sum: 1 } } }], any: 1 }),
    () => ({ c, agg: [{ $facet: { a: [{ $match: f }, { $count: "n" }], b: [{ $sort: { at: dir, _id: 1 } }, { $limit: 2 }, { $project: { _id: 1 } }] } }] }),
    () => ({ c: "devices", rare: .35, write: pick([{ deleteMany: [{ "m.id": int(15) }] }, { updateMany: [{ "m.id": int(15) }, { $set: { "m.kind": pick(["van", "scooter"]) } }] }, { insertMany: [Array.from({ length: 30 }, () => ({ _id: 2000 + int(1e8), at: at(int(110) * H), m: { id: int(15), kind: "van", hw: { v: 1 } }, t: int(60), w: { b: 1 } }))] }]), all: { m: 1, at: 1, t: 1 } }),
  ])();
} };
// 20,000 documents: large enough for groups on several cores, columns and an index whose first field is left out
KINDS.fleet = { async setup() {
  const docs = Array.from({ length: 20000 }, (_, i) => { const o = { _id: i, s: pick(["new", "done", "lost"]), at: at(int(24 * 60) * 60e3 * 7), day: int(40), cents: rnd() < .02 ? pick([null, undefined, "x", [1, 5], NaN, Long.fromString("9007199254740993"), Decimal128.fromString("0.1")]) : int(9000), kg: rnd() < .5 ? r(rnd() * 20, 2) : int(20), d: rnd() < .03 ? pick([undefined, null, {}]) : { id: int(200), z: { n: pick(["A", "B", "C", "é", "a"]) } }, items: rnd() < .02 ? pick([undefined, null, {sku: "S1", q: 2}, [], [[{ sku: "S1" }]]]) : Array.from({ length: int(4) }, () => ({ sku: "S" + int(30), q: int(6), c: r(rnd() * 90, 2) })), ok: pick([true, false, undefined]) }; for (const k in o) if (o[k] === undefined) delete o[k]; return o; });
  return async d => { const c = d.collection("fleet"); for (let i = 0; i < 20000; i += 5000) await c.insertMany(docs.slice(i, i + 5000)); await c.createIndexes([{ key: { s: 1, day: 1, at: -1 } }, { key: { at: 1 } }, { key: { "d.id": 1 } }]); };
}, ask() {
  const p = () => pick([() => ({ s: pick(["new", { $in: ["new", "lost"] }, { $ne: "done" }]) }), () => ({ day: pick([int(40), { $gte: int(40) }, { $in: [1, 5, 9] }]) }), () => ({ cents: pick([{ $gt: int(9000) }, { $lt: 50 }, null, { $type: "string" }, { $gte: Long.fromString("9007199254740992") }, { $in: [int(9000), null, "x"] }, NaN]) }), () => ({ kg: pick([{ $gt: 18.5 }, 7, { $not: { $lt: 10 } }]) }), () => ({ "d.z.n": pick(["A", "é", { $exists: false }, null, /^a/i, { $gt: "B" }]) }), () => ({ "items.sku": pick(["S1", { $in: ["S2", "S9"] }, null, { $exists: false }, { $ne: "S4" }]) }), () => ({ "items.q": pick([5, { $gt: 4 }, { $lt: 1 }, null]) }), () => ({ items: { $elemMatch: { sku: "S" + int(30), q: { $gte: int(6) } } } }), () => ({ ok: pick([true, null, { $ne: true }]) }), () => ({ at: { $gte: at(int(168) * H), $lt: at(int(200) * H) } }), () => ({ $expr: { $gt: ["$kg", { $divide: ["$day", 2] }] } }), () => ({ "d.id": pick([int(200), { $lt: int(200) }]) })])();
  const f = rnd() < .15 ? {} : { ...p(), ...maybe(.5, p()), ...maybe(.15, { $or: [p(), p()] }) }, un = rnd() < .3, key = pick(["$s", "$day", "$d.z.n", "$d", "$ok", null, { s: "$s", n: "$d.z.n" }, { $dateToString: { date: "$at", format: "%Y-%m-%d %H", timezone: pick(TZS) } }, { $dateTrunc: { date: "$at", unit: pick(["hour", "day", "week"]), timezone: pick(TZS) } }, { $floor: { $divide: ["$kg", 5] } }, ...(un ? ["$items.sku", "$items.q"] : ["$items.sku"])]);
  const v = () => pick(["$cents", "$kg", "$day", "$at", "$d.id", ...(un ? ["$items.q", "$items.c"] : []), { $multiply: ["$kg", 2] }, { $cond: [{ $eq: ["$s", "new"] }, "$kg", 0] }]);
  const num = () => { let x; do x = v(); while (x === "$at" ); return x; }, acc = () => pick([() => ({ $sum: num() }), () => ({ $avg: num() }), () => ({ $min: v() }), () => ({ $max: v() }), () => ({ $sum: 1 }), () => ({ $stdDevPop: "$day" })])();
  return pick([
    () => ({ c: "fleet", agg: [{ $match: f }, ...(un ? [{ $unwind: "$items" }] : []), { $group: { _id: key, a: acc(), b: acc(), n: { $sum: 1 } } }], any: 1 }),
    () => ({ c: "fleet", agg: [{ $match: f }, ...(un ? [{ $unwind: "$items" }] : []), { $group: { _id: key, a: acc(), b: acc() } }], any: 1 }),
    () => ({ c: "fleet", agg: [{ $match: f }, { $count: "n" }] }),
    () => ({ c: "fleet", find: { ...f, ...p() }, any: 1, project: { _id: 1 } }),
    () => ({ c: "fleet", find: f, sort: pick([{ at: -1, _id: 1 }, { day: 1, at: -1, _id: 1 }, { kg: -1, _id: 1 }, { "d.id": 1, day: -1, _id: 1 }, { cents: 1, _id: 1 }]), limit: 1 + int(60), project: { _id: 1 } }),
    () => ({ c: "fleet", distinct: pick(["day", "d.z.n", "s", "items.sku", "items.q", "ok"]), q: f }),
    () => ({ c: "fleet", rare: .6, write: { updateMany: [{ _id: { $gte: int(20000), $lt: int(20000) + 100 } }, pick([{ $set: { cents: value() ?? 5 } }, { $unset: { kg: 1 } }, { $set: { kg: int(20) } }, { $set: { "d.z.n": pick(["Z", "A", 4]) } }, { $push: { items: { sku: "S1", q: 9 } } }, { $set: { items: value() ?? 1 } }, { $inc: { day: 1 } }, { $set: { ok: null } }])] }, all: { cents: 1, kg: 1, day: 1 } }),
    () => ({ c: "fleet", rare: .3, write: { deleteMany: [{ _id: { $gte: int(20000), $lt: int(20000) + 50 } }] }, all: { _id: 1 } }),
  ])();
} };
const short = o => EJSON.stringify(o, { relaxed: true });
async function run(d, q, session) {
  const o = session && { session };
  const c = d.collection(q.c);
  try {
    if (q.find) { let k = c.find(q.find, o); if (q.project) k = k.project(q.project); if (q.sort) k = k.sort(q.sort); if (q.limit) k = k.limit(q.limit); return await k.toArray(); }
    if (q.agg) return await c.aggregate(q.agg, o).toArray();
    if (q.distinct) return await c.distinct(q.distinct, q.q, o);
    const [k] = Object.keys(q.write), a = q.write[k], res = await (k.startsWith("update") ? c[k](a[0], a[1], { ...a[2], ...o }) : c[k](a[0], o));
    return [{ res: { ...res, upsertedId: undefined } }, ...await c.find({}, o).project(q.all).sort({ _id: 1 }).toArray()];
  } catch (e) { return [{ error: e.code ?? e.name, message: e.message }]; }
}
// Differences that are explained in the README, so that they don't hide others. --all shows them too.
function known(q, x, y) {
  if (process.argv.includes("--all")) return false;
  if (q.distinct && /^(devices|series)$/.test(q.c)) return y.filter(v => v !== "null").join() === x.filter(v => v !== "null").join();
  if (q.c === "geo" && /"\$geoWithin".*\[[\d.]+,90\]/.test(short(q))) return true; // an outline with corners at the pole: MongoDB answers otherwise with an index than without
  const near = q.agg?.[0].$geoNear;
  if (near && q.c === "devices") return x[0]?.includes("unable to find index") && y[0]?.includes("unable to find index") || x.length === y.length && x.every(v => !v.includes('"d"'));
  return false;
}
const canon = v => Array.isArray(v) ? v.map(canon) : v && v.constructor === Object ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => a < b ? -1 : 1).map(([k, x]) => [k, canon(x)])) : v;
function lines(q, rows) {
  if (["series", "devices", "late"].includes(q.c) || q.sets) rows = canon(rows); // fields of measurements come in any order in MongoDB
  if (q.c === "depots") rows = canon(rows);
  if (q.sets) for (const x of rows) if (Array.isArray(x.a)) x.a = x.a.map(short).sort();
  let l = rows.map(x => EJSON.stringify(x, { relaxed: false }));
  if (q.c === "fleet") l = l.map(x => x.replace(/"\$numberDouble":"([-\d.e+]+)"/g, (_, n) => `"$numberDouble":"${+(+n).toPrecision(12)}"`)); // the last digits of a sum depend on the order in which an index gives the documents
  return q.any || q.near || q.distinct ? l.sort() : l;
}
(async () => {
  const ca = await MongoClient.connect(A), cb = await MongoClient.connect(B), a = ca.db(DB), b = cb.db(DB);
  await Promise.all([a.dropDatabase(), b.dropDatabase()]);
  let asked = 0, failed = 0, skipped = 0; const seen = {}, errors = {}, empty = {};
  for (const [k, K] of Object.entries(KINDS)) {
    if (ONLY.length && !ONLY.includes(k)) continue;
    const fill = await K.setup(); await Promise.all([fill(a), fill(b)]);
    let bad = 0, none = 0, err = 0, left = 0, sa, sb;
    for (let i = 0; i < ROUNDS; i++) {
      const q = K.ask(); if (i === +arg("until", -1)) break; if (q.rare && rnd() > q.rare) continue;
      // --txn: every write and most questions belong to a transaction, the others look at the collection from outside
      let inside = false;
      if (TXN && k !== "series" && k !== "devices") {
        if (!left) { left = 5 + int(40); sa = ca.startSession(); sb = cb.startSession(); const lvl = { readConcern: { level: pick(["snapshot", "local", "majority"]) } }; sa.startTransaction(lvl); sb.startTransaction(lvl); }
        inside = q.write || rnd() < .7;
      }
      const [x, y] = (await Promise.all([run(a, q, inside && sa), run(b, q, inside && sb)])).map(v => lines(q, v)); asked++;
      // a write that stops with an error has changed what came before, and which documents those are depends on the order: start again from the same
      if (q.write && !inside && x[0]?.startsWith('{"error"')) { if (process.argv.includes("--first")) console.log("stopped", i, short(q.write), x[0]); const docs = await a.collection(q.c).find({}, { promoteValues: false }).sort({ _id: 1 }).toArray(); if (q.c !== "series" && q.c !== "devices") { await b.collection(q.c).deleteMany({}); if (docs.length) await b.collection(q.c).insertMany(docs); } }
      if (sa && inside && x[0]?.startsWith('{"error"')) { await sa.abortTransaction().catch(() => 0); await sb.abortTransaction().catch(() => 0); sa = sb = null; left = 0; }
      else if (sa && --left === 0) { const end = rnd() < .6 ? "commitTransaction" : "abortTransaction"; await Promise.all([sa[end](), sb[end]()]); sa = sb = null; }
      if (!x.length) none++; if (x[0]?.startsWith('{"error"')) { err++; const m = JSON.parse(x[0]).message.slice(0, 90); errors[m] = (errors[m] ?? 0) + 1; }
      if (x.length === y.length && x.every((v, j) => v === y[j])) continue;
      if (known(q, x, y)) { skipped++; continue; }
      bad++; failed++;
      const ya = new Set(y), xa = new Set(x), only = [x.filter(v => !ya.has(v)), y.filter(v => !xa.has(v))];
      const sig = k + " " + (q.find ? "find" : q.agg ? Object.keys(q.agg[0])[0] : q.distinct ? "distinct" : short(q.write).slice(0, 30));
      (seen[sig] ??= []).push({ i, q: (inside ? "in txn " : TXN ? "beside txn " : "") + short(q), rows: [x.length, y.length], mongodb: only[0].slice(0, 2), kalkidb: only[1].slice(0, 2) });
    }
    if (sa) await Promise.all([sa.abortTransaction(), sb.abortTransaction()]);
    console.log(`${k}: ${bad} differ, ${none} empty, ${err} errors`);
  }
  console.log(`${asked - failed} of ${asked} the same, ${skipped} of them only but for a known difference`);
  for (const s in seen) { console.log(`\n== ${s}: ${seen[s].length}`); for (const d of seen[s].sort((x, y) => x.q.length - y.q.length).slice(0, +arg("show", 2))) console.log("  " + d.q.slice(0, 900) + `\n   rows ${d.rows}\n   mongodb only ${d.mongodb.join(" ").slice(0, 500)}\n   kalkidb only ${d.kalkidb.join(" ").slice(0, 500)}`); }
  const first = Object.values(seen).flat().filter(d => !/geoNear|distinct/.test(d.q)).sort((x, y) => x.i - y.i).slice(0, 3); if (process.argv.includes("--first")) for (const d of first) console.log("FIRST", d.i, EJSON.stringify(d).slice(0, 4000));
  if (process.argv.includes("--errors")) console.log(errors);
  await ca.close(); await cb.close();
})();
