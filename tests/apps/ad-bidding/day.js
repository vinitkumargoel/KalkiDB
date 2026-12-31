// A day on the platform, step by step on both servers: node day.js [seed] [requests]. Compares every answer, every report, every change event and all that is stored.
import { Both, random, text, EJSON } from "./lib/both.js";
import { Platform, schema, invent, request, rule, CATEGORIES, COUNTRIES, SEGMENTS, MINUTE, HOUR, DAY, D } from "./platform.js";
// The clock of the platform is in the future, so that the servers do not expire caps on their own.
const seed = Number(process.argv[2] ?? 1), requests = Number(process.argv[3] ?? 1500), r = random(seed), start = Date.UTC(2030, 9, 24, 21, 0), users = 300, campaigns = 60;
const both = await Both.open(`ads_day_${seed}`);
const { mongodb, kalkidb } = both.dbs, each = (work) => Promise.all([work(mongodb), work(kalkidb)]);
await each((db) => db.dropDatabase()); await each(schema);
const world = invent(r, { campaigns, rules: 1500, users, now: start });
await each(async (db) => { for (const [c, docs] of Object.entries(world)) for (let i = 0; i < docs.length; i += 1000) await db.collection(c).insertMany(docs.slice(i, i + 1000)); });
const watch = (db) => { const s = db.collection("campaigns").watch([{ $match: { operationType: { $in: ["update", "insert", "replace", "delete"] } } }, { $set: { change: { $subtract: ["$fullDocument.budget.held", "$fullDocumentBeforeChange.budget.held"] } } }], { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable", maxAwaitTimeMS: 50 }), got = []; return { s, got }; };
const streams = { mongodb: watch(mongodb), kalkidb: watch(kalkidb) };
await Promise.all(Object.values(streams).map(({ s }) => s.tryNext()));
const step = (kind, work, o) => both.step(kind, (db) => work(new Platform(db), db), o);
let now = start, buffer = [], traffic = []; const shown = [], held = [], clicks = [];
for (let i = 0; i < requests; i++) {
  now += Math.floor(r.next() ** 2 * 3 * DAY / requests);
  const q = request(r, users, now), a = await step("bid", (p) => p.bid(i, q), { detail: q });
  traffic.push({ at: q.at, m: { country: q.country, device: q.device }, n: 1, ms: r.int(1, 90), _id: i });
  if (a.state === "held") held.push(a);
  if (held.length && r.chance(.7)) { const [x] = r.some(held, 1); held.splice(held.indexOf(x), 1); const at = new Date(now + r.int(0, 9 * MINUTE)); if (await step("shown", (p) => p.shown(x._id, at))) { shown.push(x); buffer.push({ camp: x.won.camp, at, what: "imps", spend: x.won.price, country: x.q.country }); } if (r.chance(.1)) await step("shown twice", (p) => p.shown(x._id, at)); }
  if (shown.length && r.chance(.3)) { const x = r.pick(shown.slice(-40)), c = { _id: `k${i}`, auction: x._id, nonce: r.int(1, 2), user: x.user, camp: x.won.camp, at: new Date(+x.at + r.int(1, 30 * MINUTE)) }; const done = await step("click", (p) => p.click(c)); if (!done.error) { clicks.push(c); buffer.push({ camp: c.camp, at: c.at, what: "clicks", country: x.q.country }); } }
  if (r.chance(.12)) { const u = r.chance(.8) && clicks.length ? r.pick(clicks).user : `u${r.skewed(users)}`, o = { _id: `s${i}`, order: `o${r.int(0, requests / 8)}`, user: u, at: new Date(now - r.int(0, 5 * HOUR)), value: D(`${r.int(1, 400)}.${r.int(10, 99)}`), state: "new" }; await step("sale", (p) => p.c("conversions").insertOne(o)); }
  if (buffer.length >= 25) { const b = buffer; buffer = []; await step("count", (p) => p.count(b)); }
  if (traffic.length >= 40) { const t = traffic; traffic = []; await step("traffic", (p) => p.c("traffic").insertMany(t, { ordered: false })); }
  if (i % 20 === 7) await step("expire", (p) => p.expire(new Date(now)));
  if (i % 90 === 50) { const at = new Date(now); await step("attribute", (p) => p.attribute(at)); if (r.chance(.6)) await step("settle", (p) => p.c("conversions").updateMany({ state: "new", at: { $lt: new Date(now - 2 * HOUR) } }, { $set: { state: "done" }, $currentDate: {} })); }
  if (i % 150 === 149) for (const name of Object.keys(new Platform(mongodb).reports(new Date(now)))) await step(`report ${name}`, (p) => p.reports(new Date(now))[name]());
  if (r.chance(.05)) await manage(i);
}
/** What people do with campaigns meanwhile, much of it in bulk and some of it wrong. */
async function manage(i) {
  const ids = r.some(world.campaigns.map((c) => c._id), 6), seg = r.pick(SEGMENTS), n = r.int(0, 9), fresh = rule(r, r.chance(.3) ? r.int(0, 1499) : 10_000 + i, campaigns), cat = r.pick(CATEGORIES), c = r.pick(COUNTRIES), k = r.int(-4000, 9000), pct = r.int(50, 180) / 100, some = { $mod: [r.int(2, 9), r.int(0, 1)] };
  const todo = [
    ["top up", (p) => p.c("campaigns").bulkWrite(ids.map((_id, j) => ({ updateOne: { filter: { _id }, update: { $inc: { "budget.total": k + j * 100, v: 1 }, ...(j % 2 && { $set: { status: "active" } }) } } })), { ordered: i % 2 === 0 })],
    ["new bids", (p) => p.c("rules").updateMany({ camp: { $in: ids }, _id: some }, [{ $set: { bid: { $toInt: { $max: [20, { $round: [{ $multiply: ["$bid", pct] }, 0] }] } }, was: { $slice: [{ $concatArrays: [["$bid"], { $ifNull: ["$was", []] }] }, 3] } } }])],
    ["segment gone", (p) => p.c("rules").updateMany({ $or: [{ "segs.any": seg }, { "segs.none": seg }] }, { $pull: { "segs.any": seg, "segs.none": { $in: [seg] } } })],
    ["segment added", (p) => p.c("rules").updateMany({ camp: ids[0] }, { $addToSet: { "segs.any": { $each: [seg, "s1"] } }, $push: { log: { $each: [{ i, seg }], $position: 0, $slice: 4 } } })],
    ["boost sizes", (p) => p.c("rules").updateMany({ camp: { $in: ids }, "sizes.boost": { $exists: true } }, { $mul: { "sizes.$[s].boost": 1.25 }, $max: { "sizes.$[t].w": 320 } }, { arrayFilters: [{ "s.boost": { $lt: 2 } }, { "t.w": { $lt: 320 }, "t.h": 50 }] })],
    ["import", (p) => p.c("rules").bulkWrite([{ insertOne: { document: fresh } }, { replaceOne: { filter: { _id: 20_000 + n, ext: `x-${n}` }, replacement: { ...fresh, _id: undefined, ext: `x-${n}` }, upsert: true } }, { deleteOne: { filter: { camp: ids[1], active: false } } }, { updateOne: { filter: { ext: `x-${n + 1}` }, update: { $set: { ext: `x-${n + 2}` } } } }, { updateMany: { filter: { camp: ids[2] }, update: { $set: { active: true } } } }].filter((x) => !(x.replaceOne && delete x.replaceOne.replacement._id && n > 7)), { ordered: n % 2 === 0 })],
    ["block", (p) => p.c("advertisers").updateMany({ _id: some }, { $addToSet: { blocked: cat } })], ["unblock", (p) => p.c("advertisers").updateMany({ blocked: cat }, { $pull: { blocked: cat } })],
    ["user", (p) => p.c("users").findOneAndUpdate({ segs: seg }, { $addToSet: { segs: `s${n}` }, $unset: { optOut: "" } }, { sort: { _id: 1 }, returnDocument: "after" })],
    ["pay", async (p) => { const s = p.db.client.startSession(); try { return await s.withTransaction(async () => { const t = new Platform(p.db, { session: s }); const [x] = await p.c("campaigns").aggregate([{ $match: { adv: n } }, { $group: { _id: "$adv", s: { $sum: "$budget.spent" } } }], { session: s }).toArray(); await p.c("advertisers").updateOne({ _id: n }, { $inc: { balance: D(-(x?.s ?? 0) / 100) } }, { session: s }); await p.c("ledger").insertOne({ _id: i, adv: n, sum: x?.s ?? 0 }, { session: s }); return [x, await t.audit()]; }); } finally { await s.endSession(); } }],
  ];
  const [name, work] = r.pick(todo); await step(name, work, { detail: { n, ids, k, seg } });
}
await step("audit", (p) => p.audit());
console.log("broken rules:", text(await new Platform(kalkidb).audit()));
await each((db) => db.collection("marks").insertOne({ _id: 1 }));
for (const { s, got } of Object.values(streams)) { for (let idle = 0; idle < 5;) { const e = await s.tryNext(); if (e) { idle = 0; delete e._id; delete e.clusterTime; delete e.wallTime; delete e.txnNumber; delete e.lsid; delete e.ns; delete e.collectionUUID; got.push(e); } else idle++; } await s.close(); }
both.compare("number of events", streams.mongodb.got.length, streams.kalkidb.got.length);
streams.mongodb.got.forEach((e, i) => both.compare("event", e, streams.kalkidb.got[i]));
await both.compareStored();
const c = {}; for (const a of await mongodb.collection("auctions").find().toArray()) for (const b of a.bids) c[b.why] = (c[b.why] ?? 0) + 1;
console.log(`auctions: ${EJSON.stringify(c)}, events ${streams.mongodb.got.length}, sales credited ${await mongodb.collection("credits").countDocuments()}`);
const n = both.report(`day ${seed}`); await both.close(); process.exit(n ? 1 : 0);
