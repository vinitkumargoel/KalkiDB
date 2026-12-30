// Many shoppers at once on one database. Answers can't be compared, so the store's own sums are checked afterwards.
//   node race.js mongodb|kalkidb [shoppers] [seconds]      env CRASH="command that kills and restarts the server"
import { exec } from "node:child_process";
import { setup } from "./app/setup.js";
import { Store } from "./app/store.js";
import { connect, dec, load, makeData, oid, random, urls } from "./common.js";
import { Int32, ObjectId } from "mongodb";
const which = process.argv[2] ?? "kalkidb", shoppers = Number(process.argv[3] ?? 40), seconds = Number(process.argv[4] ?? 15), dbName = "store_race";
const client = await connect(which), db = client.db(dbName), data = makeData(random(5), { products: 300, customers: 200, orders: 0, reviews: 0 });
await setup(db); for (const k of ["orders", "reviews"]) delete data[k];
const hot = data.products.filter((p) => p.status === "active").slice(0, 12); hot.slice(3).forEach((p) => p.variants.forEach((v) => { v.stock = new Int32(5000); }));
await load(db, data);
const store = new Store(client, dbName, { clock: () => new Date(Date.UTC(2026, 10, 1) + Date.now() % 1e9), newId: () => new ObjectId() });
const events = [], stream = db.collection("orders").watch([{ $match: { operationType: { $in: ["insert", "update"] } } }], { fullDocument: "updateLookup", fullDocumentBeforeChange: "whenAvailable" });
stream.on("change", (e) => events.push(e)); stream.on("error", (e) => console.log("change stream error", e.message)); await new Promise((r) => setTimeout(r, 500));
const count = {}, errors = {}, slow = [], acked = new Map(); const until = Date.now() + seconds * 1000;
await Promise.all(Array.from({ length: shoppers }, async (_, i) => {
  const r = random(i + 1), me = () => oid(2, r.int(1, 200)), mine = [];
  while (Date.now() < until) {
    const c = me(), t = performance.now(), k = r.f(); let what;
    try {
      if (k < 0.45) { what = "add"; await store.addToCart(c, r.pick(r.pick(hot).variants).code, r.int(1, 3)); }
      else if (k < 0.7) { what = "checkout"; const key = "c" + i + "-" + Math.floor(t * 1000), go = () => store.checkout(c, { idempotencyKey: key, coupon: r.pick([undefined, "save10"]), shipTo: {} });
        const os = r.chance(0.2) ? (await Promise.allSettled([go(), go()])).filter((x) => x.status === "fulfilled").map((x) => x.value) : [await go()];
        for (const o of os) { mine.push(o._id); acked.set(String(o._id), "placed"); } if (os.length === 2 && String(os[0]._id) !== String(os[1]._id)) errors["SAME KEY, TWO ORDERS"] = 1; }
      else if (k < 0.95 && mine.length) { what = "advance"; const to = r.pick(["paid", "packed", "shipped", "delivered", "cancelled", "refunded"]), id = r.pick(mine); await store.advance(id, to); acked.set(String(id), to); }
      else { what = "browse"; await store.browse({ category: "electronics", inStock: true }); }
      count[what] = (count[what] ?? 0) + 1;
    } catch (e) { const n = `${what}: ${e.kind ?? e.codeName ?? e.code ?? e.name + " " + e.message.slice(0, 60)}`; errors[n] = (errors[n] ?? 0) + 1; if (/Network|Selection|closed/.test(n)) await new Promise((r) => setTimeout(r, 200)); }
    if (what === "checkout") slow.push(performance.now() - t);
  }
}).concat(process.env.CRASH ? [(async () => { while (Date.now() < until - 6000) { await new Promise((r) => setTimeout(r, 4000)); await new Promise((r) => exec(process.env.CRASH, r)); count.crashes = (count.crashes ?? 0) + 1; } })()] : []));
await new Promise((r) => setTimeout(r, 1500));
const bad = []; const check = (name, l) => { if (l.length) bad.push([name, l.length, JSON.stringify(l[0]).slice(0, 400)]); };
const agg = (c, p) => db.collection(c).aggregate(p).toArray();
// what is reserved and in stock follows from the moves
const start = new Map(data.products.flatMap((p) => p.variants.map((v) => [v.code, v.stock.valueOf()])));
const moves = new Map((await agg("stock_moves", [{ $group: { _id: "$variant", reserved: { $sum: { $switch: { branches: [{ case: { $eq: ["$kind", "reserve"] }, then: "$qty" }, { case: { $in: ["$kind", ["release", "ship"]] }, then: { $multiply: [-1, "$qty"] } }], default: 0 } } }, stock: { $sum: { $switch: { branches: [{ case: { $eq: ["$kind", "ship"] }, then: { $multiply: [-1, "$qty"] } }, { case: { $eq: ["$kind", "return"] }, then: "$qty" }], default: 0 } } } } }])).map((m) => [m._id, m]));
const variants = await agg("products", [{ $unwind: "$variants" }, { $replaceWith: "$variants" }]);
check("stock does not follow from the moves", variants.filter((v) => { const m = moves.get(v.code) ?? { reserved: 0, stock: 0 }; return v.reserved !== m.reserved || v.stock !== start.get(v.code) + m.stock; }));
check("oversold", variants.filter((v) => v.reserved > v.stock || v.reserved < 0));
const all = await agg("orders", [{ $sort: { number: 1 } }]);
check("order numbers with gaps or twice", all.filter((o, i) => o.number !== i + 1)); check("idempotency key used twice", await agg("orders", [{ $sortByCount: "$idempotencyKey" }, { $match: { count: { $gt: 1 } } }]));
check("acknowledged order lost", [...acked.keys()].filter((id) => !all.some((o) => String(o._id) === id)));
check("status is not the newest in the history", all.filter((o) => o.status !== o.history[0].status));
check("order without its moves", await agg("orders", [{ $lookup: { from: "stock_moves", localField: "_id", foreignField: "order", as: "m" } }, { $match: { $expr: { $ne: [{ $size: "$items" }, { $size: { $filter: { input: "$m", cond: { $eq: ["$$this.kind", "reserve"] } } } }] } } }]));
check("coupon over its limit or miscounted", (await agg("coupons", [])).filter((c) => c.used > c.limit || c.used !== c.usedBy.length)); check("two open carts", await agg("carts", [{ $match: { state: "open" } }, { $sortByCount: "$customer" }, { $match: { count: { $gt: 1 } } }]));
check("more carts ordered than orders", all.length === await db.collection("carts").countDocuments({ state: "ordered" }) ? [] : [all.length]);
if (!process.env.CRASH) { const ins = events.filter((e) => e.operationType === "insert").length, expect = all.reduce((s, o) => s + o.history.length - 1, 0); const ups = events.filter((e) => e.operationType === "update").length - ins; if (ins !== all.length || ups !== expect) bad.push(["change stream missed events", ins - all.length, ups - expect]);
  check("change stream without the document before", events.filter((e) => e.operationType === "update" && !e.fullDocumentBeforeChange)); }
for (const c of ["products", "orders", "carts", "stock_moves"]) { const v = await db.command({ validate: c, full: true }); if (!v.valid) bad.push(["validate " + c, 1, JSON.stringify(v.errors)]); }
slow.sort((a, b) => a - b);
console.log(which, JSON.stringify({ orders: all.length, count, errors, checkoutMs: { half: slow[slow.length >> 1]?.toFixed(1), "99%": slow[Math.floor(slow.length * 0.99)]?.toFixed(1) } })); for (const b of bad) console.log("BROKEN", ...b);
if (!bad.length) console.log("all sums right"); await stream.close().catch(() => {}); process.exit(bad.length ? 1 : 0);
