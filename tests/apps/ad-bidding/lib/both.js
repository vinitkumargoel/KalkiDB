// The same step on both servers, and what differs.
import { writeFileSync } from "node:fs";
import { MongoClient, Long, BSON } from "mongodb";
const { EJSON } = BSON;
export const URIS = {
  mongodb: process.env.MONGODB ?? "mongodb://127.0.0.1:27140/?replicaSet=ads",
  kalkidb: process.env.KALKIDB_URI ?? "mongodb://127.0.0.1:27141/?replicaSet=ads",
};
export const connect = (name, options = {}) => MongoClient.connect(URIS[name] ?? name, { promoteValues: true, promoteLongs: false, ...options });

/** Random numbers that a seed fixes. */
export function random(seed) {
  let a = seed * 2654435761 >>> 0;
  const next = () => { a = a + 0x6D2B79F5 | 0; let t = Math.imul(a ^ a >>> 15, 1 | a); t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t; return ((t ^ t >>> 14) >>> 0) / 4294967296; };
  const r = {
    next, int: (lo, hi) => lo + Math.floor(next() * (hi - lo + 1)), chance: (p) => next() < p, pick: (list) => list[Math.floor(next() * list.length)],
    some: (list, n) => { const left = [...list], out = []; while (n-- > 0 && left.length) out.push(left.splice(Math.floor(next() * left.length), 1)[0]); return out; },
    /** Small numbers come much more often, as with popular users and campaigns. */
    skewed: (n) => Math.floor(n * next() ** 3),
  };
  return r;
}

export const text = (x) => EJSON.stringify(x ?? null, { relaxed: false });
const sorted = (x) => Array.isArray(x) ? x.map(sorted) : x && typeof x === "object" && Object.getPrototypeOf(x) === Object.prototype
  ? Object.fromEntries(Object.keys(x).sort().map((k) => [k, sorted(x[k])])) : x;
export const unordered = (x) => JSON.stringify(sorted(JSON.parse(text(x))));

/** An error without what differs from run to run, and without words that docs/compatibility.md says are left out. */
export function errorOf(e) {
  if (e.code === undefined && !(e.name ?? "").startsWith("Mongo")) throw e;
  const r = e.errorResponse ?? {};
  const clean = (m) => String(m).replace(/^Plan executor error during \w+ :: caused by :: /, "").replace(/^Executor error during \w+( command.*?)? :: caused by :: /, "").replace(/collection scan stopped\. .*? :: caused by :: /, "").replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, "<uuid>").replace(/Timestamp\(\d+, \d+\)/g, "<ts>");
  return { error: e.code ?? e.name, name: r.codeName ?? e.codeName, message: clean(r.errmsg ?? e.message), ...(e.errorLabels?.length && { labels: [...e.errorLabels].sort() }), ...(r.keyPattern && { keyPattern: r.keyPattern, keyValue: r.keyValue }), ...(r.errInfo && { errInfo: r.errInfo }) };
}
export const attempt = async (work) => { try { return await work(); } catch (e) { return errorOf(e); } };

/** The first place where two answers differ. */
export function where(a, b, path = "") {
  if (a && b && typeof a === "object" && typeof b === "object") for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) { if (JSON.stringify(a[k]) !== JSON.stringify(b[k])) return where(a[k], b[k], `${path}.${k}`); }
  return `${path}: MongoDB ${JSON.stringify(a)?.slice(0, 330)} | KalkiDB ${JSON.stringify(b)?.slice(0, 330)}`;
}
export class Both {
  /** `limit` is how many differences are printed in full. */
  constructor(clients, name, { limit = 15 } = {}) { this.clients = clients; this.dbs = { mongodb: clients.mongodb.db(name), kalkidb: clients.kalkidb.db(name) }; this.same = 0; this.order = 0; this.list = []; this.kinds = new Map(); this.refused = new Map(); this.limit = limit; }
  static async open(name, options) { return new Both({ mongodb: await connect("mongodb"), kalkidb: await connect("kalkidb") }, name, options); }
  async close() { await Promise.all(Object.values(this.clients).map((c) => c.close())); }
  /** Runs `work(db, name)` on both. `kind` groups differences. Gives MongoDB's answer. */
  async step(kind, work, { detail, anyOrder = false } = {}) {
    const [a, b] = await Promise.all(["mongodb", "kalkidb"].map((n) => attempt(() => work(this.dbs[n], n))));
    this.compare(kind, a, b, { detail, anyOrder });
    return a;
  }
  compare(kind, a, b, { detail, anyOrder = false } = {}) {
    if (a?.error !== undefined && a?.message) { const k = `${kind}: ${a.error} ${a.message.slice(0, 110)}`; this.refused.set(k, (this.refused.get(k) ?? 0) + 1); }
    if (text(a) === text(b)) { this.same++; return true; }
    let x = unordered(a), y = unordered(b);
    if (anyOrder && Array.isArray(a) && Array.isArray(b)) { x = JSON.stringify(a.map(unordered).sort()); y = JSON.stringify(b.map(unordered).sort()); }
    if (x === y) { this.order++; return true; }
    this.list.push({ kind, detail, mongodb: a, kalkidb: b });
    this.kinds.set(kind, (this.kinds.get(kind) ?? 0) + 1);
    if (this.kinds.get(kind) <= Number(process.env.EACH ?? 2) && this.list.length <= this.limit) {
      console.log(`DIFFERENT ${kind} at ${where(JSON.parse(x), JSON.parse(y))}${detail ? "\n  " + JSON.stringify(EJSON.serialize(detail, { relaxed: true })).slice(0, Number(process.env.WIDE ?? 1500)) : ""}`);
    }
    return false;
  }
  /** Everything that is stored, by `_id`. */
  async compareStored() {
    const names = (await this.dbs.mongodb.listCollections().toArray()).filter((c) => c.type === "collection" && !c.name.startsWith("system.")).map((c) => c.name).sort();
    for (const n of names) {
      const [a, b] = await Promise.all(["mongodb", "kalkidb"].map((s) => this.dbs[s].collection(n).find().sort({ _id: 1 }).toArray()));
      const other = new Map(b.map((d) => [text(d._id), d])); let bad = a.length === b.length ? 0 : 1;
      if (bad) this.compare(`stored: number in ${n}`, a.length, b.length);
      for (const d of a) if (!this.compare(`stored: ${n}`, d, other.get(text(d._id)))) if (++bad > 5) break;
    }
  }
  report(title) {
    if (process.env.SAVE) writeFileSync(process.env.SAVE, this.list.map((x) => JSON.stringify(EJSON.serialize(x, { relaxed: true }))).join("\n"));
    console.log(`== ${title}: ${this.same + this.order} the same (${this.order} but for the order of fields or documents), ${this.list.length} different`);
    for (const [k, n] of this.kinds) console.log(`   ${n} x ${k}`);
    if (process.env.REFUSED) for (const [k, n] of [...this.refused].sort((a, b) => b[1] - a[1]).slice(0, 40)) console.log(`   refused by MongoDB ${n} x ${k}`);
    return this.list.length;
  }
}
export { Long, EJSON };
