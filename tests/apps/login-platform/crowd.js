// Many people at once on one server, and what must hold afterwards. With "kill" the server is killed twice meanwhile and comes back.
// node crowd.js <mongodb|kalkidb> [seconds] [clients] [kill]
import { spawnSync } from 'node:child_process';
import { MongoClient } from 'mongodb';
import { Platform, Refused, CI } from './platform.js';
import { open, uri, sha, dice, ObjectId } from './lib.js';
const [server = 'kalkidb', secs = 20, n = 32, kill] = process.argv.slice(2), d = dice(Date.now()), NAME = 'login_crowd', wrong = [], count = {}, acked = { tokens: new Map(), audit: 0, users: new Set() };
const bad = (...x) => { if (wrong.length < 20) wrong.push(x.join(' ')); }, plus = k => (count[k] = (count[k] ?? 0) + 1), pause = ms => new Promise(r => setTimeout(r, ms));
const c = await new MongoClient(uri(server), { maxPoolSize: Number(n) + 8 }).connect(); await c.db(NAME).dropDatabase(); const p = await new Platform(c, NAME).create();
const orgs = [], people = []; for (let i = 0; i < 4; i++) { const o = new ObjectId(); await p.addOrg(new Date(), { _id: o, slug: `o${i}`, name: `o${i}`, seats: { used: 0, max: 60 } }); orgs.push(o); for (let j = 0; j < 20; j++) { const u = { _id: new ObjectId(), org: o, login: `User${j}`, emails: [{ address: `u${j}@x.y`, verified: true }], password: sha('pw') }; await p.addUser(new Date(), u); people.push(u); } }
const end = Date.now() + secs * 1000, fam = new Map(), again = e => e.name?.startsWith('Mongo') && (e.code === undefined || [91, 189, 11600, 11602, 10107, 13435, 251, 112, 24, 6, 7, 89, 211].includes(e.code) || e.hasErrorLabel?.('TransientTransactionError')), known = e => { if (e instanceof Refused) return plus(e.message); if (again(e)) return plus('connection lost'); bad('unexpected', e.code, e.message.slice(0, 200)); };
let nr = 0;
async function person(k) {
  while (Date.now() < end) {
    const u = d.pick(people), dev = d.int(6);
    try {
      const token = `t${++nr}:${k}`, session = new ObjectId(); await p.login(new Date(), { org: u.org, login: d.chance(.5) ? u.login.toUpperCase() : u.login, password: 'pw', ip: `ip${nr}`, device: { id: dev, name: 'x', os: 'y' }, session, token }); plus('login'); acked.audit++;
      let t = token;
      for (let i = 0; i < 6 && Date.now() < end; i++) {
        const twice = d.chance(.15), a = `t${++nr}:${k}`, b = `t${++nr}:${k}b`, r = await Promise.allSettled(twice ? [p.refresh(new Date(), t, a), p.refresh(new Date(), t, b)] : [p.refresh(new Date(), t, a)]);
        const won = r.filter(x => x.status === 'fulfilled'); r.filter(x => x.status === 'rejected').forEach(x => known(x.reason)); if (won.length > 1) bad('one token was taken twice', t); if (won.length) { plus('refresh'); acked.tokens.set(sha(t), String(session)); }
        if (twice || !won.length) break; t = a;
      }
      if (d.chance(.3)) { await p.logout(new Date(), session); plus('logout'); }
    } catch (e) { known(e); if (again(e)) await pause(100); }
    if (d.chance(.2)) { const o = d.pick(orgs), nm = `new${d.int(30)}`, x = { _id: new ObjectId(), org: o, login: d.chance(.5) ? nm : nm.toUpperCase(), emails: [{ address: `${nr}-${k}@x.y`, verified: false }], password: '' }; try { await p.addUser(new Date(), x); plus('user added'); acked.users.add(String(x._id)); } catch (e) { if (e.code === 11000) plus('name taken'); else known(e); } }
    if (d.chance(.1)) { const f = 'bucket'; try { const at = new Date(2e12); const r = await p.limit(at, f, 500, 0); if (r.ok) plus('bucket'); } catch (e) { known(e); } }
  }
}
/** Rights that are taken away are gone for whatever starts after the answer. */
async function rights(k) {
  const user = `crowd${k}`, a = c.db('admin'); let conn;
  while (Date.now() < end) try {
    await a.command({ dropUser: user }).catch(e => { if (e.code !== 11) throw e; }); await a.command({ createUser: user, pwd: 'pw', roles: [{ role: 'read', db: NAME }] }); conn = await open(server, user, 'pw', { maxPoolSize: 6 });
    let revoked = Infinity; const readers = Array.from({ length: 5 }, async () => { for (let i = 0; i < 60; i++) { const t = performance.now(); try { await conn.db(NAME).collection('orgs').findOne({}); if (t > revoked) return bad('read after the right was taken away'); } catch (e) { if (e.code !== 13) throw e; if (revoked === Infinity && !going) bad('refused too early'); return; } } });
    let going = false; await pause(d.int(12)); going = true; await a.command({ revokeRolesFromUser: user, roles: [{ role: 'read', db: NAME }] }); revoked = performance.now(); (await Promise.allSettled(readers)).forEach(r => r.status === 'rejected' && known(r.reason)); plus('right revoked'); await conn.close();
  } catch (e) { known(e); await conn?.close().catch(() => 0); await pause(200); }
}
const killer = async () => { if (kill) for (let i = 1; i <= 2; i++) { await pause(secs * 1000 * i / 3); spawnSync('python3', [new URL('servers.py', import.meta.url).pathname, 'restart', server, 'kill'], { stdio: 'inherit' }); plus('killed'); } };
await Promise.all([...Array.from({ length: Number(n) }, (_, k) => person(k)), rights(0), rights(1), killer()]); await pause(500);
// ---- what must hold
for (let i = 0; ; i++) try { await c.db('admin').command({ hello: 1 }); await c.db(NAME).collection('x').insertOne({}); break; } catch (e) { if (i > 60) throw e; await pause(500); }
const all = k => p.c[k].find().toArray(), [tokens, sessions, users, audit, heads, orgsNow] = await Promise.all(['tokens', 'sessions', 'users', 'audit', 'heads', 'orgs'].map(all));
const byFam = Map.groupBy(tokens, t => String(t.family)), S = new Map(sessions.map(s => [String(s._id), s]));
for (const [f, l] of byFam) { l.sort((a, b) => a.gen - b.gen); if (l.some((t, i) => t.gen !== i)) bad('a gap in family', f); const fresh = l.filter(t => t.state === 'fresh'); if (fresh.length > 1) bad('two fresh tokens', f); if (fresh.length && S.get(f).why === 'token used twice') bad('a fresh token in an ended family', f); l.forEach((t, i) => { if (t.state === 'used' && t.by !== l[i + 1]?._id) bad('a used token without its next', t._id); }); }
const T = new Map(tokens.map(t => [t._id, t])); for (const t of acked.tokens.keys()) if (T.get(t)?.state !== 'used') bad('a confirmed refresh is lost', t);
const U = new Set(users.map(u => String(u._id))); for (const u of acked.users) if (!U.has(u)) bad('a confirmed user is lost', u);
for (const o of orgsNow) { const mine = users.filter(u => String(u.org) === String(o._id)); if (mine.length !== o.seats.used) bad('seats', o.seats.used, 'people', mine.length); if (new Set(mine.map(u => u.login.toLowerCase())).size !== mine.length) bad('a name twice'); if (o.seats.used > o.seats.max) bad('too many seats'); }
for (const h of heads) { let prev = '0', i = 0; for (const e of audit.filter(a => a.org.equals(h._id)).sort((a, b) => a.seq - b.seq)) { if (e.seq !== ++i || e.prev !== prev) { bad('the audit chain breaks at', e._id); break; } prev = e.hash; } if (i !== h.seq || prev !== h.hash) bad('the head of the chain is wrong'); }
if (audit.filter(a => a.kind === 'login').length < acked.audit) bad('a confirmed sign-in is not in the audit');
const open3 = Map.groupBy(sessions.filter(s => s.state === 'open'), s => `${s.user} ${s.device.id}`); for (const [k, l] of open3) if (l.length > 1) bad('two open sessions on one device', k);
if ((count.bucket ?? 0) > 500) bad('the bucket gave', count.bucket); for (const k of ['users', 'tokens', 'sessions', 'audit']) { const v = await p.db.command({ validate: k, full: true }); if (!v.valid) bad('validate', k, JSON.stringify(v.errors)); }
console.log(server, JSON.stringify(count), `tokens ${tokens.length}, audit ${audit.length}`); console.log(wrong.length ? `WRONG:\n${wrong.join('\n')}` : 'everything holds');
await c.db(NAME).dropDatabase(); for (const k of [0, 1]) await c.db('admin').command({ dropUser: `crowd${k}` }).catch(() => 0); process.exit(wrong.length ? 1 : 0);
