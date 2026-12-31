// Shared by all parts: seeded random numbers, the two servers, and the comparison of two answers.
import { MongoClient, BSON } from "mongodb";
const { EJSON, ObjectId } = BSON;

export const URIS = {
  mongodb: process.env.MONGODB || "mongodb://127.0.0.1:27301/?directConnection=true",
  kalkidb: process.env.KALKIDB || "mongodb://127.0.0.1:27302/?directConnection=true",
};
export const DB = process.env.DBNAME || "social_feed";
export async function connect() {
  const out = {};
  for (const [name, uri] of Object.entries(URIS)) {
    const client = await MongoClient.connect(uri, { maxPoolSize: 40, promoteValues: true });
    out[name] = { name, client, db: client.db(DB) };
  }
  return out;
}
export function rng(seed) {
  let a = seed >>> 0;
  const f = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  f.int = (n) => Math.floor(f() * n);
  f.pick = (l) => l[f.int(l.length)];
  f.some = (l, n) => { const c = [...l], o = []; while (o.length < n && c.length) o.push(c.splice(f.int(c.length), 1)[0]); return o; };
  f.zipf = (n) => Math.min(n - 1, Math.floor(n ** f()) - 1);
  return f;
}
export const oid = (kind, n) => new ObjectId(kind.toString(16).padStart(8, "0") + n.toString(16).padStart(16, "0"));
export const canon = (v) => EJSON.stringify(v, { relaxed: false });
const sortDeep = (v) => Array.isArray(v) ? v.map(sortDeep) : v && typeof v === "object" ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, x]) => [k, sortDeep(x)])) : v;
export const loose = (v) => Array.isArray(v) ? v.map(canon).sort().join("\n") : canon(v);
export const fieldless = (v) => canon(sortDeep(JSON.parse(canon(v))));
export async function attempt(f) {
  const t = performance.now();
  try { const v = await f(); return { v, ms: performance.now() - t }; }
  catch (e) { return { v: { error: e.code ?? e.name, message: String(e.message).slice(0, 300) }, failed: true, ms: performance.now() - t }; }
}
// "same", or how two answers differ
export function differ(a, b) {
  if (a.failed || b.failed) {
    if (a.failed && b.failed) return a.v.error === b.v.error ? (a.v.message === b.v.message ? "same" : "error text") : "error code";
    return a.failed ? "only mongodb fails" : "only kalkidb fails";
  }
  if (canon(a.v) === canon(b.v)) return "same";
  if (loose(a.v) === loose(b.v)) return "order of documents";
  if (fieldless(a.v) === fieldless(b.v)) return "order of fields";
  return "values";
}
