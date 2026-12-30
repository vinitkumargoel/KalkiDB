// Runs the whole platform on MongoDB and on KalkiDB and compares every result. usage: node run.js [seed] [payments] [writers]
import fs from "node:fs";
import { DAY, HOUR, MIN, T0, canon, connect, dec, long, payment, rng } from "./util.js";
import { km, rule } from "./rules.js";
import { Platform, digest, rebuild } from "./platform.js";

const [seed = 1, N = 1500, W = 16] = process.argv.slice(2).map(Number), ACC = 120, STEP = 4 * MIN;
const world = { accounts: ACC, t0: T0, step: STEP };
const x = (f, op, v) => ({ f, op, v });
const makeRules = (r) => [
  { _id: "r01-fast", on: true, weight: 25, when: { any: [x("x.h1", "gte", 3), x("x.burst", "gte", 6)] } }, { _id: "r02-teleport", on: true, weight: 40, when: x("x.speed", "gt", 900) },
  { _id: "r03-outlier", on: true, weight: 20, when: { all: [x("x.z", "gt", 2.5), x("x.n", "gte", 5)] } }, { _id: "r04-ring", on: true, weight: 30, when: x("x.ring.accts", "gte", 6) },
  { _id: "r05-zone", on: true, weight: 10, when: { all: [x("x.zone", "gte", 12), { not: x("channel", "in", ["pos", "atm"]) }] } }, { _id: "r06-abroad", on: true, weight: 15, when: { all: [{ not: x("merchant.country", "in", ["GB", "US"]) }, x("cents", "gt", 50000)] } },
  { _id: "r07-tools", on: true, weight: 12, when: { any: [x("flags", "all", ["vpn", "emulator"]), x("meta.ua", "regex", ["curl", "i"])] } }, { _id: "r08-off", on: false, weight: 99, when: x("cents", "gte", 0) },
  ...Array.from({ length: 12 }, (_, i) => ({ _id: `r${20 + i}-made`, on: true, weight: r.int(1, 9), when: rule(r, 5), raw: { filter: { cents: { $gt: 5 }, "a.b": { $in: [1] } } } })) ];

async function scenario(which) {
  const client = await connect(which), P = new Platform(client, `fraud${seed}`), r = rng(seed), out = [], time = {};
  const { db } = P, c = (n) => db.collection(n);
  const note = async (name, f, loose) => { const t = performance.now(); let v; try { v = await f(); } catch (e) { v = { error: e.code ?? e.name, message: e.code === undefined ? e.message : undefined }; } time[name] = performance.now() - t; out.push([name, Array.isArray(v) ? v.map((y) => canon(y, { keys: loose })) : [canon(v, { keys: loose })]]); };
  const agg = (name, coll, p, o) => note(name, () => (coll ? c(coll).aggregate(p, o) : db.aggregate(p, o)).toArray(), true);
  await P.setup(makeRules(r), ACC);

  // watching the cases before anything happens, with what they were before
  const cs = c("cases").watch([], { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable" }), seen = []; cs.on("change", (e) => seen.push(e)); cs.on("error", (e) => seen.push({ error: e.message })); await new Promise((d) => setTimeout(d, 400));

  // 1. every payment scored in turn, analysts working in between
  const decisions = [], work = [], lat = [];
  for (let i = 0; i < N; i++) { const p = payment(r, i, world), t = performance.now(); try { decisions.push({ p: p._id, ...(await P.pay(p)) }); } catch (e) { decisions.push({ p: p._id, error: e.code ?? e.message, m: String(e.message).slice(0, 200) }); } lat.push(performance.now() - t); if (i % 9 === 8) work.push(await P.work(`ann${i % 4}`, p.ts, r)); }
  lat.sort((a, b) => a - b); time.scoreMedian = lat[N >> 1]; time.scoreP99 = lat[Math.floor(N * 0.99)];
  await note("decisions", async () => decisions); await note("work of analysts", async () => work);
  await note("live projections", () => digest(db));

  // 2. history: rebuilt in full, twice, and up to a moment
  await note("rebuilt, events", () => rebuild(db, "re_")); await note("rebuilt projections", () => digest(db, "re_"));
  const a = await digest(db), b = await digest(db, "re_"); await note("rebuilt equals live", async () => canon(a) === canon(b) || { live: a, rebuilt: b });
  const half = long(ACC + N); await rebuild(db, "half_", { upTo: half }); await note("history up to a moment", () => digest(db, "half_"));
  await agg("balances from events by the server", "events", [{ $match: { type: "PaymentMade" } }, { $sort: { _id: 1 } }, { $group: { _id: "$body.acct", spent: { $sum: "$body.amount" }, n: { $sum: 1 }, biggest: { $max: "$body.cents" }, days: { $addToSet: { $dateTrunc: { date: "$body.ts", unit: "day" } } }, five: { $topN: { n: 5, sortBy: { "body.cents": -1, "body._id": 1 }, output: "$body._id" } }, last: { $last: "$body._id" } } }, { $set: { days: { $sortArray: { input: "$days", sortBy: 1 } } } }, { $sort: { _id: 1 } }]);
  await note("folded with $merge equals live", async () => { await c("folded").drop().catch(() => {}); for (const [lo, hi] of [[0, ACC + N], [ACC + N, 1e9]]) await c("events").aggregate([{ $match: { type: "PaymentMade", _id: { $gt: long(lo), $lte: long(hi) } } }, { $group: { _id: "$body.acct", spent: { $sum: "$body.amount" }, payments: { $sum: 1 } } }, { $merge: { into: "folded", whenMatched: [{ $set: { spent: { $add: ["$spent", "$$new.spent"] }, payments: { $add: ["$payments", "$$new.payments"] } } }] } }]).toArray();
    return c("folded").aggregate([{ $lookup: { from: "accounts", localField: "_id", foreignField: "_id", as: "a" } }, { $match: { $expr: { $or: [{ $ne: ["$spent", { $first: "$a.spent" }] }, { $ne: ["$payments", { $first: "$a.payments" }] }] } } }]).toArray(); });
  await agg("streams without gaps", "events", [{ $setWindowFields: { partitionBy: "$stream", sortBy: { v: 1 }, output: { before: { $shift: { output: "$v", by: -1, default: long(0) } } } } }, { $match: { $expr: { $ne: ["$v", { $add: ["$before", 1] }] } } }]);

  // 3. questions of investigators
  await agg("ring graph", "accounts", [{ $match: { alerts: { $gt: 2 } } }, { $sort: { _id: 1 } }, { $limit: 15 }, { $graphLookup: { from: "links", startWith: "$_id", connectFromField: "b", connectToField: "a", as: "net", maxDepth: 3, depthField: "hop" } }, { $project: { near: { $size: { $filter: { input: "$net", cond: { $eq: ["$$this.hop", 0] } } } }, all: { $size: "$net" }, accts: { $sortArray: { input: { $setUnion: [{ $map: { input: { $filter: { input: "$net", cond: { $regexMatch: { input: "$$this.b", regex: "^a" } } } }, in: "$$this.b" } }, []] }, sortBy: 1 } } } }]);
  await agg("graph over a view", "riskyAccounts", [{ $sort: { ratio: -1, _id: 1 } }, { $limit: 20 }, { $graphLookup: { from: "links", startWith: "$_id", connectFromField: "b", connectToField: "a", as: "net", maxDepth: 1, restrictSearchWithMatch: { b: /^d/ } } }, { $project: { ratio: 1, d: { $sortArray: { input: "$net.b", sortBy: 1 } } } }]);
  await agg("velocity windows", "payments", [{ $setWindowFields: { partitionBy: "$acct", sortBy: { ts: 1 }, output: { n: { $count: {}, window: { range: [-6, 0], unit: "hour" } }, s: { $sum: "$cents", window: { range: [-1, 0], unit: "day" } }, prev: { $shift: { output: { ts: "$ts", at: "$loc.coordinates" }, by: -1 } }, rate: { $derivative: { input: "$cents", unit: "hour" }, window: { range: [-12, 0], unit: "hour" } }, area: { $integral: { input: "$cents", unit: "hour" }, window: { documents: [-3, 0] } }, cov: { $covarianceSamp: ["$cents", "$score"], window: { documents: [-5, 0] } }, dev: { $addToSet: "$device", window: { documents: [-4, 0] } } } } }, { $set: { speed: { $cond: ["$prev.ts", { $round: [{ $divide: [km("$loc.coordinates", "$prev.at"), { $max: [0.01, { $dateDiff: { startDate: "$prev.ts", endDate: "$ts", unit: "hour" } }] }] }, 2] }, null] }, dev: { $size: "$dev" } } }, { $sort: { _id: 1 } }, { $project: { n: 1, s: 1, rate: 1, area: 1, cov: 1, dev: 1, speed: 1 } }]);
  await agg("hours without payments", "hours", [{ $match: { "_id.cat": "fuel" } }, { $project: { _id: 0, h: "$_id.h", n: 1, cents: 1 } }, { $densify: { field: "h", range: { step: 1, unit: "hour", bounds: "full" } } }, { $fill: { sortBy: { h: 1 }, output: { n: { value: 0 }, cents: { method: "linear" } } } }, { $sort: { h: 1 } }]);
  await agg("rule quality", "payments", [{ $unwind: "$rules" }, { $group: { _id: "$rules", n: { $sum: 1 }, blocked: { $sum: { $cond: [{ $eq: ["$action", "block"] }, 1, 0] } }, cents: { $sum: "$cents" }, m: { $median: { input: "$cents", method: "approximate" } }, accts: { $addToSet: "$acct" } } }, { $set: { accts: { $size: "$accts" } } }, { $lookup: { from: "rules", localField: "_id", foreignField: "_id", as: "rule", pipeline: [{ $project: { weight: 1, raw: 1, _id: 0 } }] } }, { $sort: { _id: 1 } }]);
  await agg("rules that go together", "payments", [{ $match: { "rules.1": { $exists: true } } }, { $project: { pair: { $reduce: { input: "$rules", initialValue: [], in: { $concatArrays: ["$$value", { $map: { input: { $filter: { input: "$rules", as: "o", cond: { $gt: ["$$o", "$$this"] } } }, as: "o", in: { $concat: ["$$this", "+", "$$o"] } } }] } } } } }, { $unwind: "$pair" }, { $sortByCount: "$pair" }, { $sort: { count: -1, _id: 1 } }]);
  await agg("score metrics", "metrics", [{ $group: { _id: { k: "$k", h: { $dateTrunc: { date: "$ts", unit: "hour", binSize: 6 } } }, n: { $sum: 1 }, avg: { $avg: "$score" }, max: { $max: "$score" } } }, { $sort: { "_id.h": 1, "_id.k.cat": 1, "_id.k.action": 1 } }]);
  await agg("metrics of one kind", "metrics", [{ $match: { "k.action": "block", ts: { $gte: new Date(T0 + DAY) } } }, { $sort: { ts: 1 } }, { $project: { _id: 0 } }, { $limit: 50 }]);
  await agg("cases joined to payments", "cases", [{ $sort: { _id: 1 } }, { $unwind: "$alerts" }, { $lookup: { from: "payments", localField: "alerts.p", foreignField: "_id", as: "pay" } }, { $group: { _id: "$_id", t: { $sum: { $first: "$pay.amount" } }, total: { $first: "$total" }, n: { $sum: 1 } } }, { $set: { same: { $eq: ["$t", "$total"] } } }, { $sort: { _id: 1 } }]);
  await note("cases", () => c("cases").find().sort({ _id: 1 }).toArray(), true) /* MongoDB puts the fields of an upsert in random order */;
  for (const q of ["card stolen", "ring -travelling", '"shared by several" customers', "chargeback refunds"]) await note(`text: ${q}`, () => c("cases").find({ $text: { $search: q } }, { collation: { locale: "simple" } }).project({ s: { $meta: "textScore" }, title: 1 }).sort({ s: { $meta: "textScore" }, _id: 1 }).toArray());
  await note("collation of cases", () => c("cases").find({ title: { $regex: "case" }, state: "REVIEW" }).sort({ title: 1 }).project({ title: 1 }).toArray());
  await agg("screens in one", null, [{ $documents: [{ q: 1 }] }, { $lookup: { from: "payments", pipeline: [{ $match: { action: "block" } }, { $count: "n" }], as: "b" } }, { $unionWith: { coll: "cases", pipeline: [{ $group: { _id: "$state", n: { $sum: 1 } } }, { $sort: { _id: 1 } }] } }]);

  // 4. changes that must be refused, and what is left afterwards
  await note("second open case", () => c("cases").insertMany([{ _id: "z1", acct: "z", open: true, state: "open" }, { _id: "z2", acct: "Z", open: true, state: "open" }, { _id: "z3", acct: "z", state: "closed" }], { ordered: false }).then(() => "ok"));
  await note("bad event", () => c("events").insertOne({ _id: long(-1), stream: "s", v: long(0), type: "Nope", at: new Date(T0), body: {} }));
  await note("version taken", () => P.append("acct:a1", 0, [{ type: "PaymentMade", at: new Date(T0), body: payment(rng(9), 999999, world) }])); await note("nothing left of it", () => Promise.all([c("payments").countDocuments({ _id: "p0999999" }), c("counters").findOne({ _id: "events" })]));
  await note("many writes in one command", async () => { const ns = (n) => `${db.databaseName}.${n}`; const o = await client.bulkWrite([{ name: "updateMany", namespace: ns("payments"), filter: { action: "block", cents: { $gt: 20000 } }, update: { $set: { frozen: true } } }, { name: "updateOne", namespace: ns("cases"), filter: { open: true }, update: { $set: { state: "bad" } } }, { name: "insertOne", namespace: ns("zones"), document: { _id: "London" } }, { name: "deleteMany", namespace: ns("zones"), filter: { risk: { $gt: 20 } } }], { ordered: false, verboseResults: true }).catch((e) => ({ codes: [...e.writeErrors].map(([i, w]) => [i, w.code]), part: e.partialResult && { m: e.partialResult.modifiedCount, d: e.partialResult.deletedCount } })); return o; });

  // 5. the watcher saw every step of every case
  await new Promise((d) => setTimeout(d, 1500)); await cs.close();
  await note("case events", async () => seen.map((e) => ({ op: e.operationType, k: e.documentKey, up: e.updateDescription, full: e.fullDocument, was: e.fullDocumentBeforeChange, tx: !!e.txnNumber, error: e.error })), true);

  // 6. many writers at once: same payments, any order. Totals must hold on both, whatever the order was.
  const P2 = new Platform(client, `fraud${seed}c`), r2 = rng(seed + 1); await P2.setup(makeRules(rng(seed)), ACC); const c2 = (n) => P2.db.collection(n);
  const list = Array.from({ length: N }, (_, i) => payment(r2, i, world)), sum = list.reduce((s, p) => s + p.cents, 0); let at = 0, done = false, failed = {}, reads = 0, torn = [];
  const t = performance.now(), ls = [], got = []; const w2 = c2("events").watch([{ $match: { operationType: "insert" } }]); w2.on("change", (e) => got.push(Number(e.documentKey._id))); w2.on("error", (e) => got.push(e.message)); await new Promise((d) => setTimeout(d, 300)); const e0 = ACC;
  const writer = async () => { while (at < N) { const p = list[at++], s = performance.now(); try { await P2.pay(p); } catch (e) { const k = `${e.code ?? e.name}: ${String(e.message).slice(0, 160)}`; failed[k] = (failed[k] ?? 0) + 1; } ls.push(performance.now() - s); } };
  const auditor = async () => { while (!done) { const s = client.startSession({ snapshot: true }); try { const [q] = await c2("accounts").aggregate([{ $group: { _id: null, s: { $sum: "$spent" }, n: { $sum: "$payments" } } }], { session: s }).toArray(), [u] = await c2("payments").aggregate([{ $group: { _id: null, s: { $sum: "$amount" }, n: { $sum: 1 }, scored: { $sum: { $cond: [{ $ifNull: ["$action", false] }, 1, 0] } } } }], { session: s }).toArray(), ev = await c2("events").countDocuments({ type: "PaymentMade" }, { session: s }), ctr = await c2("counters").findOne({ _id: "events" }, { session: s }), all = await c2("events").countDocuments({}, { session: s }), al = await c2("accounts").aggregate([{ $group: { _id: null, a: { $sum: "$alerts" } } }], { session: s }).toArray(), al2 = await c2("payments").countDocuments({ action: { $in: ["review", "block"] } }, { session: s });
      reads++; if (u && (Number(q.s) !== Number(u.s) || q.n !== u.n || ev !== u.n || u.scored !== u.n || Number(ctr.n) !== all || al[0].a !== al2)) torn.push({ q, u, ev, ctr, all, al, al2 }); } catch (e) { const k = `audit ${e.code}: ${String(e.message).slice(0, 120)}`; failed[k] = (failed[k] ?? 0) + 1; } finally { await s.endSession(); } } };
  const au = [auditor(), auditor()]; await Promise.all(Array.from({ length: W }, writer)); done = true; await Promise.all(au);
  time.concurrent = performance.now() - t; ls.sort((a, b) => a - b); time.loadMedian = ls[ls.length >> 1]; time.loadP99 = ls[Math.floor(ls.length * 0.99)]; time.audits = reads; time.retries = P2.retries; time.clashes = P2.clashes ?? 0;
  await note("load: failures", async () => failed); await note("load: torn audits", async () => torn.slice(0, 3));
  await note("load: sums", async () => { const [q] = await c2("accounts").aggregate([{ $group: { _id: null, s: { $sum: "$spent" }, n: { $sum: "$payments" } } }]).toArray(); return { right: Math.round(Number(q.s) * 100) === sum, n: q.n, events: await c2("events").countDocuments(), one: (await c2("cases").aggregate([{ $match: { open: true } }, { $group: { _id: "$acct", n: { $sum: 1 } } }, { $match: { n: { $gt: 1 } } }]).toArray()).length }; });
  await note("load: event numbers", () => c2("events").aggregate([{ $setWindowFields: { sortBy: { _id: 1 }, output: { b: { $shift: { output: "$_id", by: -1, default: long(0) } } } } }, { $match: { $expr: { $ne: ["$_id", { $add: ["$b", 1] }] } } }]).toArray());
  await rebuild(P2.db, "re_"); await note("load: rebuilt equals live", async () => { const o = { keys: true }, l = await digest(P2.db, "", o), q = await digest(P2.db, "re_", o); return canon(l) === canon(q) || { live: l, rebuilt: q }; });
  await new Promise((d) => setTimeout(d, 1000)); await w2.close(); await note("load: watcher saw each event once, in order", async () => { const want = await c2("events").countDocuments() - e0; let ordered = true; for (let i = 1; i < got.length; i++) if (!(got[i] > got[i - 1])) ordered = false; return { all: got.length === want, ordered, got: got.length === want ? 0 : got.length, want }; });
  await client.close(); return { out, time };
}

const res = {}; for (const w of ["mongodb", "kalkidb"]) { console.log(`running on ${w}`); res[w] = await scenario(w); }
fs.mkdirSync("out", { recursive: true }); fs.writeFileSync(`out/run-${seed}.json`, JSON.stringify(res, null, 1));
let bad = 0; const [A, B] = [res.mongodb, res.kalkidb];
A.out.forEach(([name, a], i) => { const b = B.out[i][1]; const k = Array.from({ length: Math.max(a.length, b.length) }, (_, j) => j).filter((j) => a[j] !== b[j]); if (k.length) { bad++; const j = k[0]; let q = 0; const l = a[j] ?? "", m = b[j] ?? ""; while (q < l.length && l[q] === m[q]) q++; console.log(`DIFFERENT ${name}: ${k.length} of ${a.length}/${b.length} rows, first #${j}\n   mongodb: …${l.slice(Math.max(0, q - 100), q + 250)}\n   kalkidb: …${m.slice(Math.max(0, q - 100), q + 250)}`); } else if (/error/.test(a[0] ?? "") || name.startsWith("load") || /equals|without/.test(name)) console.log(`same      ${name}: ${(a[0] ?? "[]").slice(0, 300)}`); });
console.log(`${A.out.length} checks, ${bad} different`);
for (const k of Object.keys(A.time)) if (/score|load[MP]|concurrent|audits|retries|clashes|graph|windows|rebuilt, events/.test(k)) console.log(`${k.padEnd(28)} ${A.time[k].toFixed(1).padStart(10)} ${B.time[k].toFixed(1).padStart(10)}`);
