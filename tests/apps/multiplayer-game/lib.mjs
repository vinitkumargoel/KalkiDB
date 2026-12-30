// What all programs share: connections, a random generator with a seed, and comparing.
import { MongoClient, BSON } from "mongodb";
export const { EJSON, Long, Int32, Double, Decimal128, Binary, ObjectId, Timestamp, MinKey, MaxKey } = BSON;
export const URIS = { mongodb: process.env.MONGODB || "mongodb://127.0.0.1:27501/?replicaSet=rs", kalkidb: process.env.KALKIDB_URI || "mongodb://127.0.0.1:27502/?replicaSet=rs" };
export const open = (which, options = {}) => MongoClient.connect(URIS[which] || which, { ignoreUndefined: true, serverSelectionTimeoutMS: 20000, ...options });

export class Rng {
  constructor(seed) { this.a = Math.imul(seed + 1, 0x9E3779B1) | 0; }
  next() { let t = this.a = this.a + 0x6D2B79F5 | 0; t = Math.imul(t ^ t >>> 15, 1 | t); t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t; return ((t ^ t >>> 14) >>> 0) / 4294967296; }
  int(n) { return Math.floor(this.next() * n); }
  range(a, b) { return a + this.int(b - a + 1); }
  pick(list) { return list[this.int(list.length)]; }
  chance(p) { return this.next() < p; }
  some(list, n) { const l = [...list], out = []; while (out.length < n && l.length) out.push(l.splice(this.int(l.length), 1)[0]); return out; }
}

export const show = (x) => { try { return EJSON.stringify(x, { relaxed: false }); } catch { return String(x); } };
export const failure = (e) => ({ failed: e.code === undefined ? e.name : Number(e.code), text: e.message, labels: [...(e.errorLabels || [])].filter((l) => /Transient|Unknown/.test(l)).sort(), ...(e.writeErrors ? { writeErrors: [].concat(e.writeErrors).map((w) => [Number(w.index), Number(w.code)]) } : {}), ...(e.errInfo ? { info: e.errInfo } : {}) });
const ordered = (x) => Array.isArray(x) ? x.map(ordered) : x && typeof x === "object" && Object.getPrototypeOf(x) === Object.prototype ? Object.fromEntries(Object.keys(x).sort().map((k) => [k, ordered(x[k])])) : x;
export const loose = (x) => show(ordered(x));

/** Compares everything two databases hold, to the byte, and the indexes. */
export async function sameState(a, b, report) {
  const names = (l) => l.map((c) => c.name).filter((n) => !n.startsWith("system.")).sort();
  const [ca, cb] = await Promise.all([a, b].map((d) => d.listCollections().toArray()));
  if (show(names(ca)) !== show(names(cb))) report("collections", names(ca), names(cb));
  let n = 0;
  for (const c of names(ca)) {
    const info = (l) => { const { options, type } = l.find((x) => x.name === c) || {}; return { options, type }; };
    if (loose(info(ca)) !== loose(info(cb))) report(`options of ${c}`, info(ca), info(cb));
    if (info(ca).type === "view") continue;
    const [x, y] = await Promise.all([a, b].map((d) => d.collection(c).find({}, { raw: true }).sort({ _id: 1 }).toArray()));
    if (x.length !== y.length) report(`number in ${c}`, x.length, y.length);
    for (let i = 0; i < Math.min(x.length, y.length); i++) { n++; if (!x[i].equals(y[i])) { const [p, q] = [x[i], y[i]].map((v) => BSON.deserialize(v, { promoteValues: false })); report(loose(p) === loose(q) ? `order of fields in ${c}` : `document in ${c}`, p, q); } }
    const [i, j] = await Promise.all([a, b].map(async (d) => (await d.collection(c).listIndexes().toArray()).sort((p, q) => p.name < q.name ? -1 : 1)));
    if (loose(i) !== loose(j)) report(`indexes of ${c}`, i, j);
  }
  return n;
}
export class Differences {
  constructor() { this.kinds = new Map(); this.count = 0; }
  add(kind, detail, a, b) { this.count++; const k = this.kinds.get(kind) || []; if (k.length < 3) k.push({ detail, a, b }); this.kinds.set(kind, k); this.kinds.get(kind).n = (k.n || 0) + 1; }
  print(width = 700) { for (const [k, l] of this.kinds) { console.log(`\n## ${k}  (${l.n} times)`); for (const { detail, a, b } of l) { const [x, y] = [a, b].map((v) => typeof v === "string" ? v : show(v)); let i = 0; while (i < x.length && x[i] === y[i]) i++; i = Math.max(0, i - 120); console.log(`  ${typeof detail === "string" ? detail : show(detail).slice(0, 1500)}\n    MongoDB … ${x.slice(i, i + width)}\n    KalkiDB … ${y.slice(i, i + width)}`); } } }
}
