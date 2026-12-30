'use strict';
const mongoose = require('mongoose');
const crypto = require('crypto');
const { EJSON, ObjectId } = mongoose.mongo.BSON;

// A small seeded generator, so that a run can be repeated exactly.
function rng(seed) {
  let a = seed >>> 0;
  const f = () => { a = (a + 0x6D2B79F5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  return { f, int: (lo, hi) => lo + Math.floor(f() * (hi - lo + 1)), pick: a => a[Math.floor(f() * a.length)], chance: p => f() < p,
    some(a, n) { const s = new Set(); for (let i = 0; i < n * 3 && s.size < Math.min(n, a.length); i++) s.add(a[Math.floor(f() * a.length)]); return [...s]; } };
}
// Ids and times depend on the action's number only, so both servers get the same ones, whatever is retried.
class Deterministic {
  constructor(start = Date.UTC(2026, 0, 5, 8)) { this.start = start; this.begin(0); }
  begin(n) { this.n = n; this.k = 0; this.t = 0; }
  now() { return new Date(this.start + this.n * 47 * 60e3 + this.t++); }
  id() {
    const b = Buffer.alloc(12); b.writeUInt32BE(Math.floor((this.start + this.n * 47 * 60e3) / 1000), 0);
    crypto.createHash('md5').update(`${this.n}.${this.k++}`).digest().copy(b, 4, 0, 8); return new ObjectId(b);
  }
}
const plain = x => {
  if (x === null || typeof x !== 'object') return x;
  if (Array.isArray(x)) return x.map(plain);
  if (x instanceof mongoose.Document) return plain(x.toObject({ flattenMaps: true, virtuals: false }));
  if (x instanceof Date || x._bsontype) return x;
  if (x instanceof Map) return plain(Object.fromEntries(x));
  const o = {}; for (const k of Object.keys(x)) if (!['$clusterTime', 'operationTime', 'electionId', 'opTime'].includes(k)) o[k] = plain(x[k]); return o;
};
// Ids that a server or Mongoose made up itself (they carry today's time, ours a made-up one) can't be equal.
const show = x => EJSON.stringify(plain(x) ?? null, { relaxed: false }).replace(/\b6b[0-9a-f]{22}\b/g, 'generated id');
function error(e) {
  const o = { name: e.name, kind: e.kind, code: e.code, codeName: e.codeName, message: String(e.message).replace(/"?clusterTime"?.*/, ''), keyPattern: e.keyPattern, keyValue: e.keyValue, errInfo: e.errInfo, labels: e.errorLabels };
  if (e.writeErrors) o.writeErrors = [].concat(e.writeErrors).map(w => ({ index: w.index, code: w.code, message: w.errmsg, info: w.err?.errInfo }));
  if (e.result) o.result = plain({ i: e.result.insertedCount, m: e.result.matchedCount, d: e.result.deletedCount, u: e.result.upsertedIds });
  return o;
}
async function attempt(fn) {
  const t = process.hrtime.bigint(); let r;
  try { r = { ok: plain(await fn()) }; } catch (e) { if (e instanceof TypeError || e instanceof ReferenceError) throw e; r = { error: error(e) }; }
  return { text: show(r), r, ms: Number(process.hrtime.bigint() - t) / 1e6 };
}
const sortKeys = x => Array.isArray(x) ? x.map(sortKeys) : x && typeof x === 'object' ? Object.fromEntries(Object.keys(x).sort().map(k => [k, sortKeys(x[k])])) : x;
const loose = t => JSON.stringify(sortKeys(JSON.parse(t)));
const bag = t => { const v = sortKeys(JSON.parse(t)); return JSON.stringify(Array.isArray(v.ok) ? { ok: v.ok.map(x => JSON.stringify(x)).sort() } : v); };
// same | field order | row order | different
const compare = (a, b) => a === b ? 'same' : loose(a) === loose(b) ? 'field order' : bag(a) === bag(b) ? 'row order' : 'different';

async function connect(uri) { const c = mongoose.createConnection(uri, { serverSelectionTimeoutMS: 5000 }); await c.asPromise(); return c; }
const URIS = { mongodb: process.env.MONGODB || 'mongodb://127.0.0.1:27117/?directConnection=true', kalkidb: process.env.KALKIDB || 'mongodb://127.0.0.1:27217/?directConnection=true' };
const withDb = (uri, db) => uri.replace(/\/(\?|$)/, `/${db}$1`);
module.exports = { rng, Deterministic, plain, show, attempt, compare, connect, URIS, withDb, EJSON, sortKeys };
