// Fraud rules are data: a tree of conditions, kept in the database and turned into filters, expressions and whole pipelines.
import { CATS, CITIES, DAY, HOUR, T0, dec, long } from "./util.js";

const NUM = ["cents", "tries", "risk", "score"], STR = ["cur", "channel", "merchant.cat", "merchant.country", "merchant.id", "acct", "device", "status", "meta.ua"];
const CMP = ["gt", "gte", "lt", "lte"];
const numval = (r, f) => f === "cents" ? r.pick([r.int(0, 30000), r.int(100, 900000), long(r.int(0, 30000)), dec(r.int(0, 3000000)), r.int(0, 60000) / 2]) : f === "tries" ? r.pick([r.int(-1, 7), r.int(0, 12) / 2, long(r.int(0, 6)), null])
  : f === "risk" ? r.pick([r.int(0, 100), r.int(0, 1000) / 10, NaN, "high", dec(r.int(0, 10000)), 0]) : r.pick([r.int(0, 100), 50.5]);
const strval = (r, f) => ({ cur: () => r.pick(["USD", "EUR", "GBP", "XXX", null]), channel: () => r.pick(["pos", "web", "app", "atm"]), "merchant.cat": () => r.pick([...CATS, null, "jewellery"]), "merchant.country": () => r.pick(CITIES)[1],
  "merchant.id": () => `m${r.int(0, 210)}`, acct: () => `a${r.int(0, 40)}`, device: () => r.pick([`d${r.int(0, 40)}`, `dr${r.int(0, 3)}`, null]), status: () => r.pick(["ok", "review", "blocked", null]), "meta.ua": () => r.pick(["ios", "android", "Ünïcode"]) })[f]();

export function leaf(r, span) {
  const day = (n) => new Date(T0 + r.int(0, n) * r.pick([DAY, HOUR]));
  return r.pick([
    () => { const f = r.pick(NUM); return { f, op: r.pick([...CMP, ...CMP, "eq", "ne"]), v: numval(r, f) }; },
    () => { const f = r.pick(NUM), a = r.int(0, 50) * (f === "cents" ? 500 : 1); return { f, op: "between", v: [a, a + r.int(0, 60) * (f === "cents" ? 300 : 1)] }; },
    () => { const f = r.pick(STR); return { f, op: r.pick(["eq", "eq", "ne", "gt", "lte"]), v: strval(r, f) }; },
    () => { const f = r.pick(STR); return { f, op: r.pick(["in", "in", "nin"]), v: Array.from({ length: r.int(0, 4) }, () => strval(r, f)) }; },
    () => { const a = day(span); return { f: "ts", op: "between", v: [a, new Date(+a + r.int(0, 5) * DAY + r.int(0, 23) * HOUR)] }; },
    () => ({ f: "ts", op: r.pick(CMP), v: day(span) }),
    () => ({ f: r.pick(["device", "tries", "meta", "meta.v", "score", "merchant.cat", "items.0", "items.sku"]), op: "exists", v: r.chance(0.5) }),
    () => ({ f: r.pick(["risk", "meta.v", "merchant", "flags", "tries"]), op: "type", v: r.pick(["number", "string", "null", "array", "int", "double", "decimal", "long", "object", "bool"]) }),
    () => ({ f: "flags", op: r.pick(["eq", "ne", "all", "size", "in", "nin"]), v: r.sample(["vpn", "proxy", "new_device", "night", "roaming"], r.int(1, 2)) }),
    () => ({ f: "items", op: "any", v: r.pick([{ qty: { $gte: r.int(1, 5) }, price: { $lt: r.int(1, 100) } }, { sku: `s${r.int(0, 50)}` }, { tags: "luxury", qty: r.int(1, 5) }, { tags: { $all: ["gift", "resale"] } }]) }),
    () => ({ f: r.pick(["items.price", "items.qty"]), op: r.pick(CMP), v: r.int(1, 100) }),
    () => ({ f: "items.tags", op: "eq", v: "gift" }),
    () => ({ f: r.pick(["merchant.cat", "ip", "_id", "meta.ua", "device"]), op: "regex", v: r.pick([["^g", ""], ["^j", "i"], ["^10\\.[0-3]\\.", ""], ["7$", ""], ["o", ""], ["ü|D1", "i"], ["^p00000[1-3]", ""]]) }),
    () => ({ f: r.pick(["cents", "tries"]), op: "mod", v: [r.int(2, 9), r.int(0, 3)] }),
    () => { const c = r.pick(CITIES); return { f: "loc", op: "near", v: [c[2], c[3], r.pick([5, 20, 60, 500, 3000])] }; },
    () => { const c = r.pick(CITIES), w = r.pick([0.1, 0.3, 2, 8]); return { f: "loc", op: "box", v: [Math.max(-180, c[2] - w), c[3] - w, Math.min(180, c[2] + w), c[3] + w] }; },
  ])();
}
export function rule(r, span, depth = 0) {
  if (depth < 3 && r.chance(depth ? 0.35 : 0.75)) {
    const k = r.pick(["all", "all", "any", "not"]);
    return k === "not" ? { not: rule(r, span, depth + 1) } : { [k]: Array.from({ length: r.int(1, 3) }, () => rule(r, span, depth + 1)) };
  }
  return leaf(r, span);
}

export function toFilter(n) {
  if (n.all) return { $and: n.all.map(toFilter) };
  if (n.any) return { $or: n.any.map(toFilter) };
  if (n.not) return { $nor: [toFilter(n.not)] };
  const { f, op, v } = n;
  switch (op) {
    case "eq": return { [f]: Array.isArray(v) ? { $eq: v } : v };
    case "between": return { [f]: { $gte: v[0], $lt: v[1] } };
    case "any": return { [f]: { $elemMatch: v } };
    case "regex": return { [f]: { $regex: v[0], $options: v[1] } };
    case "size": return { [f]: { $size: v.length } };
    case "near": return { [f]: { $geoWithin: { $centerSphere: [[v[0], v[1]], v[2] / 6378.1] } } };
    case "box": return { [f]: { $geoIntersects: { $geometry: { type: "Polygon", coordinates: [[[v[0], v[1]], [v[2], v[1]], [v[2], v[3]], [v[0], v[3]], [v[0], v[1]]]] } } } };
    default: return { [f]: { ["$" + op]: v } };
  }
}
/** The same tree as an expression, for scoring inside a pipeline. What only a filter can say becomes a comparison of the field. */
export function toExpr(n, at = "$") {
  if (n.all) return { $and: n.all.map((x) => toExpr(x, at)) };
  if (n.any) return { $or: n.any.map((x) => toExpr(x, at)) };
  if (n.not) return { $not: [toExpr(n.not, at)] };
  const { f, op, v } = n, F = at + f, lit = { $literal: v }, list = { $cond: [{ $isArray: F }, F, []] };
  switch (op) {
    case "between": return { $and: [{ $gte: [F, { $literal: v[0] }] }, { $lt: [F, { $literal: v[1] }] }] };
    case "in": return { $in: [F, lit] };
    case "nin": return { $not: [{ $in: [F, lit] }] };
    case "exists": return { [v ? "$ne" : "$eq"]: [{ $type: F }, "missing"] };
    case "type": return v === "number" ? { $isNumber: F } : { $eq: [{ $type: F }, v] };
    case "all": return { $setIsSubset: [lit, list] };
    case "size": return { $eq: [{ $size: list }, v.length] };
    case "any": return { $anyElementTrue: [{ $map: { input: list, as: "i", in: { $gte: ["$$i.qty", 3] } } }] };
    case "regex": return { $regexMatch: { input: { $convert: { input: F, to: "string", onError: "", onNull: "" } }, regex: v[0], options: v[1] } };
    case "mod": return { $eq: [{ $mod: [{ $cond: [{ $isNumber: F }, F, 1] }, v[0]] }, v[1]] };
    case "near": return { $lte: [km("$loc.coordinates", { $literal: [v[0], v[1]] }), v[2]] };
    case "box": return { $and: [{ $gte: [{ $first: "$loc.coordinates" }, v[0]] }, { $lte: [{ $last: "$loc.coordinates" }, v[3]] }] };
    default: return { ["$" + op]: [F, lit] };
  }
}
/** Kilometres between two [longitude, latitude], in the pipeline language. */
export function km(a, b) {
  const lon = (p) => ({ $degreesToRadians: { $arrayElemAt: [p, 0] } }), lat = (p) => ({ $degreesToRadians: { $arrayElemAt: [p, 1] } });
  return { $let: { vars: { la: lat(a), lb: lat(b), dl: { $subtract: [lon(a), lon(b)] } }, in: { $multiply: [6371, { $acos: { $max: [-1, { $min: [1, { $add: [{ $multiply: [{ $sin: "$$la" }, { $sin: "$$lb" }] },
    { $multiply: [{ $cos: "$$la" }, { $cos: "$$lb" }, { $cos: "$$dl" }] }] }] }] } }] } } };
}
