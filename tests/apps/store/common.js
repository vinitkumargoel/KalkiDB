import { MongoClient, ObjectId, Decimal128, Int32, Double, Long, BSON } from "mongodb";
export const urls = { mongodb: process.env.MONGODB ?? "mongodb://127.0.0.1:27117/?directConnection=true", kalkidb: process.env.KALKIDB ?? "mongodb://127.0.0.1:27118/?directConnection=true" };
export const dec = (x) => Decimal128.fromString(String(x));

// A small random generator with a seed (mulberry32), so that both databases get the same.
export function random(seed) {
  let a = seed >>> 0;
  const f = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  const r = { f, int: (lo, hi) => lo + Math.floor(f() * (hi - lo + 1)), pick: (l) => l[Math.floor(f() * l.length)], chance: (p) => f() < p,
    some: (l, n) => { const c = [...l], o = []; while (o.length < n && c.length) o.push(c.splice(Math.floor(f() * c.length), 1)[0]); return o; } };
  return r;
}
export const oid = (kind, n) => new ObjectId(kind.toString(16).padStart(8, "0") + n.toString(16).padStart(16, "0"));
export function plainClock(start = Date.UTC(2026, 9, 1)) {
  let t = start, n = 0;
  return { clock: () => new Date((t += 61_007)), newId: () => oid(0xf0, ++n) };
}
export async function connect(which, raw = false) {
  const c = new MongoClient(urls[which], { ...(raw && { promoteValues: false, promoteLongs: false }), maxPoolSize: 64, serverSelectionTimeoutMS: 5000 });
  return c.connect();
}
export const show = (v) => BSON.EJSON.stringify(v, { relaxed: false });
export const attempt = async (f) => {
  try { return { ok: await f() }; }
  catch (e) {
    return { error: { name: e.constructor.name, kind: e.kind, code: e.code, codeName: e.codeName, message: e.message?.replace(/ObjectId\('.*?'\)/g, "ID"), keyValue: e.keyValue, keyPattern: e.keyPattern, errInfo: e.errInfo, labels: e.errorLabels?.slice().sort() } };
  }
};

const cats = ["electronics/phones", "electronics/laptops", "electronics/audio", "clothing/shirts", "clothing/shoes", "home/kitchen", "home/garden", "books", "toys", "Électro"];
const words = "light quick solid classic mini running wireless cotton steel garden travel kids café naïve blue-green pro max the runner ships shipping boxes".split(" ");
export const vocab = { cats, words, tags: ["new", "sale", "eco", "gift", "bulky", "Sale", "import", "limited"], colors: ["red", "blue", "green", "Black", "white"], sizes: ["S", "M", "L", "XL", 38, 40, 42, 42.5] };

export function makeProduct(r, n) {
  const cat = r.pick(cats), top = cat.split("/")[0], spec = {}, attrs = [];
  const put = (k, v) => { spec[k] = v; attrs.push({ k, v }); };
  put("color", r.chance(0.2) ? r.some(vocab.colors, 2) : r.pick(vocab.colors));
  if (top === "electronics") { put("ram", r.pick([4, 8, 16, new Long(16), new Double(8), "16GB"])); put("weight", r.pick([dec("0.35"), 0.35, 1.2, 2])); if (r.chance(0.3)) put("ports", { usb: r.int(0, 4), hdmi: r.chance(0.5) }); }
  if (top === "clothing") put("size", r.pick(vocab.sizes));
  if (top === "books") { put("pages", r.int(80, 900)); put("isbn", r.chance(0.2) ? null : "978" + r.int(1e9, 2e9)); }
  if (r.chance(0.1)) put("size", null);
  const p = {
    _id: oid(1, n), sku: `${cat.slice(0, 3).normalize("NFD").replace(/[^a-z]/gi, "X").slice(0, 3).toUpperCase().padEnd(3, "X")}-${String(n).padStart(5, "0")}`,
    name: r.some(words, 3).join(" "), description: r.some(words, 8).join(" ") + (r.chance(0.08) ? " " + "long text ".repeat(r.int(300, 1500)) : ""),
    category: cat, price: dec(r.pick([(r.int(100, 99999) / 100).toFixed(2), r.int(1, 300) + ".50", r.int(1, 300), "19.990"])),
    status: r.pick(["active", "active", "active", "active", "draft", "retired"]), attrs, spec,
    variants: Array.from({ length: r.int(1, 4) }, (_, i) => ({ code: `V${n}-${i}`, stock: new Int32(r.pick([0, 1, 2, 5, 20, 100])), reserved: new Int32(0) })),
  };
  if (!r.chance(0.1)) p.tags = r.some(vocab.tags, r.int(0, 3));
  if (r.chance(0.5)) p.rating = { avg: r.int(10, 50) / 10, count: r.int(1, 90) };
  if (r.chance(0.3)) p.cost = r.pick([1, 2.5, new Long(3), dec("2.50"), null, "n/a"]);
  if (r.chance(0.05)) p.discontinued = r.pick([new Date(Date.UTC(2026, r.int(0, 11), 5)), null, false]);
  return p;
}
export function makeOrder(r, n, products, customers) {
  const at = new Date(Date.UTC(2026, 0, 1) + r.int(0, 270 * 86400) * 1000), items = r.some(products.length > 400 ? Array.from({ length: 8 }, () => r.pick(products)) : products, r.pick([1, 1, 2, 3, 5]))
    .map((p) => ({ sku: p.sku, variant: p.variants[0].code, category: p.category, qty: r.pick([1, 1, 2, 3, 10]), price: p.price }));
  const status = r.pick(["placed", "paid", "packed", "shipped", "delivered", "delivered", "delivered", "cancelled", "refunded"]);
  const cents = items.reduce((s, i) => s + Math.round(Number(i.price) * 100) * i.qty, 0);
  const o = { _id: oid(3, n), number: n, customer: oid(2, r.int(1, customers)), status, placedAt: at, discount: r.pick([0, 0, 10]), items,
    shipTo: { city: r.pick(["Pune", "Delhi", "Zürich", "zurich", "Oslo"]), zip: r.pick([411001, "411001", null]) },
    history: [{ status, at: new Date(+at + r.int(1, 200) * 3600e3) }, { status: "placed", at }], subtotal: dec((cents / 100).toFixed(2)), total: dec((cents / 100).toFixed(2)) };
  if (r.chance(0.1)) delete o.shipTo.zip;
  if (r.chance(0.1)) o.note = r.pick(["", "gift", "Gift", null, ["ring", "bell"]]);
  return o;
}
export function makeData(r, { products = 6000, customers = 1500, orders = 12000, reviews = 6000 } = {}) {
  const P = Array.from({ length: products }, (_, i) => makeProduct(r, i + 1));
  const catIds = new Map(), C = [];
  for (const c of cats) c.split("/").forEach((_, i, a) => { const path = a.slice(0, i + 1).join("/"); if (!catIds.has(path)) { catIds.set(path, C.length + 1); C.push({ _id: C.length + 1, path, parent: i ? catIds.get(a[0]) : null }); } });
  const U = Array.from({ length: customers }, (_, i) => ({ _id: oid(2, i + 1), name: r.pick(["Asha", "asha", "Björn", "bjorn", "Zoë", "Ravi", "李雷"]) + " " + r.int(1, 99), email: `u${i + 1}@Example.com`,
    ...(r.chance(0.6) && { phone: "+91" + (9e9 + i) }), addresses: Array.from({ length: r.int(0, 2) }, () => ({ city: r.pick(["Pune", "Delhi"]), location: { type: "Point", coordinates: [73 + r.f() * 5, 18 + r.f() * 10] } })) }));
  const O = Array.from({ length: orders }, (_, i) => makeOrder(r, i + 1, P, customers));
  const seen = new Set(), V = [];
  for (let i = 0; i < reviews; i++) { const p = r.int(1, products), c = r.int(1, customers); if (seen.has(p + "/" + c)) continue; seen.add(p + "/" + c); V.push({ _id: oid(4, i), product: oid(1, p), customer: oid(2, c), stars: r.int(1, 5), at: new Date(Date.UTC(2026, 3, r.int(1, 60))), text: r.some(words, 4).join(" ") }); }
  const K = [{ code: "SAVE10", percent: 10, limit: 40 }, { code: "Diwali25", percent: 25, limit: 5 }, { code: "OLD", percent: 50, limit: 9, until: new Date(Date.UTC(2026, 1, 1)) }]
    .map((c, i) => ({ _id: i + 1, used: 0, usedBy: [], from: new Date(Date.UTC(2026, 0, 1)), until: new Date(Date.UTC(2027, 0, 1)), ...c }));
  return { products: P, categories: C, customers: U, orders: O, reviews: V, coupons: K, counters: [{ _id: "order", next: orders }] };
}
export async function load(db, data) { for (const [c, docs] of Object.entries(data)) for (let i = 0; i < docs.length; i += 5000) await db.collection(c).insertMany(docs.slice(i, i + 5000), { ordered: false }); }
export function firstDiff(a, b, path = "") {
  if (typeof a !== "object" || typeof b !== "object" || !a || !b) return a === b ? null : { path, mongodb: a, kalkidb: b };
  const ka = Object.keys(a), kb = Object.keys(b);
  for (const k of new Set([...ka, ...kb])) { if (!(k in a) || !(k in b)) return { path: path + "." + k, mongodb: a[k], kalkidb: b[k] }; const d = firstDiff(a[k], b[k], path + "." + k); if (d) return d; }
  return ka.join() === kb.join() ? null : { path, order: [ka.join(), kb.join()] };
}
// MongoDB puts the fields that an upsert takes from its filter in random order: carts are compared without the order of their own fields.
const ordered = (v) => v && typeof v === "object" && v.customer && v.state && v.created ? Object.fromEntries(Object.entries(v).sort(([x], [y]) => (x < y ? -1 : 1))) : v;
export const compare = (a, b) => { a = a?.ok ? { ...a, ok: ordered(a.ok) } : ordered(a); b = b?.ok ? { ...b, ok: ordered(b.ok) } : ordered(b); const x = show(a), y = show(b); return x === y ? null : firstDiff(JSON.parse(x), JSON.parse(y)) ?? { text: [x.slice(0, 300), y.slice(0, 300)] }; };

// A difference only in the last digits of a sum or average, or in the wording of an error with the same code.
export function harmless(a, b) {
  if (a?.error && b?.error) return String(a.error.code) === String(b.error.code) && a.error.name === b.error.name ? "wording" : null;
  const same = (x, y) => {
    if (typeof x !== "object" || typeof y !== "object" || !x || !y) return x === y;
    for (const t of ["$numberDouble", "$numberDecimal"]) if (t in x && t in y) { const p = Number(x[t]), q = Number(y[t]); return Object.is(p, q) || Math.abs(p - q) <= 1e-12 * Math.max(Math.abs(p), Math.abs(q)); }
    const k = Object.keys(x); return k.join() === Object.keys(y).join() && k.every((i) => same(x[i], y[i]));
  };
  if (same(JSON.parse(show(a)), JSON.parse(show(b)))) return "rounding";
  // $group names a group after the first of several equal numbers (2.5, 2.50) that it meets, which depends on the plan
  const plain = (v) => JSON.stringify(JSON.parse(show(v)), (k, x) => { for (const t in x ?? {}) if (/^\$number/.test(t)) return Number(Number(x[t]).toPrecision(11)); return x; });
  const list = (v) => JSON.stringify((Array.isArray(v?.ok) ? v.ok : [v]).map((x) => plain(typeof x === "string" && /^[{"\[]/.test(x) ? JSON.parse(x) : x)).sort());
  return list(a) === list(b) ? "equal number of another type" : null;
}
