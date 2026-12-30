// Sign-in methods, and what open connections, cursors, streams and transactions may still do while users and roles change under them.
// node signin.js [seed] [steps]
import { MongoClient } from 'mongodb';
import { open, uri, dice, Book, attempt, plain, CERTS, PORTS, UUID, Long } from './lib.js';

const seed = Number(process.argv[2] ?? 1), steps = Number(process.argv[3] ?? 700), d = dice(seed * 104729), book = new Book(`sign-in ${seed}`);
const SIDES = ['mongodb', 'kalkidb'], A = `sa${seed}`, B = `sb${seed}`, boss = {}, P = `s${seed}_`;
for (const s of SIDES) boss[s] = await open(s);
const X509 = { service: 'CN=token-service,OU=services,O=platform', roles: 'CN=from-certificate,OU=services,O=platform' };
const users = [[`${P}anna`, A], [`${P}bob`, A], [`${P}anna`, B], [`${P}carl`, 'admin'], [X509.service, '$external']], role = `${P}role`, sub = `${P}sub`;
const quiet = (s, db, c) => boss[s].db(db).command(c).catch(() => 0);
async function reset(s) {
  for (const n of [A, B]) { await boss[s].db(n).dropDatabase(); await quiet(s, n, { dropAllUsersFromDatabase: 1 }); await quiet(s, n, { dropAllRolesFromDatabase: 1 }); await boss[s].db(n).collection('c').insertMany(Array.from({ length: 30 }, (_, i) => ({ _id: i, n: i }))); await boss[s].db(n).collection('d').insertOne({ _id: 1 }); }
  for (const [u, db] of users) await quiet(s, db, { dropUser: u }); for (const r of [role, sub]) await quiet(s, 'admin', { dropRole: r });
  await boss[s].db('admin').command({ createRole: sub, privileges: [{ resource: { db: A, collection: 'c' }, actions: ['find', 'changeStream'] }], roles: [] });
  await boss[s].db('admin').command({ createRole: role, privileges: [{ resource: { db: A, collection: 'c' }, actions: ['insert', 'update'] }], roles: [sub] });
}
for (const s of SIDES) { await boss[s].db('admin').command({ killAllSessionsByPattern: [] }).catch(() => 0); await reset(s); }
const both = (name, f, note) => book.both(name, f, note);
const ROLES = () => d.some([{ role, db: 'admin' }, { role: sub, db: 'admin' }, { role: 'read', db: A }, { role: 'readWrite', db: A }, { role: 'read', db: B }, { role: 'dbAdmin', db: A }, { role: 'clusterMonitor', db: 'admin' }], d.int(3));
const RESTRICT = () => d.pick([[], [], [], [{ clientSource: ['127.0.0.1'] }], [{ clientSource: ['10.0.0.0/8'] }], [{ serverAddress: ['127.0.0.1'] }], [{ clientSource: ['10.0.0.1', '127.0.0.0/30'], serverAddress: ['127.0.0.1'] }], [{ clientSource: ['::1'] }, { clientSource: ['127.0.0.1'] }]]);
const pws = ['pw1', 'pw2', 'pässwörd\u00a0x', 'ﬁ①', '😀 long '.repeat(20)];

const link = (s, u, db, pw, how, extra = {}) => new MongoClient(`mongodb://127.0.0.1:${PORTS[s]}/?directConnection=true&serverSelectionTimeoutMS=5000`, { maxPoolSize: 1, connectTimeoutMS: 3000, monitorCommands: false, ...(how === 'MONGODB-X509' ? { authMechanism: how, authSource: '$external', auth: extra.name ? { username: extra.name } : undefined, tls: true, tlsCAFile: `${CERTS}/ca.pem`, tlsCertificateKeyFile: `${CERTS}/${extra.cert ?? 'service'}.pem`, tlsAllowInvalidHostnames: true } : { auth: { username: u, password: pw }, authSource: db, ...(how && { authMechanism: how }), ...(extra.tls && { tls: true, tlsCAFile: `${CERTS}/ca.pem`, tlsAllowInvalidHostnames: true }) }) });
const conns = []; let made = 0;
async function connect() {
  const [u, db] = d.pick(users), pw = d.pick(pws.slice(0, d.pick([1, 2, 5]))), how = db === '$external' ? 'MONGODB-X509' : d.pick([undefined, 'SCRAM-SHA-1', 'SCRAM-SHA-256']), extra = { tls: d.chance(.3), cert: d.pick(['service', 'service', 'service', 'roles', 'stranger', 'expired']), name: d.pick([undefined, undefined, X509.service, X509.roles]) };
  const c = {}, r = {};
  await Promise.all(SIDES.map(async s => { r[s] = await attempt(async () => { const k = link(s, u, db, pw, how, extra); try { await k.connect(); await k.db('admin').command({ ping: 1 }); } catch (e) { await k.close().catch(() => 0); throw e; } c[s] = k; const { authInfo } = await k.db('admin').command({ connectionStatus: 1, showPrivileges: true }); return { users: authInfo.authenticatedUsers, roles: authInfo.authenticatedUserRoles.map(x => `${x.role}@${x.db}`).sort(), n: authInfo.authenticatedUserPrivileges.length }; }); }));
  const net = v => (v.error && /Socket|Network|ServerSelection/.test(`${v.error}`) ? { error: 'network' } : v);
  book.compare(`sign in ${how ?? 'default'}`, net(r.mongodb), net(r.kalkidb), { u, db, pw: pws.indexOf(pw), how, extra });
  if (c.mongodb && c.kalkidb) conns.push({ id: made++, u, db, c, cursors: [], txn: null, streams: [] }); else for (const s of SIDES) await c[s]?.close();
  if (conns.length > 9) { const k = conns.splice(d.int(3), 1)[0]; for (const s of SIDES) await k.c[s].close(); }
}
const admin = (name, db, cmd) => both(`boss: ${name}`, s => boss[s].db(db).command(cmd), cmd);
const DO = {
  user: () => { const [u, db] = d.pick(users), ext = db === '$external', cmd = { createUser: u, ...(!ext && { pwd: d.pick(pws.slice(0, 2)) }), roles: ROLES(), ...(d.chance(.3) && { authenticationRestrictions: RESTRICT() }), ...(!ext && d.chance(.3) && { mechanisms: [d.pick(['SCRAM-SHA-1', 'SCRAM-SHA-256'])] }) }; return admin('createUser', db, cmd); },
  drop: () => { const [u, db] = d.pick(users); return admin('dropUser', db, { dropUser: u }); },
  change: () => { const [u, db] = d.pick(users); return admin('updateUser', db, { updateUser: u, ...d.pick([{ roles: ROLES() }, { roles: ROLES() }, ...(db === '$external' ? [] : [{ pwd: d.pick(pws) }]), { authenticationRestrictions: RESTRICT() }, { customData: { x: d.int(5) } }]) }); },
  grant: () => { const [u, db] = d.pick(users); return admin('grant or revoke', db, { [d.pick(['grantRolesToUser', 'revokeRolesFromUser'])]: u, roles: ROLES().concat({ role: 'read', db: B }) }); },
  role: () => admin('change a role', 'admin', d.pick([{ updateRole: role, roles: d.chance(.5) ? [sub] : [] }, { updateRole: sub, authenticationRestrictions: RESTRICT() }, { [d.pick(['grantPrivilegesToRole', 'revokePrivilegesFromRole'])]: sub, privileges: [{ resource: { db: A, collection: 'c' }, actions: [d.pick(['find', 'remove', 'changeStream', 'killCursors'])] }] }, { dropRole: sub }, { createRole: sub, privileges: [{ resource: { db: A, collection: 'c' }, actions: ['find', 'changeStream'] }], roles: [] }])),
};
const on = f => { const k = d.pick(conns); return k && f(k); }, S = (k, s) => (k.txn ? { session: k.txn[s] } : {});
const cmd = (name, make) => () => on(k => { const c = make(k), db = d.pick([A, A, B]); return both(`${name}${k.txn ? ' in a transaction' : ''}`, s => k.c[s].db(db).command(k.txn ? c : { ...c, maxTimeMS: 400 }, S(k, s)).then(({ users, ...r }) => (users ? { users: users.map(({ userId, ...u }) => u) } : r)), { who: [k.u, k.db], db, c }); });
const USE = {
  find: cmd('find', () => ({ find: d.pick(['c', 'd']), filter: { _id: { $lt: 3 } }, sort: { _id: 1 } })), insert: cmd('insert', () => ({ insert: 'c', documents: [{ _id: 1000 + made * 1000 + d.int(900) }] })), update: cmd('update', () => ({ update: 'c', updates: [{ q: { _id: d.int(30) }, u: { $inc: { z: 1 } } }] })), remove: cmd('remove', () => ({ delete: 'c', deletes: [{ q: { _id: 1000 + d.int(9000) }, limit: 1 }] })), status: cmd('usersInfo of oneself', k => ({ usersInfo: k.u })),
  mine: () => on(k => k.db.startsWith('$') ? 0 : both('own password or data', s => k.c[s].db(k.db).command({ updateUser: k.u, ...(k.id % 2 ? { pwd: 'pw1' } : { customData: { me: 1 } }) }))),
  open: () => on(async k => { const db = d.pick([A, A, B]), r = {}, cur = {}; for (const s of SIDES) r[s] = await attempt(async () => { const x = await k.c[s].db(db).command({ find: 'c', sort: { _id: 1 }, batchSize: 2 }, S(k, s)); cur[s] = x.cursor.id; return x.cursor.firstBatch; }); book.compare('open a cursor', r.mongodb, r.kalkidb, { who: [k.u, k.db] }); if (cur.mongodb && cur.kalkidb) k.cursors.push({ db, cur, txn: k.txn }); }),
  more: () => on(async k => { const q = d.chance(.25) ? d.pick(conns) : k, i = d.int(q.cursors.length), x = q.cursors[i]; if (!x) return; const [a, b] = await both(`getMore ${q === k ? 'own' : q.u === k.u && q.db === k.db ? 'of the same user' : 'of another user'}`, async s => (await k.c[s].db(x.db).command({ getMore: Long.fromBigInt(BigInt(x.cur[s].toString())), collection: 'c', batchSize: 3 }, x.txn && x.txn === k.txn ? { session: x.txn[s] } : {})).cursor.nextBatch); if (a.error === 43 || b.error === 43) q.cursors.splice(i, 1); }),
  kill: () => on(async k => { const q = d.pick(conns), x = q.cursors.pop(); if (!x) return; await both(`killCursors ${q === k ? 'own' : 'of others'}`, async s => { const r = await k.c[s].db(x.db).command({ killCursors: 'c', cursors: [Long.fromBigInt(BigInt(x.cur[s].toString()))] }); return [r.cursorsKilled.length, r.cursorsNotFound.length, r.cursorsAlive.length]; }); }),
  begin: () => on(async k => { if (k.txn || k.cursors.length > 3) return; k.txn = {}; for (const s of SIDES) { k.txn[s] = k.c[s].startSession(); k.txn[s].startTransaction(); } }),
  end: () => on(async k => { if (!k.txn) return; const t = k.txn, c = d.chance(.7); k.txn = null; k.cursors = k.cursors.filter(x => x.txn !== t); await both(c ? 'commit' : 'abort', async s => { if (c) await t[s].commitTransaction(); else await t[s].abortTransaction(); return { done: 1 }; }); for (const s of SIDES) await t[s].endSession(); }),
  stream: () => on(async k => { if (k.txn) return; const r = {}, cur = {}; for (const s of SIDES) r[s] = await attempt(async () => { const x = await k.c[s].db(A).command({ aggregate: 'c', pipeline: [{ $changeStream: {} }], cursor: {} }); cur[s] = x.cursor.id; return 'open'; }); book.compare('open a stream', r.mongodb, r.kalkidb); if (cur.mongodb && cur.kalkidb) k.streams.push(cur); }),
  listen: () => on(async k => { const x = k.streams.pop(); if (!x || k.txn) return; await both('read a stream', async s => { const r = await k.c[s].db(A).command({ getMore: Long.fromBigInt(BigInt(x[s].toString())), collection: 'c', maxTimeMS: 50 }); return typeof r.cursor.nextBatch.length; }); }),
};
const weights = [[connect, 9], [DO.user, 4], [DO.drop, 2], [DO.change, 5], [DO.grant, 4], [DO.role, 4], [USE.find, 14], [USE.insert, 6], [USE.update, 6], [USE.remove, 3], [USE.status, 3], [USE.mine, 3], [USE.open, 9], [USE.more, 14], [USE.kill, 3], [USE.begin, 4], [USE.end, 5], [USE.stream, 3], [USE.listen, 4]];
for (let i = 0; i < 8; i++) await DO.user(); for (let i = 0; i < 8; i++) await connect();
const total = weights.reduce((n, w) => n + w[1], 0);
for (let i = 0; i < steps; i++) { let x = d.int(total); for (const [f, w] of weights) if ((x -= w) < 0) { if (process.env.TRACE) console.log(i, `${f}`.slice(0, 90)); await f(); break; } }
for (const k of conns) if (k.txn) for (const s of SIDES) await k.txn[s].abortTransaction().catch(() => 0);
for (const n of [A, B]) await both('stored', s => boss[s].db(n).collection('c').find().sort({ _id: 1 }).toArray());
await both('users', async s => (await boss[s].db('admin').command({ usersInfo: { forAllDBs: true }, showPrivileges: false, filter: { db: { $in: [A, B, '$external'] } } })).users.map(({ userId, mechanisms, roles, ...u }) => ({ ...u, mechanisms: mechanisms?.sort(), roles: roles.map(r => `${r.role}@${r.db}`).sort() })).sort((a, b) => (a._id < b._id ? -1 : 1)));
book.report(Number(process.env.WIDTH ?? 700)); for (const s of SIDES) { for (const k of conns) await k.c[s].close(); await reset(s); } process.exit(0);
