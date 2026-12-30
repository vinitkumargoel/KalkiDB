'use strict';
// Each finding on its own, with the plain driver. node repro.js [documents]
// MONGODB and KALKIDB hold the addresses; both only get a database named `tracker_repro`, which is dropped first and last.
const { MongoClient } = require('mongodb');
const servers = { mongodb: process.env.MONGODB || 'mongodb://127.0.0.1:27117/?directConnection=true', kalkidb: process.env.KALKIDB || 'mongodb://127.0.0.1:27217/?directConnection=true' };
const N = +process.argv[2] || 100000;
(async () => {
  const table = {}, orders = {};
  for (const [name, uri] of Object.entries(servers)) {
    const client = await MongoClient.connect(uri), db = client.db('tracker_repro'); await db.dropDatabase();
    const tasks = db.collection('tasks'), docs = Array.from({ length: N }, (_, i) => ({ _id: i, org: i % 2, user: i % 5000, parent: i % 7000, blockedBy: i % 9000, deletedAt: i % 10 ? null : new Date(0), ext: i % 1000 ? undefined : 'E' + i, custom: i % 10000 ? { env: 'dev' } : { env: 'dev', risk: 1 } }));
    for (let i = 0; i < N; i += 10000) await tasks.insertMany(docs.slice(i, i + 10000), { ignoreUndefined: true });
    await tasks.createIndexes([{ key: { org: 1 } }, { key: { parent: 1 } }, { key: { blockedBy: 1 } }, { key: { user: 1 }, partialFilterExpression: { deletedAt: null } }, { key: { org: 1, user: 1 }, partialFilterExpression: { deletedAt: null }, name: 'live_by_user' }, { key: { ext: 1 }, partialFilterExpression: { ext: { $exists: true } } }, { key: { 'custom.$**': 1 } }]);
    for (const [what, q] of Object.entries({
      '1. partial index on { deletedAt: null }': { user: 7, deletedAt: null },
      '1b. the same, beside another index': { org: 1, user: 7, deletedAt: null },
      '2. equality and an $or': { org: 1, $or: [{ parent: 7 }, { blockedBy: 9 }] },
      '2b. the same, org inside the $or': { $or: [{ org: 1, parent: 7 }, { org: 1, blockedBy: 9 }] },
      '3. partial $exists, asked with $ne: null': { ext: { $gte: 'E5', $ne: null } }, '3b. partial $exists, only $ne: null': { ext: { $ne: null } },
      '4. wildcard index, $ne: null': { 'custom.risk': { $ne: null } }, '4b. wildcard index, $exists': { 'custom.risk': { $exists: true } }, '5. wildcard index, equal to {}': { custom: {} },
    })) {
      const e = (await tasks.find(q).explain('executionStats')).executionStats, ms = [];
      for (let i = 0; i < 9; i++) { const t = process.hrtime.bigint(); await tasks.find(q).toArray(); ms.push(Number(process.hrtime.bigint() - t) / 1e6); }
      // The same with a write before each read, as in an application that is in use.
      const busy = [];
      for (let i = 0; i < 9; i++) { await tasks.updateOne({ _id: i * 11 }, { $set: { touched: i } }); const t = process.hrtime.bigint(); await tasks.find(q).toArray(); busy.push(Number(process.hrtime.bigint() - t) / 1e6); }
      // 32 clients at once, for a second
      let done = 0; const end = Date.now() + 1000; await Promise.all(Array.from({ length: 32 }, async () => { while (Date.now() < end) { await tasks.find(q).toArray(); done++; } }));
      const r = table[what] ??= {}; r.finds = e.nReturned; r[name + ' reads'] = e.totalDocsExamined; r[name + ' ms'] = +ms.sort((a, b) => a - b)[4].toFixed(1); r[name + ' ms, writes'] = +busy.sort((a, b) => a - b)[4].toFixed(1); r[name + ' /s'] = done;
    }
    const f = db.collection('fields'); await f.insertOne({ _id: 1, rank: 5, a: 1 });
    orders[name] = [
      Object.keys(await f.aggregate([{ $set: { pos: 1 } }, { $set: { rank: 2 } }, { $project: { pos: 1, rank: 1 } }]).next()).join(),
      Object.keys(await f.aggregate([{ $setWindowFields: { partitionBy: '$a', sortBy: { _id: 1 }, output: { pos: { $documentNumber: {} } } } }, { $setWindowFields: { partitionBy: '$a', sortBy: { a: 1 }, output: { rank: { $rank: {} } } } }, { $project: { pos: 1, rank: 1 } }]).next()).join()];
    await db.dropDatabase(); await client.close();
  }
  console.table(table); console.log('6. order of fields after a stage writes over one that was there:'); console.table(orders);
})().catch(e => { console.error(e); process.exit(1); });
