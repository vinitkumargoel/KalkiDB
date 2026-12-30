'use strict';
// Runs one seeded workload of the tracker on both servers, step by step, and compares every answer and then all data.
// node workload.js [seed] [steps]
const fs = require('fs');
const mongoose = require('mongoose');
const { Tracker } = require('./service');
const { STATUSES, PRIORITIES } = require('./models');
const L = require('./lib');
const dec = v => mongoose.Types.Decimal128.fromString(String(v));

const WORDS = 'login crash button export slow invoice tenant dashboard search filter mobile sync token expired größe naïve résumé running runs ran database index import deadline report chart avatar webhook retry timeout Straße 日本語 émoji'.split(' ');
const LABELS = ['bug', 'Bug', 'feature', 'ui', 'backend', 'ops', 'p0', 'customer:acme', 'a.b', 'ünïcode', 'good first issue'];
const NAMES = ['Zoë', 'zoe', 'Ångström', 'Anders', 'Müller', 'Mueller', 'muller', 'Óscar', 'oscar', 'Émile', 'emil', 'ßen', 'Ssen', 'Ñu', 'nu', 'O’Neil', 'O\'Neil', '李雷', 'Иван'];

async function run(seed, steps, log = console.log) {
  const R = L.rng(seed), sides = {};
  for (const [name, uri] of Object.entries(L.URIS)) {
    const conn = await L.connect(L.withDb(uri, `tracker_${seed}`)); await conn.dropDatabase();
    const clock = new L.Deterministic(); sides[name] = { conn, clock, app: new Tracker(conn, clock, () => clock.id()) };
  }
  const { mongodb: M, kalkidb: K } = sides, diffs = [], errs = {}, count = {}, time = {}; let n = 0;
  async function step(name, fn, args) {
    n++; const out = [];
    for (const s of [M, K]) { s.clock.begin(n); out.push(await L.attempt(() => fn(s.app, s))); }
    const c = L.compare(out[0].text, out[1].text), k = count[name] ??= { runs: 0, errors: 0, differ: 0 };
    k.runs++; if (out[0].r.error) { k.errors++; (errs[name] ??= {})[String(out[0].r.error.message).slice(0, 160)] ??= n; }
    const t = time[name] ??= [[], []]; t[0].push(out[0].ms); t[1].push(out[1].ms);
    if (c !== 'same') { k.differ++; diffs.push({ n, name, kind: c, args: args && L.show(args), mongodb: out[0].text, kalkidb: out[1].text }); }
    return out[0].r;
  }
  const w = k => Array.from({ length: k }, () => R.pick(WORDS)).join(' ');
  await step('setup', a => a.setup());

  const users = [], orgs = [], projects = [], tasks = [], comments = [], sprints = [], pages = {};
  for (let i = 0; i < 40; i++) {
    const d = { email: `U${i % 37}@Example.com`, name: `${R.pick(NAMES)} ${R.pick(NAMES)}`, skills: R.some(WORDS, 3), externalId: R.chance(0.5) ? `x${R.int(0, 30)}` : undefined };
    const r = await step('createUser', a => a.createUser(d), d); if (r.ok) users.push(r.ok._id);
  }
  for (const [i, slug] of ['acme', 'ACME', 'globex', 'Initech', 'umbrella', 'Glöbex', 'initech'].entries()) {
    const d = { name: ` ${slug} Inc `, slug, plan: R.pick(['free', 'team', 'enterprise', ...(i === 4 ? ['gold'] : [])]), owner: users[i], settings: { theme: 'dark', 'week start': i, nested: { a: [1, 2.5, null] } } };
    const r = await step('createOrg', a => a.createOrg(d), d); if (r.ok) orgs.push({ id: r.ok._id, people: [users[i]] });
  }
  const org = () => R.pick(orgs), today = () => new Date(Date.UTC(2026, 0, 5) + n * 47 * 60e3), days = d => new Date(today().getTime() + d * 864e5);
  for (const o of orgs) for (const u of R.some(users, 12)) { await step('invite', a => a.invite(o.id, u, 'member', '80.333'), [o.id, u]); await step('accept', a => a.accept(o.id, u)); o.people.push(u); }
  async function newProject() {
    const o = org(), key = R.pick(['WEB', 'API', 'OPS', 'APP', 'DATA', 'CORE']);
    const d = { org: o.id, key, name: w(2), lead: R.pick(o.people), fields: [{ key: 'n_points', type: 'number' }, { key: 'd_ship', type: 'date' }, { key: 'env', type: 'select', options: ['dev', 'prod'] }, { key: 'tags', type: 'multi' }] };
    const r = await step('createProject', a => a.createProject(d), d); if (r.ok) projects.push({ id: r.ok._id, org: o });
  }
  for (let i = 0; i < 14; i++) await newProject();
  const custom = () => { const c = {}; if (R.chance(.6)) c.n_points = R.pick([1, 2, 3, 5, 8, 0.5, null, -0, 13, R.chance(.1) ? 'five' : 4]); if (R.chance(.4)) c.d_ship = days(R.int(-20, 40)); if (R.chance(.5)) c.env = R.pick(['dev', 'prod', 'staging']); if (R.chance(.4)) c.tags = R.some(['a', 'b', 'c', 1, null, true], R.int(0, 3)); if (R.chance(.2)) c.sub = { lvl: R.int(1, 3), who: [{ n: R.int(1, 5) }, { n: 'x' }] }; return c; };
  const T = () => R.pick(tasks), P = () => R.pick(projects);
  const newTask = () => { const p = P(), par = R.chance(.45) && tasks.filter(t => t.p === p); return { p, d: { project: p.id, title: w(R.int(1, 6)), body: R.chance(.6) ? w(R.int(5, 40)) : undefined, status: R.pick(['backlog', 'todo', 'in_progress']), priority: R.pick(PRIORITIES), parent: par?.length ? R.pick(par.slice(-15)).id : null, assignees: R.some(p.org.people, R.int(0, 3)), watchers: R.some(p.org.people, R.int(0, 4)), labels: R.some(LABELS, R.int(0, 4)), estimate: R.pick([undefined, null, 0, 1, 2, 3, 5, 8, 13, 0.5, 21]), dueAt: R.chance(.6) ? days(R.int(-10, 60)) : undefined, rank: R.pick([0, 1, 1.5, 2, R.f() * 100]), custom: custom(), externalId: R.chance(.3) ? `EXT-${R.int(1, 400)}` : undefined, checklist: Array.from({ length: R.int(0, 3) }, (_, i) => ({ _id: new mongoose.Types.ObjectId(Buffer.from(`check${String(n).padStart(6, '0')}${i}`)), text: R.pick(WORDS) })) } }; };
  const addTask = async () => { const { p, d } = newTask(); const r = await step('createTask', a => a.createTask(p.org.people[0], d), d); if (r.ok) tasks.push({ id: r.ok._id, p, checks: d.checklist.map(c => c.text) }); };
  for (let i = 0; i < 60; i++) await addTask();

  const actions = {
    createTask: [14, addTask],
    setStatus: [16, () => { const t = T(), s = R.pick(STATUSES), u = R.pick(t.p.org.people); return step('setStatus', a => a.setStatus(u, t.id, s), [t.id, s]); }],
    moveTask: [6, () => { const t = T(), same = tasks.filter(x => x.p === t.p), to = R.chance(.2) ? null : R.pick(same).id; return step('moveTask', a => a.moveTask(t.p.org.people[0], t.id, to), [t.id, to]); }],
    addDependency: [8, () => { const t = T(), same = tasks.filter(x => x.p === t.p), o = R.pick(same); return step('addDependency', a => a.addDependency(t.p.org.people[0], t.id, o.id), [t.id, o.id]); }],
    editTask: [8, () => { const t = T(), ti = w(3), c = custom(), l = R.pick(LABELS), k = R.int(0, 5); return step('editTask', a => a.editTask(t.id, d => { d.title = ti; if (k === 0) { d.custom = c; } if (k === 1) d.labels.push(l); if (k === 2) d.labels.pull(l); if (k === 3) d.checklist.splice(0, 1); if (k === 4) { d.set('custom.n_points', 7); d.markModified('custom'); } if (k === 5) d.estimate = 5000; }), [t.id, k, l]); }],
    updateOps: [12, () => {
      const t = T(), p = t.p.org.people, u = R.pick([
        { $push: { labels: { $each: R.some(LABELS, 2), $position: R.pick([0, 1, -1]), $slice: R.pick([5, -3]) } } }, { $push: { checklist: { $each: [{ text: w(1), done: R.chance(.5) }], $sort: { done: 1, text: -1 } } } },
        { $pull: { checklist: { done: true } } }, { $pullAll: { labels: R.some(LABELS, 3) } }, { $pop: { labels: R.pick([1, -1]) } }, { $addToSet: { assignees: { $each: R.some(p, 8) } } },
        { $inc: { estimate: R.pick([1, 0.1, -3]) } }, { $mul: { rank: 1.1, 'custom.n_points': 2 } }, { $min: { dueAt: days(3) }, $max: { 'custom.n_points': 5 } }, { $rename: { 'custom.env': 'custom.environment' } }, { $unset: { dueAt: 1, 'custom.sub.who.0': 1 } },
        { $set: { 'custom.sub.who.3.n': 9, 'custom.a.b.c': [] } }, { $bit: { 'custom.flags': { or: R.int(0, 15) } } }, { $set: { 'custom.n_points': 'text' } }, { $set: { labels: 'scalar' } }, { $currentDate: { 'custom.zz': { $type: 'date' } }, $unset: { 'custom.zz': 1 } },
        [{ $set: { 'custom.score': { $multiply: [{ $ifNull: ['$estimate', 1] }, { $add: [1, { $size: '$labels' }] }] }, labels: { $sortArray: { input: { $setUnion: ['$labels', ['auto']] }, sortBy: 1 } } } }, { $unset: ['custom.a'] }],
        [{ $set: { custom: { $setField: { field: 'x.y', input: '$custom', value: '$number' } } } }], [{ $replaceWith: { $mergeObjects: ['$$ROOT', { status: 'done' }] } }],
      ]);
      return step('updateOps', a => a.updateTask(t.id, u), [t.id, u]);
    }],
    bulkEdit: [4, () => { const o = org(), [f, u, x] = R.pick([[{ labels: 'bug' }, { $set: { 'checklist.$[c].done': true } }, { arrayFilters: [{ 'c.text': { $regex: '^r', $options: 'i' } }] }], [{ priority: 'low', 'custom.env': { $in: ['dev', null] } }, { $set: { 'custom.env': 'dev' }, $inc: { rank: 1 } }], [{ checklist: { $elemMatch: { done: false, text: { $gt: 'm' } } } }, { $set: { 'checklist.$.done': true } }], [{ estimate: { $gte: 5 }, labels: { $size: 2 } }, { $mul: { estimate: 5 } }], [{ $expr: { $gt: [{ $size: '$assignees' }, 2] } }, [{ $set: { assignees: { $slice: ['$assignees', 2] } } }]], [{ 'custom.n_points': { $type: 'number', $lt: 3 } }, { $push: { labels: 'small' } }]]); return step('bulkEdit', a => a.bulkEdit(o.id, f, u, x), [o.id, f, u, x]); }],
    toggleCheck: [4, () => { const t = T(), c = R.pick(t.checks.length ? t.checks : ['none']); return R.chance(.3) ? step('checkAll', a => a.checkAll(t.id)) : step('toggleCheck', a => a.toggleCheck(t.id, c, t.p.org.people[0]), [t.id, c]); }],
    trash: [2, () => { const t = T(); return step('trash', a => a.trash(t.p.org.people[0], t.id), [t.id]); }],
    purge: [.5, () => { const o = org(); return step('purge', a => a.purge(o.id, days(-20))); }],
    comment: [8, async () => { const t = T(), x = w(8), mm = R.some(t.p.org.people, 2); const r = await step('comment', a => a.comment(t.p.org.id, t.id, t.p.org.people[1], x, mm)); if (r.ok) comments.push(r.ok._id); }],
    react: [3, () => { if (!comments.length) return; const c = R.pick(comments), e = R.pick(['👍', 'tada', 'eyes']), u = R.pick(users); return step('react', a => a.react(c, e, u)); }],
    logTime: [10, () => { const t = T(), d = { org: t.p.org.id, project: t.p.id, task: t.id, user: R.pick(t.p.org.people), day: new Date(days(-R.int(0, 9)).setUTCHours(R.pick([0, 5, 22]))), minutes: R.pick([15, 30, 45, 61, 480, 0, 1500, 7.5]), billable: R.chance(.7) }; return step('logTime', a => a.logTime(d), d); }],
    membership: [3, () => { const o = org(), u = R.pick(users), k = R.int(0, 5); return k < 2 ? step('invite', a => a.invite(o.id, u, 'guest', '99.995'), [o.id, u]) : k < 4 ? step('accept', a => a.accept(o.id, u), [o.id, u]) : k === 4 ? step('removeMember', a => a.removeMember(o.id, u), [o.id, u]) : step('transfer', a => a.transferOwnership(o.id, u), [o.id, u]); }],
    dupOwner: [.5, () => { const o = org(), u = R.pick(users); return step('secondOwner', a => a.m.Membership.updateOne({ org: o.id, user: u, state: 'active' }, { role: 'owner' }), [o.id, u]); }],
    project: [2, () => { const p = P(), k = R.int(0, 5); return k === 0 ? newProject() : k === 1 ? step('archive', a => a.archiveProject(p.id)) : k < 4 ? step('unarchive', a => a.unarchiveProject(p.id), [p.id]) : k === 4 ? step('setWip', a => a.setWip(p.id, 6, 9)) : step('renameField', (() => { const [f, t] = R.pick([['env', 'stage'], ['stage', 'env'], ['tags', 'kinds']]); return a => a.renameField(p.id, f, t); })()); }],
    sprint: [2, async () => { const p = P(); if (R.chance(.5) || !sprints.length) { const cap = R.int(10, 40), s = days(0), e = days(14); const r = await step('newSprint', a => a.m.Sprint.create({ _id: a.id(), org: p.org.id, project: p.id, name: 'S' + cap, startsAt: s, endsAt: e, capacity: cap })); if (r.ok) sprints.push(r.ok._id); } else { const s = R.pick(sprints); return R.chance(.7) ? step('startSprint', a => a.startSprint(s), [s]) : step('closeSprint', a => a.m.Sprint.updateOne({ _id: s }, { state: 'closed' })); } }],
    import: [2, () => { const p = P(), ordered = R.chance(.4); const rows = Array.from({ length: R.int(5, 40) }, () => { const op = R.pick(['upsert', 'upsert', 'insert', 'replace', 'delete']); const doc = { title: R.chance(.05) ? '' : w(3), status: R.pick([...STATUSES.slice(0, 4), ...(R.chance(.1) ? ['bogus', 'done'] : [])]), labels: R.some(LABELS, 2), priority: R.pick(PRIORITIES), assignees: R.some(p.org.people, 2), estimate: R.pick([1, 2, 1000, 3, 4, 5]) , custom: custom() }; const externalId = `EXT-${R.int(1, 400)}`; if (op === 'insert') doc.externalId = externalId; return { op, externalId, doc, upsert: R.chance(.7) }; }); return step('import', a => a.importTasks(p.org.id, p.id, rows, { ordered }), [ordered, rows]); }],
    board: [5, () => { const p = P(); return step('board', a => a.board(p.org.id, p.id), [p.id]); }],
    taskPage: [6, () => { const t = T(); return step('taskPage', a => a.taskPage(t.id), [t.id]); }],
    tree: [3, () => { const t = T(); return step('tree', a => a.tree(t.id), [t.id]); }],
    search: [4, () => { const o = org(), q = R.pick([w(1), w(2), `"${w(1)}"`, `${w(1)} -${w(1)}`, w(1).toUpperCase(), 'run', 'imports exported']); return step('search', a => a.search(o.id, q), [o.id, q]); }],
    myWork: [4, () => { const o = org(), u = R.pick(o.people), t = today(); return step('myWork', a => a.myWork(o.id, u, t), [o.id, u]); }],
    feed: [4, async () => { const o = org(), k = String(o.id), after = pages[k]; const r = await step('feed', a => a.feed(o.id, after), [o.id, after]); const l = r.ok?.at(-1); pages[k] = l && R.chance(.8) ? { at: l.at, _id: l._id } : null; }],
    dashboard: [3, () => { const o = org(); return step('orgDashboard', a => a.orgDashboard(o.id), [o.id]); }],
    burndown: [2, () => { const p = P(); return step('burndown', a => a.burndown(p.org.id, p.id), [p.id]); }],
    timesheet: [2, () => { const o = org(), a0 = days(-14), b0 = days(1), tz = R.pick(['UTC', 'Asia/Kolkata', 'America/Sao_Paulo', '+05:45']); return step('timesheet', a => a.timesheet(o.id, a0, b0, tz), [o.id, tz]); }],
    gantt: [2, () => { const p = P(); return step('gantt', a => a.gantt(p.org.id, p.id), [p.id]); }],
    usage: [1, () => step('tenantUsage', a => a.tenantUsage())],
    rollup: [1, async () => { const o = org(); await step('rollup', a => a.rollup(o.id)); return step('rollups', a => a.conn.collection('rollups').find().sort({ _id: 1 }).toArray()); }],
    openView: [2, () => { const o = org(); return step('openTasksView', a => a.conn.collection('openTasks').find({ org: o.id, overdue: true }).sort({ prio: -1, _id: 1 }).limit(20).toArray(), [o.id]); }],
    people: [2, () => { const q = R.pick(NAMES); return step('findPeople', a => a.findPeople(q), [q]); }],
    orgBySlug: [1, () => { const s = R.pick(['ACME', 'gLoBeX', 'glöbex', 'nope']); return step('orgBySlug', a => a.orgBySlug(s), [s]); }],
    can: [4, () => { const o = org(), u = R.pick(users); return step('can', a => a.can(o.id, u)); }],
  };
  const table = Object.values(actions), sum = table.reduce((s, x) => s + x[0], 0);
  for (let i = 0; i < steps; i++) { let x = R.f() * sum; for (const [wt, f] of table) if ((x -= wt) <= 0) { await f(); break; } }

  // All data must now be the same, with the types of numbers.
  const state = {};
  for (const c of (await M.conn.db.listCollections({ type: 'collection' }).toArray()).map(c => c.name).filter(c => !c.startsWith('system')).sort()) {
    const [a, b] = await Promise.all([M, K].map(s => s.conn.db.collection(c).find({}, { promoteValues: false }).sort({ _id: 1 }).toArray()));
    let differ = Math.abs(a.length - b.length), order = 0; const ex = [];
    for (let i = 0; i < Math.min(a.length, b.length); i++) { const x = L.show(a[i]), y = L.show(b[i]), k = L.compare(x, y); if (k === 'field order') order++; else if (k !== 'same') { differ++; if (ex.length < 3) ex.push([x, y]); } }
    state[c] = { documents: a.length, kalkidb: b.length, differ, fieldOrder: order, ex };
    const v = await K.conn.db.command({ validate: c, full: true }); if (!v.valid) { state[c].invalid = v; }
    const ix = await Promise.all([M, K].map(s => s.conn.db.collection(c).listIndexes().toArray())); if (L.show(ix[0]) !== L.show(ix[1])) state[c].indexes = ix;
  }
  for (const s of [M, K]) await s.conn.close();
  return { seed, steps: n, count, time, diffs, state, errs };
}
module.exports = { run };
if (require.main === module) (async () => {
  const seed = +process.argv[2] || 1, r = await run(seed, +process.argv[3] || 2000);
  const med = a => a.sort((x, y) => x - y)[a.length >> 1].toFixed(2);
  console.table(Object.fromEntries(Object.entries(r.count).map(([k, v]) => [k, { ...v, mongodb_ms: med(r.time[k][0]), kalkidb_ms: med(r.time[k][1]) }])));
  for (const [c, s] of Object.entries(r.state)) { const { ex, ...o } = s; console.log(c, JSON.stringify(o).slice(0, 600)); ex.forEach(e => console.log('  M', e[0].slice(0, 700), '\n  K', e[1].slice(0, 700))); }
  const out = `/tmp/diffs-${seed}.json`; fs.writeFileSync(out, JSON.stringify(r.diffs, null, 1));
  if (process.argv[4]) console.log(r.errs);
  const kinds = {}; for (const d of r.diffs) (kinds[`${d.name}: ${d.kind}`] ??= []).push(d.n);
  console.log(r.steps, 'steps,', r.diffs.length, 'differences', out); for (const [k, v] of Object.entries(kinds)) console.log(' ', k, v.length, v.slice(0, 5).join(' '));
})().catch(e => { console.error(e); process.exit(1); });
