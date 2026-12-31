// One application server: users who edit, some of them offline for a while, and a replica of every document that is fed by a change stream only.
// Started by crowd.js, which judges what it reports.
import { MongoClient, Binary } from "mongodb";
import crypto from "node:crypto";
import { rng, randomOp, apply, transform, toUpdate, len } from "./model.js";
const { uri, me, users, seconds, seed, docsN, big } = JSON.parse(process.argv[2]);
const sleep = ms => new Promise(r => setTimeout(r, ms)), r0 = rng(seed);
const client = await MongoClient.connect(uri, { maxPoolSize: 40, w: "majority", readConcern: { level: "majority" }, serverSelectionTimeoutMS: 45000, retryWrites: true });
const bareClient = await MongoClient.connect(uri, { serverSelectionTimeoutMS: 45000 }), bare = bareClient.db("crowd"); // a read concern of the client would win over the snapshot session's
const db = client.db("crowd"), docs = db.collection("docs"), ops = db.collection("ops"), com = db.collection("comments"), snaps = db.collection("snapshots"), marks = db.collection("consumers"), proj = db.collection("projections_" + me);
let until; const st = { sent: 0, retries: 0, dup: 0, resumes: 0, slowest: 0, lat: [], errors: {}, wrong: [], seen: {}, unknown: [] };
const oops = e => { const k = `${e.code ?? ""} ${e.codeName ?? e.name} ${String(e.message).replace(/[0-9a-f-]{12,}|\d+/g, "#").slice(0, 120)}`; st.errors[k] = (st.errors[k] || 0) + 1; };
const fit = (o, blocks) => { if (o.t != "text") return o; const b = blocks.find(z => z.id == o.b); if (!b) return o; const n = len(b.text), pos = Math.min(o.pos, n); return { ...o, pos, del: Math.min(o.del, n - pos) }; };
// ops arrive with the revision they were made on, and go behind whatever the log has by then
async function submit(id, cid, cseq, base, list) {
  const s = client.startSession({ defaultTransactionOptions: { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } } }); let tries = 0;
  try {
    return await s.withTransaction(async () => {
      if (tries++) st.retries++;
      const seenBefore = await ops.find({ cid, cseq }, { session: s }).sort({ part: 1 }).toArray();
      if (seenBefore.length) { if (seenBefore.length != list.length) st.wrong.push(`half a batch in the log: ${cid}/${cseq}`); st.dup++; return { rev: seenBefore.at(-1).rev, dup: true }; }
      const d = await docs.findOne({ _id: id }, { session: s, projection: { rev: 1, blocks: 1, sum: 1 } });
      const newer = await ops.find({ d: id, rev: { $gt: base } }, { session: s }).sort({ rev: 1 }).toArray();
      if (newer.length != d.rev - base) st.wrong.push(`snapshot of ${id} has revision ${d.rev} but ${newer.length} operations after ${base}`);
      let t = list; for (const p of newer) t = t.map(o => transform(o, p.o));
      let blocks = d.blocks, rev = d.rev; const out = [];
      for (const [part, o] of t.entries()) {
        const x = fit(o, blocks), [u, arrayFilters] = toUpdate(x, r0.int(2)); rev++;
        if (Array.isArray(u)) u[0].$set.rev = { $add: ["$rev", 1] }; else (u.$inc ??= {}).rev = 1;
        const res = await docs.updateOne({ _id: id, rev: rev - 1 }, u, { session: s, arrayFilters }); if (res.matchedCount != 1) st.wrong.push(`own write not seen: ${id} ${rev}`);
        blocks = apply(blocks, x); out.push({ _id: `${id}/${rev}`, d: id, rev, o: x, cid, cseq, part, base });
      }
      await ops.insertMany(out, { session: s });
      await db.collection("counters").updateOne({ _id: "ops" }, { $inc: { n: out.length } }, { session: s, upsert: true });
      return { rev };
    });
  } finally { await s.endSession(); }
}
async function user(u) {
  const r = rng(seed * 1000 + u), cid = `${me}.${u}`; let cseq = 0;
  while (Date.now() < until) {
    const id = "d" + r.int(docsN); let d;
    try { d = await docs.findOne({ _id: id }, { projection: { blocks: 1, rev: 1 }, readPreference: r.chance(0.3) ? "secondaryPreferred" : "primary" }); } catch (e) { oops(e); await sleep(200); continue; }
    if (r.chance(0.2)) await sleep(r.int(1500)); // offline
    const list = []; let b = d.blocks; for (let i = 0; i <= r.int(4); i++) { const o = randomOp(r, b, `${cid}.${cseq}.${i}`); list.push(o); b = apply(b, o); }
    const seq = cseq++; let done;
    for (let n = 0; !done && n < 60; n++) { const t = performance.now(); try { done = await submit(id, cid, seq, d.rev, list); const ms = performance.now() - t; st.lat.push(ms); } catch (e) { oops(e); await sleep(300); } }
    if (done) st.sent += list.length; else st.unknown.push([cid, seq]);
    if (r.chance(0.05)) { try { // a snapshot, and one that must be of one moment
      const s = bareClient.startSession({ snapshot: true }); const a = await bare.collection("docs").findOne({ _id: id }, { session: s, projection: { rev: 1 } }); await sleep(30); const top = await bare.collection("ops").find({ d: id }, { session: s }).sort({ rev: -1 }).limit(1).toArray(); await s.endSession();
      if ((top[0]?.rev ?? 0) != a.rev) st.wrong.push(`snapshot session: ${id} at ${a.rev}, log at ${top[0]?.rev}`);
      const full = await docs.findOne({ _id: id }); await snaps.updateOne({ _id: `${id}@${full.rev}` }, { $setOnInsert: { d: id, rev: full.rev, blocks: full.blocks, h: crypto.createHash("sha1").update(JSON.stringify(full.blocks)).digest("hex") } }, { upsert: true });
    } catch (e) { oops(e); } }
    if (big && r.chance(0.1)) try { await docs.updateOne({ _id: id }, { $set: { [`files.f${r.int(3)}`]: new Binary(crypto.randomBytes(1000 + r.int(big))) } }); } catch (e) { oops(e); }
  }
}
// The replica: documents built from the log's events alone. The place in the stream is kept in the same transaction as what was made of it.
let stopAt = null, go; const started = new Promise(f => go = f); process.on("message", m => { if (m.go) go(); else stopAt = m.stopAt; });
async function replica() {
  const first = ops.watch(); await first.tryNext(); let token = first.resumeToken; await first.close();
  const state = new Map(), start = await docs.find({}, { projection: { blocks: 1, rev: 1 } }).toArray(); for (const d of start) state.set(d._id, { blocks: d.blocks, rev: d.rev });
  process.send({ ready: 1 }); await started; let last = null, buffer = [];
  const flush = async (tok) => { if (!buffer.length && !tok) return; const l = buffer; buffer = [];
    for (let n = 0; ; n++) { const s = client.startSession(); try { await s.withTransaction(async () => { if (l.length) await proj.insertMany(l.map(e => ({ _id: e.fullDocument._id })), { session: s }); await marks.updateOne({ _id: me }, { $set: { token: tok } }, { session: s, upsert: true }); }, { writeConcern: { w: "majority" } }); return; } catch (e) { oops(e); if (e.code == 11000) { const have = (await marks.findOne({ _id: me }))?.token; if (have?._data == tok?._data) return; st.wrong.push("an event came twice: " + e.message.slice(0, 150)); return; } if (n > 60) throw e; await sleep(300); } finally { await s.endSession(); } } };
  for (; ;) {
    const w = ops.watch([{ $match: { operationType: { $in: ["insert", "update", "delete", "replace"] } } }], { resumeAfter: token, batchSize: 1 + r0.int(50), maxAwaitTimeMS: 200, readPreference: r0.pick(["primary", "secondaryPreferred", "nearest"]) });
    if (token) st.resumes++;
    try {
      const life = Date.now() + 1500 + r0.int(4000); // then the connection is lost, and what was not flushed with it
      while (Date.now() < life) {
        const e = await w.tryNext();
        if (e) {
          const x = e.fullDocument; if (e.operationType != "insert") { st.wrong.push("event " + e.operationType); continue; }
          if (last && e.clusterTime.compare(last) < 0) st.wrong.push("time went back"); last = e.clusterTime;
          const d = state.get(x.d); if (x.rev != d.rev + 1) st.wrong.push(`${x.d}: event of revision ${x.rev} after ${d.rev}`);
          d.blocks = apply(d.blocks, x.o); d.rev = x.rev; buffer.push(e); token = e._id; if (buffer.length >= 20) await flush(token);
        } else { await flush(token = w.resumeToken ?? token); if (stopAt && [...state].every(([k, v]) => v.rev >= stopAt[k])) { await w.close(); return state; } }
      }
      await flush(token);
    } catch (e) { oops(e); st.resumes++; await flush(token); await sleep(200); }
    await w.close().catch(() => { });
    if (stopAt && Date.now() > until + 40000) { st.wrong.push("replica never caught up: " + JSON.stringify([...state].map(([k, v]) => [k, v.rev, stopAt[k]]).filter(x => x[1] != x[2]))); return state; }
  }
}
const R = replica(); R.catch(e => { st.wrong.push("replica failed: " + e.message); });
await started; until = Date.now() + seconds * 1000;
await Promise.all(Array.from({ length: users }, (_, u) => user(u))); process.send({ usersDone: 1 });
const state = await R; const l = st.lat.sort((a, b) => a - b); st.lat = [0.5, 0.95, 0.99, 1].map(q => Math.round(l[Math.min(l.length - 1, Math.floor(q * l.length))])); st.batches = l.length;
st.state = [...state].map(([k, v]) => [k, v.rev, crypto.createHash("sha1").update(JSON.stringify(v.blocks)).digest("hex")]);
process.send({ result: st }, () => process.exit(0));
