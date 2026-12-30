// Random searches, reports and edits, of the kind a shop's staff build with filters, on both databases. Data changes between them,
// so indexes and columns have to keep up.   node searches.js [seed] [seconds]
import { setup } from "./app/setup.js";
import { attempt, compare, connect, harmless, load, makeData, makeProduct, makeOrder, oid, random, show } from "./common.js";
import { commands } from "./commands.js";
const SIZE = Number(process.env.SIZE ?? 5000);
const seed = Number(process.argv[2] ?? 1), seconds = Number(process.argv[3] ?? 50), r = random(seed), dbName = "store_search" + seed;
const data = makeData(random(seed), { products: SIZE, orders: SIZE * 2, customers: 1200, reviews: 0 });
const A = await connect("mongodb", true), B = await connect("kalkidb", true), dbs = [A.db(dbName), B.db(dbName)];
for (const d of dbs) { await setup(d); await d.command({ collMod: "products", validationLevel: "off" }); await load(d, data); }

const { names, filter, sortBy, pipeline, edit } = commands(r, data, SIZE);
const kinds = new Map(), small = {}; let n = 0, writes = 0, next = 100000; const until = Date.now() + seconds * 1000;
const bag = (x) => x.ok ? { ok: x.ok.map(show).sort() } : x;
function note(kind, what, d, extra) { const k = kind + "|" + (d.path ?? "text").replace(/\d+/g, "N"); const e = kinds.get(k) ?? { kind, times: 0, what, d, extra }; e.times++; if (show(what).length < show(e.what).length) Object.assign(e, { what, d, extra }); kinds.set(k, e); }
async function run(kind, what, f, loose) {
  let [a, b] = await Promise.all(dbs.map((d) => attempt(() => f(d)))); n++;
  let d = compare(a, b); if (d && loose && a.ok && b.ok) d = compare(bag(a), bag(b));
  const h = d && (harmless(a, b) ?? (loose ? harmless(bag(a), bag(b)) : null)); if (h && !(process.env.ALL && h.startsWith("equal"))) { small[h] = (small[h] ?? 0) + 1; return; }
  if (d) { const again = a.error || b.error ? { a: a.error, b: b.error } : { a: a.ok?.length ?? a.ok, b: b.ok?.length ?? b.ok }; note(kind, what, d, again); }
}
const last = new Map(); // the document before the edit, to show what went wrong
async function stored(c, f, what) {
  const [a, b] = await Promise.all(dbs.map((d) => d.collection(c).find(f).sort({ _id: 1 }).toArray()));
  const i = a.findIndex((x, j) => !b[j] || compare(x, b[j])); if (i < 0 && a.length === b.length) return;
  const id = String(a[i]?._id); if (last.has(id)) return; last.set(id, 1);
  note("stored differently", what, compare(a[i], b[i]), { mongodb: a[i], kalkidb: b[i] });
}
while (Date.now() < until) {
  const c = r.pick(["products", "orders"]), k = r.f();
  if (k < 0.33) { const f = filter(c), s = { ...sortBy(c), _id: 1 }, o = { sort: s, limit: r.pick([1, 10, 50, 1000]), skip: r.pick([0, 0, 5, 100]) }; if (r.chance(0.15)) o.collation = r.pick([{ locale: "en", strength: 2 }, { locale: "de", strength: 1 }, { locale: "en", numericOrdering: true }]);
    if (r.chance(0.4)) o.projection = Object.fromEntries([...new Set([r.pick(names[c]), r.pick(names[c]).split(".")[0]].map((x) => x.split(".")[0]))].map((x) => [x, 1])); await run("find", { c, f, o }, (d) => d.collection(c).find(f, o).toArray()); }
  else if (k < 0.45) { const f = filter(c); await run("count", { c, f }, (d) => d.collection(c).countDocuments(f)); }
  else if (k < 0.52) { const f = filter(c), x = r.pick(names[c]); await run("distinct", { c, x, f }, (d) => d.collection(c).distinct(x, f), true); }
  else if (k < 0.8) { const p = pipeline(c); await run("aggregate", { c, p }, (d) => d.collection(c).aggregate(p).toArray(), true); }
  else if (k < 0.96) { const [f, u, o] = edit(c), many = f._id === undefined && r.chance(0.15), one = f._id !== undefined; if (one || many) { writes++; await run("edit", { c, f, u, o, many }, async (d) => { const x = await d.collection(c)[many ? "updateMany" : "updateOne"](f, u, o); return { m: x.matchedCount, n: x.modifiedCount }; });
    await stored(c, one ? { _id: f._id } : {}, { n, f, u, o, many }); } }
  else if (k < 0.98) { const doc = c === "products" ? makeProduct(r, ++next % 50000 + 40000) : makeOrder(r, ++next, data.products, 1200); await run("insert", { c }, (d) => d.collection(c).insertOne(doc)); }
  else { const id = c === "products" ? oid(1, r.int(1, SIZE)) : oid(3, r.int(1, SIZE * 2)); await run("delete", { c }, (d) => d.collection(c).deleteOne({ _id: id })); }
}
for (const c of ["products", "orders"]) { const [a, b] = await Promise.all(dbs.map((d) => d.collection(c).find().sort({ _id: 1 }).toArray())); let bad = a.length === b.length ? 0 : 1, first; for (let i = 0; i < Math.min(a.length, b.length); i++) if (show(a[i]) !== show(b[i])) { bad++; first ??= compare(a[i], b[i]); } if (bad) kinds.set("data " + c, { kind: "data " + c, times: bad, what: {}, d: first ?? {} });
  const v = await B.db(dbName).command({ validate: c, full: true }); if (!v.valid) kinds.set("validate" + c, { kind: "validate", times: 1, what: {}, d: v.errors }); }
const st = (await B.db("admin").command({ serverStatus: 1 })).kalkidb;
console.log(`seed ${seed}: ${n} commands compared, ${writes} edits, ${kinds.size} kinds of difference, besides ${show(small)}; column reads ${st?.columnReads}`);
for (const e of kinds.values()) console.log("DIFF", e.kind, "x" + e.times, show(e.what).slice(0, 900), "\n     ", show(e.d).slice(0, 500), show(e.extra ?? "").slice(0, 700));
for (const d of dbs) await d.dropDatabase(); process.exit(kinds.size ? 1 : 0);
