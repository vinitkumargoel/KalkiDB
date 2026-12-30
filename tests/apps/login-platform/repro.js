// Each difference found, as small as it gets, on both servers (python3 servers.py start).   node repro.js [number]
// Ends with 1 while any of them is there. 1 moves the clock of the server a year ahead for good: start the servers anew afterwards.
import net from 'node:net';
import { BSON, ClientEncryption } from 'mongodb';
import { open, attempt, Timestamp, Binary, UUID, PORTS } from './lib.js';

const SIDES = ['mongodb', 'kalkidb'], boss = {}, only = process.argv[2]; let differ = 0;
const P = (db, collection, ...actions) => ({ resource: { db, collection }, actions }), CLUSTER = (...actions) => ({ resource: { cluster: true }, actions });
for (const s of SIDES) {
  boss[s] = await open(s);
  for (const n of ['pa', 'pb']) { const db = boss[s].db(n); await db.dropDatabase(); await db.createCollection('c', { validator: { a: { $type: 'int' } } }); await db.collection('c').insertOne({ _id: 1, a: 1 }); await db.collection('zz').insertOne({ _id: 1 }); await db.createCollection('ts', { timeseries: { timeField: 't' } }); await db.createCollection('both', { viewOn: 'c', pipeline: [{ $unionWith: 'zz' }] }); }
}
/** A user who may do just that. */
async function who(s, privileges, roles = []) { const a = boss[s].db('admin'); await a.command({ dropUser: 'probe' }).catch(() => 0); await a.command({ dropRole: 'probe' }).catch(() => 0); await a.command({ createRole: 'probe', privileges, roles: [] }); await a.command({ createUser: 'probe', pwd: 'pw', roles: ['probe', ...roles] }); return open(s, 'probe', 'pw'); }
async function show(nr, title, f) {
  if (only && String(nr) !== only) return; const r = [];
  for (const s of SIDES) { const v = await attempt(() => f(s)); r.push(v?.error !== undefined ? `error ${v.error}: ${v.words.slice(0, 110)}` : JSON.stringify(BSON.EJSON.parse(JSON.stringify(v)))); }
  const same = r[0].replace(/:.*/, '') === r[1].replace(/:.*/, '') && (r[0].startsWith('error') || r[0] === r[1]); if (!same) differ++; console.log(`${same ? 'same  ' : 'DIFFER'} ${nr}. ${title}\n         MongoDB: ${r[0]}\n         KalkiDB: ${r[1]}`);
}
const may = (nr, title, privileges, db, cmd, shape = () => 'allowed', roles) => show(nr, title, async s => { const c = await who(s, privileges, roles); try { const r = await c.db(db).command(cmd); return shape(r); } finally { await c.close(); } });
/** One command on a connection that never signs in. */
const stranger = (port, d) => new Promise((ok, no) => { const s = net.connect(port, '127.0.0.1', () => { const b = BSON.serialize(d), h = Buffer.alloc(21); h.writeInt32LE(21 + b.length, 0); h.writeInt32LE(1, 4); h.writeInt32LE(2013, 12); s.write(Buffer.concat([h, b])); }); s.on('data', x => { ok(BSON.deserialize(x.subarray(21))); s.end(); }); s.on('error', no); });
const now = () => Math.floor(Date.now() / 1000), merge = o => ({ aggregate: 'c', pipeline: [{ $set: { a: 'not a number' } }, { $merge: { into: { db: 'pb', coll: 'c' } } }], cursor: {}, bypassDocumentValidation: true, ...o });

await may(2, '$merge past the validator of another database: the right is held on the source only', [P('pa', 'c', 'find', 'bypassDocumentValidation'), P('pb', 'c', 'insert', 'update')], 'pa', merge());
await may(2, '... and on the target only', [P('pa', 'c', 'find'), P('pb', 'c', 'insert', 'update', 'bypassDocumentValidation')], 'pa', merge());
await may(3, 'sessions of another person, by a user without any right', [], 'pa', { aggregate: 1, pipeline: [{ $listLocalSessions: { users: [{ user: 'boss', db: 'admin' }] } }, { $limit: 1 }], cursor: {} }, r => r.cursor.firstBatch.map(x => Object.keys(x)));
await may(3, '... with $listSessions', [], 'config', { aggregate: 'system.sessions', pipeline: [{ $listSessions: { users: [{ user: 'boss', db: 'admin' }] } }, { $count: 'n' }], cursor: {} });
const inTxn = q => async s => { const c = await who(s, [P('pa', 'c', 'find', 'update')]), x = c.startSession(), out = []; try { x.startTransaction(); for (const k of [{ find: 'c' }, q, { find: 'c' }]) out.push((await attempt(() => c.db('pa').command(k, { session: x }))).error ?? 'ok'); out.push((await attempt(async () => { await x.commitTransaction(); return {}; })).error ?? 'committed'); return out; } finally { await x.endSession(); await c.close(); } };
await show(4, 'a refused upsert in a transaction: find, upsert, find, commit', inTxn({ update: 'c', updates: [{ q: { _id: 1 }, u: { $set: { a: 2 } }, upsert: true }] }));
await show(4, '... a refused $lookup', inTxn({ aggregate: 'c', pipeline: [{ $lookup: { from: 'zz', pipeline: [], as: 'x' } }], cursor: {} }));
await show(4, '... a refused insert', inTxn({ insert: 'c', documents: [{ _id: 5, a: 1 }] }));
await show(5, 'an encrypted collection (Queryable Encryption) on a replica set', async s => { const e = new ClientEncryption(boss[s], { keyVaultNamespace: 'pa.keys', kmsProviders: { local: { key: Buffer.alloc(96, 7) } } }), { collection } = await e.createEncryptedCollection(boss[s].db('pa'), 'staff', { provider: 'local', createCollectionOptions: { encryptedFields: { fields: [{ path: 'ssn', bsonType: 'string', keyId: null, queries: { queryType: 'equality' } }] } } }); return `made ${collection.collectionName}`; });
const stats = t => ({ aggregate: 1, pipeline: [{ $queryStats: t ? { transformIdentifiers: { algorithm: 'hmac-sha-256', hmacKey: new Binary(Buffer.alloc(32), 8) } } : {} }, { $limit: 1 }], cursor: {} });
await may(6, '$queryStats in the clear, with queryStatsRead alone', [CLUSTER('queryStatsRead')], 'admin', stats(false)); await may(6, '$queryStats with hidden names, with queryStatsReadTransformed', [CLUSTER('queryStatsReadTransformed')], 'admin', stats(true));
await may(7, 'killAllSessionsByPattern by user, without impersonate', [CLUSTER('killAnySession')], 'admin', { killAllSessionsByPattern: [{ users: [{ user: 'nobody', db: 'pa' }] }] });
await may(8, 'rawData without performRawDataOperations: find', [P('pa', 'ts', 'find')], 'pa', { find: 'ts', rawData: true }); await may(8, '... insert', [P('pa', 'c', 'insert')], 'pa', { insert: 'c', documents: [{ _id: 7, a: 1 }], rawData: true });
await may(9, 'explain of an upsert with update alone', [P('pa', 'c', 'find', 'update')], 'pa', { explain: { update: 'c', updates: [{ q: { _id: 9 }, u: { $set: { a: 1 } }, upsert: true }] } });
await show(10, 'find by the UUID of a collection, without useUUID', async s => { const { uuid } = (await boss[s].db('pa').listCollections({ name: 'c' }).toArray())[0].info, c = await who(s, [P('pa', 'c', 'find')]); try { await c.db('pa').command({ find: uuid }); return 'allowed'; } finally { await c.close(); } });
await may(10, '... of one that is not there, without any right', [], 'pa', { find: new UUID('00000000-0000-4000-8000-000000000001') });
await show(11, 'rolesInfo of a role that I hold only through another role', async s => { const a = boss[s].db('admin'); for (const r of ['outer', 'inner']) await a.command({ dropRole: r }).catch(() => 0); await a.command({ createRole: 'inner', privileges: [], roles: [] }); await a.command({ createRole: 'outer', privileges: [], roles: ['inner'] }); const c = await who(s, [], ['outer']); try { return (await c.db('admin').command({ rolesInfo: 'inner' })).roles.length; } finally { await c.close(); } });
const txn = q => async s => { const x = boss[s].startSession(); try { x.startTransaction(); await boss[s].db('pa').command(q, { session: x }); return 'allowed'; } finally { await x.endSession(); } };
await show(12, '$unionWith in a transaction', txn({ aggregate: 'c', pipeline: [{ $unionWith: 'zz' }], cursor: {} })); await show(12, '... inside a view', txn({ find: 'both' })); await show(12, '... inside a $lookup', txn({ aggregate: 'c', pipeline: [{ $lookup: { from: 'c', pipeline: [{ $unionWith: 'zz' }], as: 'x' } }], cursor: {} }));
await show(13, '$jsonSchema with encrypt: {bsonType: []}', async s => { await boss[s].db('pa').collection('c').countDocuments({ $jsonSchema: { properties: { a: { encrypt: { bsonType: [] } } } } }); return 'accepted'; });
await show(14, 'getMore in another session of the same user', async s => { const c = await who(s, [P('pb', 'n', 'find', 'insert')]); try { await c.db('pb').collection('n').deleteMany({}).catch(() => 0); await c.db('pb').collection('n').insertMany(Array.from({ length: 9 }, () => ({}))); const a = c.startSession(), b = c.startSession(), r = await c.db('pb').command({ find: 'n', batchSize: 2 }, { session: a }); await c.db('pb').command({ getMore: BSON.Long.fromValue(r.cursor.id), collection: 'n' }, { session: b }); return 'allowed'; } finally { await c.close(); } });
await show(15, 'getParameter clusterAuthMode with --keyFile', async s => (await boss[s].db('admin').command({ getParameter: 1, clusterAuthMode: 1 })).clusterAuthMode); await show(15, 'drop of a time series', async s => { const { ns, ok, nIndexesWas } = await boss[s].db('pa').command({ drop: 'ts' }); return { ns, ok, nIndexesWas }; });
await show(1, 'a stranger, not signed in, sends a $clusterTime of 364 days ahead; then somebody writes. Days that the write is ahead', async s => { const r = await stranger(PORTS[s], { ping: 1, $db: 'admin', $clusterTime: { clusterTime: new Timestamp({ t: now() + 364 * 86400, i: 1 }) } }); await boss[s].db('pa').collection('zz').insertOne({}); const h = await boss[s].db('admin').command({ hello: 1 }); return { ping: r.ok, ahead: Math.round((h.lastWrite.opTime.ts.t - now()) / 86400) }; });
for (const s of SIDES) for (const n of ['pa', 'pb']) await boss[s].db(n).dropDatabase();
console.log(`\n${differ} differ`); process.exit(differ ? 1 : 0);
