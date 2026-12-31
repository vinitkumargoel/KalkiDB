'use strict';
// Random filters, updates and reports over the data that workload.js left on both servers.
// node fuzz.js [workload seed] [seed] [seconds]
const fs = require('fs'), mongoose = require('mongoose'), L = require('./lib');
const { STATUSES, PRIORITIES } = require('./models');
const { Int32, Double, Long, Decimal128 } = mongoose.mongo.BSON;
const opt = { promoteValues: false };

const deep = x => Array.isArray(x) ? x.map(deep).map(y => JSON.stringify(y)).sort() : x && typeof x === 'object' ? Object.fromEntries(Object.entries(x).map(([k, v]) => [k, ['who', 'rel', 'anc'].includes(k) ? deep(v) : Array.isArray(v) ? v.map(y => y && typeof y === 'object' ? deep2(y) : y) : deep2(v)])) : x;
const deep2 = x => x && typeof x === 'object' && !Array.isArray(x) ? deep(x) : x;
const sorted = t => { const v = L.sortKeys(JSON.parse(t)); return JSON.stringify({ ok: Array.isArray(v.ok) ? v.ok.map(deep2) : v.ok }); };
const sorted2 = t => JSON.parse(t).ok ? sorted(t) : t;

async function main(wseed, seed, secs) {
  const R = L.rng(seed * 7919), S = [];
  for (const u of Object.values(L.URIS)) S.push(await L.connect(L.withDb(u, `tracker_${wseed}`)));
  const SCALE = !!process.env.SCALE; // only reads, on the data of scale.js, comparing times
  if (SCALE) { S.length = 0; for (const u of Object.values(L.URIS)) S.push(await L.connect(L.withDb(u, 'scale'))); }
  // Both get the same bytes, copied from MongoDB, also where the workload let the servers make up ids.
  else for (const [i, u] of Object.values(L.URIS).entries()) {
    const to = await L.connect(L.withDb(u, `fuzzdb_${seed}`)); await to.dropDatabase();
    for (const c of ['tasks', 'users', 'orgs', 'projects', 'activities']) {
      await to.collection(c).insertMany(await S[0].collection(c).find({}, opt).sort({ _id: 1 }).toArray(), { ignoreUndefined: true });
      const indexes = (await S[0].collection(c).listIndexes().toArray()).filter(i => i.name !== '_id_').map(({ v, ...x }) => x); if (indexes.length) await to.db.command({ createIndexes: c, indexes });
    }
    const [v] = await S[0].db.listCollections({ name: 'openTasks' }).toArray(); await to.db.createCollection('openTasks', v.options);
    S[2 + i] = to;
  }
  if (!SCALE) { await S[0].close(); await S[1].close(); S.splice(0, 2); }
  const ref = S[0], load = c => ref.collection(c).find().sort({ _id: 1 }).limit(SCALE ? 3000 : 0).toArray();
  const [tasks, users, orgs, projects, acts] = await Promise.all(['tasks', 'users', 'orgs', 'projects', 'activities'].map(load));
  const work = SCALE ? 'tasks' : `fuzz_${seed}`;
  if (!SCALE) for (const c of S) { await c.collection(work).drop().catch(() => {}); }
  // The copy that updates run on has the app's indexes and some more.
  const ixs = (await ref.collection('tasks').listIndexes().toArray()).filter(i => i.name !== '_id_' && !i.unique).map(({ v, ...i }) => i);
  ixs.push({ key: { estimate: 1, dueAt: -1 }, name: 'est_due' }, { key: { 'checklist.text': 1, 'checklist.done': 1 }, name: 'checks' }, { key: { title: 1 }, name: 'title_ci', collation: { locale: 'en', strength: 2 } }, { key: { 'custom.n_points': 1 }, name: 'np', sparse: true }, { key: { status: 1, estimate: 1 }, name: 'pf', partialFilterExpression: { estimate: { $gt: 2 } } });
  const reset = async () => { if (SCALE) return; const docs = tasks.filter(() => true); for (const c of S) { const w = c.collection(work); await w.deleteMany({}); await w.insertMany(docs); } };
  if (!SCALE) for (const c of S) { await c.collection(work).insertMany(tasks); await c.db.command({ createIndexes: work, indexes: ixs }); }

  const T = () => R.pick(tasks), oid = f => { const v = T()[f]; return Array.isArray(v) ? R.pick(v) ?? null : v ?? null; };
  const num = () => R.pick([0, 1, 2, 3, 5, 8, 0.5, 13, -1, 21, new Int32(5), new Double(5), Long.fromNumber(3), Decimal128.fromString('2.0'), NaN, Infinity]);
  const date = () => new Date(Date.UTC(2026, R.int(0, 9), R.int(1, 28), R.int(0, 23)));
  const text = () => R.pick(['login', 'c', 'm', 'größe', 'émoji', 'crash', 'slow', 'zz', '', '日本語', 'Bug', 'bug', 'dev', 'prod', 'a', 'b']);
  const vals = { status: () => R.pick(STATUSES), priority: () => R.pick(PRIORITIES), labels: () => R.pick(['bug', 'Bug', 'ui', 'a.b', 'auto', 'small', 'ünïcode', 'p0']), estimate: num, rank: num, number: () => R.int(1, 30), dueAt: date, completedAt: date, startedAt: date, org: () => oid('org'), project: () => oid('project'),
    assignees: () => oid('assignees'), watchers: () => oid('watchers'), parent: () => oid('parent'), path: () => oid('path'), blockedBy: () => oid('blockedBy'), title: text, body: text, deletedAt: () => R.chance(.6) ? null : date(), 'custom.n_points': num, 'custom.env': () => R.pick(['dev', 'prod', 'staging']), 'custom.tags': () => R.pick(['a', 'b', 1, null, true]), 'custom.sub.who.n': () => R.pick([1, 2, 'x']), 'custom.sub.lvl': num, 'custom.d_ship': date, 'custom.flags': () => R.int(0, 15),
    'checklist.done': () => R.chance(.5), 'checklist.text': text, 'checklist.0.text': text, externalId: () => `EXT-${R.int(1, 400)}`, spent: num, custom: () => ({}), checklist: () => [], _id: () => oid('_id') };
  const F = Object.keys(vals), field = () => R.pick(F), any = f => R.chance(.9) ? vals[f]() : R.pick([null, num(), text(), date(), [], {}]);
  function pred(f) {
    const v = any(f), w = any(f);
    switch (R.int(0, 16)) {
      case 0: case 1: case 2: return v; case 3: return { $gt: v }; case 4: return { $lte: v }; case 5: return { $gte: v, $lt: w }; case 6: return { $in: [v, w, any(f)] }; case 7: return { $nin: [v, w] };
      case 8: return { $ne: v }; case 9: return { $exists: R.chance(.5) }; case 10: return { $type: R.pick(['number', 'string', 'array', 'date', 'null', 'object', ['int', 'double']]) }; case 11: return { $not: pred2(f) }; case 12: return { $size: R.int(0, 3) }; case 13: return { $all: [v, w] };
      case 14: return { $elemMatch: R.chance(.5) ? { $gte: v, $lt: w } : { $in: [v, w] } }; case 15: return R.chance(.5) ? { $mod: [R.int(1, 4), R.int(0, 2)] } : { $bitsAnySet: R.int(1, 9) }; default: return { $regex: R.pick(['^c', 'r', 'e$', '^(l|c)', 'bug', '.', '\\w+ ö']), $options: R.pick(['', 'i']) };
    }
  }
  const pred2 = f => R.pick([() => ({ $gt: any(f) }), () => ({ $in: [any(f), any(f)] }), () => ({ $exists: true }), () => ({ $size: 1 }), () => ({ $elemMatch: { $gt: any(f) } })])();
  function filter(d = 2) {
    const q = {};
    for (let i = R.int(d === 2 ? 0 : 1, 3); i > 0; i--) { const f = field(); q[f] = pred(f); }
    if (d && R.chance(.25)) q[R.pick(['$or', '$and', '$nor'])] = Array.from({ length: R.int(1, 3) }, () => filter(d - 1));
    if (R.chance(.1)) q.checklist = { $elemMatch: { text: { $gt: text() }, done: R.chance(.5) } };
    if (R.chance(.1)) q.$expr = expr(2);
    return q;
  }
  const path = () => '$' + field();
  function expr(d) { // of any type
    if (d <= 0) return R.chance(.7) ? path() : R.pick([1, 2.5, 'x', null, true, new Date(0), Long.fromNumber(7), { $literal: [1, 'a'] }]);
    const e = () => expr(d - 1), arr = () => R.pick(['$labels', '$assignees', '$checklist', '$custom.tags', '$checklist.text', '$custom.sub.who.n', { $ifNull: ['$custom.tags', []] }]);
    return R.pick([
      () => ({ $add: [e(), e()] }), () => ({ $multiply: ['$estimate', '$rank'] }), () => ({ $subtract: [R.pick(['$dueAt', '$estimate']), R.pick(['$createdAt', '$estimate', 1])] }), () => ({ $divide: ['$rank', R.pick(['$estimate', 3])] }), () => ({ $cond: [e(), e(), e()] }), () => ({ $ifNull: [e(), e(), 'none'] }),
      () => ({ [R.pick(['$gt', '$lt', '$eq', '$ne', '$gte', '$lte', '$cmp'])]: [e(), e()] }), () => ({ [R.pick(['$and', '$or'])]: [e(), e()] }), () => ({ $not: [e()] }), () => ({ $size: { $ifNull: [arr(), []] } }), () => ({ $in: [e(), { $ifNull: [arr(), []] }] }),
      () => ({ $map: { input: arr(), as: 'x', in: R.pick(['$$x', { $type: '$$x' }, { $eq: ['$$x', e()] }]) } }), () => ({ $filter: { input: arr(), cond: { $gt: ['$$this', e()] }, limit: R.int(1, 3) } }), () => ({ $reduce: { input: arr(), initialValue: '', in: { $concat: ['$$value', { $toString: { $ifNull: ['$$this', '-'] } }] } } }),
      () => ({ $slice: [arr(), R.pick([1, -2, 0].filter(Boolean))] }), () => ({ [R.pick(['$setUnion', '$setIntersection', '$setDifference'])]: [arr(), arr()] }), () => ({ $sortArray: { input: arr(), sortBy: R.pick([1, -1, { text: 1, done: -1 }]) } }), () => ({ $concatArrays: [arr(), arr()] }), () => ({ $indexOfArray: [arr(), e()] }), () => ({ $arrayElemAt: [arr(), R.int(-2, 2)] }),
      () => ({ $toString: e() }), () => ({ $convert: { input: e(), to: R.pick(['int', 'double', 'string', 'date', 'decimal', 'bool', 'long', 'objectId']), onError: 'bad', onNull: 'nil' } }), () => ({ $type: e() }), () => ({ $strLenCP: { $ifNull: ['$title', ''] } }), () => ({ $toUpper: R.pick(['$title', '$status', e()]) }), () => ({ $split: ['$title', ' '] }), () => ({ $substrCP: ['$title', R.int(0, 5), R.int(0, 8)] }),
      () => ({ $regexFind: { input: '$title', regex: R.pick(['(\\w+) (\\w+)', 'r.', '(?i)LOG']) } }), () => ({ $replaceAll: { input: '$title', find: 'e', replacement: 'É' } }), () => ({ $dateToString: { date: R.pick(['$dueAt', '$createdAt', '$custom.d_ship']), format: R.pick(['%Y-%m-%d', '%G-%V-%u', '%H:%M:%S.%L %z', '%j %w %B']), timezone: R.pick(['UTC', 'Europe/Berlin', '+0530', 'America/New_York']) } }),
      () => ({ $dateTrunc: { date: '$createdAt', unit: R.pick(['day', 'week', 'month', 'quarter', 'hour']), binSize: R.int(1, 5), timezone: R.pick(['UTC', 'Asia/Kolkata', 'America/Sao_Paulo']) } }), () => ({ $dateDiff: { startDate: '$createdAt', endDate: R.pick(['$dueAt', '$updatedAt']), unit: R.pick(['day', 'week', 'hour', 'month']), timezone: 'Europe/Berlin' } }), () => ({ $dateAdd: { startDate: '$createdAt', unit: R.pick(['month', 'day', 'week']), amount: R.int(-14, 14), timezone: 'America/New_York' } }), () => ({ $dateToParts: { date: '$createdAt', iso8601: R.chance(.5), timezone: 'Asia/Tokyo' } }),
      () => ({ $objectToArray: '$custom' }), () => ({ $mergeObjects: ['$custom', { a: e() }] }), () => ({ $getField: { field: R.pick(['x.y', 'env']), input: '$custom' } }), () => ({ $let: { vars: { v: e() }, in: { $eq: ['$$v', '$$v'] } } }), () => ({ $switch: { branches: [{ case: e(), then: e() }], default: e() } }), () => ({ $round: ['$rank', R.int(-1, 3)] }), () => ({ $mod: ['$number', R.int(1, 5)] }), () => ({ [R.pick(['$sum', '$avg', '$min', '$max', '$stdDevSamp'])]: R.pick([['$estimate', '$rank'], '$custom.sub.who.n', '$estimate']) }), () => ({ $zip: { inputs: [{ $ifNull: ['$labels', []] }, { $ifNull: ['$checklist.text', []] }], useLongestLength: true } }), () => ({ $trunc: ['$spent', 1] }), () => ({ $isArray: [e()] }),
    ])();
  }
  const accs = { n: () => ({ $sum: 1 }), s: () => ({ $sum: R.pick(['$estimate', '$rank', '$number', '$spent', '$custom.n_points']) }), a: () => ({ $avg: R.pick(['$estimate', '$number', '$spent']) }), lo: () => ({ $min: path() }), hi: () => ({ $max: path() }), f: () => ({ $first: path() }), l: () => ({ $last: path() }), p: () => ({ $push: R.pick(['$number', '$status', '$estimate']) }), t: () => ({ $topN: { n: 2, sortBy: { rank: -1, _id: 1 }, output: ['$ref', path()] } }), m: () => ({ $maxN: { n: 2, input: '$number' } }), e: () => ({ $sum: { $cond: [expr(1), 1, 0] } }), med: () => ({ $median: { input: '$number', method: 'approximate' } }), c: () => ({ $count: {} }), mo: () => ({ $firstN: { n: 2, input: path() } }) };
  const some = (o, k) => Object.fromEntries(R.some(Object.keys(o), k).map(x => [x, o[x]()]));
  const sortSpec = () => { const s = {}; for (const f of R.some(F.filter(f => f !== 'custom'), R.int(0, 2))) s[f] = R.pick([1, -1]); delete s._id; s._id = R.pick([1, -1]); return s; };
  const proj = () => { const p = {}, inc = R.chance(.6); for (const f of R.some(['ref', 'title', 'labels', 'custom.env', 'custom.sub.who.n', 'checklist.text', 'estimate', 'assignees', 'spent'], R.int(1, 4))) p[f] = inc ? 1 : 0; if (inc && R.chance(.4)) p.x = expr(2); if (R.chance(.2)) p[R.pick(['labels', 'watchers'])] = { $slice: R.pick([2, -1, [1, 2]]) }; return p; };
  function pipeline() {
    const p = [{ $match: filter(1) }, { $sort: sortSpec() }];
    if (R.chance(.3)) p.push({ $limit: R.int(1, 200) }); if (R.chance(.2)) p.push({ $skip: R.int(1, 20) });
    for (let i = R.int(1, 4); i > 0; i--) p.push(R.pick([
      () => ({ $match: filter(1) }), () => ({ $set: { [R.pick(['x', 'estimate', 'custom.z', 'labels', 'rank'])]: expr(2) } }), () => ({ $project: { ref: 1, status: 1, estimate: 1, labels: 1, number: 1, rank: 1, project: 1, y: expr(2) } }), () => ({ $unset: R.pick(['body', 'custom.env', ['labels', 'checklist.done']]) }), () => ({ $unwind: { path: R.pick(['$labels', '$assignees', '$checklist', '$custom.tags', '$custom.sub.who']), preserveNullAndEmptyArrays: R.chance(.5), ...(R.chance(.3) ? { includeArrayIndex: 'ix' } : {}) } }),
      () => ({ $lookup: { from: 'users', localField: R.pick(['assignees', 'watchers']), foreignField: '_id', as: 'who', ...(R.chance(.5) ? { pipeline: [{ $match: { skills: { $exists: true } } }, { $sort: { _id: 1 } }, { $project: { name: 1 } }] } : {}) } }), () => ({ $lookup: { from: 'tasks', localField: R.pick(['blockedBy', 'parent', 'path']), foreignField: '_id', as: 'rel', pipeline: [{ $match: filter(0) }, { $sort: { _id: 1 } }, { $project: { ref: 1, estimate: 1 } }] } }),
      () => ({ $lookup: { from: 'activities', let: { t: '$_id', n: '$number' }, as: 'log', pipeline: [{ $match: { $expr: { $eq: ['$task', '$$t'] } } }, { $sort: { at: -1, _id: 1 } }, { $limit: 3 }, { $project: { kind: 1, n: { $add: ['$$n', 1] } } }] } }), () => ({ $lookup: { from: 'projects', localField: 'project', foreignField: '_id', as: 'pr' } }),
      () => ({ $graphLookup: { from: 'tasks', startWith: R.pick(['$parent', '$blockedBy']), connectFromField: R.pick(['parent', 'blockedBy']), connectToField: '_id', as: 'anc', maxDepth: R.int(0, 4), depthField: 'd' } }),
      () => ({ $group: { _id: R.pick([null, path(), { a: path(), b: path() }, expr(1)]), ...some(accs, R.int(1, 4)) } }), () => ({ $setWindowFields: { partitionBy: R.pick(['$project', '$status', path()]), sortBy: { number: 1, _id: 1 }, output: { w: { $sum: R.pick(['$estimate', '$rank']), window: { documents: R.pick([['unbounded', 'current'], [-2, 2], [0, 'unbounded']]) } }, l: { $shift: { output: '$ref', by: R.pick([-1, 2]) } } } } }),
      () => ({ $sort: sortSpec() }), () => ({ $sortByCount: path() }), () => ({ $facet: { a: [{ $match: filter(0) }, { $count: 'n' }], b: [{ $sort: sortSpec() }, { $limit: 3 }, { $project: { ref: 1 } }] } }), () => ({ $replaceWith: { $mergeObjects: [{ k: expr(1) }, '$custom', { _id: '$_id' }] } }), () => ({ $bucketAuto: { groupBy: R.pick(['$number', '$rank', '$createdAt']), buckets: R.int(1, 5), output: some(accs, 2) } }), () => ({ $limit: R.int(1, 50) }), () => ({ $densify: { field: 'number', partitionByFields: ['project'], range: { step: 5, bounds: 'partition' } } }), () => ({ $fill: { partitionByFields: ['project'], sortBy: { number: 1 }, output: { estimate: { method: 'locf' }, rank: { value: 0 } } } }),
    ])());
    return p;
  }
  function update() {
    if (R.chance(.25)) return [R.pick([() => ({ $set: { [R.pick(['x', 'estimate', 'custom.z', 'labels', 'checklist.k', 'custom.sub.who.n'])]: expr(2) } }), () => ({ $unset: field() }), () => ({ $replaceWith: { $mergeObjects: ['$$ROOT', { x: expr(2) }] } })])()];
    const u = {}, p = ['estimate', 'rank', 'labels', 'labels.0', 'labels.4', 'custom', 'custom.env', 'custom.n_points', 'custom.tags', 'custom.tags.2', 'custom.sub.who.1.n', 'custom.sub.who', 'custom.new.deep.x', 'checklist.0.done', 'checklist.$[].done', 'checklist.$[c].text', 'checklist.$.text', 'dueAt', 'title', 'body', 'spent', 'watchers'], f = () => R.pick(p);
    for (let i = R.int(1, 3); i > 0; i--) { const k = f(); const [o, v] = R.pick([() => ['$set', any(R.pick(F))], () => ['$unset', 1], () => ['$inc', num()], () => ['$mul', num()], () => ['$min', num()], () => ['$max', date()], () => ['$push', R.chance(.5) ? text() : { $each: [text(), 'm', num()], $slice: R.int(-3, 3), $sort: R.pick([1, -1]) }], () => ['$addToSet', R.chance(.5) ? text() : { $each: [text(), text(), 1, new Double(1)] }], () => ['$pull', R.pick([text(), { $gt: 'b' }, { $in: ['a', 1, null] }, { done: true }, { text: { $lt: 'm' } }, null])], () => ['$pop', R.pick([1, -1])], () => ['$pullAll', [text(), 'bug', 1]], () => ['$rename', R.pick(['moved', 'custom.moved', 'labels'])], () => ['$bit', { xor: R.int(1, 9) }]])(); (u[o] ??= {})[k] = v; }
    return u;
  }
  const byId = async (c, f) => (await c.collection(work).find(f || {}, opt).sort({ _id: 1 }).toArray());
  const kinds = {
    find: () => { const q = filter(), s = sortSpec(), p = R.chance(.5) ? proj() : undefined, k = R.chance(.3) ? R.int(0, 30) : 0, l = R.chance(.5) ? R.int(1, 60) : 0, col = R.chance(.15) ? { locale: 'en', strength: R.int(1, 2) } : undefined, coll = R.pick(['tasks', work]); return [{ coll, q, s, p, k, l, col }, (c, hint) => c.collection(coll).find(q, { ...opt, hint, projection: p, collation: col, batchSize: R0(l) }).sort(s).skip(k).limit(l).toArray()]; },
    unsorted: () => { const q = filter(), coll = R.pick(['tasks', work]); return [{ coll, q }, (c, hint) => c.collection(coll).find(q, { ...opt, hint, projection: { ref: 1, status: 1, labels: 1 } }).toArray(), true]; },
    count: () => { const q = filter(), coll = R.pick(['tasks', work]); return [{ coll, q }, c => c.collection(coll).countDocuments(q)]; },
    distinct: () => { const f = field(), q = filter(); return [{ f, q }, c => c.collection(work).distinct(f, q)]; },
    aggregate: () => { const p = pipeline(), coll = R.pick(SCALE ? ['tasks'] : ['tasks', work, 'openTasks']); return [{ coll, p }, (c, hint) => c.collection(coll).aggregate(p, { ...opt, hint }).toArray(), true]; },
    updateMany: () => { const q = filter(), u = update(), af = JSON.stringify(u).includes('$[c]') ? [{ 'c.done': true }] : undefined; return [{ q, u, af }, async c => { const w = c.collection(work); let r, e; try { r = await w.updateMany(q, u, { arrayFilters: af }); } catch (x) { e = x.message; if (/^MongoInvalid/.test(x.name)) return e; } return { r, e, after: e && r === undefined ? null : await byId(c) }; }]; },
    findAndModify: () => { const q = filter(), u = update(), s = sortSpec(), o = { sort: s, returnDocument: R.pick(['before', 'after']), upsert: R.chance(.2), projection: { ref: 1, labels: 1, custom: 1, estimate: 1 }, arrayFilters: JSON.stringify(u).includes('$[c]') ? [{ 'c.done': true }] : undefined, ...opt }; return [{ q, u, o }, c => c.collection(work).findOneAndUpdate(q, u, o)]; },
    deleteOne: () => { const q = filter(), s = sortSpec(); return [{ q, s }, c => c.collection(work).findOneAndDelete(q, { sort: s, projection: { ref: 1 } })]; },
  };
  const R0 = l => l > 10 ? 7 : 1000;
  const weights = SCALE ? ['find', 'find', 'unsorted', 'count', 'distinct', 'aggregate'] : ['find', 'find', 'find', 'unsorted', 'unsorted', 'count', 'distinct', 'aggregate', 'aggregate', 'aggregate', 'aggregate', 'updateMany', 'findAndModify', 'deleteOne'];
  const msgs = {}, one = [], out = [], tally = {}, end = Date.now() + secs * 1000; let n = 0;
  while (Date.now() < end) {
    if (n++ % 150 === 0) await reset();
    const kind = R.pick(weights), [args, fn, bag] = kinds[kind](), t = tally[kind] ??= { runs: 0, errors: 0, same: 0, order: 0, rows: 0, differ: 0 };
    const [a, b] = SCALE ? [await L.attempt(() => fn(S[0])), await L.attempt(() => fn(S[1]))] : await Promise.all(S.map(c => L.attempt(() => fn(c))));
    if (SCALE && b.ms > 8 && b.ms > a.ms * 2) { const again = [await L.attempt(() => fn(S[0])), await L.attempt(() => fn(S[1]))].map(x => x.ms); if (again[1] > again[0] * 2) console.log('SLOWER', kind, again.map(x => x.toFixed(1)).join(' / '), L.show(args)); }
    t.runs++; if (a.r.error) t.errors++;
    let c = L.compare(a.text, b.text);
    // When MongoDB itself answers otherwise once it reads the documents in another order, the command has no one right answer.
    if (c === 'different' && fn.length > 1) {
      const other = []; for (const h of [{ $natural: 1 }, { $natural: -1 }]) other.push(await L.attempt(() => fn(S[0], h)));
      if (other.some(o => L.compare(sorted2(a.text), sorted2(o.text)) === 'different')) { t.undefinedOrder = (t.undefinedOrder || 0) + 1; continue; }
    }
    const ea = a.r.error || a.r.ok?.e, eb = b.r.error || b.r.ok?.e;
    // Which of several mistakes in a command is found first is not defined, and neither is the order of what $lookup finds.
    if (c !== 'same' && ea && eb) { t.message = (t.message || 0) + 1; (msgs[kind] ??= []).push([ea.message || ea, eb.message || eb, L.show(args)]); await reset(); continue; }
    if (c !== 'same' && (ea || eb) ) { t.onlyOne = (t.onlyOne || 0) + 1; one.push({ n, name: kind, args: L.show(args), side: ea ? 'mongodb fails' : 'kalkidb fails', message: ea?.message || ea || eb?.message || eb }); await reset(); continue; }
    if (c === 'different' && L.compare(sorted(a.text), sorted(b.text)) !== 'different') c = 'row order';
    if (ea && /update|find|delete/i.test(kind) && kind !== 'find') await reset();
    if (c === 'same') t.same++; else if (c === 'field order') t.order++; else if (c === 'row order' && bag) t.rows++; else { t.differ++; out.push({ n, name: kind, args: L.show(args), mongodb: a.text, kalkidb: b.text }); if (/update|find|delete/i.test(kind)) await reset(); }
    if (!SCALE && (b.ms > 1000 || a.ms > 1000)) console.log('slow', kind, a.ms | 0, b.ms | 0, L.show(args).slice(0, 300));
  }
  for (const c of S) { const v = await c.db.command({ validate: work, full: true }); if (!v.valid) console.log('INVALID', JSON.stringify(v)); await c.close(); }
  fs.writeFileSync(`/tmp/fuzz-${seed}.json`, JSON.stringify(out)); fs.writeFileSync(`/tmp/fuzzmsg-${seed}.json`, JSON.stringify(msgs)); fs.writeFileSync(`/tmp/fuzzone-${seed}.json`, JSON.stringify(one)); console.table(tally);
}
main(+process.argv[2] || 1, +process.argv[3] || 1, +process.argv[4] || 30).catch(e => { console.error(e); process.exit(1); });
