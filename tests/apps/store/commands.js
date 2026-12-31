// Random searches, reports and edits of the kind a shop's staff build with filters.
import { Double, Long } from "mongodb";
import { dec, oid, vocab } from "./common.js";
export function commands(r, data, SIZE) {
const num = () => r.pick([r.int(0, 20), r.int(0, 1000), new Double(r.int(0, 50)), r.int(0, 99999) / 100, dec((r.int(0, 99999) / 100).toFixed(2)), new Long(r.int(0, 100))]);
const day = () => new Date(Date.UTC(2026, 0, 1) + r.int(0, 270) * 864e5);
const odd = () => r.pick([null, "", [], {}, true, "red", 16, 42.5, ["red", "blue"], new Double(NaN)]);
const range = (v) => { const a = v(), o = r.pick(["$gt", "$gte", "$lt", "$lte"]); return r.chance(0.5) ? { [o]: a } : { $gte: a, $lt: v() }; };
const fields = {
  products: { price: num, category: () => r.pick(vocab.cats), status: () => r.pick(["active", "draft", "retired"]), tags: () => r.pick(vocab.tags), name: () => r.pick(vocab.words), sku: () => r.pick(data.products).sku,
    "spec.color": () => r.pick(vocab.colors), "spec.size": () => r.pick(vocab.sizes), "spec.ram": () => r.pick([4, 8, 16, "16GB"]), "spec.pages": num, "spec.weight": num, "spec.isbn": odd, "spec.ports.usb": () => r.int(0, 4), "spec.ports": odd,
    "attrs.v": () => r.pick([...vocab.colors, 16, 42]), "attrs.k": () => r.pick(["color", "ram", "size"]), "variants.stock": () => r.pick([0, 1, 5, 100]), "variants.0.stock": () => r.pick([0, 5]), "rating.avg": () => r.int(10, 50) / 10, "rating.count": num, rating: odd, cost: num, discontinued: day },
  orders: { status: () => r.pick(["placed", "paid", "delivered", "cancelled", "refunded"]), placedAt: day, customer: () => oid(2, r.int(1, 1200)), number: () => r.int(1, SIZE * 2), total: num, discount: () => r.pick([0, 10]), "items.sku": () => r.pick(data.products).sku, "items.qty": () => r.pick([1, 2, 10]), "items.price": num, "items.category": () => r.pick(vocab.cats),
    "shipTo.city": () => r.pick(["Pune", "zurich", "Zürich"]), "shipTo.zip": () => r.pick([411001, "411001", null]), note: odd, "history.status": () => r.pick(["shipped", "placed"]), "history.at": day, "history.0.at": day },
};
const names = { products: Object.keys(fields.products), orders: Object.keys(fields.orders) };
function test(c, f) {
  const v = fields[c][f], k = r.int(0, 15);
  if (k < 5) return v(); if (k < 8) return range(v); if (k === 8) return { $in: [v(), v(), odd()] }; if (k === 9) return { $nin: [v(), v()] }; if (k === 10) return { $ne: v() };
  if (k === 11) return { $exists: r.chance(0.5) }; if (k === 12) return { $not: range(v) }; if (k === 13) return { $type: r.pick(["int", "double", "decimal", "string", "number", "null", "array", "date"]) }; if (k === 14) return r.pick([null, { $eq: null }, { $ne: null }]);
  return r.pick([{ $regex: "^" + r.pick(["re", "S", "c", "n"]) }, { $regex: "s$", $options: "i" }, { $size: r.int(0, 3) }, { $all: [v()] }, { $mod: [4, 0] }]);
}
function filter(c, depth = 0) {
  const o = {}, n = r.pick([0, 1, 1, 2, 2, 3]);
  for (let i = 0; i < n; i++) o[r.pick(names[c])] = null;
  for (const f of Object.keys(o)) o[f] = test(c, f);
  if (depth < 2 && r.chance(0.2)) o[r.pick(["$or", "$and", "$nor"])] = [filter(c, depth + 1), filter(c, depth + 1)];
  if (r.chance(0.12)) { if (c === "products") { if (r.chance(0.5)) o.attrs = { $elemMatch: { k: "color", v: test(c, "attrs.v") } }; else o.variants = { $elemMatch: { stock: range(() => r.int(0, 20)), reserved: { $lt: 3 } } }; } else o.items = { $elemMatch: { qty: range(() => r.int(0, 10)), price: test(c, "items.price") } }; }
  if (r.chance(0.06)) o.$expr = c === "products" ? { $gt: [{ $sum: "$variants.stock" }, r.int(0, 100)] } : { $lt: ["$total", { $multiply: [r.int(1, 900), "$discount"] }] };
  return o;
}
const sortBy = (c) => { const s = {}; for (let i = r.int(1, 2); i; i--) s[r.pick(names[c].filter((n) => !/\.0\./.test(n)))] = r.pick([1, -1]); return s; };
const acc = (c, p) => { const f = "$" + r.pick(names[c].filter((n) => !/^(items|history|variants|attrs)/.test(n))), g = p ? "$items." + r.pick(["qty", "price"]) : f;
  return r.pick([{ $sum: 1 }, { $sum: g }, { $avg: g }, { $min: g }, { $max: g }, { $sum: p ? { $multiply: ["$items.qty", "$items.price"] } : { $cond: [{ $gt: [f, 10] }, 1, 0] } }, { $count: {} }]); };
function pipeline(c) {
  const p = []; if (r.chance(0.65)) p.push({ $match: filter(c) });
  const un = c === "orders" && r.chance(0.4); if (un) { p.push({ $unwind: "$items" }); if (r.chance(0.3)) p.push({ $match: { "items.qty": range(() => r.int(1, 10)) } }); }
  const key = un ? r.pick(["$items.category", "$items.qty", "$items.price", { s: "$status", q: "$items.qty" }]) : c === "orders"
    ? r.pick(["$status", "$customer", "$shipTo.city", "$shipTo.zip", "$note", null, "$discount", { m: { $month: "$placedAt" }, s: "$status" }, { $dateTrunc: { date: "$placedAt", unit: r.pick(["day", "week", "month"]), timezone: r.pick(["UTC", "Asia/Kolkata", "America/New_York"]) } }, { m: { $dateTrunc: { date: "$placedAt", unit: "month" } }, c: "$customer" }])
    : r.pick(["$category", "$status", "$spec.color", "$spec.size", "$spec.ram", "$rating.avg", "$cost", "$tags", { c: "$category", s: "$status" }, { $round: ["$price", -2] }, null]);
  p.push(r.chance(0.12) && c === "products" ? { $bucket: { groupBy: "$" + r.pick(["price", "rating.avg"]), boundaries: [0, 3, 20, 100, 500], default: "other", output: { a: acc(c, un), n: { $sum: 1 } } } } : { $group: { _id: key, a: acc(c, un), b: acc(c, un), n: { $sum: 1 } } });
  if (r.chance(0.15) && c === "orders" && !un) p.push({ $group: { _id: r.pick(["$_id.m", "$n"]), n: { $sum: 1 }, t: { $sum: "$n" } } });
  // lists sort by their smallest item, so groups by one can tie
  if (r.chance(0.3) && !["$tags", "$spec.color", "$note", "$cost", "$shipTo.zip"].includes(key)) p.push({ $sort: { n: -1, _id: 1 } }, { $limit: r.int(1, 20) });
  return p;
}
function edit(c) {
  const f = {}; f[r.pick(names[c])] = null; const k = Object.keys(f)[0]; f[k] = test(c, k);
  if (r.chance(0.6)) { for (const x of Object.keys(f)) delete f[x]; f._id = c === "products" ? oid(1, r.int(1, SIZE)) : oid(3, r.int(1, SIZE * 2)); }
  const u = c === "products" ? r.pick([{ $inc: { "variants.0.stock": r.int(1, 9) } }, { $set: { "spec.size": r.pick(vocab.sizes) } }, { $unset: { rating: "" } }, { $set: { "rating.avg": r.int(10, 50) / 10 } }, { $addToSet: { tags: r.pick(vocab.tags) } }, { $pull: { tags: r.pick(vocab.tags) } }, { $set: { tags: "sale" } }, { $mul: { price: dec("1.1") } }, { $set: { cost: odd() } },
    { $push: { "variants.$[v].log": { q: r.int(1, 9) } } }, { $set: { "attrs.$[a].v": r.pick(vocab.colors) } }, { $rename: { "spec.color": "spec.colour" } }, { $min: { "rating.avg": 2 } }, { $pull: { attrs: { k: "size", v: null } } }, [{ $set: { price: { $add: ["$price", 1] }, "spec.pages": { $ifNull: ["$spec.pages", "$price"] } } }], [{ $set: { variants: { $filter: { input: "$variants", cond: { $gte: ["$$this.stock", 1] } } } } }]])
    : r.pick([{ $set: { status: r.pick(["paid", "delivered"]) } }, { $inc: { total: r.pick([1, 0.5, dec("0.10")]) } }, { $push: { history: { $each: [{ status: "note", at: day() }], $slice: -3, $sort: { at: 1 } } } }, { $set: { "items.0.qty": r.int(1, 9) } }, { $inc: { "items.$[].qty": 1 } }, { $set: { placedAt: day() } }, { $unset: { note: 1 } }, { $pop: { items: -1 } }, { $pull: { items: { qty: { $gte: 10 } } } }, { $set: { "shipTo.zip": odd() } }, [{ $set: { total: { $sum: { $map: { input: "$items", in: { $multiply: ["$$this.qty", "$$this.price"] } } } } } }]]);
  const o = {}; const t = JSON.stringify(u);
  // emptying many lists breaks the unique index on variants.code part of the way, and how far that got depends on the plan
  if (t.includes("$filter") && f._id === undefined) return edit(c); if (t.includes("$[v]")) o.arrayFilters = [{ "v.stock": { $gte: 5 } }]; if (t.includes("$[a]")) o.arrayFilters = [{ "a.k": "color" }];
  return [f, u, o];
}
return { names, filter, sortBy, pipeline, edit };
}
