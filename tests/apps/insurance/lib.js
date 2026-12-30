// Connections, a seeded random source, and the comparison of answers.
import { MongoClient, BSON } from "mongodb";
import { pathToFileURL } from "node:url";
export const { Decimal128, Long, Double, Int32, MinKey, MaxKey, EJSON } = BSON;
export const URIS = {
  mongodb: process.env.MONGODB ?? "mongodb://127.0.0.1:27517/?replicaSet=rs",
  kalkidb: process.env.KALKIDB ?? "mongodb://127.0.0.1:27518/?replicaSet=rs",
};
if (URIS.kalkidb === "control") URIS.kalkidb = URIS.mongodb;     // MongoDB against itself
export const dec = (x) => Decimal128.fromString(String(x));
export const day = (s) => new Date(s.length === 10 ? s + "T00:00:00Z" : s);
export const addDays = (d, n) => new Date(+d + n * 864e5);
export const FAR = day("9999-12-31");
export async function connect(which, options = {}) { const c = new MongoClient(URIS[which], { promoteValues: true, ...options }); await c.connect(); c.which = which; return c; }

export function random(seed) {           // mulberry32
  let a = seed >>> 0;
  const r = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  r.int = (lo, hi) => lo + Math.floor(r() * (hi - lo + 1));
  r.of = (l) => l[Math.floor(r() * l.length)];
  r.is = (p) => r() < p;
  r.some = (l, n) => { l = [...l]; const o = []; while (o.length < n && l.length) o.push(l.splice(Math.floor(r() * l.length), 1)[0]); return o; };
  return r;
}

export async function attempt(f) {
  try { return { ok: await f() }; } catch (e) {
    if (!(e.name ?? "").startsWith("Mongo") && !e.business) throw e;
    if (e.business) return { refused: e.message };
    return { err: { code: e.code, codeName: e.codeName, msg: e.errmsg ?? e.message, labels: e.errorLabels, info: e.errInfo ?? e.errorResponse?.errInfo, writeErrors: e.writeErrors?.map?.((w) => ({ index: w.index, code: w.code, msg: w.errmsg })) } };
  }
}
export const text = (v) => EJSON.stringify(v === undefined ? null : v, { relaxed: false });
// "" when equal; else in what way two answers differ, from harmless to serious
export function differs(a, b) {
  const x = text(a), y = text(b);
  if (x === y) return "";
  const A = JSON.parse(x), B = JSON.parse(y);
  if (A?.err && B?.err) return A.err.code === B.err.code ? (JSON.stringify([A.err.labels, A.err.info, A.err.writeErrors?.map((w) => w.code)]) === JSON.stringify([B.err.labels, B.err.info, B.err.writeErrors?.map((w) => w.code)]) ? "words" : "ERROR DETAILS") : "ERROR CODE";
  if (A?.err || B?.err) return "ERROR";
  const keys = (v) => Array.isArray(v) ? v.map(keys) : v && typeof v === "object" ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, keys(v[k])])) : v;
  const ka = JSON.stringify(keys(A)), kb = JSON.stringify(keys(B));
  if (ka === kb) return "field order";
  const near = (v) => JSON.stringify(v, (k, w) => w && typeof w === "object" && typeof w.$numberDouble === "string" && isFinite(w.$numberDouble) ? { $numberDouble: Number(w.$numberDouble).toPrecision(11) } : w && typeof w === "object" && typeof w.$numberDecimal === "string" && w.$numberDecimal.replace(/\D/g, "").length > 30 ? { $numberDecimal: Number(w.$numberDecimal).toPrecision(14) } : w);
  if (near(keys(A)) === near(keys(B))) return "last digit";
  const loose = (v) => Array.isArray(v) ? v.map(loose).sort((p, q) => { p = JSON.stringify(p) ?? ""; q = JSON.stringify(q) ?? ""; return p < q ? -1 : p > q ? 1 : 0; }) : v && typeof v === "object" ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, loose(v[k])])) : v;
  if (near(loose(A)) === near(loose(B))) return "order";
  const numbers = (v) => JSON.stringify(v, (k, w) => { if (w && typeof w === "object") { const n = w.$numberDouble ?? w.$numberDecimal ?? w.$numberInt ?? w.$numberLong; if (typeof n === "string") return Number(n).toPrecision(11); } return w; });
  if (numbers(loose(A)) === numbers(loose(B))) return "NUMBER TYPE";
  return "ANSWER";
}
export function where(a, b, path = "") {
  if (JSON.stringify(a) === JSON.stringify(b)) return null;
  if (a && b && typeof a === "object" && typeof b === "object") for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) { const w = where(a[k], b[k], path + "." + k); if (w) return w; }
  return `${path}: mongodb=${JSON.stringify(a)?.slice(0, 300)} kalkidb=${JSON.stringify(b)?.slice(0, 300)}`;
}
export class Tally {
  constructor() { this.same = 0; this.kinds = new Map(); }
  add(label, a, b, show) {
    const d = differs(a, b); if (!d) { this.same++; return ""; }
    const key = d + " | " + label, k = this.kinds.get(key) ?? { n: 0 };
    if (!k.n++) { k.first = where(JSON.parse(text(a)), JSON.parse(text(b))); k.show = show ? text(show) : ""; }
    this.kinds.set(key, k); return d;
  }
  print(quiet = []) {
    let bad = 0, n = 0;
    for (const [k, v] of [...this.kinds].sort()) { n += v.n; if (quiet.includes(k.split(" | ")[0])) continue; bad++; console.log(`-- ${k}  x${v.n}\n   ${v.first}${v.show ? "\n   " + v.show.slice(0, Number(process.env.WIDTH ?? 1500)) : ""}`); }
    console.log(`== ${this.same} the same, ${n} differ (${[...this.kinds].reduce((o, [k, v]) => { const c = k.split(" | ")[0]; o[c] = (o[c] ?? 0) + v.n; return o; }, {}) && JSON.stringify([...this.kinds].reduce((o, [k, v]) => { const c = k.split(" | ")[0]; o[c] = (o[c] ?? 0) + v.n; return o; }, {}))})`);
    return bad;
  }
}

if (process.argv[2] === "wait" && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const port = process.argv[3], from = Date.now();
  for (;;) {
    try {
      const c = await MongoClient.connect(`mongodb://127.0.0.1:${port}/?directConnection=true`, { serverSelectionTimeoutMS: 500 });
      await c.db("admin").command({ replSetInitiate: { _id: "rs", members: [{ _id: 0, host: `127.0.0.1:${port}` }] } }).catch(() => {});
      while (!(await c.db("admin").command({ hello: 1 })).isWritablePrimary) await new Promise((r) => setTimeout(r, 50));
      console.log(port, "ready after", Date.now() - from, "ms"); process.exit();
    } catch (e) { if (Date.now() - from > 60000) { console.error(e.message); process.exit(1); } await new Promise((r) => setTimeout(r, 100)); }
  }
}
