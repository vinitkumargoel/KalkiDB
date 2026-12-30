// The same days of a login platform on both servers: every answer, then every document, index and change event is compared.
// node workload.js [seed] [steps]
import { Platform, Refused } from './platform.js';
import { open, dice, Book, plain, attempt, sha, sorted } from './lib.js';

const seed = Number(process.argv[2] ?? 1), steps = Number(process.argv[3] ?? 1500), d = dice(seed), book = new Book(`workload ${seed}`), NAME = `login_w${seed}`;
const SIDES = ['mongodb', 'kalkidb'], clients = {}, app = {}, streams = {}, events = { mongodb: [], kalkidb: [] };
for (const s of SIDES) {
  clients[s] = await open(s); await clients[s].db(NAME).dropDatabase();
  app[s] = await new Platform(clients[s], NAME).create();
  streams[s] = clients[s].db(NAME).watch([{ $match: { 'ns.coll': { $in: ['users', 'sessions', 'tokens', 'members', 'roles', 'audit'] } } }, { $set: { clusterTime: '$$REMOVE', wallTime: '$$REMOVE', lsid: '$$REMOVE', txnNumber: { $type: '$txnNumber' } } }], { fullDocument: 'updateLookup', fullDocumentBeforeChange: 'whenAvailable' });
  streams[s].on('change', e => { const { _id, ...r } = plain(e); delete r.fullDocument; events[s].push(r); }); streams[s].on('error', e => events[s].push({ streamFailed: e.message }));
  await new Promise(r => setTimeout(r, 300));
}
const NAMES = ['anna', 'Anna', 'ANNA', 'änna', 'Bob', 'bob', 'Straße', 'STRASSE', 'zoë', 'Zoe', 'İpek', 'ipek', 'Ⅷ', 'viii', 'ｆｕｌｌ', 'full', 'e\u0301lan', '\u00e9lan', 'o_o', 'O-O', 'user10', 'USER2', 'мария', 'МАРИЯ', '李', 'ß', 'ss', 'a\u200bb', 'ab', 'co-op', 'coop'];
const DOMAINS = ['example.org', 'Example.ORG', 'mail.test', 'büro.test'];
let at = Date.UTC(2040, 2, 9, 22); const now = () => new Date(at);
const S = { orgs: [], users: [], groups: [], roles: [], sessions: [], tokens: [], used: [] };
const tally = {};
const both = async (name, f, note) => { const [a, b] = await book.both(name, s => f(app[s]), note); const t = (tally[name] ??= { ok: 0 }), k = a?.error ?? 'ok'; t[k] = (t[k] ?? 0) + 1; return { a, ok: a?.error === undefined, value: a }; };
const mail = () => `${d.pick(NAMES)}${d.chance(.6) ? d.int(40) : ''}@${d.pick(DOMAINS)}`;
const user = () => d.pick(S.users) ?? { _id: d.oid() }, group = () => d.pick(S.groups) ?? { _id: d.oid() };

const OPS = [
  [2, async () => { const org = { _id: d.oid(), slug: `${d.pick(NAMES)}${d.int(12)}`, name: d.pick(NAMES), seats: { used: 0, max: 3 + d.int(12) }, domains: d.chance(.3) ? [{ name: d.pick(DOMAINS), verified: d.chance(.5) }] : [] }; if ((await both('add an organization', a => a.addOrg(now(), org), org)).ok) S.orgs.push(org); }],
  [12, async () => { const o = d.pick(S.orgs); if (!o) return; const u = { _id: d.oid(), org: o._id, login: `${d.pick(NAMES)}${d.chance(.7) ? d.int(30) : ''}`, emails: [{ address: mail(), verified: d.chance(.7) }], password: sha('pw'), ...(d.chance(.1) && { status: d.pick(['suspended', 'gone']) }), ...(d.chance(.2) && { external: { provider: d.pick(['saml', 'oidc']), subject: `s${d.int(60)}` } }) }; if (d.chance(.05)) delete u.emails; if ((await both('add a user', a => a.addUser(now(), u), u)).ok) S.users.push(u); }],
  [20, async () => { const u = user(); if (!u.org) return; const session = d.oid(), token = `t${d.int(1e9)}`, x = { org: u.org, login: d.chance(.5) ? u.login : u.login.toUpperCase(), password: d.chance(.75) ? 'pw' : 'no', ip: `10.0.0.${d.int(9)}`, device: { id: d.int(4), name: d.pick(['phone', 'laptop', 'tablet']), os: d.pick(['ios', 'linux', 'windows']) }, session, token }; if ((await both('sign in', a => a.login(now(), x), x)).ok) { S.sessions.push(session); S.tokens.push(token); } }],
  [22, async () => { const old = d.chance(.12) && S.used.length ? d.pick(S.used) : d.pick(S.tokens.slice(-25)); if (!old) return; const next = `t${d.int(1e9)}`; if ((await both('refresh', a => a.refresh(now(), old, next))).ok) { S.used.push(old); S.tokens = S.tokens.filter(t => t !== old).concat(next); } }],
  [3, () => S.sessions.length && both('sign out', (s => a => a.logout(now(), s))(d.pick(S.sessions)))],
  [2, () => both('sign out everywhere', ((u, s) => a => a.logoutAll(now(), u, s))(user()._id, d.pick(S.sessions) ?? null))],
  [2, () => both('rotate the signing key', (k => a => a.rotateKey(now(), k))(d.oid()))],
  [4, () => both('window', (k => a => a.window(now(), k, 3, 6e5))(`u${d.int(5)}`))],
  [4, async () => { const u = user(), n = `${d.pick(NAMES)}${d.int(20)}`; await both('rename', a => a.rename(now(), u._id, n), { n }); }],
  [2, () => both('remove a user', (u => a => a.removeUser(now(), u))(user()._id))],
  [4, () => both('add an address', ((u, m, v) => a => a.addEmail(u, m, v))(user()._id, mail(), d.chance(.5)))],
  [4, () => both('verify an address', ((u, m) => a => a.verifyEmail(u, m))(user()._id, mail()))],
  [4, () => { const u = user(); return both('find by address', ((o, m) => a => a.findEmail(o, m))(u.org ?? null, d.chance(.5) && u.emails ? u.emails[0].address.toUpperCase() : mail())); }],
  [4, () => both('add a second factor', ((u, m) => a => a.addMfa(u, m))(user()._id, d.pick([{ kind: 'totp', secret: 's' }, { kind: 'webauthn', credential: `c${d.int(40)}`, counter: d.int(3) }, { kind: 'webauthn', credential: 'x' }, { kind: 'sms' }])))],
  [4, () => both('use a security key', ((u, c, n) => a => a.useKey(u, c, n))(user()._id, `c${d.int(40)}`, d.int(9)))],
  [4, () => both('change a profile', ((u, p) => a => a.setProfile(u, p))(user()._id, { [d.pick(['team', 'level', 'tags', 'a.b'])]: d.pick([1, 2, 3.5, 'x', null, ['p', 'q'], { z: [1, { y: 2 }] }]) }))],
  [3, () => both('invite', ((o, m) => a => a.invite(now(), o, m, 'x').then(sorted))(d.pick(S.orgs)?._id ?? null, mail()))],
  [6, async () => { const g = { _id: d.oid(), org: d.pick(S.orgs)?._id, name: `${d.pick(NAMES)} ${d.pick(['team', 'Team', 'Büro', 'buro'])}`, parents: [] }; if (g.org && (await both('add a group', a => a.addGroup(g), g)).ok) S.groups.push(g); }],
  [9, () => { const g = group(), same = S.groups.filter(x => String(x.org) === String(g.org)); return both('nest groups', ((c, p) => a => a.nest(c, p))(g._id, (d.chance(.9) && d.pick(same) || group())._id)); }],
  [2, () => both('take a group out', ((c, p) => a => a.unnest(c, p))(group()._id, group()._id))],
  [9, () => both('join a group', ((u, g, t) => a => a.join(now(), u, g, t).then(r => ({ ...r, upsertedId: !!r.upsertedId })))(user()._id, group()._id, d.chance(.3) ? new Date(at + d.int(2e8)) : undefined))],
  [2, () => both('leave a group', ((u, g) => a => a.leave(u, g))(user()._id, group()._id))],
  [6, async () => { const o = d.pick(S.orgs); if (!o) return; const r = { org: o._id, name: `${d.pick(['Admin', 'admin', 'READER', 'reader', 'éditeur', 'editeur'])}${d.int(3)}`, rules: Array.from({ length: 1 + d.int(4) }, () => ({ effect: d.chance(.8) ? 'allow' : d.pick(['deny', 'deny', 'maybe']), action: d.pick(['read', 'write', 'user.*', '*', 'role.grant']), on: d.pick(['*', 'docs/*', 'docs/a', 'billing/*']) })) }; const id = d.oid(); await both('put a role', async a => { const w = await a.putRole(r); return { ...w, upsertedId: w.upsertedId ? 'new' : null }; }, r);
    // the id of an upsert is the server's: the platform gives roles its own
    await both('role ids', async a => { const x = await a.c.roles.findOne({ org: o._id, name: r.name }, { collation: { locale: 'en', strength: 2 } }); if (!x || x.fixed) return x && x.name; await a.c.roles.deleteOne({ _id: x._id }); await a.c.roles.insertOne({ ...x, _id: id, fixed: true }); S.roles.push({ _id: id, org: o._id }); return x.name; }); S.roles = [...new Map(S.roles.map(x => [String(x._id), x])).values()]; }],
  [9, async () => { const r = d.pick(S.roles); if (!r) return; const mine = [...S.users, ...S.groups].filter(x => String(x.org) === String(r.org)); const b = { _id: d.oid(), org: r.org, subject: (d.pick(mine) ?? user())._id, role: r._id, scope: d.pick(['', '', 'eu/', 'us/']) }; await both('bind a role', a => a.bind(now(), b)); }],
  [1, () => both('unbind', (s => a => a.unbind({ subject: s }))(d.chance(.5) ? user()._id : group()._id))],
  [22, () => both('may', ((u, x, p) => a => a.may(now(), u, x, p))(user()._id, d.pick(['read', 'write', 'user.add', 'role.grant']), d.pick(['docs/a', 'docs/b', 'eu/docs/a', 'billing/1', 'us/x'])))],
  [2, () => both('who may', ((o, x) => a => a.whoMay(o, x))(d.pick(S.orgs)?._id ?? null, d.pick(['read', 'write'])))],
];
const total = OPS.reduce((n, o) => n + o[0], 0), kinds = Object.keys(app.mongodb.reports(now()));
for (let i = 0; i < 6; i++) await OPS[0][1]();
for (let i = 0; i < 25; i++) await OPS[1][1]();
const t0 = Date.now();
for (let i = 0; i < steps; i++) {
  at += d.chance(.03) ? d.int(8 * 36e5) : d.int(4e4);
  let x = d.int(total); for (const [w, f] of OPS) if ((x -= w) < 0) { await f(); break; }
  if (i % 60 === 59) for (const k of kinds) await both(`report: ${k}`, a => a.reports(now())[k]());
}
for (const c of ['orgs', 'users', 'groups', 'members', 'roles', 'bindings', 'sessions', 'tokens', 'limits', 'windows', 'audit', 'heads', 'signing', 'invites']) {
  const [a, b] = await Promise.all(SIDES.map(s => app[s].c[c].find({}, ['members', 'invites'].includes(c) ? { projection: { _id: 0 } } : {}).sort(c === 'members' ? { user: 1, group: 1 } : c === 'invites' ? { org: 1, email: 1 } : { _id: 1 }).toArray()));
  book.compare(`stored: ${c} count`, a.length, b.length);
  for (let i = 0; i < a.length; i++) { const f = ['members', 'invites'].includes(c) ? sorted : x => x; book.compare(`stored: ${c}`, f(plain(a[i])), f(plain(b[i] ?? null))); };
  await both(`indexes: ${c}`, a => a.c[c].indexes()); await both(`validate: ${c}`, async a => { const v = await a.db.command({ validate: c, full: true }); delete v.keysPerIndex['profile.$**_1']; /* MongoDB counts notes on arrays there, too */ return [v.valid, v.nrecords, sorted(v.keysPerIndex), v.errors]; });
}
await new Promise(r => setTimeout(r, 1500));
const clean = e => { const x = structuredClone(e); if (x.ns?.coll === 'members' || x.ns?.coll === 'roles') { delete x.documentKey; if (x.fullDocumentBeforeChange) delete x.fullDocumentBeforeChange._id; x.fullDocumentBeforeChange = sorted(x.fullDocumentBeforeChange); } return x; };
book.compare('number of events', events.mongodb.length, events.kalkidb.length);
for (let i = 0; i < events.mongodb.length; i++) book.compare(`event: ${events.mongodb[i].operationType} ${events.mongodb[i].ns?.coll}`, clean(events.mongodb[i]), clean(events.kalkidb[i] ?? {}));
book.report(); if (process.env.TALLY) console.log(tally); for (const [k, t] of Object.entries(tally)) if (!t.ok && k !== 'role ids') console.log(`never worked on either: ${k} ${JSON.stringify(t)}`); console.log(`${((Date.now() - t0) / 1000).toFixed(0)} s, ${events.mongodb.length} events, ${S.users.length} users, ${S.sessions.length} sessions`);
if (!process.env.KEEP) for (const s of SIDES) await clients[s].db(NAME).dropDatabase();
process.exit(0);
