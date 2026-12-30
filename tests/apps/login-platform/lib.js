// Connections to both servers, and the comparison of their answers.
import { MongoClient, BSON } from 'mongodb';
import { createHash } from 'node:crypto';
export const { EJSON, ObjectId, Binary, Long, UUID, Decimal128, Timestamp } = BSON;

export const DATA = process.env.DATA ?? '/tmp/login';
export const CERTS = `${DATA}/certs`;
export const PORTS = { mongodb: 28101, kalkidb: 28102 };
export const CRYPT = process.env.CRYPT_SHARED ?? `${process.env.HOME}/.cache/kalkidb-harness/mongosh_crypt_v1.so`;
export const uri = (server, user = 'boss', pw = 'boss-pw', more = '') =>
  `mongodb://${user === null ? '' : `${encodeURIComponent(user)}:${encodeURIComponent(pw)}@`}127.0.0.1:${PORTS[server] ?? server}/?directConnection=true&serverSelectionTimeoutMS=8000${more}`;
export const open = (server, user, pw, options = {}, more) => new MongoClient(uri(server, user, pw, more), options).connect();

export const sha = (...x) => createHash('sha256').update(x.join('|')).digest('hex');
/** Random numbers that are the same for the same seed. */
export function dice(seed) {
  let a = Number(seed) >>> 0;
  const next = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  const d = { next, int: n => Math.floor(next() * n), pick: l => l[Math.floor(next() * l.length)], chance: p => next() < p,
    some: (l, n) => { const c = [...l], out = []; while (out.length < n && c.length) out.push(c.splice(d.int(c.length), 1)[0]); return out; },
    oid: () => new ObjectId(Array.from({ length: 24 }, () => d.int(16).toString(16)).join('')) };
  return d;
}

const NOISE = new Set(['operationTime', '$clusterTime', 'electionId', 'opTime', 'lsid', 'signature', 'keyId', 'localTime']);
/** What an answer says, without what differs from server to server by design. */
export function plain(x) {
  if (x instanceof Error) {
    const newId = i => i && { ...i, failingDocumentId: i.failingDocumentId instanceof ObjectId ? 'id' : i.failingDocumentId };
    const words = String(x.message).replace(/ObjectId\('[0-9a-f]{24}'\)/g, 'ID').replace(/cursor id \d+/g, 'cursor id N').replace(/lsid: \{.*?\}, /g, '').replace(/2810[12]/g, 'PORT').replace(/, (\$clusterTime|\$readPreference): .*?\$db:/g, ', $db:').replace(/cursors: \[ \d+ \]/, 'cursors: [ N ]').replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, 'UUID');
    return { error: x.code ?? x.name, name: x.codeName, labels: x.errorLabels ? [...x.errorLabels].sort() : [], info: newId(x.errInfo ?? x.errorResponse?.errInfo),
      key: x.keyValue, write: x.writeErrors?.map?.(e => ({ i: e.index, code: e.code })), words };
  }
  return EJSON.parse(EJSON.stringify(x ?? null, (k, v) => (NOISE.has(k) ? undefined : v), 0, { relaxed: false }), { relaxed: false }) && JSON.parse(EJSON.stringify(x ?? null, (k, v) => (NOISE.has(k) ? undefined : v), 0, { relaxed: false }));
}
export const sorted = v => Array.isArray(v) ? v.map(sorted) : v && typeof v === 'object' ? Object.fromEntries(Object.keys(v).sort().map(k => [k, sorted(v[k])])) : v;
export const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
export const attempt = async f => { try { return plain(await f()); } catch (e) { if (!(e instanceof Error) || e instanceof TypeError || e instanceof ReferenceError) throw e; return plain(e); } };

/** Collects differences: each kind once, with how often it came. */
export class Book {
  constructor(title) { this.title = title; this.equal = 0; this.kinds = new Map(); this.words = new Map(); }
  compare(name, a, b, note) {
    if (same(a, b)) { this.equal++; return true; }
    const strip = v => v && v.error !== undefined ? { ...v, words: 0 } : v;
    const onlyWords = same(strip(a), strip(b)), order = same(sorted(a), sorted(b));
    const kind = `${onlyWords ? '[words] ' : order ? '[order of fields] ' : ''}${name}`;
    const e = this.kinds.get(kind) ?? { n: 0, a, b, note };
    e.n++; this.kinds.set(kind, e);
    return onlyWords;
  }
  async both(name, f, note) { const [a, b] = await Promise.all([attempt(() => f('mongodb')), attempt(() => f('kalkidb'))]); this.compare(name, a, b, note); return [a, b]; }
  report(max = 700) {
    let n = 0;
    for (const [k, e] of this.kinds) { n += e.n; console.log(`\n-- ${k}  x${e.n}${e.note ? `\n   ${JSON.stringify(e.note).slice(0, max)}` : ''}\n   MongoDB: ${JSON.stringify(e.a)?.slice(0, max)}\n   KalkiDB: ${JSON.stringify(e.b)?.slice(0, max)}`); }
    console.log(`\n${this.title}: ${this.equal} the same, ${n} differ in ${this.kinds.size} kinds`);
    return n;
  }
}

if (process.argv[1]?.endsWith('lib.js') && process.argv[2] === 'first') {
  const port = process.argv[3];
  for (let i = 0; ; i++) {
    try {
      const c = await new MongoClient(`mongodb://localhost:${port}/?directConnection=true&serverSelectionTimeoutMS=2000`, { family: 4 }).connect();
      await c.db('admin').command({ replSetInitiate: { _id: 'rs0', members: [{ _id: 0, host: `localhost:${port}` }] } }).catch(e => { if (e.code !== 23) throw e; });
      for (let k = 0; ; k++) { const h = await c.db('admin').command({ hello: 1 }); if (h.isWritablePrimary) break; if (k > 200) throw new Error('no primary'); await new Promise(r => setTimeout(r, 100)); }
      await c.db('admin').command({ createUser: 'boss', pwd: 'boss-pw', roles: ['root'] });
      await c.close(); break;
    } catch (e) { if (i > 40) throw e; await new Promise(r => setTimeout(r, 250)); }
  }
  console.log(`port ${port} is ready`);
}
