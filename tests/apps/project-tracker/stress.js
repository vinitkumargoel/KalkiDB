'use strict';
// Many users at once on one server, then checks that every rule of the tracker still holds.
// node stress.js <mongodb|kalkidb> [seconds] [users] [seed]     KILL="<command>" runs that command half way (a crash and restart)
const { execSync } = require('child_process'), crypto = require('crypto');
const mongoose = require('mongoose'), L = require('./lib'), { Tracker, AppError } = require('./service'), { STATUSES } = require('./models');
const { ObjectId } = mongoose.Types, str = String;

async function check(app, conn, acked, base) {
  const bad = [], m = app.m, say = (k, x) => bad.push(`${k}: ${typeof x === 'string' ? x : L.show(x)}`.slice(0, 400));
  const [orgs, projects, tasks, members, changes, times, sprints] = await Promise.all(['orgs', 'projects', 'tasks', 'memberships', 'activities', 'timeentries', 'sprints'].map(c => conn.collection(c).find().hint({ $natural: 1 }).toArray()));
  const byId = new Map(tasks.map(t => [str(t._id), t])), live = tasks.filter(t => !t.deletedAt);
  for (const o of orgs) {
    const n = live.filter(t => str(t.org) === str(o._id)).length; if (n !== o.usage.tasks) say('org counts tasks', `${o.slug} says ${o.usage.tasks}, has ${n}`);
    const s = members.filter(x => str(x.org) === str(o._id) && x.state !== 'removed'); if (s.length !== o.usage.seats) say('org counts seats', `${o.usage.seats} against ${s.length}`);
    if (s.filter(x => x.role === 'owner').length !== 1) say('owners', s.filter(x => x.role === 'owner').length + '');
    if (new Set(s.map(x => str(x.user))).size !== s.length) say('member twice', o.slug);
  }
  for (const p of projects) {
    const mine = tasks.filter(t => str(t.project) === str(p._id)), nums = mine.map(t => t.number).sort((a, b) => a - b);
    if (nums.length !== p.seq || nums.some((x, i) => x !== i + 1)) say('numbers', `${p.key}: seq ${p.seq}, ${nums.length} tasks, ${new Set(nums).size} numbers`);
    for (const s of STATUSES) { const n = mine.filter(t => !t.deletedAt && t.status === s).length; if ((p.stats?.[s] || 0) !== n || p.columns.find(c => c.status === s).tasks !== n) say('project counts', `${p.key} ${s}: ${p.stats?.[s]} and ${p.columns.find(c => c.status === s).tasks} against ${n}`); }
    if (sprints.filter(s => str(s.project) === str(p._id) && s.state === 'active').length > 1) say('two active sprints', p.key);
  }
  const cost = {}; for (const e of times) cost[str(e.task)] = (cost[str(e.task)] || 0) + Math.round(+str(e.cost ?? 0) * 100);
  for (const t of tasks) {
    const par = t.parent && byId.get(str(t.parent)), want = par ? [...par.path, par._id].map(str).join() : ''; if (t.path.map(str).join() !== want) say('path', `${t.ref}: ${t.path.length} against ${want.split(',').length}`);
    if (Math.round(+str(t.spent) * 100) !== (cost[str(t._id)] || 0)) say('spent', `${t.ref}: ${t.spent} against ${cost[str(t._id)] / 100}`);
    if ((t.status === 'done') !== !!t.completedAt) say('completedAt', t.ref);
    const log = changes.filter(c => c.kind === 'change' && str(c.task) === str(t._id) && c.op !== 'move' && c.op !== 'trash'); if (!log.length) say('no history', t.ref);
    if (t.deletedAt) continue; // addDependency looks through live tasks only
    const seen = new Set(), go = [...t.blockedBy.map(str)]; while (go.length) { const x = go.pop(); if (x === str(t._id)) { say('dependency cycle', t.ref); break; } if (!seen.has(x)) { seen.add(x); go.push(...(byId.get(x)?.deletedAt ? [] : byId.get(x)?.blockedBy || []).map(str)); } }
  }
  // What an index finds must be what a scan finds.
  for (const ix of (await conn.collection('tasks').listIndexes().toArray()).filter(i => !i.partialFilterExpression && !i.textIndexVersion && !i.name.includes('$**'))) {
    const got = await conn.collection('tasks').find({}, { hint: ix.name, projection: { _id: 1 } }).toArray(); if (got.length !== tasks.length) say('index', `${ix.name} finds ${got.length} of ${tasks.length}`);
  }
  for (const [c, id] of acked) { const d = { task: byId, any: null }[c]; if (d && !d.has(id)) say('confirmed task is gone', id); }
  for (const c of ['tasks', 'projects', 'orgs', 'memberships', 'activities', 'timeentries']) { const v = await conn.db.command({ validate: c, full: true }); if (!v.valid) say('validate ' + c, v.errors); }
  return { bad, tasks, counts: { tasks: tasks.length, activities: changes.length, times: times.length } };
}

async function main(which, secs, users, seed) {
  const uri = L.withDb(L.URIS[which], `stress_${seed}`), conn = await L.connect(uri + '&maxPoolSize=200'); await conn.dropDatabase();
  const clock = { now: () => new Date() }, app = new Tracker(conn, clock, () => new ObjectId()); await app.setup();
  const R = L.rng(seed), people = []; for (let i = 0; i < 30; i++) people.push((await app.createUser({ email: `p${i}@x.org`, name: `P ${i}` }))._id);
  const orgs = []; for (const [i, slug] of ['one', 'two'].entries()) { const o = await app.createOrg({ name: slug, slug, owner: people[i] }); orgs.push(o._id); for (const u of people.slice(2, 14)) { await app.invite(o._id, u, 'member', '60'); await app.accept(o._id, u); } }
  const projects = []; for (const o of orgs) for (const key of ['AA', 'BB']) projects.push({ org: o, id: (await app.createProject({ org: o, key, name: key, lead: people[2] }))._id, tasks: [], sprints: [] });
  for (const p of projects) for (let i = 0; i < 4; i++) p.sprints.push((await app.m.Sprint.create({ org: p.org, project: p.id, name: 's' + i }))._id);
  // Follows every change of tasks, with the images before and after.
  const events = [], resume = { t: null }; let stream, streamErr = 0, closing = false;
  const db = conn.useDb(`stress_${seed}`).db; const hello = await conn.db.admin().command({ hello: 1 });
  const watch = () => { stream = db.collection('tasks').watch([], { fullDocument: 'required', fullDocumentBeforeChange: 'required', ...(resume.t ? { resumeAfter: resume.t } : { startAtOperationTime: hello.operationTime }) }); stream.on('change', e => { events.push(e); resume.t = e._id; }); stream.on('error', e => { streamErr++; if (!closing) { console.log('stream:', e.message.slice(0, 200)); setTimeout(watch, 500); } }); };
  watch();
  const acked = [], tally = {}, errs = {}, lat = {}, end = Date.now() + secs * 1000; let down = false;
  const one = async (r) => {
    const p = r.pick(projects), who = r.pick(people), t = () => p.tasks.length ? r.pick(r.chance(.5) ? p.tasks.slice(-8) : p.tasks) : null;
    const [k, f] = r.pick([
      ['create', async () => { const x = await app.createTask(who, { project: p.id, title: 'task ' + r.int(1, 1e6), parent: r.chance(.5) ? t() : null, assignees: r.some(people, 2), labels: ['x', 'y' + r.int(1, 5)], externalId: r.chance(.3) ? 'E' + r.int(1, 1e5) : undefined, custom: { n_points: r.int(1, 9) } }); p.tasks.push(x._id); acked.push(['task', str(x._id)]); }],
      ['create', async () => { const x = await app.createTask(who, { project: p.id, title: 'root' }); p.tasks.push(x._id); acked.push(['task', str(x._id)]); }],
      ['status', () => t() && app.setStatus(who, t(), r.pick(STATUSES))], ['status', () => t() && app.setStatus(who, t(), r.pick(STATUSES))], ['move', () => t() && app.moveTask(who, t(), r.chance(.2) ? null : t())], ['depend', () => t() && app.addDependency(who, t(), t())],
      ['time', () => t() && app.logTime({ org: p.org, project: p.id, task: t(), user: r.pick(people), day: new Date(), minutes: r.int(1, 300) })], ['trash', () => r.chance(.15) && t() && app.trash(who, t())],
      ['edit', () => t() && app.editTask(t(), d => { d.title = 'edited ' + r.int(1, 1e6); d.labels.push('z' + r.int(1, 9)); })], ['invite', () => app.invite(p.org, who, 'guest', '1')], ['remove', () => app.removeMember(p.org, who)], ['transfer', () => app.transferOwnership(p.org, who)], ['sprint', () => app.startSprint(r.pick(p.sprints))], ['closeSprint', () => app.m.Sprint.updateMany({ project: p.id, state: 'active' }, { state: 'closed' })],
      ['board', () => app.board(p.org, p.id)], ['dashboard', () => app.orgDashboard(p.org)], ['page', () => t() && app.taskPage(t())], ['bulk', () => app.bulkEdit(p.org, { labels: 'y' + r.int(1, 5) }, { $inc: { rank: 1 }, $addToSet: { labels: 'swept' } })],
    ]);
    const at = Date.now();
    try { await f(); tally[k] = (tally[k] || 0) + 1; (lat[k] ??= []).push(Date.now() - at); } catch (e) { if (e instanceof TypeError) throw e; const key = `${k}: ${e.name} ${e.code ?? e.kind ?? ''} ${str(e.message).replace(/[0-9a-f]{24}|\d+/g, '#').slice(0, 140)}`; errs[key] = (errs[key] || 0) + 1; if (/Network|Selection/.test(e.name)) await new Promise(x => setTimeout(x, 200)); }
  };
  const work = Promise.all(Array.from({ length: users }, async (_, i) => { const r = L.rng(seed * 1000 + i); while (Date.now() < end) await one(r); }));
  if (process.env.KILL) { await new Promise(r => setTimeout(r, secs * 500)); console.log('killing'); execSync(process.env.KILL, { stdio: 'inherit' }); }
  await work;
  const total = Object.values(tally).reduce((a, b) => a + b, 0), p = (a, q) => a.sort((x, y) => x - y)[Math.floor(a.length * q)];
  const marker = new ObjectId(); await conn.collection('tasks').insertOne({ _id: marker, org: orgs[0], project: marker, ref: 'ZZ-1', number: 1, title: 'marker', status: 'todo' });
  for (let i = 0; i < 100 && !events.some(e => str(e.documentKey?._id) === str(marker)); i++) await new Promise(r => setTimeout(r, 100));
  await conn.collection('tasks').deleteOne({ _id: marker }); closing = true; await stream.close().catch(() => {});
  const c = await check(app, conn, acked);
  // The events, replayed one after the other, must give the collection.
  const state = new Map(); let gaps = 0, badUpdate = 0, badBefore = 0; const seen = new Set();
  for (const e of events) {
    const id = str(e.documentKey._id), k = JSON.stringify(e._id); if (seen.has(k)) gaps++; seen.add(k);
    const prev = state.get(id); if (e.operationType === 'insert') { if (prev) badBefore++; state.set(id, e.fullDocument); }
    else if (e.operationType === 'delete') state.delete(id);
    else { if (!prev || L.show(prev) !== L.show(e.fullDocumentBeforeChange)) badBefore++; for (const [f, v] of Object.entries(e.updateDescription?.updatedFields || {})) { const g = f.split('.').reduce((o, x) => o?.[x], e.fullDocument); if (L.show(g) !== L.show(v)) badUpdate++; } state.set(id, e.fullDocument); }
  }
  state.delete(str(marker)); let wrong = 0; for (const t of c.tasks) if (L.show(state.get(str(t._id))) !== L.show(t)) wrong++;
  console.log(JSON.stringify({ which, users, ops: total, perSecond: Math.round(total / secs), ...c.counts, events: events.length, stream: { repeated: gaps, badUpdate, badBefore, wrong, missing: c.tasks.length - state.size, errors: streamErr } }));
  console.log('latency p50/p99/max', Object.entries(lat).map(([k, a]) => `${k} ${p(a, .5)}/${p(a, .99)}/${p(a, .9999)}`).join('  '));
  for (const [k, n] of Object.entries(errs).sort((a, b) => b[1] - a[1])) console.log('  ', n, k);
  console.log(c.bad.length ? `${c.bad.length} RULES BROKEN\n` + c.bad.slice(0, 15).join('\n') : 'all rules hold');
  await conn.close();
}
module.exports = { check };
if (require.main === module) main(process.argv[2], +process.argv[3] || 20, +process.argv[4] || 32, +process.argv[5] || 1).catch(e => { console.error(e); process.exit(1); });
