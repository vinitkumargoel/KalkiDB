// Field encryption in the driver: personal data that the server never sees in the clear, on both servers.
// node vault.js [seed] [rounds]. CRYPT_SHARED names MongoDB's crypt_shared library, or that of mongosh.
import { ClientEncryption, MongoClient } from 'mongodb';
import { createHash } from 'node:crypto';
import { open, uri, dice, Book, attempt, Binary, UUID, CRYPT, plain, sorted, EJSON } from './lib.js';

const seed = Number(process.argv[2] ?? 1), rounds = Number(process.argv[3] ?? 150), d = dice(seed * 31337), book = new Book(`vault ${seed}`);
const SIDES = ['mongodb', 'kalkidb'], DB = `vault_${seed}`, VAULT = `keys_${seed}.data`, DET = 'AEAD_AES_256_CBC_HMAC_SHA_512-Deterministic', RND = 'AEAD_AES_256_CBC_HMAC_SHA_512-Random';
const bytes = (n, s) => { let b = Buffer.alloc(0), i = 0; while (b.length < n) b = Buffer.concat([b, createHash('sha512').update(`${s}${i++}`).digest()]); return b.subarray(0, n); };
const kms = { local: { key: bytes(96, 'old master') }, 'local:next': { key: bytes(96, 'new master') } }, X = {};
for (const s of SIDES) {
  const c = await open(s); await c.db(DB).dropDatabase(); await c.db(`keys_${seed}`).dropDatabase();
  await c.db(`keys_${seed}`).collection('data').createIndex({ keyAltNames: 1 }, { unique: true, partialFilterExpression: { keyAltNames: { $exists: true } } });
  X[s] = { c, db: c.db(DB), keys: c.db(`keys_${seed}`).collection('data'), e: new ClientEncryption(c, { keyVaultNamespace: VAULT, kmsProviders: kms }) };
}
const both = (name, f, note) => book.both(name, s => f(X[s], s), note);
const noKey = r => r && JSON.parse(JSON.stringify(r).replace(/"(creationDate|updateDate)":\{"\$date":\{"\$numberLong":"\d+"\}\}/g, '"$1":0').replace(/"keyMaterial":\{"\$binary":\{"base64":"[^"]*"/g, '"keyMaterial":{"$binary":{"base64":""'));

// ---- keys: made on one side and copied, so that both hold the same
for (const org of ['a', 'b', 'c']) await X.mongodb.e.createDataKey('local', { keyAltNames: [`org-${org}`, `pii-${org}`], keyMaterial: bytes(96, org) });
await X.kalkidb.keys.insertMany(await X.mongodb.keys.find().toArray());
const id = Object.fromEntries(await Promise.all(['a', 'b', 'c'].map(async o => [o, (await X.mongodb.e.getKeyByAltName(`org-${o}`))._id])));
await both('a second key with the same name', x => x.e.createDataKey('local', { keyAltNames: ['org-a'] }));
await both('key by name', async x => noKey(plain(await x.e.getKeyByAltName('pii-b')))); await both('no such name', x => x.e.getKeyByAltName('nobody'));
await both('add a name', async x => noKey(plain(await x.e.addKeyAltName(id.a, 'extra')))); await both('add it again', async x => noKey(plain(await x.e.addKeyAltName(id.a, 'extra')))); await both('add one that is taken', x => x.e.addKeyAltName(id.b, 'extra'));
for (const n of ['extra', 'extra', 'org-c', 'pii-c']) await both('remove a name', async x => noKey(plain(await x.e.removeKeyAltName(n === 'extra' ? id.a : id.c, n))), n);
await both('put names back', async x => { await x.e.addKeyAltName(id.c, 'org-c'); return noKey(plain(await x.e.addKeyAltName(id.c, 'pii-c'))); });

// ---- the driver encrypts by itself
const enc = (o, bsonType, algorithm) => ({ encrypt: { bsonType, algorithm, keyId: [id[o]] } });
const SCHEMA = { bsonType: 'object', required: ['name'], properties: { ssn: enc('a', 'string', DET), born: enc('a', 'date', RND), notes: enc('b', 'array', RND), pin: enc('b', 'int', DET), home: { bsonType: 'object', properties: { street: enc('a', 'string', RND), zip: enc('a', 'string', DET) } } } };
for (const s of SIDES) {
  await X[s].db.createCollection('people', { validator: { $jsonSchema: SCHEMA } }); await X[s].db.collection('people').createIndex({ ssn: 1 }, { unique: true, partialFilterExpression: { ssn: { $exists: true } } }); await X[s].db.collection('people').createIndex({ 'home.zip': 1, pin: 1 });
  X[s].auto = await new MongoClient(uri(s), { autoEncryption: { keyVaultNamespace: VAULT, kmsProviders: kms, schemaMap: { [`${DB}.people`]: SCHEMA }, extraOptions: { cryptSharedLibPath: CRYPT, cryptSharedLibRequired: true } } }).connect();
  X[s].fromServer = await new MongoClient(uri(s), { autoEncryption: { keyVaultNamespace: VAULT, kmsProviders: kms, extraOptions: { cryptSharedLibPath: CRYPT, cryptSharedLibRequired: true } } }).connect();
}
const P = (x, server) => (server ? x.fromServer : x.auto).db(DB).collection('people');
const ssn = () => `ssn-${d.int(60)}`, zip = () => `z${d.int(6)}`, pin = () => d.int(9);
const person = i => ({ _id: i, name: `n${i}`, ...(d.chance(.8) && { ssn: ssn() }), ...(d.chance(.6) && { born: new Date(d.int(1e9)) }), ...(d.chance(.4) && { notes: [d.int(5), { a: 'x' }] }), pin: d.chance(.95) ? pin() : 'text', ...(d.chance(.7) && { home: { street: `s${i}`, zip: zip(), city: d.pick(['x', 'y']) } }) });
for (let i = 0; i < rounds; i++) {
  const sv = d.chance(.4), f = d.pick([{ ssn: ssn() }, { pin: { $in: [pin(), pin()] } }, { 'home.zip': zip() }, { $or: [{ pin: pin() }, { ssn: ssn() }] }, { ssn: { $ne: ssn() }, _id: { $lt: 40 } }, { pin: { $exists: false } }, { 'home.city': 'x', 'home.zip': { $in: [zip()] } }]);
  await d.pick([
    () => { const p = person(i); return both('insert', x => P(x, sv).insertOne(p), p); }, () => { const p = person(i); return both('insert', x => P(x, sv).insertOne(p), p); }, () => { const l = [person(1000 + i * 3), person(1001 + i * 3), person(1002 + i * 3)]; return both('insertMany', x => P(x, sv).insertMany(l, { ordered: false }), l); },
    () => both('find', x => P(x, sv).find(f).sort({ _id: 1 }).toArray(), f), () => both('count', x => P(x, sv).countDocuments(f), f), () => both('distinct', async x => (await P(x, sv).distinct('home.zip', f)).sort()),
    () => { const u = d.pick([{ $set: { ssn: ssn(), born: new Date(5) } }, { $set: { 'home.zip': zip() } }, { $unset: { pin: 1 } }, { $inc: { n: 1 } }, { $inc: { pin: 1 } }, { $set: { pin: pin() }, $setOnInsert: { name: 'new' } }]), o = { upsert: d.chance(.2), returnDocument: d.pick(['before', 'after']), sort: { _id: 1 } }; return both('find and update', async x => { const r = await P(x, sv).findOneAndUpdate(f, u, o); if (r && typeof r._id === 'object') r._id = 'new'; return sorted(plain(r)); }, { f, u, o }); },
    () => both('updateMany', x => P(x, sv).updateMany(f, { $set: { home: { street: 'q', zip: 'z1' } } })), () => { const q = { ssn: ssn() }; return both('delete', x => P(x, sv).deleteOne(q)); },
    () => both('group by secret', async x => (await P(x, sv).aggregate([{ $match: f }, { $group: { _id: '$home.zip', n: { $sum: 1 } } }]).toArray()).sort((a, b) => (`${a._id}` < `${b._id}` ? -1 : 1)), f),
    () => both('group, encrypted keys', x => x.db.collection('people').aggregate([{ $sortByCount: '$ssn' }, { $sort: { count: -1, _id: 1 } }]).toArray()), () => both('plaintext without encryption', x => x.db.collection('people').updateOne({ pin: { $exists: true } }, { $set: { ssn: 'plain' } })),
    () => both('range over ciphertext', x => x.db.collection('people').find({ ssn: { $gt: new Binary(Buffer.alloc(40), 6) } }).sort({ ssn: -1, _id: 1 }).project({ ssn: 1, pin: 1 }).limit(20).toArray()),
  ])();
}
await both('stored, decrypted', async x => (await P(x).find().sort({ _id: 1 }).toArray()).map(p => { if (typeof p._id === 'object') p._id = 'new'; return sorted(plain(p)); }).sort((a, b) => (JSON.stringify(a) < JSON.stringify(b) ? -1 : 1)));

await both('broken BSON column', x => x.db.collection('col').insertOne({ _id: 1, v: new Binary(Buffer.from([5, 5]), 7) }));
// ---- a schema that asks for encryption, against every kind of blob
const blob = () => { const b = Buffer.alloc(d.pick([0, 1, 5, 16, 17, 18, 34, 66])); for (let i = 0; i < b.length; i++) b[i] = d.int(256); if (b.length) b[0] = d.pick([0, 1, 1, 2, 2, 3, 4, 5, 6, 7, 9, 14, 17]); if (b.length > 17) { Buffer.from(id[d.pick(['a', 'b'])].buffer).copy(b, 1); b[17] = d.pick([2, 2, 16, 9, 4, 0, 200]); } return new Binary(b, d.pick([6, 6, 6, 6, 0, 5])); };
const blobs = Array.from({ length: 160 }, (_, i) => ({ _id: i, v: d.chance(.9) ? blob() : d.pick(['x', 1, null, [blob()]]), o: { v: blob() } }));
for (const s of SIDES) await X[s].db.collection('blobs').insertMany(blobs);
const spec = () => d.pick([{}, { bsonType: 'string' }, { bsonType: 'int' }, { bsonType: ['string', 'date'] }, { algorithm: DET, bsonType: 'string', keyId: [id.a] }, { algorithm: RND }, { algorithm: RND, keyId: [id.b, id.a] }, { bsonType: 'object' }, { algorithm: DET }, { algorithm: 'x' }, { keyId: '/a' }, { bsonType: 'number' }, { algorithm: DET, keyId: [id.a], bsonType: 'double' }]);
for (let i = 0; i < rounds; i++) {
  const v = { encrypt: spec(), ...(d.chance(.15) && d.pick([{ bsonType: 'binData' }, { title: 'x' }, { description: 'y' }, { minLength: 1 }, { not: {} }])) }, meta = d.chance(.2) ? { encryptMetadata: d.pick([{ algorithm: DET, keyId: [id.a] }, { algorithm: RND }, {}, { keyId: [id.b] }, { x: 1 }]) } : {};
  const s = d.pick([{ properties: { v }, ...meta }, { properties: { o: { bsonType: 'object', properties: { v }, required: ['v'] } }, ...meta }, { patternProperties: { '^v$': v } }, { additionalProperties: v }, { not: { properties: { v } } }, { anyOf: [{ properties: { v } }, { required: ['zz'] }] }, { properties: { v: { items: v } } }]);
  await both('schema over blobs', async x => (await x.db.collection('blobs').find({ $jsonSchema: s }).sort({ _id: 1 }).project({ _id: 1 }).toArray()).map(r => r._id).join(), s);
  if (i % 5 === 0) await both('schema as a validator', async x => { await x.db.collection('checked').drop().catch(() => 0); await x.db.createCollection('checked', { validator: { $jsonSchema: s } }); const out = []; for (const b of blobs.slice(i % 100, i % 100 + 12)) out.push(await attempt(async () => (await x.db.collection('checked').insertOne(b)).insertedId)); out.push((await x.db.listCollections({ name: 'checked' }).toArray())[0].options); return out; }, s);
}

// ---- new master key, a lost key
await both('rotate the master key', x => x.e.rewrapManyDataKey({ keyAltNames: { $in: ['org-a', 'org-b'] } }, { provider: 'local:next' })); await both('keys afterwards', async x => (await x.keys.find().sort({ keyAltNames: 1 }).toArray()).map(k => noKey(plain(k))));
await both('rotate nothing', x => x.e.rewrapManyDataKey({ keyAltNames: 'nobody' }, { provider: 'local:next' }));
await both('read after the rotation', async x => { const c = await new MongoClient(uri(x === X.mongodb ? 'mongodb' : 'kalkidb'), { autoEncryption: { keyVaultNamespace: VAULT, kmsProviders: kms, bypassAutoEncryption: true } }).connect(); try { return await c.db(DB).collection('people').find({ _id: { $lt: 50 } }).sort({ _id: 1 }).toArray(); } finally { await c.close(); } });
await both('delete a key', x => x.e.deleteKey(id.b));
await both('read without the key', async x => { const c = await new MongoClient(uri(x === X.mongodb ? 'mongodb' : 'kalkidb'), { autoEncryption: { keyVaultNamespace: VAULT, kmsProviders: kms, bypassAutoEncryption: true } }).connect(); try { return await c.db(DB).collection('people').findOne({ pin: { $exists: true } }); } finally { await c.close(); } });

// ---- Queryable Encryption
const fields = [{ path: 'ssn', bsonType: 'string', queries: { queryType: 'equality' } }, { path: 'salary', bsonType: 'int', queries: { queryType: 'range', min: 0, max: 100000, sparsity: 1, trimFactor: 4 } }, { path: 'secret', bsonType: 'string' }];
await both('queryable: make the collection', async x => { const r = await x.e.createEncryptedCollection(x.db, 'staff', { provider: 'local', createCollectionOptions: { encryptedFields: { fields: fields.map(f => ({ ...f, keyId: null })) } } }); x.ef = r.encryptedFields; return (await x.db.listCollections().toArray()).map(c => c.name).sort(); });
await both('queryable: write and ask', async x => { if (!x.ef) throw new Error('no collection'); const c = await new MongoClient(uri(x === X.mongodb ? 'mongodb' : 'kalkidb'), { autoEncryption: { keyVaultNamespace: VAULT, kmsProviders: kms, encryptedFieldsMap: { [`${DB}.staff`]: x.ef }, extraOptions: { cryptSharedLibPath: CRYPT, cryptSharedLibRequired: true } } }).connect(); try { const s = c.db(DB).collection('staff'); await s.insertMany([{ _id: 1, ssn: '1', salary: 50, secret: 'a' }, { _id: 2, ssn: '2', salary: 5000, secret: 'b' }]); return [await s.findOne({ ssn: '2' }, { projection: { __safeContent__: 0 } }), await s.countDocuments({ salary: { $gt: 60 } })]; } finally { await c.close(); } });
if (process.env.ENCRYPTED_FIELDS) console.log(EJSON.stringify(X.mongodb.ef));
book.report(Number(process.env.WIDTH ?? 700));
for (const s of SIDES) { await X[s].c.db(DB).dropDatabase(); await X[s].c.db(`keys_${seed}`).dropDatabase(); } process.exit(0);
