'use strict';
// What the tracker's API does. No code here knows which server it talks to.
const mongoose = require('mongoose');
const defineModels = require('./models');
const { STATUSES, PRIORITIES, CI, validators } = defineModels;
const dec = v => mongoose.Types.Decimal128.fromString(String(v));

class AppError extends Error { constructor(kind, msg) { super(msg); this.name = 'AppError'; this.kind = kind; } }

class Tracker {
  constructor(conn, clock, newId) { this.conn = conn; this.clock = clock; this.id = newId; this.m = defineModels(conn, clock); }

  async setup() {
    const { m, conn } = this;
    for (const M of [m.Org, m.User, m.Membership, m.Project, m.Task, m.Sprint, m.Activity, m.TimeEntry]) {
      const name = M.collection.collectionName;
      await conn.db.createCollection(name, { ...(validators[name] || {}), ...(name === 'tasks' ? { changeStreamPreAndPostImages: { enabled: true } } : {}) });
      await M.createIndexes();
    }
    await conn.db.createCollection('openTasks', { viewOn: 'tasks', pipeline: [
      { $match: { deletedAt: null, status: { $nin: ['done', 'cancelled'] } } },
      { $lookup: { from: 'projects', localField: 'project', foreignField: '_id', as: 'p', pipeline: [{ $project: { key: 1, name: 1, archivedAt: 1 } }] } },
      { $unwind: '$p' }, { $match: { 'p.archivedAt': null } },
      { $set: { projectKey: '$p.key', overdue: { $lt: ['$dueAt', new Date('2026-06-01')] }, prio: { $indexOfArray: [PRIORITIES, '$priority'] } } }, { $unset: ['p', 'body'] }] });
  }

  tx(fn) { return this.conn.transaction(fn); }

  // ---- organizations and people
  createUser(d) { return this.m.User.create({ _id: this.id(), ...d }); }
  createOrg({ name, slug, plan, owner, settings }) {
    const { m } = this, org = this.id(), mem = this.id();
    return this.tx(async session => {
      const [o] = await m.Org.create([{ _id: org, name, slug, plan, settings, usage: { seats: 1 } }], { session });
      await m.Membership.create([{ _id: mem, org, user: owner, role: 'owner', rate: dec('120.50') }], { session });
      return o;
    });
  }
  invite(org, user, role, rate) {
    const { m } = this, _id = this.id();
    return this.tx(async session => {
      const o = await m.Org.findOneAndUpdate({ _id: org, $expr: { $lt: ['$usage.seats', '$limits.seats'] } }, { $inc: { 'usage.seats': 1 } }, { session, returnDocument: 'after' });
      if (!o) throw new AppError('limit', 'no seat left');
      const [x] = await m.Membership.create([{ _id, org, user, role, rate: dec(rate), state: 'invited' }], { session });
      return { seats: o.usage.seats, membership: x };
    });
  }
  accept(org, user) { return this.m.Membership.findOneAndUpdate({ org, user, state: 'invited' }, { state: 'active' }, { returnDocument: 'after', runValidators: true }); }
  removeMember(org, user) {
    const { m } = this;
    return this.tx(async session => {
      const r = await m.Membership.updateOne({ org, user, state: { $ne: 'removed' }, role: { $ne: 'owner' } }, { $set: { state: 'removed' } }, { session });
      if (!r.modifiedCount) throw new AppError('not_found', 'no such member');
      const t = await m.Task.updateMany({ org, $or: [{ assignees: user }, { watchers: user }] }, { $pull: { assignees: user, watchers: user } }, { session });
      await m.Org.updateOne({ _id: org }, { $inc: { 'usage.seats': -1 } }, { session });
      return { members: r, tasks: t };
    });
  }
  transferOwnership(org, to) {
    const { m } = this;
    return this.tx(async session => {
      const old = await m.Membership.findOneAndUpdate({ org, role: 'owner', state: 'active' }, { role: 'admin' }, { session });
      const now = await m.Membership.findOneAndUpdate({ org, user: to, state: 'active' }, { role: 'owner' }, { session, returnDocument: 'after' });
      if (!now) throw new AppError('not_found', 'the new owner is no member');
      return { old, now };
    });
  }
  // One role lookup per request, joined with the organization.
  can(org, user) {
    return this.m.Membership.findOne({ org, user, state: 'active' }).select('role projects').populate({ path: 'org', select: 'name plan usage' }).lean();
  }

  // ---- projects
  createProject({ org, key, name, lead, fields }) {
    const { m } = this, _id = this.id();
    return this.tx(async session => {
      const o = await m.Org.findOneAndUpdate({ _id: org, $expr: { $lt: ['$usage.projects', '$limits.projects'] } }, { $inc: { 'usage.projects': 1 } }, { session });
      if (!o) throw new AppError('limit', 'no project left');
      const [p] = await m.Project.create([{ _id, org, key, name, lead, fields, columns: STATUSES.map((status, i) => ({ status, wip: 5 + i, tasks: 0 })) }], { session });
      await m.Membership.updateMany({ org, state: 'active', $or: [{ role: { $in: ['owner', 'admin'] } }, { user: lead }] }, { $addToSet: { projects: { project: _id, role: 'maintainer' } } }, { session });
      return p;
    });
  }
  archiveProject(p) { return this.m.Project.findOneAndUpdate({ _id: p, archivedAt: null }, { archivedAt: this.clock.now() }, { returnDocument: 'after' }); }
  unarchiveProject(p) { return this.m.Project.findOneAndUpdate({ _id: p }, { archivedAt: null }, { returnDocument: 'after' }); }
  renameField(project, from, to) {
    const { m } = this;
    return this.tx(async session => {
      const a = await m.Project.updateOne({ _id: project, 'fields.key': from }, { $set: { 'fields.$.key': to } }, { session });
      const b = await m.Task.updateMany({ project, [`custom.${from}`]: { $exists: true } }, { $rename: { [`custom.${from}`]: `custom.${to}` } }, { session, strict: false });
      return { a, b };
    });
  }
  setWip(project, over, wip) {
    return this.m.Project.findOneAndUpdate({ _id: project }, { $set: { 'columns.$[c].wip': wip } }, { arrayFilters: [{ 'c.wip': { $gt: over }, 'c.status': { $nin: ['done', 'cancelled'] } }], returnDocument: 'after' });
  }

  // ---- tasks
  log(session, t, actor, op, changes) {
    return this.m.Change.create([{ _id: this.id(), org: t.org, project: t.project, task: t._id, actor, at: this.clock.now(), op, changes }], { session });
  }
  // Two changes to the shape of one project must not pass each other: snapshot isolation alone would let them make a cycle.
  lockTree(session, project) { return this.m.Project.updateOne({ _id: project }, { $inc: { 'stats.shape': 1 } }, { session }); }
  bump(session, project, from, to) {
    const inc = {}, arrayFilters = [];
    if (from) { inc[`stats.${from}`] = -1; inc['columns.$[f].tasks'] = -1; arrayFilters.push({ 'f.status': from }); }
    if (to) { inc[`stats.${to}`] = 1; inc['columns.$[t].tasks'] = 1; arrayFilters.push({ 't.status': to }); }
    return this.m.Project.updateOne({ _id: project }, { $inc: inc }, { arrayFilters, session });
  }
  createTask(actor, d) {
    const { m } = this, _id = this.id(), logId = null;
    return this.tx(async session => {
      const p = await m.Project.findOneAndUpdate({ _id: d.project, archivedAt: null }, { $inc: { seq: 1 } }, { session, returnDocument: 'after' });
      if (!p) throw new AppError('not_found', 'no such project');
      let path = [];
      if (d.parent) {
        const parent = await m.Task.findOne({ _id: d.parent, project: d.project, deletedAt: null }, 'path').session(session);
        if (!parent) throw new AppError('not_found', 'no such parent');
        path = [...parent.path, parent._id];
      }
      const [t] = await m.Task.create([{ ...d, _id, org: p.org, number: p.seq, ref: `${p.key}-${p.seq}`, path }], { session });
      await this.bump(session, p._id, null, t.status);
      await m.Org.updateOne({ _id: p.org }, { $inc: { 'usage.tasks': 1 } }, { session });
      await this.log(session, t, actor, 'create', [{ field: 'status', from: null, to: t.status }]);
      return t;
    });
  }
  setStatus(actor, id, status) {
    const { m } = this;
    return this.tx(async session => {
      const t = await m.Task.findOne({ _id: id, deletedAt: null }).session(session);
      if (!t) throw new AppError('not_found', 'no such task');
      if (status === 'done') {
        const open = await m.Task.countDocuments({ _id: { $in: t.blockedBy }, deletedAt: null, status: { $nin: ['done', 'cancelled'] } }).session(session);
        if (open) throw new AppError('blocked', `${open} open blockers`);
      }
      const from = t.status;
      if (from === status) return t;
      t.status = status;
      if (status === 'in_progress' && !t.startedAt) t.startedAt = this.clock.now();
      t.completedAt = status === 'done' ? this.clock.now() : undefined;
      await t.save({ session });
      await this.bump(session, t.project, from, status);
      await this.log(session, t, actor, 'status', [{ field: 'status', from, to: status }]);
      return t;
    });
  }
  // Moves a task with everything below it: the path of every descendant is rewritten by the server.
  moveTask(actor, id, parent) {
    const { m } = this;
    return this.tx(async session => {
      const t = await m.Task.findById(id).session(session).lean();
      if (!t) throw new AppError('not_found', 'no such task');
      await this.lockTree(session, t.project);
      const p = parent ? await m.Task.findOne({ _id: parent, project: t.project }).session(session).lean() : null;
      if (parent && !p) throw new AppError('not_found', 'no such parent');
      if (p && (String(p._id) === String(id) || p.path.some(x => String(x) === String(id)))) throw new AppError('cycle', 'a task cannot be below itself');
      const path = p ? [...p.path, p._id] : [];
      await m.Task.updateOne({ _id: id }, { $set: { parent: parent || null, path } }, { session });
      const r = await m.Task.updateMany({ path: id }, [{ $set: { path: { $concatArrays: [path, { $slice: ['$path', { $indexOfArray: ['$path', id] }, { $size: '$path' }] }] } } }], { session, updatePipeline: true });
      await this.log(session, t, actor, 'move', [{ field: 'parent', from: t.parent, to: parent || null }]);
      return r;
    });
  }
  addDependency(actor, id, on) {
    const { m } = this;
    return this.tx(async session => {
      const t = await m.Task.findById(id, 'project').session(session).lean();
      if (!t) throw new AppError('not_found', 'no such task');
      await this.lockTree(session, t.project);
      const [c] = await m.Task.aggregate([
        { $match: { _id: on } },
        { $graphLookup: { from: 'tasks', startWith: '$blockedBy', connectFromField: 'blockedBy', connectToField: '_id', as: 'chain', depthField: 'depth', restrictSearchWithMatch: { deletedAt: null } } },
        { $project: { hit: { $in: [id, '$chain._id'] }, longest: { $max: '$chain.depth' }, n: { $size: '$chain' } } }]).session(session);
      if (!c) throw new AppError('not_found', 'no such task');
      if (c.hit || String(id) === String(on)) throw new AppError('cycle', `through ${c.n} tasks, ${c.longest} deep`);
      const r = await m.Task.findOneAndUpdate({ _id: id }, { $addToSet: { blockedBy: on } }, { session, returnDocument: 'after', projection: 'ref blockedBy' });
      return { chain: c, r };
    });
  }
  // Load, change in memory, save: Mongoose sends only what changed, guarded by the version.
  async editTask(id, fn) { const t = await this.m.Task.findById(id); if (!t) throw new AppError('not_found', 'no such task'); fn(t); await t.save(); return t; }
  updateTask(id, u, o = {}) { return this.m.Task.findOneAndUpdate({ _id: id }, u, { returnDocument: 'after', strict: false, updatePipeline: true, ...o }); }
  toggleCheck(id, text, by) { return this.m.Task.updateOne({ _id: id, 'checklist.text': text }, { $set: { 'checklist.$.done': true, 'checklist.$.by': by } }); }
  checkAll(id) { return this.updateTask(id, { $set: { 'checklist.$[].done': true } }); }
  bulkEdit(org, filter, u, o) { return this.m.Task.updateMany({ org, ...filter }, u, { strict: false, updatePipeline: true, ...o }); }
  // A deleted task takes its subtree along.
  trash(actor, id) {
    const { m } = this;
    return this.tx(async session => {
      const at = this.clock.now();
      const tasks = await m.Task.find({ $or: [{ _id: id }, { path: id }], deletedAt: null }, 'org project status').sort('_id').session(session);
      if (!tasks.length) throw new AppError('not_found', 'no such task');
      const r = await m.Task.updateMany({ _id: { $in: tasks.map(t => t._id) } }, { deletedAt: at }, { session });
      for (const t of tasks) await this.bump(session, t.project, t.status, null);
      await m.Org.updateOne({ _id: tasks[0].org }, { $inc: { 'usage.tasks': -tasks.length } }, { session });
      await this.log(session, tasks[0], actor, 'trash', tasks.map(t => ({ field: 'deletedAt', from: null, to: t._id })));
      return r;
    });
  }
  purge(org, before) { return this.m.Task.deleteMany({ org, deletedAt: { $lt: before, $ne: null } }); }

  comment(org, task, actor, text, mentions) { return this.m.Comment.create({ _id: this.id(), org, task, actor, at: this.clock.now(), text, mentions, reactions: {} }); }
  react(id, emoji, user) { return this.m.Comment.findOneAndUpdate({ _id: id }, { $addToSet: { [`reactions.${emoji}`]: user } }, { returnDocument: 'after' }); }
  logTime(d) {
    const { m } = this, _id = this.id();
    return this.tx(async session => {
      const mem = await m.Membership.findOne({ org: d.org, user: d.user }).sort({ _id: 1 }).session(session).lean();
      // Let the server do the arithmetic on decimals.
      const [{ cost } = {}] = await m.Membership.aggregate([{ $match: { _id: mem?._id } }, { $project: { cost: { $round: [{ $divide: [{ $multiply: [{ $ifNull: ['$rate', dec(0)] }, d.minutes] }, 60] }, 2] } } }]).session(session);
      const [e] = await m.TimeEntry.create([{ _id, ...d, cost }], { session });
      const t = await m.Task.findOneAndUpdate({ _id: d.task }, { $inc: { spent: cost ?? dec(0) } }, { session, returnDocument: 'after', projection: 'spent' });
      return { e, t };
    });
  }
  startSprint(id) { return this.m.Sprint.findOneAndUpdate({ _id: id }, { state: 'active' }, { returnDocument: 'after' }); }

  // ---- import from another tracker: upserts by external id, bad rows are reported, good ones stay
  async importTasks(org, project, rows, { ordered = false } = {}) {
    const { m } = this;
    const p = await m.Project.findOneAndUpdate({ _id: project }, { $inc: { seq: rows.length } });
    const ops = rows.map((r, i) => {
      if (r.op === 'insert') return { insertOne: { document: { _id: this.id(), org, project, number: p.seq + i + 1, ref: `${p.key}-${p.seq + i + 1}`, path: [], parent: null, blockedBy: [], deletedAt: null, ...r.doc } } };
      if (r.op === 'delete') return { deleteOne: { filter: { org, externalId: r.externalId, deletedAt: null } } };
      if (r.op === 'replace') return { replaceOne: { filter: { org, externalId: r.externalId, deletedAt: null }, replacement: { org, project, number: p.seq + i + 1, ref: `${p.key}-${p.seq + i + 1}`, externalId: r.externalId, deletedAt: null, ...r.doc }, upsert: r.upsert } };
      return { updateOne: { filter: { org, externalId: r.externalId, deletedAt: null }, upsert: true,
        update: { $set: r.doc, $setOnInsert: { _id: this.id(), project, number: p.seq + i + 1, ref: `${p.key}-${p.seq + i + 1}`, path: [], parent: null, blockedBy: [] } } } };
    });
    return m.Task.collection.bulkWrite(ops, { ordered });
  }

  // ---- reading
  board(org, project) {
    return this.m.Task.aggregate([
      { $match: { org, project, deletedAt: null } }, { $sort: { rank: 1, _id: 1 } },
      { $group: { _id: '$status', n: { $sum: 1 }, points: { $sum: '$estimate' }, top: { $firstN: { n: 5, input: { ref: '$ref', title: '$title', a: '$assignees' } } } } },
      { $set: { order: { $indexOfArray: [STATUSES, '$_id'] } } }, { $sort: { order: 1 } }]);
  }
  taskPage(id) {
    const { m } = this;
    return Promise.all([
      m.Task.findById(id).populate('assignees watchers', 'name email').populate({ path: 'blockedBy', select: 'ref status title', options: { sort: { ref: 1 } } }).populate('project', 'key name').populate({ path: 'parent', select: 'ref parent', populate: { path: 'parent', select: 'ref' } }).lean(),
      m.Task.find({ path: id }).sort({ number: 1 }).select('ref status path').lean(),
      m.Activity.find({ task: id }).sort({ at: 1, _id: 1 }).populate('actor', 'name').lean(),
      m.TimeEntry.aggregate([{ $match: { task: id } }, { $group: { _id: '$user', min: { $sum: '$minutes' }, cost: { $sum: '$cost' } } }, { $sort: { _id: 1 } }]),
    ]);
  }
  tree(root) {
    return this.m.Task.aggregate([{ $match: { _id: root } },
      { $graphLookup: { from: 'tasks', startWith: '$_id', connectFromField: '_id', connectToField: 'parent', as: 'below', depthField: 'depth', maxDepth: 6 } },
      { $set: { below: { $sortArray: { input: { $map: { input: '$below', in: { ref: '$$this.ref', n: '$$this.number', depth: '$$this.depth', est: '$$this.estimate' } } }, sortBy: { depth: 1, n: 1 } } } } },
      { $project: { ref: 1, below: 1, total: { $sum: '$below.est' }, perDepth: { $reduce: { input: '$below', initialValue: [], in: { $cond: [{ $gt: [{ $size: '$$value' }, '$$this.depth'] }, '$$value', { $concatArrays: ['$$value', ['$$this.n']] }] } } } } }]);
  }
  search(org, q, limit = 20) {
    return this.m.Task.find({ org, deletedAt: null, $text: { $search: q } }, { score: { $meta: 'textScore' }, ref: 1, title: 1 }).sort({ score: { $meta: 'textScore' }, _id: 1 }).limit(limit).lean();
  }
  myWork(org, user, now) {
    return this.m.Task.aggregate([
      { $match: { org, assignees: user, deletedAt: null, status: { $nin: ['done', 'cancelled'] } } },
      { $set: { bucket: { $switch: { branches: [
        { case: { $eq: [{ $ifNull: ['$dueAt', null] }, null] }, then: 'none' }, { case: { $lt: ['$dueAt', now] }, then: 'overdue' },
        { case: { $lt: ['$dueAt', { $dateAdd: { startDate: now, unit: 'week', amount: 1, timezone: 'America/New_York' } }] }, then: 'week' }], default: 'later' } } } },
      { $lookup: { from: 'tasks', localField: 'blockedBy', foreignField: '_id', as: 'blockers', pipeline: [{ $match: { status: { $ne: 'done' } } }, { $sort: { number: 1 } }, { $project: { ref: 1, status: 1 } }] } },
      { $sort: { dueAt: 1, _id: 1 } }, { $project: { ref: 1, bucket: 1, dueAt: 1, blockers: 1 } },
      { $group: { _id: '$bucket', tasks: { $push: '$$ROOT' } } }, { $sort: { _id: 1 } }]);
  }
  feed(org, after, limit = 25) {
    const f = { org };
    if (after) f.$or = [{ at: { $lt: after.at } }, { at: after.at, _id: { $lt: after._id } }];
    return this.m.Activity.find(f).sort({ at: -1, _id: -1 }).limit(limit).populate('task', 'ref title').lean();
  }
  orgDashboard(org) {
    return this.m.Task.aggregate([{ $match: { org, deletedAt: null } }, { $facet: {
      status: [{ $sortByCount: '$status' }, { $sort: { count: -1, _id: 1 } }],
      labels: [{ $unwind: '$labels' }, { $group: { _id: '$labels', n: { $sum: 1 }, est: { $avg: '$estimate' }, sd: { $stdDevPop: '$estimate' } } }, { $sort: { n: -1, _id: 1 } }, { $limit: 10 }],
      ages: [{ $bucket: { groupBy: '$estimate', boundaries: [0, 1, 3, 8, 21, 1000], default: 'none', output: { n: { $sum: 1 }, refs: { $minN: { n: 3, input: '$number' } } } } }],
      people: [{ $unwind: '$assignees' }, { $group: { _id: '$assignees', open: { $sum: { $cond: [{ $in: ['$status', ['done', 'cancelled']] }, 0, 1] } }, spent: { $sum: '$spent' } } },
        { $lookup: { from: 'users', localField: '_id', foreignField: '_id', as: 'u' } }, { $lookup: { from: 'memberships', let: { u: '$_id' }, as: 'mem', pipeline: [{ $match: { $expr: { $and: [{ $eq: ['$user', '$$u'] }, { $eq: ['$org', org] }] }, state: 'active' } }, { $project: { _id: 0, role: 1, rate: 1 } }] } },
        { $project: { open: 1, spent: 1, name: { $first: '$u.name' }, role: { $ifNull: [{ $first: '$mem.role' }, 'gone'] }, rate: { $first: '$mem.rate' } } }, { $sort: { open: -1, _id: 1 } }],
      weeks: [{ $match: { completedAt: { $type: 'date' } } }, { $group: { _id: { $dateTrunc: { date: '$completedAt', unit: 'week', startOfWeek: 'monday', timezone: 'Europe/Berlin' } }, done: { $sum: 1 }, points: { $sum: '$estimate' } } }, { $sort: { _id: 1 } }],
    } }]);
  }
  burndown(org, project) {
    return this.m.Change.aggregate([{ $match: { org, project, op: { $in: ['create', 'status'] } } }, { $unwind: '$changes' },
      { $group: { _id: { $dateToString: { date: '$at', format: '%G-W%V', timezone: 'Asia/Kolkata' } }, first: { $min: '$at' }, opened: { $sum: { $cond: [{ $eq: ['$op', 'create'] }, 1, 0] } }, closed: { $sum: { $cond: [{ $eq: ['$changes.to', 'done'] }, 1, 0] } } } },
      { $setWindowFields: { sortBy: { _id: 1 }, output: { open: { $sum: { $subtract: ['$opened', '$closed'] }, window: { documents: ['unbounded', 'current'] } }, avg: { $avg: '$closed', window: { documents: [-3, 0] } }, prev: { $shift: { output: '$closed', by: -1, default: 0 } } } } },
      { $sort: { _id: 1 } }]);
  }
  timesheet(org, from, to, tz) {
    return this.m.TimeEntry.aggregate([{ $match: { org, day: { $gte: from, $lt: to } } },
      { $group: { _id: { u: '$user', d: { $dateToString: { date: '$day', format: '%Y-%m-%d', timezone: tz } } }, min: { $sum: '$minutes' }, cost: { $sum: '$cost' }, p: { $addToSet: '$project' } } },
      { $sort: { '_id.u': 1, '_id.d': 1 } }, { $group: { _id: '$_id.u', days: { $push: { k: '$_id.d', v: '$min' } }, cost: { $sum: '$cost' }, projects: { $push: '$p' } } },
      { $project: { days: { $arrayToObject: '$days' }, cost: { $toString: '$cost' }, projects: { $sortArray: { input: { $reduce: { input: '$projects', initialValue: [], in: { $setUnion: ['$$value', '$$this'] } } }, sortBy: 1 } } } },
      { $lookup: { from: 'users', localField: '_id', foreignField: '_id', as: 'user' } }, { $replaceWith: { $mergeObjects: ['$$ROOT', { user: { $first: '$user.email' } }] } }, { $sort: { _id: 1 } }]);
  }
  gantt(org, project) {
    return this.m.Task.aggregate([{ $match: { org, project, dueAt: { $ne: null } } },
      { $setWindowFields: { partitionBy: '$status', sortBy: { number: 1 }, output: { pos: { $documentNumber: {} }, sum: { $sum: '$estimate', window: { documents: ['unbounded', 'current'] } } } } },
      { $setWindowFields: { partitionBy: '$status', sortBy: { dueAt: 1 }, output: { near: { $sum: '$estimate', window: { range: [-7, 7], unit: 'day' } }, rank: { $rank: {} }, dense: { $denseRank: {} } } } },
      { $project: { ref: 1, pos: 1, near: 1, rank: 1, dense: 1, sum: 1, days: { $dateDiff: { startDate: '$startedAt', endDate: '$dueAt', unit: 'day', timezone: 'Asia/Kolkata' } } } }, { $sort: { ref: 1 } }]);
  }
  tenantUsage() {
    return this.m.Org.aggregate([{ $lookup: { from: 'tasks', localField: '_id', foreignField: 'org', as: 't', pipeline: [{ $match: { deletedAt: null } }, { $group: { _id: '$priority', n: { $sum: 1 } } }, { $sort: { _id: 1 } }] } },
      { $lookup: { from: 'memberships', localField: '_id', foreignField: 'org', as: 'm', pipeline: [{ $group: { _id: { r: '$role', s: '$state' }, n: { $count: {} } } }, { $sort: { _id: 1 } }] } },
      { $unionWith: { coll: 'projects', pipeline: [{ $group: { _id: '$org', projects: { $sum: 1 }, live: { $sum: { $cond: [{ $not: ['$archivedAt'] }, 1, 0] } } } }] } },
      { $group: { _id: '$_id', name: { $max: '$name' }, t: { $max: '$t' }, m: { $max: '$m' }, projects: { $max: '$projects' }, live: { $max: '$live' } } }, { $sort: { _id: 1 } }]);
  }
  rollup(org) { // a nightly report table
    return this.m.TimeEntry.aggregate([{ $match: { org } }, { $group: { _id: { org: '$org', project: '$project', m: { $dateTrunc: { date: '$day', unit: 'month' } } }, minutes: { $sum: '$minutes' }, cost: { $sum: '$cost' } } },
      { $merge: { into: 'rollups', on: '_id', whenMatched: [{ $set: { runs: { $add: [{ $ifNull: ['$runs', 1] }, 1] }, minutes: '$$new.minutes', cost: '$$new.cost', delta: { $subtract: ['$$new.minutes', '$minutes'] } } }], whenNotMatched: 'insert' } }]);
  }
  findPeople(q) { return this.m.User.find({ name: { $gte: q } }).collation({ locale: 'de', strength: 1 }).sort({ name: 1, _id: 1 }).limit(10).select('name').lean(); }
  orgBySlug(slug) { return this.m.Org.findOne({ slug }).collation(CI).lean(); }
}
module.exports = { Tracker, AppError };
