// Runs the store on both databases with the same requests, one at a time, and compares every answer and the data afterwards.
//   node workload.js [seed] [requests]
import { setup } from "./app/setup.js";
import { Store } from "./app/store.js";
import { reports } from "./app/reports.js";
import { attempt, compare, connect, dec, harmless, load, makeData, oid, plainClock, random, show, vocab } from "./common.js";

const seed = Number(process.argv[2] ?? 1), requests = Number(process.argv[3] ?? 3000), names = ["mongodb", "kalkidb"], dbName = "store_work" + seed;
const sides = [], took = {}, found = new Map(), small = {}; let compared = 0;
const data = makeData(random(seed));
for (const n of names) {
  const client = await connect(n), raw = await connect(n, true);
  await setup(client.db(dbName)); await load(client.db(dbName), data);
  sides.push({ n, client, raw: raw.db(dbName), store: new Store(client, dbName, plainClock()) });
}
async function both(label, detail, f) {
  const got = [];
  for (const s of sides) { const t = performance.now(); got.push(await attempt(() => f(s.store, s))); ((took[label] ??= { mongodb: [], kalkidb: [] })[s.n]).push(performance.now() - t); }
  compared++;
  const d = compare(got[0], got[1]);
  const h = d && harmless(got[0], got[1]); if (h) small[h] = (small[h] ?? 0) + 1;
  else if (d) { const k = label + " " + (d.path ?? "").replace(/\d+/g, "N"); const e = found.get(k) ?? { label, times: 0, first: { detail, ...d } }; e.times++; found.set(k, e); }
  return got[0];
}
const r = random(seed + 1), P = data.products, orders = data.orders.map((o) => o._id), carts = new Set();
const variant = () => { const p = r.pick(r.chance(0.5) ? P.slice(0, 40) : P); return r.pick(p.variants).code; };
const customer = () => oid(2, r.int(1, 60));
const allReports = async () => { for (const [k, [c, pipe]] of Object.entries(reports(new Date(Date.UTC(2026, 1, 3)), new Date(Date.UTC(2026, 10, 1))))) await both("report " + k, k, (_, s) => s.raw.collection(c).aggregate(pipe).toArray()); };
const actions = [
  [10, async () => { const q = { category: r.pick([undefined, "electronics", "clothing", "electronics/audio", "books", "Électro"]), sort: r.pick(["price", "dear", "rating", "name"]), page: r.int(0, 3), inStock: r.chance(0.3) };
    if (r.chance(0.4)) q.min = r.int(0, 100); if (r.chance(0.4)) q.max = r.int(50, 900); if (r.chance(0.2)) q.tags = r.some(vocab.tags, 2);
    if (r.chance(0.5)) q.attrs = r.pick([{ color: "red" }, { color: ["blue", "Black"] }, { ram: 16 }, { ram: 8, color: "white" }, { size: 42 }, { size: null }, { weight: 0.35 }]);
    await both("browse", q, (s) => s.browse(q)); }],
  [5, () => { const w = r.pick(["running shoes", '"solid classic"', "wireless -steel", "cafe", "CAFÉ runners", "ship", "boxes blue"]); return both("search", w, (s) => s.search(w)); }],
  [6, () => { const p = r.pick(P); return both("productPage", p.sku, (s) => s.productPage(p.sku)); }],
  [1, () => { const c = r.pick(["electronics", "home", "books"]); return both("categoryTree", c, (s) => s.categoryTree(c)); }],
  [1, () => { const c = r.pick(vocab.cats), p = r.pick([5, -3, 12.5]); return both("reprice", [c, p], (s) => s.reprice(c, p)); }],
  [4, () => { const p = r.pick(P)._id, c = customer(), n = r.int(1, 5); return both("review", [p, c, n], (s) => s.review(p, c, n, "ok")); }],
  [22, () => { const c = customer(), v = r.chance(0.02) ? "nope" : variant(), q = r.int(1, 3); return both("addToCart", [c, v, q], (s) => s.addToCart(c, v, q)); }],
  [6, async () => { const c = customer(), cart = await sides[0].store.carts.findOne({ customer: c, state: "open" }), v = cart?.items?.length ? r.pick(cart.items).variant : "x", q = r.int(0, 4); return both("setQty", [c, v, q], (s) => s.setQty(c, v, q)); }],
  [6, () => { const c = customer(), k = r.pick([undefined, "save10", "DIWALI25", "old"]); return both("total", [c, k], (s) => s.total(c, k)); }],
  [12, async () => { const c = customer(), key = r.chance(0.1) ? "again" : "k" + r.int(1, 1e9), coupon = r.pick([undefined, undefined, "save10", "diwali25", "OLD"]);
    const o = await both("checkout", [c, key, coupon], (s) => s.checkout(c, { idempotencyKey: key, coupon, shipTo: { city: "Pune", zip: 411001 } })); if (o.ok) orders.push(o.ok._id); }],
  [14, () => { const o = r.chance(0.7) ? orders[orders.length - 1 - r.int(0, 60)] : r.pick(orders), to = r.pick(["paid", "packed", "shipped", "delivered", "cancelled", "refunded"]); return both("advance " + to, [o, to], (s) => s.advance(o, to)); }],
  [5, () => { const c = customer(), b = r.pick([null, new Date(Date.UTC(2026, 5, 1))]); return both("history", [c, b], (s) => s.history(c, b)); }],
  [2, () => { const p = r.pick(P), bad = r.pick([{ price: 5 }, { status: "gone" }, { tags: ["a", "a"] }, { "variants.0.stock": -1 }, { sku: P[0].sku }, { variants: [] }, { price: dec(-1) }]); return both("badEdit", [p.sku, bad], (s) => s.products.updateOne({ _id: p._id }, { $set: bad })); }],
  [1, () => both("window", 0, (s) => s.db.collection("shop_window").find({ category: "toys", available: { $gt: 50 } }).sort({ price: -1, _id: 1 }).limit(10).toArray())],
  [1, () => { const at = [73 + r.f() * 5, 18 + r.f() * 10]; return both("near", at, (s) => s.customers.aggregate([{ $geoNear: { near: { type: "Point", coordinates: at }, distanceField: "d", maxDistance: 60000, key: "addresses.location" } }, { $limit: 5 }, { $project: { d: { $round: ["$d", 3] }, name: 1 } }]).toArray()); }],
  [1, () => { const n = r.pick(["asha", "BJORN", "zoe"]); return both("customerByName", n, (s) => s.customers.find({ name: { $gte: n } }).sort({ name: 1, _id: 1 }).limit(15).toArray()); }],
];
const weights = actions.flatMap(([w], i) => Array(w).fill(i));
await allReports();
for (let i = 1; i <= requests; i++) { await actions[r.pick(weights)][1](); if (i % Math.ceil(requests / 6) === 0) await allReports(); }

for (const c of ["products", "customers", "carts", "orders", "stock_moves", "reviews", "coupons", "counters"]) {
  const [a, b] = await Promise.all(sides.map((s) => s.raw.collection(c).find().sort({ _id: 1 }).toArray()));
  compared += Math.max(a.length, b.length); let n = 0, first;
  if (a.length !== b.length) found.set("data " + c, { label: "data " + c, times: 1, first: { mongodb: a.length, kalkidb: b.length } });
  for (let i = 0; i < Math.min(a.length, b.length); i++) if (compare(a[i], b[i])) { n++; first ??= { id: a[i]._id, ...compare(a[i], b[i]) }; }
  if (n) found.set("documents " + c, { label: "documents " + c, times: n, first });
}
const mid = (l) => l.sort((a, b) => a - b)[l.length >> 1].toFixed(2);
console.log(`seed ${seed}: ${compared} answers and documents compared, ${found.size} kinds of difference, besides ${show(small)}`);
for (const e of found.values()) console.log("DIFF", e.label, "x" + e.times, show(e.first).slice(0, 900));
if (process.env.TIMES) console.table(Object.fromEntries(Object.entries(took).map(([k, v]) => [k, { n: v.mongodb.length, "mongodb ms": mid(v.mongodb), "kalkidb ms": mid(v.kalkidb) }])));
for (const s of sides) await s.client.close(); process.exit(found.size ? 1 : 0);
