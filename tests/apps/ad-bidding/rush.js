// Many bidders at once on a few hot campaigns: node rush.js mongodb|kalkidb [seconds] [clients] [seed]. KILL=<n> kills the server n times meanwhile.
// Money is held in transactions, beacons come twice, counters are bulk upserts sent as retryable writes, and an auditor adds everything up in snapshots all the time.
// Afterwards: no budget or cap overdrawn, each confirmed auction, view and click there once, counters exact, and a copy made from change events equal to the database.
import { execFileSync } from "node:child_process";
import { connect, random, text } from "./lib/both.js";
import { Platform, schema, invent, request, MINUTE, HOUR, minute } from "./platform.js";
const [name = "kalkidb", seconds = 20, clients = 32, seed = 1] = process.argv.slice(2).map((x, i) => i ? Number(x) : x), kills = Number(process.env.KILL ?? 0), users = 40, campaigns = 12;
const client = await connect(name, { maxPoolSize: clients + 10, retryWrites: true, serverSelectionTimeoutMS: 60_000 }), db = client.db("ads_rush"), p = new Platform(db), sleep = (ms) => new Promise((r) => setTimeout(r, ms));
await db.dropDatabase(); await schema(db); const start = Date.UTC(2031, 2, 3, 9), end = Date.now() + seconds * 1000;
const world = invent(random(seed), { campaigns, rules: 400, users, now: start }); for (const c of world.campaigns) { c.status = "active"; c.start = new Date(start - 1e6); c.end = null; c.budget.total *= 20; if (c.budget.daily) c.budget.daily = 400_000; c.cap = c._id % 3 ? { n: 3, ms: HOUR } : null; }
for (const r of world.rules) { r.active = true; r.geo = { in: [], out: [] }; r.segs = { any: [], all: [], none: [] }; delete r.devices; delete r.area; r.hours = r.age = null; r.attrs = {}; }
for (const [c, d] of Object.entries(world)) await db.collection(c).insertMany(d);
await db.createCollection("counters");
const stat = { bids: 0, won: 0, none: 0, conflicts: 0, shown: 0, twice: 0, clicks: 0, counted: 0, lost: 0, audits: 0, errors: {} }, bad = [], confirmed = new Map(), views = new Set(), clicked = new Set(), counted = {}, times = [], unsure = {};
const network = (e) => /Network|PoolCleared|NotWritablePrimary|ServerSelection|Interrupted|closed/.test(`${e.name} ${e.message} ${e.codeName}`) || e.errorLabelSet?.has?.("RetryableWriteError"), note = (e, what) => { const k = `${what}: ${e.code ?? e.name} ${String(e.message).slice(0, 90)}`; stat.errors[k] = (stat.errors[k] ?? 0) + 1; if (!network(e)) bad.push(k); };
async function again(what, work) { for (let i = 0; ; i++) try { return await work(); } catch (e) { if (i > 400 || !network(e)) throw e; stat.errors[`${what}: again after ${e.name}`] = (stat.errors[`${what}: again after ${e.name}`] ?? 0) + 1; await sleep(25); } }
const seqs = Array(clients).fill(0);
/** The auction as one transaction, safe to repeat: the id is taken first. */
async function auction(id, q) {
  const user = await p.c("users").findOne({ _id: q.user }), offers = await p.candidates(q, user, 4), s = client.startSession(); let tries = 0;
  try {
    return await s.withTransaction(async () => {
      if (tries++) stat.conflicts++;
      const t = new Platform(db, { session: s }), old = await t.c("auctions").findOne({ _id: id }, { session: s }); if (old) return old;
      let won = null;
      for (const o of offers) { const price = Math.min(o.bid, Math.ceil(Number(o.second)) + 1), c = await t.c("caps").findOne({ _id: { u: q.user, c: o._id } }, { session: s }); if (o.c.cap && c && c.until > q.at && c.n >= o.c.cap.n) continue; if (!await t.hold(o._id, price, q.at)) continue; if (o.c.cap) await t.cap(q.user, o._id, o.c.cap, q.at); won = { camp: o._id, price }; break; }
      const doc = { _id: id, at: q.at, user: q.user, state: won ? "held" : "none", ...(won && { won, holdUntil: new Date(+q.at + MINUTE) }) }; await t.c("auctions").insertOne(doc, { session: s }); return doc;
    });
  } finally { await s.endSession(); }
}
async function view(id, at) { const s = client.startSession(); try { return await s.withTransaction(() => new Platform(db, { session: s }).shown(id, at)); } finally { await s.endSession(); } }
async function bidder(n) {
  const r = random(seed * 1000 + n), buffer = [];
  while (Date.now() < end) try {
    const id = `${n}-${seqs[n]++}`, q = request(r, users, start + (Date.now() - end + seconds * 1000) * 60); q.floor = 10; const t = performance.now(), a = await again("bid", () => auction(id, q)); times.push(performance.now() - t); stat.bids++; confirmed.set(id, a.won ?? null);
    if (!a.won) { stat.none++; continue; } stat.won++;
    if (r.chance(.8)) {
      const at = new Date(+q.at + 1000), beacons = r.chance(.2) ? 2 : 1, got = await Promise.all(Array.from({ length: beacons }, () => again("view", () => view(id, at)))); if (beacons === 2) stat.twice++; if (got.filter(Boolean).length > 1) bad.push(`${id} was shown twice`); views.add(id); stat.shown++; buffer.push([a.won.camp, "imps", 1], [a.won.camp, "spend", a.won.price]);
      if (r.chance(.3)) { const c = { _id: `c${id}`, auction: id, nonce: 1, user: q.user, camp: a.won.camp, at }; const x = await Promise.allSettled([again("click", () => p.click(c)), again("click", () => p.click({ ...c, _id: `d${id}` }))]); for (const e of x) if (e.reason && e.reason.code !== 11000) note(e.reason, "click"); clicked.add(id); stat.clicks++; buffer.push([a.won.camp, "clicks", 1]); }
    }
    if (buffer.length >= 12) { const b = buffer.splice(0); // each counter once more in one bulkWrite over two collections; the driver repeats it after a lost answer
      const models = b.flatMap(([c, k, v]) => [{ namespace: "ads_rush.counters", name: "updateOne", filter: { _id: `${c}/${k}` }, update: { $inc: { v }, $push: { last: { $each: [n], $slice: -5 } } }, upsert: true }, { namespace: "ads_rush.stats", name: "updateOne", filter: { _id: { camp: c, t: minute(q.at) } }, update: [{ $set: { [k]: { $add: [{ $ifNull: [`$${k}`, 0] }, v] } } }], upsert: true }]);
      try { for (const [c, k, v] of b) counted[`${c}/${k}`] = (counted[`${c}/${k}`] ?? 0) + v; const x = await client.bulkWrite(models, { ordered: false }); stat.counted += b.length; if (x.matchedCount + x.upsertedCount !== models.length) bad.push(`bulk of ${models.length} matched ${x.matchedCount} and added ${x.upsertedCount}`); } catch (e) { if (e.writeErrors?.size) bad.push(`bulk: ${text([...e.writeErrors.values()][0])}`); else note(e, "bulk"); for (const [c, k, v] of b) unsure[`${c}/${k}`] = (unsure[`${c}/${k}`] ?? 0) + v; } }
  } catch (e) { note(e, "bidder"); }
  if (buffer.length) for (const [c, k, v] of buffer) { await db.collection("counters").updateOne({ _id: `${c}/${k}` }, { $inc: { v } }, { upsert: true }); counted[`${c}/${k}`] = (counted[`${c}/${k}`] ?? 0) + v; }
}
async function auditor() { while (Date.now() < end) { const s = client.startSession({ snapshot: true }); try { const x = await p.audit(s); stat.audits++; if (x.length) bad.push(`audit: ${text(x).slice(0, 400)}`); const over = await db.collection("caps").find({ n: { $gt: 3 } }, { session: s }).toArray(); if (over.length) bad.push(`cap: ${text(over)}`); } catch (e) { if (e.code !== 246 && e.code !== 239) note(e, "audit"); } finally { await s.endSession(); } await sleep(30); } }
async function sweeper() { let now = start; while (Date.now() < end) { now = start + (Date.now() - end + seconds * 1000) * 60 - MINUTE; const s = client.startSession(); try { stat.lost += (await s.withTransaction(() => new Platform(db, { session: s }).expire(new Date(now)))).length; } catch (e) { note(e, "sweeper"); } finally { await s.endSession(); } await sleep(100); } }
const copy = new Map(world.campaigns.map((c) => [c._id, c])); let stop = false, events = 0; const versions = new Map();
const stream = db.collection("campaigns").watch([], { fullDocument: "whenAvailable", maxAwaitTimeMS: 100 }); await stream.tryNext();
const follower = (async () => { for (let idle = 0; !stop || idle < 8;) { const e = await stream.tryNext(); if (!e) { idle++; continue; } idle = 0; events++; const v = Number(e.fullDocument.v), b = versions.get(e.documentKey._id) ?? 0; if (v !== b + 1) bad.push(`event: campaign ${e.documentKey._id} went from version ${b} to ${v}`); versions.set(e.documentKey._id, v); copy.set(e.documentKey._id, e.fullDocument); } })().catch((e) => note(e, "stream"));
const killer = (async () => { for (let i = 0; i < kills; i++) { await sleep(seconds * 1000 / (kills + 1)); execFileSync("./servers.sh", ["restart", name], { stdio: "ignore" }); } })();
await Promise.all([...Array.from({ length: clients }, (_, n) => bidder(n)), auditor(), sweeper(), killer]); stop = true; await follower;
for (const x of await p.audit()) bad.push(`audit at the end: ${text(x)}`);
const stored = new Map((await p.c("auctions").find().toArray()).map((a) => [a._id, a])); for (const [id, won] of confirmed) if (text(stored.get(id)?.won ?? null) !== text(won)) bad.push(`auction ${id} is ${text(stored.get(id))}`); for (const id of views) if (stored.get(id)?.state !== "shown" && stored.get(id)?.state !== "lost") bad.push(`view of ${id} is gone`);
const clicks = await p.c("clicks").aggregate([{ $group: { _id: "$auction", n: { $sum: 1 } } }]).toArray(); for (const c of clicks) if (c.n !== 1) bad.push(`auction ${c._id} has ${c.n} clicks`); if (clicks.length !== clicked.size) bad.push(`${clicks.length} clicks, not ${clicked.size}`);
for (const c of await db.collection("counters").find().toArray()) { const want = counted[c._id] ?? 0, open = unsure[c._id] ?? 0; if (Number(c.v) > want || Number(c.v) < want - open) bad.push(`counter ${c._id} is ${c.v}, not ${want}`); }
for (const c of await p.c("campaigns").find().toArray()) if (text(c) !== text(copy.get(c._id))) bad.push(`copy of campaign ${c._id} differs`);
for (const c of ["auctions", "campaigns", "caps", "counters", "stats"]) { const v = await db.command({ validate: c, full: true }); if (!v.valid) bad.push(`validate ${c}: ${text(v.errors)}`); }
times.sort((a, b) => a - b); console.log(`${name}: ${stat.bids} auctions, ${(stat.bids / seconds).toFixed(0)} a second, median ${times[times.length >> 1]?.toFixed(1)} ms, 99% ${times[Math.floor(times.length * .99)]?.toFixed(1)} ms, events ${events}`, JSON.stringify(stat));
console.log(bad.length ? `BROKEN ${bad.length}:\n  ${[...new Set(bad)].slice(0, 12).join("\n  ")}` : "every rule held"); await client.close(); process.exit(bad.length ? 1 : 0);
