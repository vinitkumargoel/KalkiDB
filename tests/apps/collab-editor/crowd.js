// node crowd.js <kalkidb|mongodb> <seconds> <faults: none|stepdown|kill|freeze|mix> [servers] [users] [bytes of files]: many servers, one set, and members that fail.
import { fork } from "node:child_process";
import crypto from "node:crypto";
import { MongoClient } from "mongodb";
import { Set3, sleep } from "./env.js";
import { rng, apply, words } from "./model.js";
const [kind, seconds, faults, servers = 4, users = 6, big = 0, seed = 1] = process.argv.slice(2).map((x, i) => i == 0 || i == 2 ? x : +x);
const set = new Set3(kind, kind == "kalkidb" ? 27100 : 27200), r = rng(seed), docsN = 6;
const c = await MongoClient.connect(set.uri, { serverSelectionTimeoutMS: 60000 }), db = c.db("crowd"); await db.dropDatabase();
const docs = await db.createCollection("docs", big ? { changeStreamPreAndPostImages: { enabled: true } } : {}); const start = Array.from({ length: docsN }, (_, i) => ({ _id: "d" + i, rev: 0, blocks: Array.from({ length: 5 }, (_, j) => ({ id: `s${j}`, kind: "p", text: words(r, 20), n: 0, marks: [], attrs: {} })) }));
await docs.insertMany(start, { writeConcern: { w: "majority" } }); await docs.createIndex({ "blocks.id": 1 });
const ops = db.collection("ops"); await ops.createIndex({ d: 1, rev: 1 }, { unique: true }); await ops.createIndex({ cid: 1, cseq: 1, part: 1 }, { unique: true });
await db.collection("snapshots").insertOne({ _id: 0 }); await db.collection("consumers").insertOne({ _id: 0 }); for (let i = 0; i < servers; i++) await db.createCollection("projections_s" + i);
const kids = Array.from({ length: servers }, (_, i) => { const k = fork(new URL("./server.js", import.meta.url).pathname, [JSON.stringify({ uri: set.uri, me: "s" + i, users, seconds, seed: seed * 100 + i, docsN, big })]); k.done = new Promise(f => k.on("message", m => m.usersDone && f())); k.ready = new Promise(f => k.on("message", m => m.ready && f())); k.result = new Promise(f => { k.on("message", m => m.result && f(m.result)); k.on("exit", x => f({ crashed: x, wrong: ["process ended " + x], errors: {}, state: [] })); }); return k; });
await Promise.all(kids.map(k => k.ready)); kids.forEach(k => k.send({ go: 1 }));
const end = Date.now() + seconds * 1000, log = [];
if (faults != "none") while (Date.now() < end - 9000) {
  await sleep(3000 + r.int(2000)); const how = faults == "mix" ? r.pick(["stepdown", "kill", "freeze", "secondary"]) : faults, p = await set.primary(), t = Date.now();
  try {
    if (how == "stepdown") { const d = await set.direct(p); await d.db("admin").command({ replSetStepDown: 5, secondaryCatchUpPeriodSecs: 3 }).catch(e => log.push("stepdown: " + e.message.slice(0, 80))); await d.close(); }
    if (how == "kill") { set.kill(p); await sleep(2500); set.up(p); }
    if (how == "freeze") { set.freeze(p); await sleep(6000); set.thaw(p); }
    if (how == "secondary") { const q = (p + 1) % 3; set.kill(q); await sleep(1500); set.up(q); }
    const n = await set.primary(); log.push(`${how} ${p}->${n} ${Date.now() - t}ms`);
  } catch (e) { log.push("fault failed: " + e.message.slice(0, 200)); }
}
await Promise.all(kids.map(k => Promise.race([k.done, k.result])));
const final = await docs.find({}, { readConcern: { level: "majority" } }).sort({ _id: 1 }).toArray(), stopAt = Object.fromEntries(final.map(d => [d._id, d.rev]));
kids.forEach(k => k.connected && k.send({ stopAt })); const res = await Promise.all(kids.map(k => k.result)), wrong = res.flatMap((x, i) => x.wrong.map(w => `s${i}: ${w}`));
// the log must have no hole, and give the stored documents
const hash = b => crypto.createHash("sha1").update(JSON.stringify(b)).digest("hex"); let total = 0;
for (const d of final) {
  let b = start.find(x => x._id == d._id).blocks, n = 0; const at = new Map((await db.collection("snapshots").find({ d: d._id }).toArray()).map(s => [s.rev, s]));
  for await (const o of ops.find({ d: d._id }).sort({ rev: 1 })) { if (o.rev != ++n) { wrong.push(`${d._id}: revision ${o.rev} where ${n} should be`); n = o.rev; } b = apply(b, o.o); const s = at.get(n); if (s && hash(b) != hash(s.blocks)) wrong.push(`snapshot ${s._id} is not what the log gives`); total++; }
  if (n != d.rev) wrong.push(`${d._id}: revision ${d.rev}, log ends at ${n}`); if (hash(b) != hash(d.blocks)) wrong.push(`${d._id}: stored text is not what the log gives`);
  res.forEach((x, i) => { const s = x.state.find(y => y[0] == d._id); if (s && (s[1] != d.rev || s[2] != hash(b))) wrong.push(`replica s${i} of ${d._id}: revision ${s[1]} of ${d.rev}, text ${s[2] == hash(b) ? "same" : "differs"}`); });
}
const acked = res.reduce((a, x) => a + (x.sent || 0), 0), counted = (await db.collection("counters").findOne({ _id: "ops" }))?.n; if (acked > total) wrong.push(`${acked} operations confirmed, ${total} in the log`); if (counted != total) wrong.push(`counter ${counted}, log ${total}`);
for (let i = 0; i < servers; i++) { const n = await db.collection("projections_s" + i).countDocuments(); if (n != total) wrong.push(`consumer s${i} handled ${n} of ${total}`); }
// all members the same
await sleep(1500); const sums = []; for (let i = 0; i < 3; i++) { const d = await set.direct(i); const h = await d.db("crowd").command({ dbHash: 1 }); sums.push(h.collections); await d.close(); } for (const k in sums[0]) if (new Set(sums.map(s => s[k])).size > 1) wrong.push(`members differ in ${k}`);
const errors = {}; for (const x of res) for (const [k, n] of Object.entries(x.errors)) errors[k] = (errors[k] || 0) + n;
console.log(JSON.stringify({  kind, faults, seed, seconds, operations: total, batchMs: res.map(x => x.lat?.join("/")).join(" "), retries: res.reduce((a, x) => a + (x.retries || 0), 0), dup: res.reduce((a, x) => a + (x.dup || 0), 0), resumes: res.reduce((a, x) => a + (x.resumes || 0), 0), unknown: res.flatMap(x => x.unknown ?? []).length, log, wrong: wrong.length, first: wrong.slice(0, 12), errors }).replace(/,"(log|wrong|first|errors)"/g, "\n $&"));
process.exit(wrong.length ? 1 : 0);
