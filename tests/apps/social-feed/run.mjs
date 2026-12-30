// Runs the application against both servers, compares every answer and then all data. node run.mjs [seed]
import { writeFileSync } from "node:fs";
import { BSON } from "mongodb";
import { SocialApp } from "./app.mjs";
import { seed, LANGS, T0, N, INDEXES } from "./seed.mjs";
import { connect, rng, oid, attempt, differ, canon } from "./lib.mjs";

const S = +(process.argv[2] || 1), r = rng(S), DAY = 86400e3, servers = await connect(), list = Object.values(servers), diffs = [], times = {}; let steps = 0;
await seed(servers); const apps = list.map((s) => new SocialApp(s));
async function step(name, args, f) {                       // one server after the other, so that the times mean something
  const got = []; for (const i of steps % 2 ? [1, 0] : [0, 1]) got[i] = await attempt(() => f(apps[i]));
  steps++; const d = differ(got[0], got[1]); const t = (times[name] ??= { mongodb: [], kalkidb: [], n: 0, bad: 0, fails: 0, empty: 0 }); t.n++; t.mongodb.push(got[0].ms); t.kalkidb.push(got[1].ms);
  if (got[0].failed) t.fails++; else if (canon(got[0].v) === "[]" || got[0].v == null) t.empty++;
  if (d !== "same") { t.bad++; diffs.push({ part: name, kind: d, args: JSON.parse(canon(args)), mongodb: got[0].v, kalkidb: got[1].v }); }
}
const user = () => oid(1, r() < 0.3 ? r.int(30) : r.int(N.users)), post = () => oid(3, r() < 0.4 ? r.int(100) : r.int(N.posts)), at = () => new Date(T0 + r.int(60) * DAY), tag = () => r.pick(["rust", "café", "über", "日本", "Москва", "🎉", "ai"]);
const LOCALES = [{ locale: "sv" }, { locale: "de", strength: 1 }, { locale: "de@collation=phonebook" }, { locale: "fr_CA" }, { locale: "fr", backwards: true }, { locale: "es" }, { locale: "es@collation=traditional" }, { locale: "tr", strength: 2 }, { locale: "da" }, { locale: "da", caseFirst: "upper" }, { locale: "ja" }, { locale: "ja", strength: 4 }, { locale: "ru", strength: 1 }, { locale: "zh" }, { locale: "zh@collation=stroke" }, { locale: "en", strength: 1, caseLevel: true }, { locale: "en", numericOrdering: true }, { locale: "en", alternate: "shifted", maxVariable: "space" }, { locale: "en", alternate: "shifted", strength: 4 }, { locale: "simple" }, { locale: "lt" }, { locale: "sv@collation=search" }];

async function reads(k) {
  for (let i = 0; i < k; i++) {
    let u = user(), v = user(), p = post(), t = at(), g = tag(), m;
    await step("network 2 hops", { u }, (a) => a.reach(u, 1)); await step("network of close friends", { u }, (a) => a.reach(u, 3, { restrictSearchWithMatch: { close: true } }));
    await step("friend suggestions", { u }, (a) => a.suggestions(u)); await step("mutual follows", { u, v }, (a) => a.mutuals(u, v));
    await step("comment thread", { p }, (a) => a.thread(p)); await step("repost chain", { p }, (a) => a.repostChain(p));
    await step("home feed", { u }, (a) => a.homeFeed(u)); await step("home feed, older page", { u, t }, (a) => a.homeFeed(u, { before: { at: t, _id: p } }));
    await step("ranked feed", { u }, (a) => a.rankedFeed(u)); await step("mixed feed", { u, g }, (a) => a.mixedFeed(u, g));
    await step("trending", { t }, (a) => a.trending(t, new Date(+t + 5 * DAY)));
    m = r.pick([{ strength: 1 }, { strength: 2 }]); await step("trending, letters folded", { t, m }, async (a) => (await a.trending(t, new Date(+t + 9 * DAY), { locale: "en", ...m })).map((x) => ({ ...x, _id: x._id.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase() })));
    await step("tag velocity", { t }, (a) => a.trendVelocity(t, 12)); m = r.pick([{}, { lang: r.pick(Object.keys(LANGS)) }, { tags: g }, { at: { $gte: t } }, { "media.kind": "gif" }, { repostOf: { $exists: true } }, { deletedAt: { $ne: null } }]); await step("explore", { m }, (a) => a.explore(m));
    m = r.pick(["straße", "rust -travel", '"cafe"', "café", "ñandú", "elma ışık", "Örebro zebra", "日本", "さくら", "москва", "co-op", "œuvre", '"co-op" zebra', "STRASSE", "istanbul", "İstanbul", "ёлка"]); const o = r.pick([{}, { $diacriticSensitive: true }, { $caseSensitive: true }]); await step("text search", { m, o }, (a) => a.search(m, o));
    const c = r.pick(LOCALES), s = r.int(3000), w = r.pick(LANGS[r.pick(Object.keys(LANGS))]); await step("directory", { c, s }, (a) => a.directory(c, {}, s)); await step("directory, range", { c, w }, (a) => a.directory(c, { name: { $gte: w } })); await step("words by language", { c }, async (a) => (await a.nameGroups(c))[0].words.length);
    const h0 = (await apps[0].users.findOne({ _id: v })).handle, h = r.pick([h0.toUpperCase(), h0.toLowerCase(), h0.normalize("NFD"), h0.normalize("NFD").replace(/\p{M}/gu, ""), h0]), st = 1 + r.int(3); await step("find by handle", { h, st }, (a) => a.byHandle(h, st)); await step("handles, folded", { w }, (a) => a.agg("handles", [{ $match: { tag: w } }, { $group: { _id: null, n: { $sum: 1 }, f: { $sum: "$n" } } }]));
    await step("handle join under collation", { w }, (a) => a.agg("handles", [{ $match: { n: { $gt: 400 } } }, { $lookup: { from: "handles", localField: "tag", foreignField: "tag", as: "x" } }, { $project: { n: { $size: "$x" } } }, { $sort: { _id: 1 } }]));
    await step("profile", { u }, (a) => a.profile(u)); await step("redacted profiles", { v }, (a) => a.visibleTo(v)); m = [r.pick(["day", "week", "hour", "month"]), r.pick(["UTC", "Europe/Stockholm", "America/Sao_Paulo", "Asia/Kolkata", "+05:45"])]; await step("engagement", { m }, (a) => a.engagement(...m));
    await step("quiet days", { g }, (a) => a.quietDays(g)); await step("influencers", {}, (a) => a.influencers(50));
    await step("distinct authors of a tag", { g }, (a) => a.posts.distinct("author", { tags: g }).then((x) => x.sort())); await step("unread count", { u }, (a) => a.posts.countDocuments({ "mentions.user": u, at: { $gte: t } }));
  }
}
let nf = 0;
async function writes(k) {
  for (let i = 0; i < k; i++) {
    const u = user(), v = user(), p = post(), t = at(), g = tag(), w = r.pick(LANGS.tr.concat(LANGS.fr)), id = oid(9, S * 1e6 + nf++), id2 = oid(8, S * 1e6 + nf);
    switch (r.int(12)) {
      case 0: case 1: await step("like", { u, p }, (a) => a.like(u, p, t)); break; case 2: { const l = r.int(2000); await step("unlike", {}, async (a) => { const x = await a.likes.find().sort({ _id: 1 }).skip(l).limit(1).next(); return a.unlike(x.user, x.post); }); break; }
      case 3: await step("follow (transaction)", { u, v }, (a) => a.follow(u, v, t, id)); break; case 4: { const n = r.pick(["👍🏽", "haha", "a.b", "$x", "ång"]); await step("react", { p, n }, (a) => a.react(p, n)); break; }
      case 5: { const n = r.pick("abc"), q = (await apps[0].posts.find({ poll: { $exists: true } }).sort({ _id: 1 }).skip(r.int(300)).limit(1).next())._id; await step("vote", { q, n }, (a) => a.vote(q, n)); break; } case 6: await step("edit post", { p, w }, (a) => a.edit(p, w + " edited", [g, w, g])); break;
      case 7: await step("new post and fan-out", { u }, async (a) => { await a.posts.insertOne({ _id: id, author: u, at: t, lang: "tr", text: w + " " + g, tags: [g, "new"], visibility: "public", counts: { likes: 0, comments: 0, shares: 0, views: 0 }, score: 0 }); await a.fanOut(id); await a.fanOut(id); return a.timelines.countDocuments({ "_id.post": id }); }); break;
      case 8: { const rows = Array.from({ length: 12 }, () => ({ to: user(), kind: r.pick(["like", "follow"]), post: p, by: user(), at: at() })); await step("notify", { rows }, async (a) => { const x = await a.notify(rows); return [x.matchedCount, x.modifiedCount, x.upsertedCount]; }); break; }
      case 9: if (r() < 0.1) await step("retag all", { g }, async (a) => { const x = await a.retag(g, g + "2"); return [x.matchedCount, x.modifiedCount]; }); else await step("forget user", { u }, async (a) => { const x = await a.forget(u); return [x.matchedCount, x.modifiedCount]; }); break;
      case 10: if (r() < 0.1) await step("blur media", {}, async (a) => { const x = await a.blurMedia("gif", 1500); return [x.matchedCount, x.modifiedCount]; }); else { const h = `${w}_${r.int(5) ? i : "x"}`; await step("rename handle", { u, h }, (a) => a.users.updateOne({ _id: u }, { $set: { handle: h } }).then((x) => x.modifiedCount)); } break;
      case 11: await step("materialise trends", { t }, async (a) => { await a.agg("posts", [{ $match: { at: { $gte: t, $lt: new Date(+t + 2 * DAY) } } }, { $unwind: "$tags" }, { $group: { _id: "$tags", n: { $sum: 1 }, last: { $max: "$at" } } }, { $merge: { into: "trends", on: "_id", let: { x: 2 }, whenMatched: [{ $set: { n: { $add: ["$n", { $multiply: ["$$new.n", "$$x"] }] }, last: { $max: ["$last", "$$new.last"] } } }], whenNotMatched: "insert" } }]); return a.trends.find().sort({ n: -1, _id: 1 }).toArray(); });
    }
  }
}
async function state() {
  for (const c of ["users", "follows", "posts", "likes", "comments", "handles", "timelines", "notifications", "trends"]) await step("all data: " + c, {}, async (a) => { const l = await a[c].find().sort({ _id: 1 }).toArray(); return l; });
  for (const [c, l] of Object.entries(INDEXES)) for (const [key, o = {}] of l) if (!JSON.stringify(key).includes("text") && !JSON.stringify(key).includes("**") && !o.partialFilterExpression && !o.sparse && !JSON.stringify(key).match(/tags|interests/)) await step("each index finds everything", { c, key }, (a) => a[c].find({}, { hint: o.name || Object.entries(key).flat().join("_"), projection: { _id: 1 }, collation: o.collation }).toArray().then((x) => x.length));
}
// Many clients at once. The answers may differ in order, so here each server is checked against what must be true.
async function crowd(a) {
  const bad = [], check = (what, ok, more) => { if (!ok) bad.push({ what, more }); }, p = oid(3, N.posts - 7), before = (await a.posts.findOne({ _id: p })).counts.likes, q = rng(S + 5), errors = {};
  const clients = Array.from({ length: 32 }, (_, c) => (async () => { for (let i = 0; i < 60; i++) { try { await a.like(oid(1, (c * 7 + i) % 500), p, new Date(T0)); if (i % 3 === 0) await a.unlike(oid(1, (c * 7 + i) % 500), p); } catch (e) { errors[e.code + " " + e.message.slice(0, 60)] = (errors[e.code + " " + e.message.slice(0, 60)] || 0) + 1; } } })());
  const inFollow = Array.from({ length: 16 }, (_, c) => (async () => { for (let i = 0; i < 25; i++) try { await a.follow(oid(1, 100 + (i % 9)), oid(1, 3000 + ((c + i) % 20)), new Date(T0), oid(12, c * 100 + i)); } catch (e) { if (e.code !== 11000) errors[e.code + " " + e.message.slice(0, 60)] = 1; } })());
  let last = -1, back = 0, stop = false; const reader = (async () => { while (!stop) { const n = await a.agg("posts", [{ $facet: { a: [{ $match: { _id: p } }], b: [{ $match: { _id: oid(3, 1) } }] } }]); if (n[0].a.length !== 1) back++; } })();
  await Promise.all([...clients, ...inFollow]); stop = true; await reader;
  const after = (await a.posts.findOne({ _id: p })).counts.likes, now = await a.likes.countDocuments({ post: p }); check("likes on the viral post equal its counter", after - before === now - a.likesBefore, { before, after, now, was: a.likesBefore }); check("facet saw the post", !back, back);
  const f = await a.agg("users", [{ $match: { _id: { $gte: oid(1, 100), $lt: oid(1, 109) } } }, { $lookup: { from: "follows", localField: "_id", foreignField: "from", as: "f" } }, { $project: { ok: { $eq: ["$stats.following", { $size: "$f" }] }, s: "$stats.following", f: { $size: "$f" } } }, { $match: { ok: false } }]); check("following counters equal the graph", a.driftBefore === f.length, f); check("no unexpected errors", !Object.keys(errors).length, errors);
  return bad;
}
async function paging(a) {                                 // pages through a feed by its key while others write: nobody may see a post twice or miss one that was there all the time
  const f = { visibility: "public", _id: { $lt: oid(4, 0) } }, all = new Set((await a.posts.find(f, { projection: { _id: 1 } }).toArray()).map((x) => String(x._id))), seen = new Set(), bad = []; let twice = 0, stop = false;
  const writer = (async () => { let i = 0; while (!stop) { await a.posts.insertOne({ _id: oid(20, S * 1e6 + i++), author: oid(1, 1), at: new Date(T0 + (i * 3) % 60 * DAY), tags: ["x"], visibility: "public", counts: { likes: 0 } }); await a.posts.updateMany({ _id: { $gte: oid(3, i * 13), $lt: oid(3, i * 13 + 10) } }, { $inc: { "counts.views": 1 }, $set: { pad: "x".repeat(i % 400) } }); } return i; })();
  let b; for (;;) { const page = await a.posts.find(b ? { ...f, $or: [{ at: { $lt: b.at } }, { at: b.at, _id: { $lt: b._id } }] } : f).sort({ at: -1, _id: -1 }).limit(500).project({ at: 1 }).toArray(); if (!page.length) break; for (const x of page) { if (seen.has(String(x._id))) twice++; seen.add(String(x._id)); } b = page.at(-1); }
  const viaCursor = new Set(); let twice2 = 0, disorder = 0, prev; for await (const x of a.posts.find(f).sort({ at: -1, _id: -1 }).batchSize(200).project({ at: 1 })) { const k = String(x._id); if (viaCursor.has(k)) twice2++; viaCursor.add(k); if (prev && (x.at > prev.at || (+x.at === +prev.at && k > String(prev._id)))) disorder++; prev = x; }
  stop = true; await writer; const miss = [...all].filter((x) => !seen.has(x)).length, miss2 = [...all].filter((x) => !viaCursor.has(x)).length;
  if (twice || miss || miss2 || twice2 || disorder) bad.push({ twice, miss, twice2, miss2, disorder }); return bad;
}
async function streams(a) {                                // live notifications: the change stream gives each change once, in order, with the images asked for
  await a.db.command({ collMod: "notifications", changeStreamPreAndPostImages: { enabled: true } }).catch(() => {});
  const cs = a.notifications.watch([{ $match: { operationType: { $in: ["insert", "update", "delete", "replace"] } } }, { $project: { operationType: 1, documentKey: 1, updateDescription: 1, "fullDocument.n": 1, "fullDocument.by": 1, "fullDocumentBeforeChange.n": 1 } }], { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable" }); const out = []; await cs.tryNext(); const q = rng(77), N2 = 120;
  for (let i = 0; i < N2; i++) { const _id = { to: q.int(6), s: 1 }; const z = q.int(5); if (z < 3) await a.notifications.updateOne({ _id }, { $inc: { n: 1 }, $push: { by: { $each: [i], $slice: -3 } } }, { upsert: true }); else if (z === 3) await a.notifications.updateOne({ _id }, [{ $set: { n: { $multiply: ["$n", 2] }, "x.y": i } }, { $unset: "by" }]); else await a.notifications.deleteOne({ _id }); }
  await a.notifications.insertOne({ _id: "end" }); for (;;) { const e = await cs.next(); delete e._id; if (e.documentKey._id === "end") break; out.push(e); } await cs.close(); await a.notifications.deleteMany({ $or: [{ _id: "end" }, { "_id.s": 1 }] }); return out;
}
const K = +(process.env.ROUNDS || 6), t = performance.now(), phase = (n) => console.log(`${((performance.now() - t) / 1000).toFixed(0)} s: ${n}, ${diffs.length} differences so far`);
await reads(K); phase("reads"); await writes(K * 60); phase("writes"); await reads(Math.ceil(K / 2)); await state(); phase("reads after writes, all data");
await step("change stream", {}, streams); const inv = {};
await Promise.all(apps.map(async (a, i) => { a.likesBefore = await a.likes.countDocuments({ post: oid(3, N.posts - 7) }); const d = await a.agg("users", [{ $match: { _id: { $gte: oid(1, 100), $lt: oid(1, 109) } } }, { $lookup: { from: "follows", localField: "_id", foreignField: "from", as: "f" } }, { $match: { $expr: { $ne: ["$stats.following", { $size: "$f" }] } } }]); a.driftBefore = d.length; inv[list[i].name] = { crowd: await crowd(a), paging: await paging(a) }; })); phase("crowd and paging");
const med = (l) => [...l].sort((a, b) => a - b)[l.length >> 1];
console.table(Object.fromEntries(Object.entries(times).map(([k, v]) => [k, { runs: v.n, differ: v.bad, failed: v.fails, empty: v.empty, "mongodb ms": +med(v.mongodb).toFixed(1), "kalkidb ms": +med(v.kalkidb).toFixed(1) }])));
console.log("must be true:", JSON.stringify(inv)); const kinds = {}; for (const d of diffs) (kinds[`${d.part}: ${d.kind}`] ??= []).push(d); for (const [k, l] of Object.entries(kinds)) console.log(l.length, k, "\n   ", JSON.stringify(l[0].args).slice(0, 300), "\n    mongodb", canon(l[0].mongodb).slice(0, 400), "\n    kalkidb", canon(l[0].kalkidb).slice(0, 400));
writeFileSync(process.env.OUT || "/tmp/social-diffs.json", JSON.stringify(diffs, null, 1)); console.log(steps, "steps,", diffs.length, "differences"); for (const s of list) await s.client.close();
