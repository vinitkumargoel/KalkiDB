// Database users with random custom roles, roles inside roles across databases, and random commands: who may do what, on both servers.
// node rights.js [seed] [seconds]
import { EJSON, open, dice, Book, attempt, Binary, UUID, Timestamp, Long, ObjectId, sorted } from './lib.js';

const seed = Number(process.argv[2] ?? 1), seconds = Number(process.argv[3] ?? 45), d = dice(seed * 7919), book = new Book(`rights ${seed}`);
const SIDES = ['mongodb', 'kalkidb'], A = `ra${seed}`, B = `rb${seed}`, DBS = [A, B], P = `r${seed}_`;
const COLLS = ['users', 'sessions', 'audit', 'open', 'joined', 'pings', 'nothere', 'system.views'];
const boss = {}; for (const s of SIDES) boss[s] = await open(s);
const as = (who, db, cmd, o) => s => (who[s]).db(db).command(cmd, o);

const ACTIONS = ['find', 'insert', 'update', 'remove', 'listCollections', 'listIndexes', 'createCollection', 'createIndex', 'dropIndex', 'dropCollection', 'collMod', 'collStats', 'dbStats', 'changeStream', 'killCursors', 'killAnyCursor', 'renameCollectionSameDB', 'convertToCapped', 'validate', 'indexStats', 'planCacheRead', 'planCacheWrite', 'planCacheIndexFilter', 'bypassDocumentValidation', 'viewUser', 'viewRole', 'createUser', 'createRole', 'dropUser', 'dropRole', 'grantRole', 'revokeRole', 'changePassword', 'changeCustomData', 'changeOwnPassword', 'changeOwnCustomData', 'enableProfiler', 'dropDatabase', 'setAuthenticationRestriction', 'dbHash', 'compact', 'reIndex', 'performRawDataOperations', 'analyze', 'collStats', 'storageDetails', 'useUUID'];
const CLUSTER = ['inprog', 'killop', 'serverStatus', 'listDatabases', 'listSessions', 'killAnySession', 'impersonate', 'top', 'hostInfo', 'getParameter', 'setParameter', 'replSetGetStatus', 'listCursors', 'killAnyCursor', 'connPoolStats', 'appendOplogNote', 'fsync', 'useUUID', 'getDefaultRWConcern', 'queryStatsRead', 'queryStatsReadTransformed', 'getClusterParameter', 'listClusterCatalog', 'bypassWriteBlockingMode', 'find'];
const COMMON = ['find', 'find', 'insert', 'update', 'remove'];
const privilege = home => {
  const db = home === 'admin' ? d.pick([A, B, A, B, '', 'admin']) : home;
  if (home === 'admin' && d.chance(.15)) return { resource: { cluster: true }, actions: d.some(CLUSTER, 1 + d.int(4)) };
  if (home === 'admin' && d.chance(.05)) return { resource: d.pick([{ db, system_buckets: d.pick(COLLS) }, { anyResource: true }]), actions: d.some(ACTIONS, 1 + d.int(3)) };
  return { resource: { db, collection: d.chance(.25) ? '' : d.pick(COLLS) }, actions: [...new Set([...d.some(COMMON, d.int(4)), ...d.some(ACTIONS, d.int(5) + 1)])] };
};
const roles = [], people = [], BUILT = ['read', 'readWrite', 'dbAdmin', 'userAdmin', 'dbOwner'], BUILTADMIN = ['readAnyDatabase', 'clusterMonitor', 'backup', 'dbAdminAnyDatabase', 'userAdminAnyDatabase', 'readWriteAnyDatabase', 'hostManager', 'restore', 'enableSharding', 'clusterManager'];
const someRoles = (home, n) => Array.from({ length: n }, () => { const l = roles.filter(r => home === 'admin' || r.db === home); return d.chance(.72) && l.length ? d.pick(l) : home === 'admin' && d.chance(.3) ? { role: d.pick(BUILTADMIN), db: 'admin' } : { role: d.pick(BUILT), db: home === 'admin' ? d.pick(DBS) : home }; });

async function reset() {
  for (const s of SIDES) {
    for (const n of DBS) { const db = boss[s].db(n); await db.dropDatabase(); await db.command({ dropAllUsersFromDatabase: 1 }); await db.command({ dropAllRolesFromDatabase: 1 }); }
    const ad = boss[s].db('admin'); for (const u of (await ad.command({ usersInfo: 1 })).users) if (u.user.startsWith(P)) await ad.command({ dropUser: u.user }); for (const r of (await ad.command({ rolesInfo: 1 })).roles) if (r.role.startsWith(P)) await ad.command({ dropRole: r.role });
    for (const n of DBS) {
      const db = boss[s].db(n);
      await db.createCollection('users', { validator: { login: { $type: 'string' } } });
      await db.collection('users').insertMany([1, 2, 3].map(i => ({ _id: i, login: `u${i}`, org: i % 2, secret: `s${i}` }))); await db.collection('users').createIndex({ org: 1 });
      await db.collection('sessions').insertMany([1, 2, 3, 4].map(i => ({ _id: i, user: 1 + i % 3, up: i - 1 }))); await db.collection('audit').insertOne({ _id: 1, what: 'x' });
      await db.createCollection('open', { viewOn: 'sessions', pipeline: [{ $match: { user: { $gt: 1 } } }] });
      await db.createCollection('joined', { viewOn: 'open', pipeline: [{ $lookup: { from: 'users', localField: 'user', foreignField: '_id', as: 'u' } }] });
      await db.createCollection('pings', { timeseries: { timeField: 't', metaField: 'm' } }); await db.collection('pings').insertOne({ _id: 1, t: new Date(0), m: 1 });
    }
  }
}
await reset();
const info = r => ({ rolesInfo: { role: r.role, db: r.db }, showPrivileges: true, showAuthenticationRestrictions: true });
/** Orders do not count here, nor what an error repeats of the command. */
const setsOf = x => JSON.parse(JSON.stringify(x).replace(/, (txnNumber|\$clusterTime|\$readPreference): .*?\$db:/g, ', $db:'), (k, v) => (Array.isArray(v) && !['write', 'steps'].includes(k) ? [...v].sort((a, b) => JSON.stringify(a) < JSON.stringify(b) ? -1 : 1) : k === 'userId' ? 0 : v));
const text = (a, b) => JSON.stringify(a) < JSON.stringify(b) ? -1 : 1;
const bothSets = async (name, f, note) => { const [a, b] = await Promise.all(SIDES.map(s => attempt(() => f(s)))); book.compare(name, setsOf(a), setsOf(b), note); return a.error === undefined && b.error === undefined; };
const bossSays = (name, db, cmd) => bothSets(`boss: ${name}`, s => boss[s].db(db).command(cmd), cmd);

async function addRole() { const db = d.pick([A, B, 'admin', 'admin']), role = `${P}${db === 'admin' ? 'x' : 'l'}${roles.length}`; const cmd = { createRole: role, privileges: Array.from({ length: d.int(4) }, () => privilege(db)), roles: someRoles(db, d.int(3)) }; if (await bossSays('createRole', db, cmd)) roles.push({ role, db }); }
async function addPerson() {
  const db = d.pick([A, B, 'admin', 'admin']), user = `${P}u${people.length}`; if (!await bossSays('createUser', db, { createUser: user, pwd: 'pw', roles: someRoles(db, d.int(4)), customData: { n: 1 } })) return;
  const who = { user, db }; for (const s of SIDES) who[s] = await open(s, user, 'pw', { maxPoolSize: 1 }, `&authSource=${db}`); people.push(who);
  await bothSets('connectionStatus', s => who[s].db(A).command({ connectionStatus: 1, showPrivileges: true }).then(({ uuid, ...r }) => r));
}
for (let i = 0; i < 14; i++) await addRole(); for (let i = 0; i < 10; i++) await addPerson();

const coll = () => d.chance(.8) ? d.pick(COLLS.slice(0, 6)) : d.pick(COLLS), otherDb = () => d.pick([...DBS, ...DBS, 'admin', 'nodb']);
const from = () => (d.chance(.12) ? { db: otherDb(), coll: coll() } : coll());
function stages(depth = 0) {
  const inner = () => (depth < 2 && d.chance(.5) ? stages(depth + 1) : [{ $match: {} }]), out = [];
  for (let n = 1 + d.int(2); n--;) out.push(...d.pick([
    () => [{ $match: { _id: { $gt: d.int(3) } } }], () => [{ $lookup: { from: coll(), pipeline: inner(), as: 'x' } }], () => [{ $lookup: { from: coll(), localField: 'user', foreignField: '_id', as: 'y' } }],
    () => [{ $unionWith: { coll: coll(), pipeline: inner() } }], () => [{ $unionWith: coll() }], () => [{ $graphLookup: { from: coll(), startWith: '$_id', connectFromField: 'up', connectToField: '_id', as: 'g' } }],
    () => [{ $facet: { a: inner().filter(s => !s.$merge && !s.$out && !s.$facet), b: [{ $count: 'n' }] } }], () => [{ $project: { login: 1, user: 1 } }], () => [{ $lookup: { pipeline: [{ $documents: [{ a: 1 }] }], as: 'q' } }],
  ])());
  return out;
}
const lsid = () => ({ id: new UUID(Array.from({ length: 32 }, () => d.int(16).toString(16)).join('')) }), who = () => d.pick([d.pick(people).user, 'nobody']), anyRole = () => d.pick([...roles.map(r => r.role), 'read', 'readWrite', 'root']);
const COMMANDS = {
  find: () => ({ find: coll(), sort: { _id: 1 } }), aggregate: () => ({ aggregate: coll(), pipeline: [...stages(), { $sort: { _id: 1 } }], cursor: {} }),
  merge: () => ({ aggregate: coll(), pipeline: [{ $match: { _id: 1 } }, { $project: { login: 'm' } }, { $merge: { into: { db: d.pick(DBS), coll: d.pick(['audit', 'nothere', 'open', 'users']) }, whenMatched: d.pick(['merge', 'replace', 'keepExisting', 'fail', [{ $set: { m: 1 } }]]), whenNotMatched: d.pick(['insert', 'discard', 'fail']) } }], cursor: {}, ...(d.chance(.3) && { bypassDocumentValidation: true }) }),
  out: () => ({ aggregate: coll(), pipeline: [...stages(1), { $out: d.pick(['made', { db: d.pick(DBS), coll: 'made' }]) }], cursor: {} }),
  count: () => ({ count: coll() }), distinct: () => ({ distinct: coll(), key: 'user' }), insert: () => ({ insert: coll(), documents: [{ _id: 100 + d.int(20), login: d.pick(['z', 5]) }], ...(d.chance(.3) && { bypassDocumentValidation: true }) }),
  update: () => ({ update: coll(), updates: [{ q: { _id: d.int(8) }, u: d.pick([{ $set: { login: 'w' } }, [{ $set: { k: 1 } }], { login: 'r' }]), upsert: d.chance(.4) }] }), delete: () => ({ delete: coll(), deletes: [{ q: { _id: 100 + d.int(20) }, limit: 1 }] }),
  findAndModify: () => ({ findAndModify: coll(), query: { _id: d.int(130) }, ...d.pick([{ remove: true }, { update: { $set: { login: 'f' } }, upsert: true }, { update: { $set: { login: 'f' } }, new: true }, { update: { $set: { login: 'f' } }, fields: { secret: 1 } }]) }),
  bulkWrite: () => ({ $admin: true, bulkWrite: 1, ops: Array.from({ length: 1 + d.int(3) }, () => { const i = d.int(3); return d.pick([{ insert: i, document: { _id: 200 + d.int(20), login: 'b' } }, { update: i, filter: { _id: 1 }, updateMods: { $set: { b: 1 } }, upsert: d.chance(.3) }, { delete: i, filter: { _id: 210 } }]); }), nsInfo: [0, 1, 2].map(i => ({ ns: `${d.pick(DBS)}.${['users', 'audit', 'sessions'][i]}` })) }),
  explain: () => ({ explain: d.pick([{ find: coll() }, { aggregate: coll(), pipeline: stages(1), cursor: {} }, { update: coll(), updates: [{ q: { _id: 1 }, u: { $set: { a: 1 } }, upsert: true }] }, { delete: coll(), deletes: [{ q: {}, limit: 1 }] }, { count: coll() }, { distinct: coll(), key: 'a' }]), verbosity: 'queryPlanner', $quiet: true }),
  listCollections: () => ({ listCollections: 1, ...(d.chance(.7) && { nameOnly: true, authorizedCollections: d.chance(.8) }) }), listDatabases: () => ({ $admin: true, listDatabases: 1, nameOnly: true, filter: { name: { $in: DBS } }, ...(d.chance(.6) && { authorizedDatabases: d.chance(.5) }) }),
  listIndexes: () => ({ listIndexes: coll() }), createIndexes: () => ({ createIndexes: d.pick(['users', 'sessions', 'nothere']), indexes: [{ key: { w: 1 }, name: 'w' }] }), dropIndexes: () => ({ dropIndexes: coll(), index: 'w' }), collMod: () => ({ collMod: d.pick(['users', 'open', 'joined']), ...d.pick([{ validationLevel: 'strict' }, { viewOn: 'sessions', pipeline: [{ $match: { user: { $gt: 1 } } }] }, { viewOn: 'audit', pipeline: [{ $unionWith: 'users' }] }, {}]) }),
  createView: () => ({ create: `v${d.int(4)}`, viewOn: coll(), pipeline: stages(1) }), create: () => ({ create: `n${d.int(3)}` }), createTs: () => ({ create: `t${d.int(2)}`, timeseries: { timeField: 't' } }), drop: () => ({ drop: d.pick(['v0', 'v1', 'v2', 'v3', 'n0', 'n1', 'n2', 't0', 't1', 'made', 'nothere']) }),
  rename: () => { const db = d.pick(DBS); return { $admin: true, renameCollection: `${db}.${d.pick(['n0', 'made', 'v1'])}`, to: `${d.chance(.85) ? db : d.pick(DBS)}.${d.pick(['n1', 'n2', 'made'])}`, ...(d.chance(.4) && { dropTarget: true }) }; },
  collStats: () => ({ collStats: coll(), $quiet: true }), dbStats: () => ({ dbStats: 1, $quiet: true }), validate: () => ({ validate: coll(), $quiet: true }), dbHash: () => ({ dbHash: 1, $quiet: true }), profile: () => ({ profile: -1, $quiet: true }), indexStats: () => ({ aggregate: coll(), pipeline: [{ $indexStats: {} }, { $count: 'n' }], cursor: {} }), storageStats: () => ({ aggregate: coll(), pipeline: [{ $collStats: { [d.pick(['count', 'latencyStats', 'storageStats'])]: {} } }, { $project: { ns: 1, count: 1 } }], cursor: {}, $quiet: true }), planCache: () => ({ aggregate: coll(), pipeline: [{ $planCacheStats: {} }, { $match: { no: 1 } }], cursor: {} }), planCacheClear: () => ({ planCacheClear: coll() }),
  changeStream: () => ({ aggregate: d.pick([coll(), 1]), pipeline: [{ $changeStream: d.chance(.2) ? { fullDocument: 'updateLookup' } : {} }], cursor: {}, $quiet: true }), clusterStream: () => ({ $admin: true, aggregate: 1, pipeline: [{ $changeStream: { allChangesForCluster: true } }], cursor: {}, $quiet: true }),
  currentOp: () => ({ $admin: true, aggregate: 1, pipeline: [{ $currentOp: d.pick([{}, { allUsers: true }, { allUsers: false }, { idleSessions: true, allUsers: true }]) }, { $match: { no: 1 } }], cursor: {} }), sessions: () => ({ $db: 'config', aggregate: 'system.sessions', pipeline: [{ $listSessions: d.pick([{}, { allUsers: true }, { users: [{ user: who(), db: A }] }]) }, { $match: { no: 1 } }], cursor: {} }), localSessions: () => ({ aggregate: 1, pipeline: [{ $listLocalSessions: d.pick([{}, { allUsers: true }, { users: [{ user: who(), db: A }] }]) }, { $match: { no: 1 } }], cursor: {} }),
  killSessions: () => ({ killSessions: [lsid()] }), killAllSessions: () => ({ killAllSessions: [{ user: who(), db: d.pick(DBS) }] }), killByPattern: () => ({ killAllSessionsByPattern: [d.pick([{ lsid: { ...lsid(), uid: new Binary(Buffer.alloc(32)) } }, { users: [{ user: who(), db: A }] }, { uid: new Binary(Buffer.alloc(32)) }])] }), killCursors: () => ({ killCursors: coll(), cursors: [Long.fromNumber(12345)] }), getMore: () => ({ getMore: Long.fromNumber(12345), collection: coll() }), killOp: () => ({ $admin: true, killOp: 1, op: 999999999 }),
  usersInfo: () => ({ usersInfo: d.pick([1, who(), { user: who(), db: d.pick(DBS) }, [who(), who()]]), ...(d.chance(.3) && { showPrivileges: true }) }), rolesInfo: () => ({ rolesInfo: d.pick([1, anyRole(), { role: anyRole(), db: d.pick([...DBS, 'admin']) }]), ...(d.chance(.3) && { showPrivileges: true }) }),
  createUser: () => ({ createUser: `tmp${d.int(3)}`, pwd: 'x', roles: someRoles(d.pick(['admin', A, B]), d.int(3)), mechanisms: ['SCRAM-SHA-256'] }), dropUser: () => ({ dropUser: `tmp${d.int(3)}` }), updateUser: () => ({ updateUser: `tmp${d.int(3)}`, ...d.pick([{ pwd: 'y', mechanisms: ['SCRAM-SHA-256'] }, { customData: { a: 1 } }, { roles: someRoles(A, 1) }, { authenticationRestrictions: [] }]) }),
  grantUser: () => ({ [d.pick(['grantRolesToUser', 'revokeRolesFromUser'])]: `tmp${d.int(3)}`, roles: someRoles(d.pick(['admin', A, B]), 1 + d.int(2)) }), createRole: () => ({ createRole: `tr${d.int(3)}`, privileges: d.chance(.6) ? [privilege(d.pick([A, B]))] : [], roles: someRoles(d.pick([A, B]), d.int(2)) }), dropRole: () => ({ dropRole: `tr${d.int(3)}` }), updateRole: () => ({ updateRole: `tr${d.int(3)}`, ...d.pick([{ privileges: [privilege(d.pick(DBS))] }, { roles: someRoles(d.pick(DBS), 1) }]) }), grantRole: () => ({ [d.pick(['grantRolesToRole', 'revokeRolesFromRole'])]: `tr${d.int(3)}`, roles: someRoles(d.pick(DBS), 1) }), grantPriv: () => ({ [d.pick(['grantPrivilegesToRole', 'revokePrivilegesFromRole'])]: `tr${d.int(3)}`, privileges: [privilege(d.pick(DBS))] }),
  mapReduce: () => ({ mapReduce: coll(), map: 'function(){emit(1,1)}', reduce: 'function(k,v){return v.length}', out: d.pick([{ inline: 1 }, 'made', { merge: 'made', db: B }, { replace: 'made' }]) }), serverStatus: () => ({ serverStatus: 1, $quiet: true }), getParameter: () => ({ $admin: true, getParameter: 1, ttlMonitorSleepSecs: 1 }), replStatus: () => ({ $admin: true, replSetGetStatus: 1, $quiet: true }), rwc: () => ({ $admin: true, getDefaultRWConcern: 1, $quiet: true }), top: () => ({ $admin: true, top: 1, $quiet: true }), hostInfo: () => ({ $admin: true, hostInfo: 1, $quiet: true }), listCatalog: () => ({ aggregate: d.pick([coll(), 1]), pipeline: [{ $listCatalog: {} }, { $match: { no: 1 } }], cursor: {} }), clusterCatalog: () => ({ aggregate: 1, pipeline: [{ $listClusterCatalog: {} }, { $match: { no: 1 } }], cursor: {} }), queryStats: () => ({ $admin: true, aggregate: 1, pipeline: [{ $queryStats: d.pick([{}, { transformIdentifiers: { algorithm: 'hmac-sha-256', hmacKey: new Binary(Buffer.alloc(32), 8) } }]) }, { $match: { no: 1 } }], cursor: {} }), analyze: () => ({ analyze: d.pick(['users', 'open']), $quiet: true }), compact: () => ({ compact: d.pick(['nothere', 'open']), $quiet: true }), dataSize: () => ({ dataSize: `${d.pick(DBS)}.${coll()}`, $quiet: true }), rawFind: () => ({ find: 'pings', rawData: true, $quiet: true }), buckets: () => ({ find: 'system.buckets.pings', $quiet: true }), oplogNote: () => ({ $admin: true, appendOplogNote: 1, data: { a: 1 }, $quiet: true }), dropDatabase: () => ({ $db: 'nodb', dropDatabase: 1 }), convertToCapped: () => ({ convertToCapped: 'n0', size: 4096 }), cluster: () => ({ $admin: true, getClusterParameter: 'changeStreamOptions', $quiet: true }), byUuid: () => ({ find: new UUID('00000000-0000-4000-8000-000000000001') }), inProfile: () => ({ find: 'system.profile' }), systemUsers: () => ({ $admin: true, find: d.pick(['system.users', 'system.roles', 'system.version']), projection: { _id: 1 }, $quiet: true }),
};
const names = Object.keys(COMMANDS), trouble = d;
const txn = async (who, s, db, cmds) => { const x = who[s].startSession(); try { x.startTransaction(); const out = []; for (const c of cmds) out.push(await attempt(() => who[s].db(db).command(c, { session: x }))); out.push(await attempt(async () => { await x.commitTransaction(); return { committed: 1 }; })); return out; } finally { await x.endSession().catch(() => 0); } };
/** Both hold the same, or else MongoDB's documents are copied, so that one difference is told once. */
async function level(after) {
  for (const n of DBS) for (const c of ['users', 'sessions', 'audit', 'made', 'nothere']) {
    const [a, b] = await Promise.all(SIDES.map(s => boss[s].db(n).collection(c).find().sort({ _id: 1 }).toArray().catch(e => { if (e.code === 166) return []; throw e; })));
    if (!book.compare(`stored ${c}`, setsOf(EJSON.serialize(a)), setsOf(EJSON.serialize(b)), after)) { await boss.kalkidb.db(n).collection(c).deleteMany({}); if (a.length) await boss.kalkidb.db(n).collection(c).insertMany(a, { bypassDocumentValidation: true }); }
  }
}
const until = Date.now() + seconds * 1000; let n = 0, allowed = 0; const tally = {};
while (Date.now() < until) {
  n++;
  const x = d.next();
  if (x < .01) { const r = d.pick(roles); await bossSays('change a role', r.db, d.pick([() => ({ grantPrivilegesToRole: r.role, privileges: [privilege(r.db)] }), () => ({ revokePrivilegesFromRole: r.role, privileges: [privilege(r.db)] }), () => ({ grantRolesToRole: r.role, roles: someRoles(r.db, 1) }), () => ({ revokeRolesFromRole: r.role, roles: someRoles(r.db, 1) }), () => ({ updateRole: r.role, privileges: [privilege(r.db), privilege(r.db)] })])()); await bossSays('rolesInfo', r.db, info(r)); continue; }
  if (x < .015) { const p = d.pick(people); await bossSays('change a user', p.db, d.chance(.5) ? { grantRolesToUser: p.user, roles: someRoles(p.db, 1) } : { updateUser: p.user, roles: someRoles(p.db, 1 + d.int(3)) }); await bothSets('connectionStatus', s => p[s].db(A).command({ connectionStatus: 1, showPrivileges: true }).then(({ uuid, ...r }) => r)); continue; }
  if (x < .018 && roles.length < 40) { await addRole(); continue; }
  if (x < .02 && roles.length > 12) { const i = d.int(roles.length), [r] = roles.splice(i, 1); await bossSays('dropRole', r.db, { dropRole: r.role }); for (const p of people.slice(0, 3)) await bothSets('connectionStatus after dropRole', s => p[s].db(A).command({ connectionStatus: 1, showPrivileges: true }).then(({ uuid, ...r }) => r)); continue; }
  const p = d.pick(people), name = d.pick(names), db0 = d.pick(DBS);
  if (x < .04) { const cmds = [0, 1, 2].map(() => COMMANDS[d.pick(['find', 'aggregate', 'insert', 'update', 'delete', 'findAndModify', 'count', 'distinct'])]()); const [a, b] = await Promise.all(SIDES.map(s => txn(p, s, db0, cmds))); for (let i = 0; i < a.length; i++) { const x = setsOf(a[i]), y = setsOf(b[i]); if (!book.compare(`transaction: ${Object.keys(cmds[i] ?? { commit: 1 })[0]} ${x.error ?? 'ok'}/${y.error ?? 'ok'}`, x, y, { user: p.user, db0, i, cmds, a: a.map(e => e.error ?? 'ok'), b: b.map(e => e.error ?? 'ok') })) break; } await level(); continue; }
  const { $admin, $db, $quiet, ...cmd } = COMMANDS[name](), db = $admin ? 'admin' : $db ?? db0;
  const [a, b] = await Promise.all(SIDES.map(s => attempt(() => as(p, db, cmd)(s))));
  const cut = v => { if ($quiet && v.error === undefined) return 'allowed'; const x = setsOf(JSON.parse(JSON.stringify(v).replace(/"\$uuid":"[^"]*"|"\$binary":\{[^}]*\}/g, '"id":0').replace(/"id":\{"\$numberLong":"[^"]*"\}/g, '"id":0'))); if (name === 'listCollections' && x.cursor) x.cursor.firstBatch = x.cursor.firstBatch.filter(c => c.name !== 'system.views'); return x; };
  tally[name] ??= [0, 0]; tally[name][a.error === 13 ? 0 : 1]++;
  if (a.error !== 13) allowed++;
  const right = a.error === 13 && b.error === undefined ? 'KALKIDB ALLOWS ' : b.error === 13 && a.error === undefined ? 'KALKIDB REFUSES ' : (a.error === 13) !== (b.error === 13) ? 'other error ' : '';
  const roles_ = right.startsWith('KALKIDB') && !['sessions', 'localSessions'].includes(name) ? (await Promise.all(SIDES.map(s => boss[s].db(p.db).command({ usersInfo: p.user })))).map(r => r.users[0]).map(u => [u.roles, u.inheritedRoles].map(l => (l ?? []).map(r => `${r.role}@${r.db}`).sort().join(' '))) : undefined;
  book.compare(`${right}${name} ${a.error ?? 'ok'}/${b.error ?? 'ok'}`, cut(a), cut(b), { user: p.user, db, cmd, roles: roles_ });
  if (a.error !== b.error || n % 200 === 0) await level({ user: p.user, db, cmd });
}
book.report(Number(process.env.WIDTH ?? 900)); console.log(`${n} commands, ${allowed} were allowed`); if (process.env.TALLY) console.log(tally);
await reset(); process.exit(0);
