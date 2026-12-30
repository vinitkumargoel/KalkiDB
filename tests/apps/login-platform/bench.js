// Speed of the platform's main operations on one server.   node bench.js <mongodb|kalkidb> <file for the numbers> [seconds for each]
// Two processes with 16 connections each. bench.sh runs both servers in turn, alone, with the same cores and memory.
import { fork } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { MongoClient, ClientEncryption } from 'mongodb';
import { Platform, CI } from './platform.js';
import { open, uri, sha, dice, ObjectId, EJSON } from './lib.js';
const [server, file, secs = 4, worker] = process.argv.slice(2), NAME = 'login_bench', CON = 16, N = { orgs: 50, users: 100000, groups: 5000, sessions: 300000, audit: 300000, limits: 20000 };
const T0 = Date.UTC(2040, 0, 1), oid = (k, i) => new ObjectId(k.toString(16).padStart(8, '0') + i.toString(16).padStart(16, '0')), at = i => new Date(T0 + i * 1000), DAY = 864e5, W = { w: 'majority', j: true };
const c = await new MongoClient(uri(server), { maxPoolSize: CON, minPoolSize: worker === undefined ? 1 : CON, writeConcern: W }).connect(), p = new Platform(c, NAME);
const orgOf = u => oid(1, u % N.orgs), NOW = () => new Date(T0 + 20 * DAY);

async function load() {
  await c.db(NAME).dropDatabase(); const t = performance.now(), d = dice(42), docs = {}; let total = 0;
  const put = async (n, count, make) => { const jobs = []; for (let i = 0; i < count; i += 2000) { jobs.push(p.c[n].insertMany(Array.from({ length: Math.min(2000, count - i) }, (_, k) => make(i + k)), { ordered: false })); if (jobs.length === 4) await Promise.all(jobs.splice(0)); } await Promise.all(jobs); total += count; };
  await p.create(); const roles = Array.from({ length: N.orgs * 4 }, (_, i) => oid(4, i));
  await put('orgs', N.orgs, i => ({ _id: oid(1, i), slug: `org-${i}`, name: `Org ${i}`, seats: { used: N.users / N.orgs, max: 1e6 }, domains: [] }));
  await put('users', N.users, i => ({ _id: oid(2, i), org: orgOf(i), login: `User.${i}`, emails: [{ address: `user${i}@example.org`, verified: true }], status: 'active', failed: { count: 0 }, deletedAt: null, password: sha('pw'), profile: { team: `t${i % 40}`, level: i % 7, tags: ['a', `x${i % 9}`] }, lastLogin: at(d.int(1e6)), logins: i % 5, createdAt: at(i) }));
  await put('groups', N.groups, i => ({ _id: oid(3, i), org: oid(1, i % N.orgs), name: `Group ${i}`, parents: i < N.orgs * 10 ? [] : [oid(3, i - N.orgs * 10), ...(i % 3 ? [] : [oid(3, i % (N.orgs * 10))])].filter((x, j, l) => l.findIndex(y => y.equals(x)) === j) }));
  await put('members', N.users * 2, i => { const u = i >> 1; return { _id: oid(5, i), user: oid(2, u), group: oid(3, (u % N.orgs) + N.orgs * ((u * 7 + (i & 1) * 53) % (N.groups / N.orgs))), since: at(0) }; });
  await put('roles', N.orgs * 4, i => ({ _id: roles[i], org: oid(1, i % N.orgs), name: `role ${i}`, rules: [{ effect: 'allow', action: ['read', 'write', 'user.*', '*'][i >> 1 & 3], on: ['docs/*', '*', 'billing/*'][i % 3] }, { effect: i % 9 ? 'allow' : 'deny', action: 'read', on: 'docs/secret/*' }] }));
  await put('bindings', N.groups, i => ({ _id: oid(6, i), org: oid(1, i % N.orgs), subject: oid(3, i), role: oid(4, (i % N.orgs) + N.orgs * (i % 4)), scope: '' }));
  await put('sessions', N.sessions, i => ({ _id: oid(7, i), family: oid(7, i), user: oid(2, i % N.users), org: orgOf(i % N.users), device: { id: i, name: 'laptop', os: ['ios', 'linux', 'windows'][i % 3] }, ip: `10.${i % 200}.0.1`, state: i % 3 === 2 ? 'closed' : 'open', createdAt: at(i), lastSeen: at(i + 60), expiresAt: new Date(T0 + 900 * DAY), seen: [at(i)] }));
  await put('tokens', N.sessions, i => ({ _id: sha(`t${i}`), family: oid(7, i), gen: 0, state: i % 3 === 2 ? 'used' : 'fresh', issuedAt: at(i), expiresAt: new Date(T0 + 900 * DAY) }));
  await put('audit', N.audit, i => ({ _id: `${i}`, org: oid(1, i % N.orgs), seq: Math.floor(i / N.orgs) + 1, kind: ['login', 'login', 'logout', 'token.reuse', 'user.create'][i % 5], at: at(i * 5), who: { user: oid(2, (i * 31) % N.users), ip: `10.0.${i % 250}.1` }, note: `${['laptop', 'phone', 'token used twice'][i % 3]} user ${i % 999}`, prev: sha(i - N.orgs), hash: sha(i) }));
  await put('heads', N.orgs, i => ({ _id: oid(1, i), seq: N.audit / N.orgs, hash: 'x' }));
  return total / ((performance.now() - t) / 1000);
}
/** What each does. `d` is random, `k` a number that no other call gets. */
const OPS = {
  'check a session by its id': d => p.c.sessions.findOne({ _id: oid(7, d.int(N.sessions)) }, { projection: { user: 1, state: 1, expiresAt: 1 } }),
  'find a user by name, any capitals': d => { const u = d.int(N.users); return p.findLogin(orgOf(u), `uSER.${u}`); },
  'may this person do that (nested groups)': d => p.may(NOW(), oid(2, d.int(N.users)), 'read', 'docs/a'),
  'sessions of one person, newest first': d => p.c.sessions.find({ user: oid(2, d.int(N.users)) }).sort({ lastSeen: -1 }).limit(20).toArray(),
  'audit page of an organization': d => p.c.audit.find({ org: oid(1, d.int(N.orgs)), at: { $lt: at(d.int(N.audit * 5)) } }).sort({ at: -1 }).limit(50).toArray(),
  'rate limit': (d, k) => p.limit(NOW(), `l${d.int(N.limits)}`, 50, 10),
  'change a profile': d => p.setProfile(oid(2, d.int(N.users)), { level: d.int(9), team: `t${d.int(40)}` }),
  'sign in (transaction, 8 writes)': (d, k) => { const u = d.int(N.users); return p.login(NOW(), { org: orgOf(u), login: `USER.${u}`, password: 'pw', ip: `ip${k}`, device: { id: -1 - k, name: 'new', os: 'ios' }, session: oid(8, k), token: `n${k}` }); },
  'refresh a token (transaction)': (d, k) => p.refresh(NOW(), `t${(k * 3) % N.sessions}`, `r${k}`).catch(e => { if (!['reused', 'revoked', 'session closed'].includes(e.code)) throw e; }),
  'write 500 audit entries': (d, k) => p.c.audit.insertMany(Array.from({ length: 500 }, (_, i) => ({ _id: `b${k}.${i}`, org: oid(9, k), seq: i, kind: 'login', at: at(i), who: { user: oid(2, i), ip: 'x' }, note: 'bulk entry' })), { ordered: false }),
  'connect and sign in to the database': async () => { const x = await open(server, 'bench', 'bench-pw', { maxPoolSize: 1 }); await x.db(NAME).command({ ping: 1 }); await x.close(); },
  'search the audit text': d => p.c.audit.find({ $text: { $search: `"user ${d.int(999)}" phone` } }).limit(20).toArray(),
};
const REPORTS = { 'report: open sessions by organization and system': () => p.reports(new Date(T0 + 5 * DAY)).active(), 'report: sign-ins from two places in an hour': () => p.reports(new Date(T0 + 5 * DAY)).impossible(), 'report: check the audit chain': () => p.reports(NOW()).chain(), 'report: mail domains': () => p.reports(NOW()).domains(), 'report: sign-ins every 6 hours': () => p.reports(new Date(T0 + 18 * DAY)).logins() };
/** Runs `f` in `con` lanes for `ms`, and gives the times of all calls in ms. */
async function drive(f, con, ms, base) { const l = [], end = performance.now() + ms; let k = base; const t0 = performance.now(); await Promise.all(Array.from({ length: con }, async (_, j) => { const d = dice(base + j + 1); while (performance.now() < end) { const t = performance.now(); await f(d, (k += 2)); l.push(performance.now() - t); } })); return { l, s: (performance.now() - t0) / 1000 }; }

if (worker !== undefined) {
  process.on('message', async ({ op, ms, base }) => { try { process.send(await drive(OPS[op], CON, ms, base * 2 + Number(worker))); } catch (e) { process.send({ error: `${op}: ${e.stack}` }); } }); process.send('ready');
} else {
  const out = (op, v) => { const line = { server, op, ...v }; appendFileSync(file, JSON.stringify(line) + '\n'); console.log(`${server.padEnd(8)} ${op.padEnd(52)} ${String(v.perSecond ?? '').padStart(9)}/s${v.p99 ? `  median ${v.median} ms  p99 ${v.p99} ms` : ''}`); }, at_ = (l, q) => +l[Math.min(l.length - 1, Math.floor(l.length * q))].toPrecision(3);
  const size = when => { const m = JSON.parse(spawnSync('python3', [new URL('servers.py', import.meta.url).pathname, 'size'], { encoding: 'utf8' }).stdout.split('\n').find(l => l.includes(`"${server}"`))); appendFileSync(file, JSON.stringify({ server, size: when, ...m }) + '\n'); console.log(JSON.stringify(m)); };
  out('load 1.3 million documents with all indexes', { perSecond: Math.round(await load()) }); await c.db('admin').command({ createUser: 'bench', pwd: 'bench-pw', roles: [{ role: 'readWrite', db: NAME }] }).catch(e => { if (e.code !== 51003) throw e; }); await new Promise(r => setTimeout(r, 3000)); size('after loading');
  const w = [0, 1].map(i => fork(process.argv[1], [server, file, String(secs), String(i)])), once = x => new Promise((ok, no) => x.once('message', m => (m.error ? no(new Error(m.error)) : ok(m)))); await Promise.all(w.map(once));
  const all = async (op, ms, base) => { const r = w.map(once); w.forEach(x => x.send({ op, ms, base })); return Promise.all(r); }; let base = 1; await all(Object.keys(OPS)[0], 3000, 7e6); // so that the clients are warm
  for (const op of Object.keys(OPS)) { await all(op, 500, base); const r = await all(op, secs * 1000, base += 20000); base += 1e6; const l = r.flatMap(x => x.l).sort((a, b) => a - b); out(op, { perSecond: +r.reduce((s, x) => s + x.l.length / x.s, 0).toPrecision(4), median: at_(l, .5), p99: at_(l, .99), calls: l.length }); }
  for (const [op, f] of Object.entries(REPORTS)) { await f(); const r = await drive(f, 1, secs * 1000, 1), l = r.l.sort((a, b) => a - b); out(op, { perSecond: +(l.length / r.s).toPrecision(3), median: at_(l, .5), p99: at_(l, .99), calls: l.length }); }
  size('at the end'); w.forEach(x => x.kill()); process.exit(0);
}
