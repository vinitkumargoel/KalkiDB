import { MongoClient, ObjectId, BSON } from "mongodb";
export const PORTS = { mongodb: 27118, kalkidb: 27119 };
export const connect = (port, o = {}) => MongoClient.connect(`mongodb://127.0.0.1:${port}/?directConnection=true`, o);
/** Which program answers at each port, so that a report can't be about the wrong one. */
export async function who(client) { const s = await client.db("admin").command({ serverStatus: 1 }); return s.kalkidb ? "KalkiDB" : "MongoDB " + s.version; }
export const show = (v) => BSON.EJSON.stringify(v, { relaxed: false });
export function random(seed) { // mulberry32
  let a = seed >>> 0;
  const f = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  f.int = (n) => Math.floor(f() * n); f.pick = (l) => l[f.int(l.length)]; f.chance = (p) => f() < p;
  f.some = (l, n) => { const c = [...l], out = []; while (out.length < n && c.length) out.push(c.splice(f.int(c.length), 1)[0]); return out; };
  return f;
}
export function ids(prefix = "c4a7") { let n = 0; return () => new ObjectId(prefix.padEnd(8, "0") + (n++).toString(16).padStart(16, "0")); }
/** An answer or an error, in a form that can be compared. */
export async function outcome(f) {
  try { return { ok: await f() }; }
  catch (e) {
    const w = e.writeErrors?.map?.((x) => ({ i: x.index, code: x.code, msg: x.errmsg, info: x.err?.errInfo ?? x.errInfo }));
    return { error: { name: e.constructor.name, code: e.code, codeName: e.codeName, msg: e.message.replace(/2711[89]/g, "PORT"), info: e.errInfo ?? e.errorResponse?.errInfo, ...(w ? { w } : {}) } };
  }
}
/** What a change event says, without what differs from server to server. */
export function event(e) { const { _id, clusterTime, wallTime, collectionUUID, lsid, txnNumber, ...rest } = e; return { ...rest, tx: txnNumber !== undefined }; }
/** MongoDB puts the fields that an upsert takes from its filter in random order, so members are compared with sorted fields. */
export function tidy(v) {
  if (Array.isArray(v)) return v.map(tidy);
  if (!v || Object.getPrototypeOf(v) !== Object.prototype) return v;
  const e = Object.entries(v).map(([k, x]) => [k, tidy(x)]); return Object.fromEntries("userId" in v && "channelId" in v ? e.sort(([a], [b]) => (a < b ? -1 : 1)) : e);
}
/** The part of a long answer around the place where the other one is different. */
function cut(a, b, n = 500) { let i = 0; while (i < a.length && a[i] === b[i]) i++; return i < n / 2 ? a.slice(0, n) : `(${i} the same) ...` + a.slice(i - 120, i + n - 120); }
export class Report {
  constructor() { this.same = 0; this.kinds = new Map(); }
  check(kind, input, a, b) {
    const x = show(a), y = show(b);
    if (x === y) { this.same++; return true; }
    const k = this.kinds.get(kind) ?? { n: 0, first: { input, mongodb: x, kalkidb: y } }; k.n++; this.kinds.set(kind, k); return false;
  }
  print(max = 1500) {
    console.log(`${this.same} answers the same, ${[...this.kinds.values()].reduce((s, k) => s + k.n, 0)} differ`);
    for (const [kind, k] of this.kinds) console.log(`\n== ${kind}: ${k.n}\n  input   ${show(k.first.input).slice(0, max)}\n  mongodb ${cut(k.first.mongodb, k.first.kalkidb)}\n  kalkidb ${cut(k.first.kalkidb, k.first.mongodb)}`);
    return this.kinds.size;
  }
}
