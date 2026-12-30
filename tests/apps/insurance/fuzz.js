// node fuzz.js [seed] [seconds] [kinds]: random questions and changes over the data that run.js leaves (seed 1), on both.
// SLOW=1 WORKERS=1 asks one server after the other and lists what takes KalkiDB longer. DATA_SEED=big reads what fill.js made.
// kinds: any of time,price,window,update,lookup,filter,merge   MODE=snapshot|txn reads that way
import { connect, random, attempt, Tally, dec, day, addDays, FAR, text, Long, Int32, Double, Decimal128, MinKey } from "./lib.js";
const seed = +(process.argv[2] ?? 1), seconds = +(process.argv[3] ?? 40), kinds = (process.argv[4] ?? "time,price,window,update,lookup,filter,merge").split(","), t = new Tally();
const cs = await Promise.all(["mongodb", "kalkidb"].map((w) => connect(w, { promoteValues: false }))), name = (c) => "insurance_" + (process.env.DATA_SEED ?? 1) + (process.env.KALKIDB === "control" && c.which === "kalkidb" ? "b" : ""), dbs = cs.map((c) => c.db(name(c)));
const scratch = "f" + seed, fz = scratch + "_fz";
const D = (r) => addDays(day("2023-01-01"), r.int(-200, 900)), stamp = (r) => r.is(0.5) ? D(r) : new Date(+D(r) + r.int(0, 864e5 - 1));
const money = (r) => dec(r.of(["0", "-0", "0.00", "0.005", "0.015", "-0.025", "2.675", "1E+3", "1E-20", "123456789012345678901234567890.1234", "9999999999999999999999999999999999", "0.3333333333333333333333333333333333", `${r.int(1, 99999)}.${r.int(0, 99)}`, `-${r.int(1, 999)}.5`]));
const num = (r) => r.of([() => money(r), () => r.int(-50, 1000), () => new Double(r.int(-50, 1000) / 8), () => Long.fromNumber(r.int(-5, 1e6)), () => new Double(0.1 * r.int(1, 30))])();
const V = { dates: ["$vf", "$vt", "$rf"], money: ["$annual", "$risk.sum", { $first: "$risk.covers.prem" }, { $max: "$risk.covers.limit" }, { $sum: "$risk.covers.ded" }], num: ["$n", "$risk.age", { $first: "$risk.objects.value" }, { $size: { $ifNull: ["$risk.objects", []] } }] };
const ZONES = ["UTC", "Europe/Berlin", "America/New_York", "+05:30", "Asia/Kathmandu", "Australia/Lord_Howe", "America/Sao_Paulo", "Pacific/Apia", "-03:30"], UNITS = ["year", "quarter", "month", "week", "day", "hour", "minute"];
const zone = (r) => r.is(0.5) ? { timezone: r.of(ZONES) } : {}, sow = (r, u) => u === "week" && r.is(0.7) ? { startOfWeek: r.of(["monday", "sun", "Thursday", "fri"]) } : {};
function date(r, d = 0) {
  if (d > 2 || r.is(0.4)) return r.is(0.8) ? r.of(V.dates) : r.is(0.9) ? stamp(r) : null;
  const u = r.of(UNITS);
  return r.of([() => ({ $dateAdd: { startDate: date(r, d + 1), unit: u, amount: r.is(0.7) ? r.int(-15, 15) : "$n", ...zone(r) } }), () => ({ $dateSubtract: { startDate: date(r, d + 1), unit: u, amount: r.int(-15, 15), ...zone(r) } }),
    () => ({ $dateTrunc: { date: date(r, d + 1), unit: u, ...(r.is(0.5) ? { binSize: r.int(1, 7) } : {}), ...zone(r), ...sow(r, u) } }), () => ({ $max: [date(r, d + 1), date(r, d + 1)] }), () => ({ $min: [date(r, d + 1), date(r, d + 1), null] }), () => ({ $add: [date(r, d + 1), r.of([864e5, Long.fromNumber(36e5), dec("1000.5"), 0.5])] }),
    () => ({ $dateFromParts: { year: r.int(2019, 2026), month: r.int(-3, 16), day: r.int(-3, 40), ...zone(r) } }), () => ({ $dateFromString: { dateString: { $dateToString: { date: date(r, d + 1), format: "%Y-%m-%dT%H:%M:%S.%L", ...zone(r) } }, ...zone(r) } }), () => ({ $dateFromParts: { isoWeekYear: r.int(2020, 2026), isoWeek: r.int(-2, 60), isoDayOfWeek: r.int(-1, 9) } })])();
}
const days = (r) => { const u = r.of(UNITS); return { $dateDiff: { startDate: date(r, 1), endDate: date(r, 1), unit: u, ...zone(r), ...sow(r, u) } }; };
const pn = (r) => process.env.DATA_SEED === "big" ? `P${String(r.int(0, 60)).padStart(4, "0")}000${r.int(10, 99)}` : `P000${r.int(10, 99)}`;
const dpart = (r) => r.of([{ $dateToString: { date: date(r), ...(r.is(0.8) ? { format: r.of(["%G-W%V-%u", "%Y-%j", "%d.%m.%Y %H:%M %z", "%b %B %w %U %Z"]) } : {}), onNull: "none", ...zone(r) } }, { $dateToParts: { date: date(r), iso8601: r.is(0.5), ...zone(r) } }, { [r.of(["$isoWeek", "$dayOfYear", "$week", "$isoWeekYear", "$dayOfWeek"])]: { date: date(r), ...zone(r) } }, days(r)]);
function price(r, d = 0) {
  if (d > 3 || r.is(0.25)) return r.of([() => r.of(V.money), () => r.of(V.money), () => r.of(V.num), () => num(r), () => days(r)])();
  const p = () => price(r, d + 1);
  return r.of([() => ({ $add: [p(), p(), p()] }), () => ({ $multiply: [p(), p()] }), () => ({ $multiply: [p(), p(), p()] }), () => ({ $subtract: [p(), p()] }), () => ({ $divide: [p(), r.is(0.7) ? { $add: [{ $abs: p() }, 1] } : r.of([365, dec("365"), 7, dec("0.7")])] }), () => ({ $round: [p(), r.int(-3, 8)] }), () => ({ $trunc: [p(), r.int(-2, 6)] }), () => ({ $ceil: p() }), () => ({ $floor: p() }), () => ({ $abs: p() }),
    () => ({ $mod: [p(), r.of([7, dec("0.7"), 2.5, dec("100")])] }), () => ({ $max: [p(), p(), null] }), () => ({ $min: [p(), p()] }), () => ({ $cond: [{ [r.of(["$gt", "$lte", "$eq"])]: [p(), p()] }, p(), p()] }), () => ({ $ifNull: ["$nope", p()] }), () => ({ $toDecimal: p() }), () => ({ $toDouble: p() }), () => ({ $avg: [p(), p(), "x"] }), () => ({ $sum: ["$risk.covers.prem", "$n"] }), () => ({ $sqrt: { $abs: p() } }), () => ({ $pow: [{ $abs: p() }, r.of([2, 0, -1, dec("0.5"), dec(3)])] }),
    () => ({ $reduce: { input: { $ifNull: ["$risk.covers", []] }, initialValue: dec(1), in: { $add: ["$$value", { $multiply: ["$$this.prem", p()] }] } } }), () => ({ $convert: { input: p(), to: r.of(["int", "long", "decimal", "double"]), onError: "bad" } }), () => ({ $toDecimal: { $toString: p() } }), () => ({ $exp: { $min: [p(), 5] } }), () => ({ $ln: { $add: [{ $abs: p() }, 1] } }),
    () => ({ $let: { vars: { q: p() }, in: { $subtract: ["$$q", { $round: ["$$q", 2] }] } } })])();
}
function cond(r) {
  const f = r.of(["vf", "vt", "rf", "rt", "annual", "risk.sum", "pol", "status", "covers", "objects", "expr", "or", "nor", "cause", "n", "claim"]), op = r.of(["$lt", "$lte", "$gt", "$gte"]);
  switch (f) {
    case "vf": case "vt": case "rf": return { [f]: r.is(0.6) ? { [op]: stamp(r) } : { $gte: D(r), $lt: D(r) } };
    case "rt": return { rt: r.of([FAR, { $gt: D(r) }, { $ne: FAR }, { $lt: FAR }, { $gte: FAR }, { $in: [FAR, null] }, { $not: { $gt: D(r) } }]) };
    case "annual": case "risk.sum": return { [f]: r.of([{ [op]: num(r) }, { [op]: dec(r.int(1, 9000)) }, { $mod: [7, 3] }, { $type: "number" }]) };
    case "pol": return { pol: r.of([pn(r), { $in: [pn(r), pn(r), /^P0001/] }, /^P000[1-3]/, { [op]: pn(r) }]) };
    case "status": return { status: r.of(["active", "cancelled", { $ne: "active" }, { $nin: ["cancelled", null] }]) };
    case "covers": return r.of([{ "risk.covers": { $elemMatch: { code: r.of(["theft", "glass"]), ded: { [op]: dec(r.of(["150", "500"])) } } } }, { "risk.covers.code": r.of(["theft", { $all: ["theft", "glass"] }, { $ne: "legal" }]) }, { "risk.covers": { $size: r.int(1, 4) } }, { "risk.covers.prem": { $gt: dec(100), $lt: dec(200) } }, { "risk.covers.1.prem": { [op]: dec(300) } }]);
    case "objects": return { "risk.objects.value": r.of([{ $exists: false }, { [op]: num(r) }, null, { $gt: 100, $lt: 5000 }, { $not: { [op]: 50000 } }, { $elemMatch: { $gt: 3 } }]) };
    case "expr": return { $expr: r.of([{ [op]: [r.of(V.dates), date(r)] }, { [op]: [price(r, 2), r.of(V.money)] }, { $and: [{ $lte: ["$vf", D(r)] }, { $gt: ["$vt", D(r)] }] }, { $eq: ["$pol", pn(r)] }, { [op]: [days(r), r.int(1, 300)] }]) };
    case "or": return { $or: [filter(r, 2), filter(r, 2)] };
    case "nor": return { $nor: [filter(r, 1), cond(r)] };
    case "cause": return { cause: { $in: r.some(["new", "correction", "renewal", "endorsement", /^canc/, null], 2) } };
    default: return { n: r.of([1, { $gt: 2 }, { $lte: Long.fromNumber(3) }, dec(2)]) };
  }
}
function filter(r, n = 3) { const l = Array.from({ length: r.int(1, n) }, () => cond(r)); return l.length === 1 ? l[0] : r.is(0.5) && new Set(l.flatMap(Object.keys)).size === l.flatMap(Object.keys).length ? Object.assign({}, ...l) : { $and: l }; }
const key = (r) => r.of(["$risk.product", "$risk.region", "$status", "$pol", { $year: "$vf" }, { y: { $dateTrunc: { date: "$rf", unit: "quarter" } }, s: "$status" }, { $ifNull: ["$risk.objects.id", "none"] }, null, { $gt: ["$annual", dec(500)] }, "$cause"]);
const exact = (r) => r.of(["$annual", "$risk.sum", "$n", "$risk.age", { $first: "$risk.objects.value" }, { $dateDiff: { startDate: "$vf", endDate: "$vt", unit: "day" } }, { $multiply: ["$annual", "$n"] }, { $first: "$risk.covers.prem" }, "$nope", { $cond: [{ $gt: ["$n", 2] }, "$annual", "$$REMOVE"] }]);
const S = { vf: 1, _id: 1 };
function acc(r) { const x = exact(r); return r.of([{ $sum: x }, { $avg: x }, { $min: x }, { $max: x }, { $count: {} }, { $first: x }, { $last: x }, { $push: x }, { $addToSet: "$cause" }, { $topN: { n: 2, sortBy: { annual: -1, _id: 1 }, output: [x, "$_id"] } }, { $bottom: { sortBy: { vf: 1, _id: -1 }, output: x } }, { $minN: { n: 3, input: x } }, { $maxN: { n: 2, input: x } }, { $firstN: { n: 2, input: x } }, { $stdDevSamp: x }, { $median: { input: x, method: "approximate" } }, { $percentile: { input: x, p: [0.1, 0.9], method: "approximate" } }, { $mergeObjects: { a: x } }]); }
function winacc(r) {
  const range = r.is(0.35), u = r.of(["day", "week", "month", "quarter", "year"]), b = () => r.of(["unbounded", "current", r.int(-4, 4), r.int(-4, 4)]); let lo = b(), hi = b(); if (typeof lo === "number" && typeof hi === "number" && lo > hi) [lo, hi] = [hi, lo]; if (lo === "current" && hi < 0) lo = hi; if (hi === "current" && lo > 0) hi = lo;
  const w = r.is(0.2) ? {} : { window: range ? { range: [lo, hi], unit: u } : { documents: [lo, hi] } }, x = exact(r);
  return r.of([() => { const a = acc(r); return { ...a, ...w }; }, () => { const a = acc(r); return { ...a, ...w }; }, () => ({ $shift: { output: x, by: r.int(-3, 3), default: dec("0") } }), () => ({ $rank: {} }), () => ({ $denseRank: {} }), () => ({ $documentNumber: {} }), () => ({ $expMovingAvg: { input: x, ...(r.is(0.5) ? { N: r.int(1, 5) } : { alpha: 0.25 }) } }), () => ({ $locf: x }), () => ({ $linearFill: x }), () => ({ $derivative: { input: x, unit: r.of(["day", "week", "hour"]) }, ...(Object.keys(w).length ? w : { window: { documents: [-1, 0] } }) }), () => ({ $integral: { input: x, unit: "day" }, ...w }), () => ({ $covarianceSamp: [x, "$n"], ...w }), () => ({ $minMaxScaler: { input: x }, ...w })])();
}
const wsort = (r) => r.is(0.6) ? { vf: 1 } : r.of([{ rf: -1 }, { vf: -1 }, { annual: 1 }, { m: 1 }]);
const sets = (o) => { const l = Object.keys(o).filter((k) => o[k].$addToSet || o[k].$setUnion); return l.length ? [{ $set: Object.fromEntries(l.map((k) => [k, { $cond: [{ $isArray: "$" + k }, { $sortArray: { input: "$" + k, sortBy: 1 } }, "$" + k] }])) }] : []; };
const kindsOf = {
  time: (r) => ["versions", [{ $match: filter(r, 2) }, { $sort: { _id: 1 } }, { $limit: 40 }, { $project: { a: date(r), b: dpart(r), c: days(r), d: { $lt: [date(r), date(r)] } } }]],
  price: (r) => ["versions", [{ $sort: { _id: 1 } }, { $skip: r.int(0, 50) }, { $limit: 40 }, { $project: { a: price(r), b: { $type: price(r) }, c: { $toString: price(r) }, d: { $cmp: [price(r), price(r)] } } }]],
  window: (r) => { const p = [{ $match: filter(r, 2) }, { $sort: S }]; if (r.is(0.2)) p.push({ $unwind: "$risk.covers" }, { $set: { _id: { $concat: ["$_id", "$risk.covers.code"] }, vf: { $add: ["$vf", { $multiply: [1000, { $strLenCP: "$risk.covers.code" }] }] } } }, { $sort: S }); const uniq = () => p.length > 2 ? { vf: 1 } : { ...wsort(r) }, k = key(r);
    if (r.is(0.6)) { const sortBy = uniq(), o = Object.fromEntries(["x", "y", "z"].slice(0, r.int(1, 3)).map((n) => [n, winacc(r)])), ranged = Object.values(o).some((v) => v.window?.range || v.$derivative || v.$integral || v.$linearFill || v.$rank || v.$denseRank || v.$expMovingAvg); if (!ranged) sortBy._id = 1; p.push({ $setWindowFields: { partitionBy: typeof k === "object" && k?.y ? k : k, sortBy, output: o } }, ...sets(o), { $project: { x: 1, y: 1, z: 1, vf: 1, n: 1, annual: 1 } }, { $sort: { _id: 1, x: 1 } }); if (r.is(0.4)) p.push({ $group: { _id: { $type: "$x" }, n: { $sum: 1 }, m: { $max: "$x" }, l: { $min: "$y" } } }, { $sort: { _id: 1 } }); }
    else { const g = { x: acc(r), y: acc(r), z: acc(r) }; p.push({ $group: { _id: k, ...g } }, ...sets(g)); if (r.is(0.3)) p.push({ $match: { x: { $gt: r.int(0, 100) } } }); p.push({ $sort: { _id: 1 } }); if (r.is(0.3)) p.push({ $limit: r.int(1, 5) }); }
    return [fz, p]; },
  lookup: (r) => { const f = r.of(["versions", "claims", "moves", "cessions", "ledger", "inforce", "inforce_motor"]), sub = []; const on = D(r);
    if (f === "versions" || f.startsWith("inforce")) sub.push({ $match: r.is(0.5) ? { $expr: { $and: [{ $lte: ["$vf", "$$d"] }, { $gt: ["$vt", "$$d"] }, ...(r.is(0.5) ? [{ $gt: ["$rt", "$$d"] }] : [])] } } : filter(r, 2) }); else if (r.is(0.5)) sub.push({ $match: { $expr: { [r.of(["$gte", "$lt"])]: [f === "ledger" || f === "moves" ? "$at" : f === "claims" ? "$loss" : "$year", f === "cessions" ? { $year: "$$d" } : "$$d"] } } });
    const amt = { versions: "$annual", claims: "$paid", moves: "$amt", cessions: "$amt", ledger: "$amt", inforce: "$annual", inforce_motor: "$annual" }[f];
    if (r.is(0.4)) sub.push({ $sort: { _id: r.of([1, -1]) } }, { $limit: r.int(1, 4) }, { $project: { v: amt } }); else if (r.is(0.6)) sub.push({ $group: { _id: null, s: { $sum: amt }, n: { $sum: 1 }, lo: { $min: "$_id" } } }); else sub.push({ $sort: { _id: 1 } }, { $project: { v: amt } });
    const local = f === "cessions" ? null : "_id", p = [{ $match: r.of([{ broker: "B" + r.int(1, 7) }, { start: { $gte: D(r) } }, {}, { "extra.fleet": { $exists: r.is(0.5) } }, { state: "bound", end: { $lt: D(r) } }, { "extra.tags": "vip" }]) }, { $sort: { _id: 1 } }];
    p.push({ $lookup: { from: f, ...(local && r.is(0.8) ? { localField: "_id", foreignField: "pol" } : {}), let: { d: r.is(0.6) ? "$start" : on, p: "$_id" }, pipeline: sub, as: "l" } }); if (p[2].$lookup.localField === undefined) { p.splice(1, 1, { $sort: { _id: 1 } }, { $limit: 25 }); }
    if (r.is(0.3)) p.push({ $unwind: { path: "$l", preserveNullAndEmptyArrays: r.is(0.5), ...(r.is(0.4) ? { includeArrayIndex: "i" } : {}) } }, ...(r.is(0.5) ? [{ $match: { [r.of(["l.v", "l.s", "l.n"])]: { $gt: r.int(0, 300) } } }] : []), { $project: { l: 1, i: 1 } });
    else if (r.is(0.3)) p.push({ $match: { $or: [{ l: { $size: 0 } }, { "l.n": { $gt: 1 } }, { "l.v": { $lt: dec(200) } }] } }, { $project: { broker: 1, l: 1 } }); else p.push({ $project: { s: { $sum: "$l.v" }, l: 1, x: { $size: "$l" } } });
    if (r.is(0.2)) p.push({ $unionWith: { coll: "claims", pipeline: [{ $match: { loss: { $gte: on } } }, { $group: { _id: "$cover", s: { $sum: "$reserve" } } }] } }, { $sort: { _id: 1, "l._id": 1, i: 1 } }); return ["policies", p]; },
  filter: (r) => ["versions", null, { filter: filter(r, 4), sort: r.of([{ _id: 1 }, { pol: 1, n: 1 }, { vf: -1, _id: 1 }, { "risk.objects.value": 1, _id: 1 }, { annual: -1, _id: 1 }, { "risk.covers.code": 1, "risk.region": -1, _id: 1 }]), limit: r.of([0, 5, 30]), skip: r.of([0, 0, 7]), projection: r.of([{ _id: 1 }, { pol: 1, vf: 1, _id: 0 }, { "risk.covers": { $elemMatch: { ded: { $gt: dec(100) } } } }, { "risk.covers": { $slice: -1 }, annual: 1 }, { x: price(r, 2) }]) }],
};
function update(r) {
  const cov = () => r.of(["risk.covers.$[]", "risk.covers.$[c]", "risk.covers.0", "risk.covers.1"]), af = []; const path = () => { const c = cov(); if (c.includes("[c]") && !af.length) af.push(r.of([{ "c.ded": { $lt: dec(400) } }, { "c.code": { $in: ["theft", "glass"] } }, { $or: [{ "c.prem": { $gt: dec(500) } }, { "c.code": "legal" }] }])); return c; };
  if (r.is(0.3)) return { q: filter(r, 2), u: [{ $set: r.of([{ annual: { $round: [price(r, 1), 2] } }, { "risk.covers": { $map: { input: "$risk.covers", in: { $mergeObjects: ["$$this", { prem: { $multiply: ["$$this.prem", num(r)] } }] } } } }, { "risk.x": { a: date(r) }, vt: { $max: ["$vt", date(r)] } }, { "risk.covers.prem": num(r) }, { h: { $concatArrays: [{ $ifNull: ["$h", []] }, [{ was: "$annual" }]] } }]) }, ...(r.is(0.4) ? [{ $unset: r.of(["cause", "risk.covers.ded", ["risk.objects", "h"]]) }] : []), ...(r.is(0.2) ? [{ $replaceWith: { $mergeObjects: ["$$ROOT", { z: "$$NOW" }] } }, { $unset: "z" }] : [])], multi: true };
  const u = {}; for (const o of r.some(["$set", "$inc", "$mul", "$min", "$max", "$push", "$pull", "$unset", "$rename", "$addToSet", "$pullAll"], r.int(1, 3))) u[o] = { $set: { [r.of(["cause", "risk.region", path() + ".note", "h.2.a"])]: r.of(["x", num(r), null]) }, $inc: { [r.of(["annual", path() + ".prem", "n2", "risk.age"])]: num(r) }, $mul: { [r.of(["risk.sum", path() + ".limit", "n3"])]: num(r) }, $min: { [r.of(["vt", path() + ".ded"])]: r.of([num(r), stamp(r)]) }, $max: { [r.of(["m.a", "risk.sum"])]: num(r) }, $push: { h: r.of([num(r), { $each: [num(r), { a: 1, was: num(r) }], $sort: r.of([1, { was: -1 }]), $slice: r.int(-4, 4) }, { $each: [stamp(r)], $position: 0 }]) }, $pull: { [r.of(["risk.objects", "risk.covers"])]: r.of([{ value: { $gt: num(r) } }, { ded: { $lte: dec(150) } }, { code: { $in: ["glass"] } }, { id: 0 }]) }, $unset: { [r.of(["risk.objects.0", "risk.covers.0.ded", "risk.objects", "m"])]: "" }, $rename: { [r.of(["cause", "risk.product"])]: "was.it" }, $addToSet: { tags: r.of([num(r), { $each: [num(r), num(r)] }]) }, $pullAll: { tags: [num(r), num(r)] } }[o];
  return { q: filter(r, 2), u, multi: r.is(0.8), ...(af.length ? { arrayFilters: af } : {}) };
}
// `fz` holds the versions with no two equal sort values, so that every window has one right answer
await Promise.all(dbs.map(async (d) => { await d.collection("versions").aggregate([{ $setWindowFields: { sortBy: { _id: 1 }, output: { i: { $documentNumber: {} } } } }, { $set: { vf: { $add: ["$vf", "$i"] }, rf: { $add: ["$rf", "$i"] }, annual: { $add: ["$annual", { $multiply: ["$i", dec("0.0001")] }] }, m: { $add: ["$i", 0.5] } } }, { $unset: "i" }, { $out: fz }]).toArray(); await d.collection(fz).createIndexes([{ key: { "risk.product": 1, vf: 1 } }, { key: { rf: 1 } }]); }));
const until = Date.now() + seconds * 1000, mode = process.env.MODE; let runs = 0; const slow = [], spent = [0, 0];
async function ask(db, i, coll, pipeline, find) {
  const go = async (session) => pipeline ? db.collection(coll).aggregate(pipeline, { session, maxTimeMS: +(process.env.LIMIT ?? 20000) }).toArray() : db.collection(coll).find(find.filter, { sort: find.sort, limit: find.limit, skip: find.skip, projection: find.projection, session }).toArray();
  if (mode === "snapshot") return cs[i].withSession({ snapshot: true }, go);
  if (mode === "txn") return cs[i].withSession(async (s) => { s.startTransaction(); try { return await go(s); } finally { await s.abortTransaction(); } });
  return go();
}
async function worker(w) {
  for (let n = 0; Date.now() < until; n++) {
    const s = seed * 1e6 + w * 1e5 + n, r = random(s), kind = r.of(kinds); if (process.env.ONLY && +process.env.ONLY !== s) continue; runs++;
    if (kind === "update") {
      const c = `${scratch}_${w}`; if (n % 25 === 0 || process.env.ONLY) await Promise.all(dbs.map(async (d) => { await d.collection(c).drop().catch(() => {}); await d.collection("versions").aggregate([{ $sort: { _id: 1 } }, { $skip: w * 20 }, { $limit: 120 }, { $out: c }]).toArray(); await d.collection(c).createIndexes([{ key: { "risk.covers.code": 1 } }, { key: { rt: 1, vf: 1 } }, { key: { "risk.objects.value": 1 } }, { key: { annual: 1 }, partialFilterExpression: { status: "active" } }]); }));
      const u = update(r); if (!u.multi) u.q = { _id: { $in: [`P000${r.int(10, 40)}#1`] } };
      const [a, b] = await Promise.all(dbs.map((d) => attempt(async () => { const x = await d.command({ update: c, updates: [u] }); return { n: x.n, m: x.nModified, e: x.writeErrors?.map(({ code, errmsg }) => ({ code, errmsg })) }; })));
      if (a.ok?.e) a.err = { code: a.ok.e[0].code, msg: a.ok.e[0].errmsg }; if (b.ok?.e) b.err = { code: b.ok.e[0].code, msg: b.ok.e[0].errmsg };
      t.add("update", a.err ? { err: a.err } : a, b.err ? { err: b.err } : b, { s, u });
      const [A, B] = await Promise.all(dbs.map((d) => d.collection(c).find().sort({ _id: 1 }).toArray())); let bad = false;
      for (let i = 0; i < Math.max(A.length, B.length) && !bad; i++) if (t.add("after update" + (a.err ? " that failed" : ""), A[i], B[i], { s, u })) bad = true;
      if (bad) await Promise.all(dbs.map((d) => d.collection("versions").aggregate([{ $sort: { _id: 1 } }, { $skip: w * 20 }, { $limit: 120 }, { $out: c }]).toArray()));
    } else if (kind === "merge") {
      const c = `${scratch}_m${w}`, [coll, p] = kindsOf.window(r), whole = [...p, { $set: { k: { $toString: { $ifNull: [{ $convert: { input: "$_id", to: "string", onError: { $toString: { $ifNull: ["$_id.y", 0] } } } }, "none"] } } } }, { $group: { _id: "$k", d: { $first: "$$ROOT" } } }, { $sort: { _id: 1 } }, { $merge: { into: c, ...((w) => ({ whenMatched: w, ...(Array.isArray(w) ? { let: { v: r.int(1, 9), new: "$$ROOT" } } : {}) }))(r.of(["replace", "merge", "keepExisting", [{ $set: { v: "$$v", d: "$$new.d", old: "$d.x", same: { $eq: ["$d.x", "$$new.d.x"] } } }]])), whenNotMatched: "insert" } }];
      const [a, b] = await Promise.all(dbs.map((d) => attempt(() => d.collection(coll).aggregate(whole).toArray()))); if (t.add("merge", a, b, { s, whole })) await Promise.all(dbs.map((d) => d.collection(c).drop())); if (a.err || b.err) continue;
      const [A, B] = await Promise.all(dbs.map((d) => d.collection(c).find().sort({ _id: 1 }).toArray())); if (t.add("after merge", A, B, { s, whole })) await Promise.all(dbs.map((d) => d.collection(c).drop()));
    } else {
      const [coll, p, f] = kindsOf[kind](r), times = []; let a, b;
      const one = async (i) => { const from = performance.now(), x = await attempt(() => ask(dbs[i], i, coll, p, f)); times[i] = performance.now() - from; return x; };
      if (process.env.SLOW) { a = await one(0); b = await one(1); const again = times[1] > 20 && times[1] > 1.5 * times[0]; if (again) { const was = [...times]; await one(0); await one(1); times[0] = Math.max(times[0], was[0]); times[1] = Math.min(times[1], was[1]); } spent[0] += times[0]; spent[1] += times[1]; slow.push({ s, kind, by: times[1] / times[0], ms: times.map(Math.round), q: text(p ?? f) }); }      // one at a time
      else [a, b] = await Promise.all([one(0), one(1)]); const d = t.add(kind, a, b, { s, coll, p, f });
      if (process.env.ONLY) console.log(text(p ?? f), "\n", d, "\n", text(a).slice(0, 3000), "\n", text(b).slice(0, 3000));
      // the same without help of any index must be the same on each
      if (f && a.ok && !d && r.is(0.3)) { const [x] = [await dbs[1].collection(coll).find(f.filter, { sort: f.sort, limit: f.limit, skip: f.skip, projection: f.projection, hint: { $natural: 1 } }).toArray()]; t.add("kalkidb: index against scan", { ok: x }, b, { s, f }); }
    }
    if (process.env.ONLY) break;
  }
}
await Promise.all(process.env.ONLY ? [worker(Math.floor((+process.env.ONLY - seed * 1e6) / 1e5))] : Array.from({ length: +(process.env.WORKERS ?? 6) }, (_, w) => worker(w)));
for (const d of dbs) for (const { name } of await d.listCollections({}, { nameOnly: true }).toArray()) if (name.startsWith(scratch + "_")) await d.collection(name).drop();
console.log(`seed ${seed}: ${runs} rounds`);
if (process.env.SLOW) { console.log("all together, ms: mongodb", Math.round(spent[0]), "kalkidb", Math.round(spent[1])); for (const x of slow.filter((x) => x.ms[1] > 20 && x.by > 1.5).sort((x, y) => y.by - x.by).slice(0, 12)) console.log(`slower ${x.by.toFixed(1)} times: ${x.ms} ms ${x.kind} ${x.s} ${x.q.slice(0, 1200)}`); } const bad = t.print(["words", "last digit"]);
await Promise.all(cs.map((c) => c.close())); process.exit(bad ? 1 : 0);
