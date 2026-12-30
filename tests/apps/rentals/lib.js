// The two servers, seeded random numbers, and the comparison of two answers.
import { MongoClient, BSON } from "mongodb";
const { EJSON, Decimal128, Double } = BSON;
export const URIS = {
  mongodb: process.env.MONGODB || "mongodb://127.0.0.1:27501/?directConnection=true",
  kalkidb: process.env.KALKIDB || "mongodb://127.0.0.1:27502/?directConnection=true",
};
export async function connect(dbname, only) {
  const out = {};
  for (const [name, uri] of Object.entries(URIS)) {
    if (only && only !== name) continue;
    const client = await MongoClient.connect(uri, { maxPoolSize: 60, serverSelectionTimeoutMS: 8000 });
    try { await client.db("admin").command({ replSetInitiate: { _id: "rs0", members: [{ _id: 0, host: new URL(uri).host }] } }); } catch { /* it is one already */ }
    while (!(await client.db("admin").command({ hello: 1 })).isWritablePrimary) await new Promise((r) => setTimeout(r, 100));
    out[name] = { name, client, db: client.db(dbname) };
  }
  return out;
}
export function rng(seed) {
  let a = seed >>> 0;
  const f = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  f.int = (n) => Math.floor(f() * n);
  f.between = (lo, hi) => lo + f.int(hi - lo + 1);
  f.pick = (l) => l[f.int(l.length)];
  f.some = (l, n) => { const c = [...l], o = []; while (o.length < n && c.length) o.push(c.splice(f.int(c.length), 1)[0]); return o; };
  f.chance = (p) => f() < p;
  return f;
}
export const dec = (x) => Decimal128.fromString(String(x));
export const DAY = 86400e3;
export const day = (s) => new Date(s + "T00:00:00Z");
export const plus = (d, n) => new Date(+d + n * DAY);
export const canon = (v) => EJSON.stringify(v, { relaxed: false });
// what both leave open: the last digits of sums of doubles, and with `loose` the order of documents and of sets
const digits = (x) => Number.isFinite(x) && !Number.isInteger(x) ? +x.toPrecision(11) : x;
export function soften(v, loose) {
  if (typeof v === "number") return digits(v);
  if (v instanceof Double) return { $d: String(digits(v.valueOf())) };
  if (v instanceof Decimal128) { const s = v.toString(), m = /^-?[\d.]+$/.test(s) && s.replace(/[-.]/g, "").length > 28; return m ? { $dec: (+s).toPrecision(14) } : v; }
  if (Array.isArray(v)) { const l = v.map((x) => soften(x, loose)); return loose ? l.sort((a, b) => (canon(a) < canon(b) ? -1 : 1)) : l; }
  if (v && v.constructor === Object) return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, soften(x, loose)]));
  return v;
}
const byName = (v) => Array.isArray(v) ? v.map(byName) : v && v.constructor === Object ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, byName(v[k])])) : v;
export async function attempt(f) {
  const t = performance.now();
  try { return { v: await f(), ms: performance.now() - t }; }
  catch (e) { return { failed: true, v: { error: e.code ?? e.name, message: String(e.message).slice(0, 400), labels: [...(e.errorLabels ?? [])].sort() }, ms: performance.now() - t }; }
}
export function differ(a, b) {
  if (a.failed && b.failed) return a.v.error !== b.v.error ? "error code" : canon(a.v.labels) !== canon(b.v.labels) ? "error labels" : a.v.message !== b.v.message ? "error text" : "same";
  if (a.failed) return "only mongodb fails";
  if (b.failed) return "only kalkidb fails";
  const [x, y] = [soften(a.v), soften(b.v)];
  if (canon(x) === canon(y)) return "same";
  const [p, q] = [soften(a.v, true), soften(b.v, true)];
  if (canon(p) === canon(q)) return "order";
  if (canon(soften(byName(a.v), true)) === canon(soften(byName(b.v), true))) return "order of fields";
  return "values";
}
export class Tally {
  constructor(title) { this.title = title; this.n = 0; this.kinds = new Map(); this.t0 = Date.now(); this.ms = [0, 0]; this.errors = new Map(); this.empty = 0; }
  add(kind, step, a, b, show) {
    this.n++; this.ms[0] += a.ms; this.ms[1] += b.ms;
    if (a.failed) { const e = `${step}: ${a.v.error}`; this.errors.set(e, [(this.errors.get(e)?.[0] ?? 0) + 1, a.v.message]); } else if (a.v === null || a.v?.length === 0) this.empty++;
    if (kind === "same") return;
    const k = `${kind} | ${step}`, l = this.kinds.get(k) ?? []; l.push(show); this.kinds.set(k, l);
  }
  print(max = 1, width = 900) {
    for (const [k, l] of [...this.kinds].sort()) { console.log(`\n## ${k}: ${l.length}`); for (const s of l.slice(0, max)) console.log(String(s).slice(0, width)); }
    console.log(`\n${this.title}: ${this.n} answers compared in ${((Date.now() - this.t0) / 1000).toFixed(0)} s, ${[...this.kinds.values()].reduce((x, l) => x + l.length, 0)} differ. MongoDB took ${this.ms[0].toFixed(0)} ms, KalkiDB ${this.ms[1].toFixed(0)} ms. ${this.empty} were empty`);
    if (process.env.ERRORS) for (const [e, [n, m]] of this.errors) console.log(`  fails on MongoDB: ${e} x${n} ${m.slice(0, 160)}`);
  }
}
// the first place where two answers differ
export function where(a, b, at = "") {
  a = soften(a); b = soften(b);
  if (canon(a) === canon(b)) return "";
  if (a && b && typeof a === "object" && typeof b === "object" && a.constructor === b.constructor && (Array.isArray(a) || a.constructor === Object)) {
    if (Array.isArray(a) && a.length !== b.length) at += `(${a.length} or ${b.length} long)`;
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) if (canon(a[k] ?? null) !== canon(b[k] ?? null) || k in a !== k in b) return where(a[k], b[k], `${at}.${k}`);
    return `${at}: other order of fields ${Object.keys(a)} | ${Object.keys(b)}`;
  }
  return `${at}: mongodb ${canon(a)?.slice(0, 300)} | kalkidb ${canon(b)?.slice(0, 300)}`;
}
