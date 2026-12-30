// A worker in Node.js: node worker.mjs <uri> <name> <log file>. The same rules as core.py and worker.py, with other commands for the same changes.
import { MongoClient, Decimal128 } from "mongodb";
import crypto from "node:crypto";
import fs from "node:fs";

const [uri, name, logFile] = process.argv.slice(2);
const LEASE = 1500;
const client = new MongoClient(uri, { serverSelectionTimeoutMS: 20000, socketTimeoutMS: 20000, writeConcern: { w: "majority" }, readConcern: { level: "majority" } });
const db = client.db("wf");
const [runs, tasks, events, effects, accounts, limits] = ["runs", "tasks", "events", "effects", "accounts", "limits"].map((n) => db.collection(n));
const log = (o) => fs.appendFileSync(logFile, JSON.stringify({ w: name, at: Date.now() / 1000, ...o }) + "\n");
const sleep = (n) => new Promise((r) => setTimeout(r, n));
const after = (n) => new Date(Date.now() + n);
class Lost extends Error {}
const TXN = { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } };

const h = (...p) => parseInt(crypto.createHash("md5").update(p.join("/")).digest("hex").slice(0, 7), 16);
const itemCount = (r, n) => 2 + (h(r, n, "items") % 4);
const signalled = (r, n) => h(r, n, "signal") % 100 < 60;
const breaks = (r, n, i) => h(r, n, i, "breaks") % 1000 < 12;
const hiccups = (r, n, i, what) => { const x = h(r, n, i, what, "hiccup") % 100; return x < 25 ? (x % 3) + 1 : 0; };

const defs = {};
const definition = async (wf, ver) => (defs[`${wf}:${ver}`] ??= await db.collection("defs").findOne({ _id: `${wf}:${ver}` }));

const task = (run, node, item, kind, wait = 0) => ({ _id: `${run._id}/${node}/${item}/${kind}`, r: run._id, n: node, i: item, kind, wait });
const say = (run, es, what, node = null) => { run.seq++; es.push({ _id: { r: run._id, s: run.seq }, what, n: node }); };
const terminal = (s) => s === "done" || s === "skipped";

function schedule(run, d, ts, es) {
  for (let again = true; again; ) {
    again = false;
    for (const n of d.nodes) {
      const st = run.nodes[n.id];
      if (st.s !== "pending" || n.deps.some((x) => !terminal(run.nodes[x].s))) continue;
      again = true;
      if ((n.deps.length && n.deps.every((x) => run.nodes[x].s === "skipped")) || (n.when && run.nodes[n.when.n].out !== n.when.is)) { st.s = "skipped"; say(run, es, "skipped", n.id); continue; }
      st.s = "active"; run.inflight++; say(run, es, "started", n.id);
      if (n.t === "task") ts.push(task(run, n.id, 0, "do"));
      else if (n.t === "choice") ts.push(task(run, n.id, 0, "choice"));
      else if (n.t === "wait") ts.push(task(run, n.id, 0, "wait", 50 + (h(run._id, n.id, "wait") % 250)));
      else if (n.t === "sub") ts.push(task(run, n.id, 0, "start"));
      else if (n.t === "approval") { run.waiting.push(n.id); ts.push(task(run, n.id, 0, "late", signalled(run._id, n.id) ? 3600000 : 200)); }
      else if (n.t === "map") { const c = itemCount(run._id, n.id); st.left = c; st.items = {}; for (let i = 0; i < c; i++) ts.push(task(run, n.id, i, "do")); }
    }
  }
  if (run.inflight === 0) finish(run, "completed", ts, es);
}
function finish(run, status, ts, es) {
  run.status = status; say(run, es, status);
  if (run.parent) ts.push({ _id: `${run._id}/fin/${status}`, r: run.parent.r, n: run.parent.n, i: 0, kind: "child", wait: 0, out: status });
}
function undo(run, d, ts, es) {
  const kinds = Object.fromEntries(d.nodes.map((n) => [n.id, n.t]));
  for (const node of [...run.order].reverse()) {
    const st = run.nodes[node], k = kinds[node];
    if (st.s === "undone" || st.s === "undoing" || !["task", "map", "sub"].includes(k)) continue;
    const good = k === "map" ? Object.entries(st.items).filter(([, v]) => v === "ok").map(([i]) => +i).sort() : [0];
    if (!good.length) continue;
    st.s = "undoing"; run.inflight++; say(run, es, "undoing", node);
    if (k === "map") st.left = good.length;
    for (const i of good) ts.push(task(run, node, i, k === "sub" ? "undosub" : "undo"));
    return;
  }
  finish(run, "undone", ts, es);
}
function advance(run, d, ev, ts, es) {
  if (ev.what === "rollback") {
    if (run.status !== "completed") return false;
    run.status = "undoing"; say(run, es, "rollback"); undo(run, d, ts, es); return true;
  }
  const st = run.nodes[ev.n], key = String(ev.i), n = d.nodes.find((x) => x.id === ev.n);
  if (ev.out === "undone" && !(n.t === "sub" && st.s === "active")) {
    if (st.s !== "undoing") return false;
    if (n.t === "map") { if (st.items[key] !== "ok") return false; st.items[key] = "undone"; if (--st.left) return true; }
    st.s = "undone"; run.inflight--; say(run, es, "undone", n.id);
  } else {
    if (st.s !== "active") return false;
    let bad = ev.out === "broken" || ev.out === "undone";
    if (n.t === "map") { if (key in st.items) return false; st.items[key] = ev.out; if (--st.left) return true; bad = Object.values(st.items).includes("broken"); }
    else st.out = ev.out;
    if (n.t === "approval") run.waiting = run.waiting.filter((x) => x !== n.id);
    st.s = bad ? "broken" : "done"; run.inflight--; say(run, es, st.s, n.id);
    if (!bad || n.t === "map") run.order.push(n.id);
    if (bad && run.status === "running") run.status = "failing";
  }
  if (run.status === "running") schedule(run, d, ts, es);
  else if (run.inflight === 0) { run.status = "undoing"; undo(run, d, ts, es); }
  return true;
}

// ---- the queue
let count = 0;
const claim = () => tasks.findOneAndUpdate({ status: "ready", at: { $lte: new Date() } },
  { $set: { status: "leased", token: `${name}-${process.pid}-${++count}`, owner: name, until: after(LEASE) }, $inc: { claims: 1 } }, { sort: { prio: -1, at: 1 }, returnDocument: "after" });
const mine = (t) => ({ _id: t._id, token: t.token, status: "leased" });
const putBack = (t, wait, fails = 0) => tasks.updateOne(mine(t), { $set: { status: "ready", at: after(wait) }, $inc: { fails }, $unset: { token: 1, owner: 1, until: 1 } });
const acquire = async (t) => (await limits.updateOne({ _id: t.wf, "holders.t": { $ne: t.token }, $expr: { $lt: [{ $size: "$holders" }, "$max"] } }, { $push: { holders: { t: t.token, until: after(LEASE * 4) } } })).modifiedCount === 1;
const release = (t) => limits.updateOne({ _id: t.wf }, { $pull: { holders: { t: t.token } } });
const done = async (t, session) => { if ((await tasks.updateOne(mine(t), { $set: { status: "done", by: name }, $currentDate: { doneAt: true } }, { session })).matchedCount !== 1) throw new Lost(); };

const dress = (run, ts) => ts.map(({ wait, ...t }) => ({ ...t, wf: run.wf, mode: run.mode, status: "ready", at: after(wait), prio: run.depth, fails: 0, claims: 0 }));
const outbox = (run, ts, es) => [...dress(run, ts).map((d) => ({ k: d._id, c: "tasks", d })), ...es.map((d) => ({ k: `e${d._id.s}`, c: "events", d }))];

async function pay(t, ver, session) {
  const node = (await definition(t.wf, ver)).nodes.find((n) => n.id === t.n);
  let [a, b] = [node.from, node.to]; if (t.kind === "undo") [a, b] = [b, a];
  const _id = `${t.r}/${t.n}/${t.i}/${t.kind}`;
  const doc = { _id, r: t.r, n: t.n, i: t.i, dir: t.kind, from: a, to: b, amt: node.amt };
  const inc = (x) => ({ bal: x, exact: Decimal128.fromString(`${x}E-2`), moves: 1 });
  if (session) {
    await effects.insertOne(doc, { session });
    // both sides in one command
    await accounts.bulkWrite([{ updateOne: { filter: { _id: a }, update: { $inc: inc(-node.amt) } } }, { updateOne: { filter: { _id: b }, update: { $inc: inc(node.amt) } } }], { session });
  } else {
    await effects.updateOne({ _id }, { $setOnInsert: doc }, { upsert: true });
    await accounts.bulkWrite([[a, -node.amt], [b, node.amt]].map(([acc, x], side) => ({ updateOne: { filter: { _id: acc, applied: { $ne: `${_id}#${side}` } }, update: { $inc: inc(x), $push: { applied: `${_id}#${side}` } } } })), { ordered: false });
  }
}

async function save(run, before, rev, session) {        // only what changed
  const $set = {};
  for (const k of ["status", "seq", "inflight", "waiting", "outbox"]) if (JSON.stringify(run[k]) !== JSON.stringify(before[k])) $set[k] = run[k];
  for (const k in run.nodes) if (JSON.stringify(run.nodes[k]) !== JSON.stringify(before.nodes[k])) $set[`nodes.${k}`] = run.nodes[k];
  const update = { $set, $inc: { rev: 1 } };
  if (!Object.keys($set).length) delete update.$set;
  if (run.order.length > before.order.length) update.$push = { order: { $each: run.order.slice(before.order.length) } };
  return (await runs.updateOne({ _id: run._id, rev }, update, { session })).modifiedCount === 1;
}

async function flush(run) {
  if (!run.outbox.length) return;
  for (const c of ["tasks", "events"]) {
    const docs = run.outbox.filter((x) => x.c === c).map((x) => x.d);
    if (docs.length) try { await db.collection(c).insertMany(docs, { ordered: false }); } catch (e) { if (e.code !== 11000 || [e.writeErrors ?? []].flat().some((x) => x.code !== 11000)) throw e; }
  }
  const keys = run.outbox.map((x) => x.k);
  await runs.updateOne({ _id: run._id, "outbox.k": { $in: keys } }, { $pull: { outbox: { k: { $in: keys } } }, $inc: { rev: 1 } });
}

const transaction = (body) => client.withSession((s) => s.withTransaction(() => body(s), TXN));

async function step(t, ev, { pays, cancel } = {}) {
  if (t.mode === "txn") return transaction(async (session) => {
    await done(t, session);
    const run = await runs.findOne({ _id: ev.r }, { session }), before = structuredClone(run), ts = [], es = [];
    if (!advance(run, await definition(run.wf, run.ver), ev, ts, es)) return run.rev;
    if (!(await save(run, before, run.rev, session))) throw new Error("a run changed inside a transaction");
    if (pays) await pay(t, run.ver, session);
    if (ts.length) await tasks.insertMany(dress(run, ts), { session });
    if (es.length) await events.insertMany(es, { session });
    if (cancel) await tasks.updateOne({ _id: cancel, status: "ready" }, { $set: { status: "cancelled" } }, { session });
    return run.rev + 1;
  });
  for (;;) {
    const run = await runs.findOne({ _id: ev.r }), before = structuredClone(run), ts = [], es = [];
    if (pays) { await pay(t, run.ver); pays = false; }
    if (advance(run, await definition(run.wf, run.ver), ev, ts, es)) {
      run.outbox.push(...outbox(run, ts, es));
      if (!(await save(run, before, run.rev))) continue;
      run.rev++;
    }
    await flush(run);
    if (cancel) await tasks.updateOne({ _id: cancel, status: "ready" }, { $set: { status: "cancelled" } });
    await done(t);
    return run.rev;
  }
}

async function begin(_id, d, mode, parent, depth, t) {
  let run = { _id, wf: d.wf, ver: d.ver, status: "running", mode, rev: 1, seq: 0, inflight: 0, order: [], waiting: [], outbox: [], parent, depth, nodes: Object.fromEntries(d.nodes.map((n) => [n.id, { s: "pending" }])) };
  const ts = [], es = [];
  say(run, es, "begin"); schedule(run, d, ts, es);
  if (mode === "txn") return transaction(async (session) => {
    await done(t, session);
    if (await runs.findOne({ _id }, { session })) return;
    await runs.insertOne(run, { session });
    await tasks.insertMany(dress(run, ts), { session });
    await events.insertMany(es, { session });
  });
  run.outbox = outbox(run, ts, es);
  try { await runs.insertOne(run); } catch (e) { if (e.code !== 11000) throw e; run = await runs.findOne({ _id }); }
  await flush(run); await done(t);
}

async function perform(t) {
  const { kind, r, n, i } = t, ev = { what: "step", r, n, i };
  if (kind === "do" || kind === "undo") {
    if (t.fails < hiccups(r, n, i, kind)) return void (await putBack(t, 20 << t.fails, 1));
    if (!(await acquire(t))) return void (await putBack(t, 15));
    try {
      if (h(r, n, i, "slow") % 100 === 0) for (const end = Date.now() + LEASE * 1.4; Date.now() < end; ) {
        await sleep(LEASE / 4);
        if ((await tasks.updateOne({ _id: t._id, token: t.token }, { $max: { until: after(LEASE) } })).matchedCount !== 1) throw new Lost();
      }
      if (kind === "do" && breaks(r, n, i)) return await step(t, { ...ev, out: "broken" });
      return await step(t, { ...ev, out: kind === "do" ? "ok" : "undone" }, { pays: true });
    } finally { await release(t); }
  }
  if (["choice", "wait", "late", "signal"].includes(kind)) {
    let out = { wait: "ok", late: "late", signal: "yes" }[kind];
    if (kind === "choice") { const run = await runs.findOne({ _id: r }, { projection: { ver: 1, wf: 1 } }), node = (await definition(run.wf, run.ver)).nodes.find((x) => x.id === n); out = node.ways[h(r, n, "way") % node.ways.length]; }
    return step(t, { ...ev, out }, { cancel: kind === "signal" ? `${r}/${n}/0/late` : undefined });
  }
  if (kind === "child") return step(t, { ...ev, out: t.out === "completed" ? "ok" : "undone" });
  if (kind === "undosub") return step(t, { what: "rollback", r: `${r}.${n}` });
  if (kind === "start") {
    const run = await runs.findOne({ _id: r }), node = (await definition(run.wf, run.ver)).nodes.find((x) => x.id === n);
    return begin(`${r}.${n}`, await definition(node.child, 1), run.mode, { r, n }, run.depth + 1, t);
  }
  throw new Error(kind);
}

async function loop() {
  for (;;) {
    let t;
    try {
      t = await claim();
      if (!t) { await sleep(10 + Math.random() * 20); continue; }
      const rev = await perform(t);
      if (rev) log({ ack: t._id, run: t.kind === "undosub" ? `${t.r}.${t.n}` : t.r, rev });
    } catch (e) {
      if (e instanceof Lost) log({ lost: t._id });
      else if (/^Mongo/.test(e.name) || e.syscall) log({ err: e.name, code: e.code, msg: String(e.message).slice(0, 300), kind: t?.kind, mode: t?.mode });
      else log({ bug: String(e), task: t?._id, trace: e.stack?.slice(0, 1500) });
      await sleep(20);
    }
  }
}
process.on("unhandledRejection", (e) => log({ bug: `unhandled ${e}`, trace: e?.stack?.slice(0, 800) }));
await Promise.all([loop(), loop(), loop()]);      // three steps at a time in one process
