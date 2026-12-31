// Change streams that break off: whatever event a stream stops after, on whichever member it goes on, it must give the rest, once and in order.
// node resume.js [kalkidb|mongodb]: both without an argument, and then the answers are compared.
import { MongoClient, Binary, Timestamp } from "mongodb";
import { plain } from "./replay.js";
import { diff } from "./compare-lists.js";
const uris = { kalkidb: process.env.K || "mongodb://127.0.0.1:27100/?replicaSet=rs", mongodb: process.env.M || "mongodb://127.0.0.1:27200/?replicaSet=rs" };
const MB = 1 << 20, fill = (n, c) => new Binary(Buffer.alloc(n, c));
const small = v => v && typeof v == "object" ? v.$binary ? `<${v.$binary.base64.length}:${v.$binary.base64.slice(0, 4)}>` : Array.isArray(v) ? v.map(small) : Object.fromEntries(Object.entries(v).map(([k, x]) => [k, small(x)])) : typeof v == "string" && v.length > 200 ? `<${v.length}:${v.slice(0, 4)}>` : v;
const see = e => { const { _id, ...x } = e; return small(plain(x)); };
export async function scenario(uri) {
  const c = await MongoClient.connect(uri, { maxPoolSize: 30 }), db = c.db("resume"), out = [], note = (n, v) => out.push([n, v]);
  await db.dropDatabase(); const docs = await db.createCollection("docs", { changeStreamPreAndPostImages: { enabled: true } }), ops = await db.createCollection("ops");
  const opt = { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable", showExpandedEvents: true };
  const attempt = async (n, f) => { try { note(n, await f()); } catch (e) { note(n, { error: e.code, name: e.codeName, msg: e.message.replace(/[0-9A-F]{60,}|[0-9a-f-]{36}|\d{6,}/g, "#"), labels: [...(e.errorLabels ?? [])] }); } };
  const live = db.watch([{ $changeStreamSplitLargeEvent: {} }], opt); await live.tryNext();
  const plainLive = db.watch([], { showExpandedEvents: true }); await plainLive.tryNext();
  // the history
  await docs.insertOne({ _id: 1, blocks: [{ id: "a", text: "x" }], rev: 0 });
  const t0 = (await db.command({ ping: 1 })).$clusterTime?.clusterTime;
  const s = c.startSession();
  for (let i = 0; i < 3; i++) await s.withTransaction(async () => { for (let j = 0; j < 4; j++) { await docs.updateOne({ _id: 1 }, { $inc: { rev: 1 }, $push: { blocks: { id: `${i}.${j}`, text: "t" } } }, { session: s }); await ops.insertOne({ _id: `${i}/${j}`, n: j }, { session: s }); } });
  await docs.insertOne({ _id: 2, img: fill(9 * MB, 1), rev: 0 });
  await docs.updateOne({ _id: 2 }, { $set: { rev: 1 } });                                  // both images: over 16 MB
  await docs.updateOne({ _id: 2 }, { $set: { img: fill(10 * MB, 2), text: "é".repeat(2.5 * MB) } }); // three large parts
  await s.withTransaction(async () => { await docs.updateOne({ _id: 2 }, { $set: { rev: 2 } }, { session: s }); await docs.updateOne({ _id: 1 }, { $set: { rev: 99 } }, { session: s }); await docs.updateOne({ _id: 2 }, { $set: { rev: 3 }, $unset: { text: 1 } }, { session: s }); await docs.deleteOne({ _id: 2 }, { session: s }); });
  await docs.insertMany(Array.from({ length: 5 }, (_, i) => ({ _id: 10 + i, a: { b: [1, 2, { c: i }] } })));
  await docs.bulkWrite([{ updateMany: { filter: { _id: { $gte: 10 } }, update: { $set: { "a.b.2.c": 7, "a.0": 1 } } } }, { replaceOne: { filter: { _id: 10 }, replacement: { z: 1 } } }, { deleteMany: { filter: { _id: { $gt: 12 } } } }]);
  await ops.createIndex({ n: 1 }); await db.command({ collMod: "docs", validator: { rev: { $not: { $gt: 1e6 } } } });
  await ops.rename("ops_old"); await db.collection("ops").insertOne({ _id: "new" }); await db.collection("ops_old").drop();
  await docs.insertOne({ _id: "end" }); await s.endSession();
  const collect = async (st, until = e => e.documentKey?._id == "end" && (!e.splitEvent || e.splitEvent.fragment == e.splitEvent.of)) => { const l = []; const end = Date.now() + 15000; for (; ;) { if (Date.now() > end) { l.push({ _id: 0, stuck: true }); break; } const e = await st.tryNext(); if (e) { l.push(e); if (until(e)) break; } } await st.close(); return l; };
  const all = await collect(live), bare = await collect(plainLive); note("all", all.map(see)); note("bare", bare.map(see));
  const eq = (a, b) => JSON.stringify(a) == JSON.stringify(b), A = all.map(see), B = bare.map(see);
  const members = (await c.db("admin").command({ hello: 1 })).hosts, direct = await Promise.all(members.map(h => MongoClient.connect(`mongodb://${h}/?directConnection=true&readPreference=secondaryPreferred`)));
  // each event, on each member, with batches of 1 and of many
  const wrong = [];
  await Promise.all(direct.map(async (m, mi) => {
    for (let i = 0; i < all.length - 1; i++) for (const how of ["resumeAfter", "startAfter"]) {
      let left = how == "startAfter" && i % 9 == mi ? 1e9 : 4; const l = (await collect(m.db("resume").watch([{ $changeStreamSplitLargeEvent: {} }], { ...opt, [how]: all[i]._id, batchSize: (i + mi) % 3 ? 1 : 1000 }), e => --left <= 0 || (e.documentKey?._id == "end"))).map(see);
      const want = A.slice(i + 1, left > 0 ? undefined : i + 5); if (!eq(l, want)) wrong.push({ member: mi, how, i, got: l.length, want: want.length, d: diff(l, want).slice(0, 2) });
    }
    for (let i = 0; i < bare.length - 1; i++) { const l = (await collect(m.db("resume").watch([], { showExpandedEvents: true, resumeAfter: bare[i]._id, batchSize: 2 }))).map(see); if (!eq(l, B.slice(i + 1))) wrong.push({ member: mi, how: "bare", i, got: l.length, want: B.length - i - 1, d: diff(l, B.slice(i + 1)).slice(0, 2) }); }
  }));
  wrong.sort((a, b) => a.member - b.member || a.i - b.i); note("wrong resumes", wrong.slice(0, 8)); note("wrong count", wrong.length);
  // tokens of one kind of stream for another
  const frag = all.findIndex(e => e.splitEvent?.fragment == 1), firstOf = (w, o) => async () => { const l = await collect(w, () => true); return l.map(see); };
  await attempt("fragment token without the stage", firstOf(db.watch([], { ...opt, resumeAfter: all[frag]._id })));
  await attempt("last fragment token without the stage", firstOf(db.watch([], { ...opt, resumeAfter: all[frag + all[frag].splitEvent.of - 1]._id })));
  await attempt("fragment token, other pipeline", firstOf(db.watch([{ $match: { operationType: "delete" } }, { $changeStreamSplitLargeEvent: {} }], { ...opt, resumeAfter: all[frag]._id })));
  await attempt("fragment token, smaller event", firstOf(db.watch([{ $project: { fullDocument: 0 } }, { $changeStreamSplitLargeEvent: {} }], { ...opt, resumeAfter: all[frag]._id })));
  await attempt("db token on the collection", firstOf(docs.watch([], { resumeAfter: all[2]._id })));
  await attempt("db token on the cluster", firstOf(c.watch([], { resumeAfter: all[2]._id })));
  await attempt("bare token, expanded off", firstOf(db.watch([], { resumeAfter: bare[bare.length - 6]._id })));
  await attempt("too large without splitting", async () => (await collect(docs.watch([], { ...opt, resumeAfter: all[frag - 1]._id }), () => true)).map(see));
  await attempt("token projected away", firstOf(db.watch([{ $project: { _id: 0 } }], { resumeAfter: all[2]._id })));
  await attempt("token changed", firstOf(db.watch([{ $set: { _id: "x" } }], { resumeAfter: all[2]._id })));
  await attempt("nonsense token", firstOf(db.watch([], { resumeAfter: { _data: "82ZZ" } }))); await attempt("cut token", firstOf(db.watch([], { resumeAfter: { _data: all[2]._id._data.slice(0, 40) } })));
  await attempt("empty token", firstOf(db.watch([], { resumeAfter: {} }))); await attempt("two starts", firstOf(db.watch([], { resumeAfter: all[2]._id, startAfter: all[2]._id })));
  await attempt("from a time", async () => (await collect(db.watch([{ $project: { fullDocument: 0 } }], { startAtOperationTime: all[1].clusterTime, showExpandedEvents: true }))).map(see));
  await attempt("time inside a transaction", async () => (await collect(ops.watch([], { startAtOperationTime: all.find(e => e.txnNumber).clusterTime }), e => e.operationType == "rename" || e.documentKey?._id == "2/3")).map(see));
  await attempt("before the oplog", firstOf(db.watch([], { startAtOperationTime: new Timestamp({ t: 1000, i: 1 }) }))); 
  // high water marks of a quiet stream with a filter
  await attempt("quiet", async () => { const w = docs.watch([{ $match: { "fullDocument.never": 1 } }], { maxAwaitTimeMS: 50 }); await w.tryNext(); const a = w.resumeToken; for (let i = 0; i < 20; i++) await ops.insertOne({ q: i }); await w.tryNext(); await w.tryNext(); const b = w.resumeToken; await w.close(); await docs.insertOne({ _id: "after quiet" }); const l = await collect(docs.watch([], { resumeAfter: b }), () => true); return { moved: b._data > a._data, l: l.map(see) }; });
  // the collection goes away and comes back
  await attempt("invalidate", async () => { const n = db.collection("tmp"); await n.insertOne({ _id: 0 }); const w = n.watch(); await w.tryNext(); await n.insertOne({ _id: 1 }); await n.drop(); await n.insertOne({ _id: 2 }); await n.rename("tmp2"); await db.collection("tmp2").drop(); await n.insertOne({ _id: 3 });
    const l = []; try { for (; ;) l.push(await w.next()); } catch (e) { l.push({ err: e.message }); } const inv = l.find(e => e.operationType == "invalidate")._id, res = { l: l.map(see) };
    for (const [how, tok] of [["resumeAfter", inv], ["startAfter", inv], ["resumeAfter", l[1]._id], ["startAfter", l[1]._id], ["resumeAfter", l[0]._id]]) try { const w2 = n.watch([], { [how]: tok }); const m = []; try { for (let i = 0; i < 3; i++) m.push(await w2.next()); } catch (e) { m.push({ err: e.message }); } res[how + (tok == inv ? " invalidate" : tok == l[1]._id ? " drop" : " insert")] = m.map(see); } catch (e) { res[how + "!"] = e.message; } return res; });
  // images that are gone
  await attempt("images turned off", async () => { const n = await db.createCollection("im", { changeStreamPreAndPostImages: { enabled: true } }); await n.insertOne({ _id: 1, v: 0 }); const w = n.watch([], { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable" }); await w.tryNext(); await n.updateOne({ _id: 1 }, { $inc: { v: 1 } }); await db.command({ collMod: "im", changeStreamPreAndPostImages: { enabled: false } }); await n.updateOne({ _id: 1 }, { $inc: { v: 1 } }); await db.command({ collMod: "im", changeStreamPreAndPostImages: { enabled: true } }); await n.updateOne({ _id: 1 }, { $inc: { v: 1 } }); await n.deleteOne({ _id: 1 }); const l = await collect(w, e => e.operationType == "delete");
    let req; try { req = (await collect(n.watch([], { fullDocumentBeforeChange: "required", resumeAfter: l[0]._id }), () => true)).map(see); } catch (e) { req = { code: e.code, msg: e.message.replace(/[0-9A-F]{60,}|\d{6,}/g, "#").slice(0, 200) }; } return { l: l.map(see), req }; });
  await attempt("lookup of what changed later", async () => { const n = db.collection("lk"); await n.insertOne({ _id: 1, v: 0 }); const w = n.watch([], { fullDocument: "updateLookup" }); await w.tryNext(); await n.updateOne({ _id: 1 }, { $set: { v: 1 } }); await n.updateOne({ _id: 1 }, { $set: { v: 2 } }); await n.deleteOne({ _id: 1 }); return (await collect(w, e => e.operationType == "delete")).map(see); });
  await Promise.all(direct.map(d => d.close())); await c.close(); return out;
}
if (process.argv[1].endsWith("resume.js")) {
  const which = process.argv[2], t = Date.now(), r = {};
  await Promise.all((which ? [which] : Object.keys(uris)).map(async n => { r[n] = await scenario(uris[n]); console.log(n, "took", Date.now() - t, "ms; wrong resumes", r[n].find(x => x[0] == "wrong count")[1]); }));
  if (which) console.log(JSON.stringify(r[which].slice(2), 0, 1).slice(0, 6000));
  else r.kalkidb.forEach(([n, v], i) => { const d = diff(v, r.mongodb[i][1]); console.log(d.length ? "DIFFERS " : "same    ", n, d.length ? "\n    " + d.slice(0, 5).join("\n    ").slice(0, 1400) : ""); });
  process.exit(0);
}
