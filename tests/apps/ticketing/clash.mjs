// Clashing customers, step by step: several sessions send the same random commands in the same order to KalkiDB and MongoDB, with
// transactions left open across each other. Every answer, error code and label is compared, and all that is stored after each round.
//   node clash.mjs [--rounds 300] [--seed 1] [--steps 40] [--only <round>] [--kalkidb uri --mongodb uri]
import { parseArgs } from "node:util";
import { MongoClient, BSON, Long, Decimal128 } from "mongodb";
import { Cluster } from "./lib/servers.mjs";
import { Rng } from "./lib/rng.mjs";
const { values: v } = parseArgs({ options: { rounds: { type: "string", default: "300" }, seed: { type: "string", default: "1" }, steps: { type: "string", default: "40" }, only: { type: "string" }, show: { type: "string", default: "12" } } });
const SESSIONS = 4, SEATS = 6, T0 = Date.UTC(2027, 0, 1);

// ---- one random step, as a plain command
const money = r => Decimal128.fromString((r.int(9000) / 100).toFixed(2));
const places = r => [r.int(9), r.int(9)].slice(r.int(2));
const seat = r => `S${r.int(SEATS)}`, user = r => `u${r.int(4)}`, status = r => r.pick(["available", "held", "sold"]);
function filter(r) { return r.pick([() => ({ _id: seat(r) }), () => ({ status: status(r) }), () => ({ _id: { $in: [seat(r), seat(r)] }, status: status(r) }), () => ({ row: r.int(3), status: { $ne: status(r) } }), () => ({ holder: user(r) }), () => ({ _id: `H${r.int(8)}` }), () => ({ places: r.int(9) }), () => ({ "log.u": user(r) }), () => ({ until: { $lt: new Date(T0 + r.int(10) * 1000) } }), () => ({ $or: [{ holder: null }, { v: { $gt: r.int(6) } }] }), () => ({ $expr: { $lt: ["$v", r.int(5)] } }), () => ({ log: { $elemMatch: { u: user(r), n: { $gte: r.int(3) } } } }), () => ({ holder: { $exists: r.chance(.5) } })])(); }
function change(r) { return r.pick([() => ({ $set: { status: status(r), holder: user(r) }, $inc: { v: 1 } }), () => ({ $set: { status: "available" }, $unset: { holder: "", until: "" } }), () => ({ $push: { log: { $each: [{ u: user(r), n: r.int(5) }], $slice: -3 } } }), () => ({ $inc: { v: r.int(3) - 1 } }), () => ({ $set: { until: new Date(T0 + r.int(10) * 1000) } }), () => ({ $max: { v: r.int(6) }, $setOnInsert: { row: 9 } }), () => ({ $pull: { log: { u: user(r) } } }), () => [{ $set: { v: { $add: [{ $ifNull: ["$v", 0] }, 1] }, was: "$status" } }], () => ({ $set: { "log.$[x].n": 7 } }), () => ({ $rename: { holder: "was" } }), () => ({ $addToSet: { log: { u: user(r), n: 1 } } }), () => ({ $inc: { status: 1 } }), () => ({ $set: { code: r.int(5) } }), () => ({ $set: { status: "active", places: places(r) } }), () => ({ $addToSet: { places: r.int(9) } }), () => ({ $pull: { places: r.int(9) }, $set: { status: r.pick(["active", "expired"]) } })])(); }
function step(r) {
  const c = r.pick(["seats", "seats", "seats", "holds"]), u = () => { const x = change(r); return { u: x, ...(JSON.stringify(x).includes("$[x]") && { arrayFilters: [{ "x.u": user(r) }] }) }; };
  return r.pick([
    () => ({ find: c, filter: filter(r), sort: { _id: 1 } }), () => ({ find: "seats", filter: { status: status(r) }, sort: { status: 1, row: 1, _id: 1 }, limit: 1 + r.int(4) }), () => ({ find: "seats", filter: {}, sort: { v: -1, _id: 1 }, projection: { v: 1, status: 1 } }),
    () => ({ update: c, updates: [{ q: filter(r), ...u(), multi: r.chance(.4) && true, upsert: r.chance(.15) }] }), () => ({ update: c, updates: [{ q: { _id: seat(r) }, ...u() }, { q: { _id: seat(r) }, ...u() }], ordered: r.chance(.5) }), () => ({ update: c, updates: [{ q: { _id: seat(r), status: status(r) }, ...u() }] }),
    () => { const { u: update, ...more } = u(); return { findAndModify: c, query: filter(r), update, ...more, sort: r.pick([{ _id: 1 }, { v: -1, _id: 1 }, { row: 1, _id: -1 }]), new: r.chance(.5), upsert: r.chance(.1) }; }, () => ({ findAndModify: c, query: filter(r), sort: { _id: 1 }, remove: true }),
    () => ({ insert: "holds", documents: [{ _id: `H${r.int(8)}`, holder: user(r), status: r.pick(["active", "active", "expired"]), ...(r.chance(.6) && { places: places(r) }), total: money(r), v: r.int(5) }] }), () => ({ insert: "holds", documents: [0, 1, 2].map(() => ({ _id: `H${r.int(8)}`, holder: user(r), status: "active", v: Long.fromNumber(r.int(5)) })), ordered: r.chance(.5) }), () => ({ insert: "seats", documents: [{ _id: seat(r), status: status(r), row: r.int(3), v: 0, code: r.int(5) }] }),
    () => ({ delete: c, deletes: [{ q: filter(r), limit: r.int(2) }] }), () => ({ aggregate: "seats", pipeline: [{ $group: { _id: "$status", n: { $sum: 1 }, v: { $sum: "$v" } } }, { $sort: { _id: 1 } }], cursor: {} }),
    () => ({ aggregate: "holds", pipeline: [{ $match: { status: "active" } }, { $lookup: { from: "seats", localField: "holder", foreignField: "holder", pipeline: [{ $sort: { _id: 1 } }, { $project: { v: 1 } }], as: "s" } }, { $sort: { _id: 1 } }], cursor: {} }), () => ({ count: c, query: filter(r) }), () => ({ distinct: c, key: r.pick(["status", "log.u", "holder"]), query: filter(r) }),
    () => ({ aggregate: "seats", pipeline: [{ $setWindowFields: { partitionBy: "$row", sortBy: { _id: 1 }, output: { run: { $sum: "$v", window: { documents: ["unbounded", "current"] } } } } }, { $sort: { _id: 1 } }, { $project: { run: 1 } }], cursor: {} }),
    () => ({ insert: "fresh", documents: [{ _id: r.int(3), by: user(r) }] }), () => ({ bulkWrite: 1, $admin: true, ops: [{ update: 0, filter: { _id: seat(r) }, updateMods: { $inc: { v: 1 } } }, { insert: 1, document: { _id: `H${r.int(8)}`, holder: user(r), status: "active" } }, { delete: 1, filter: { _id: `H${r.int(8)}` } }], nsInfo: [{ ns: "clash.seats" }, { ns: "clash.holds" }], ordered: r.chance(.5) }),
  ])();
}
export function plan(seed, round, steps) {
  const r = new Rng(`${seed}/${round}`), list = [], open = Array(SESSIONS).fill(false), txn = Array(SESSIONS).fill(0), last = Array(SESSIONS).fill(null);
  for (let i = 0; i < steps; i++) {
    const s = r.int(SESSIONS + 1);
    if (s === SESSIONS) { list.push({ s: "-", cmd: { ...step(r), maxTimeMS: 150 } }); continue; }     // outside any transaction
    if (open[s] && r.chance(.25)) { const how = r.chance(.75) ? "commitTransaction" : "abortTransaction"; list.push({ s, n: txn[s], cmd: { [how]: 1, $admin: true, autocommit: false } }); open[s] = false; last[s] = how; continue; }
    if (!open[s] && last[s] && r.chance(.15)) { list.push({ s, n: txn[s], cmd: { [r.chance(.8) ? last[s] : r.pick(["commitTransaction", "abortTransaction"])]: 1, $admin: true, autocommit: false } }); continue; }    // sent again, as after a lost answer
    if (!open[s] && r.chance(.3)) {       // a retryable write, sometimes sent twice
      const n = ++txn[s], c = step(r); last[s] = null; const kind = Object.keys(c)[0]; if (!["update", "insert", "findAndModify", "delete", "bulkWrite"].includes(kind) || c.updates?.some(u => u.multi) || c.deletes?.some(d => !d.limit)) { txn[s]--; continue; }
      const cmd = { ...c, maxTimeMS: 150 }; for (let k = 0; k <= r.int(3) - 1 || k === 0; k++) list.push({ s, n, cmd }); continue;
    }
    if (!open[s]) { open[s] = true; list.push({ s, n: ++txn[s], cmd: { ...step(r), startTransaction: true, autocommit: false, ...(r.chance(.7) && { readConcern: { level: "snapshot" } }) } }); }
    else list.push({ s, n: txn[s], cmd: { ...step(r), autocommit: false } });
  }
  return list;
}

const HIDE = new Set(["$clusterTime", "operationTime", "opTime", "electionId", "cursorsClosed", "recoveryToken", "atClusterTime", "topologyVersion"]);
const clean = x => Array.isArray(x) ? x.map(clean) : x && typeof x === "object" && !x._bsontype && !(x instanceof Date) ? Object.fromEntries(Object.entries(x).filter(([k]) => !HIDE.has(k)).map(([k, y]) => [k, clean(y)])) : x;
// A write that runs out of time also gets a writeConcernError from MongoDB, and both name the step that failed in their own way.
const plain = a => a.code === undefined || Number(a.code) !== 50 ? a : { ok: a.ok, code: a.code, codeName: a.codeName };
const text = x => BSON.EJSON.stringify(clean(x), { relaxed: false }).replace(/"\$oid":"[0-9a-f]+"/g, '"$oid":"…"').replace(/ObjectId\('[0-9a-f]+'\)/g, "ObjectId(…)")
  .replace(/[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}/g, "uuid").replace(/Caused by :: [^"]*:: Please retry/, "Caused by :: … :: Please retry");   // MongoDB names its storage engine's files there
async function setup(client) {
  const db = client.db("clash"); await db.dropDatabase();
  await db.createCollection("seats", { validator: { $expr: { $gte: [{ $ifNull: ["$v", 0] }, 0] } } }); await db.createCollection("holds"); await db.createCollection("fresh");
  await db.collection("seats").createIndexes([{ key: { status: 1, row: 1, _id: 1 } }, { key: { "log.u": 1 } }, { key: { code: 1 }, unique: true, sparse: true }]);
  await db.collection("holds").createIndexes([{ key: { holder: 1 }, unique: true, partialFilterExpression: { status: "active" } }]);
  await db.collection("holds").createIndexes([{ key: { places: 1 }, unique: true, partialFilterExpression: { status: "active" } }]);
  await db.collection("seats").insertMany(Array.from({ length: SEATS }, (_, i) => ({ _id: `S${i}`, status: ["available", "available", "held"][i % 3], row: i % 3, v: i % 4, log: [{ u: `u${i % 4}`, n: i }] })), { writeConcern: { w: "majority" } });
}
async function run(client, list) {
  await setup(client); const lsid = Array.from({ length: SESSIONS }, () => ({ id: new BSON.UUID() })), out = [];
  for (const { s, n, cmd } of list) {
    const { $admin, ...c } = cmd, full = s === "-" ? c : { ...c, lsid: lsid[s], txnNumber: Long.fromNumber(n) }; let a;
    try { a = await raw(client, $admin ? "admin" : "clash", full); } catch (e) { a = { threw: e.message }; }
    out.push(text(a.errmsg !== undefined ? plain({ ok: a.ok, code: a.code, codeName: a.codeName, errmsg: a.errmsg, errorLabels: a.errorLabels?.slice().sort(), wce: a.writeConcernError, more: Object.keys(a).filter(k => !HIDE.has(k)).sort() }) : a));
  }
  for (const [s, id] of lsid.entries()) await raw(client, "admin", { killSessions: [id] });
  for (const c of ["seats", "holds", "fresh"]) out.push(text(await client.db("clash").collection(c).find().sort({ _id: 1 }).toArray()));
  for (const c of ["seats", "holds"]) { const r = await client.db("clash").command({ validate: c }); out.push(text({ valid: r.valid, n: r.nrecords, keys: Object.entries(r.keysPerIndex).sort() })); }
  return out;
}
// The driver would add sessions and retries of its own, so the commands go out as they are.
import net from "node:net";
const wires = new Map();
function raw(client, db, cmd) {
  const port = client.port; let w = wires.get(port);
  if (!w) { w = { s: net.connect(port, "127.0.0.1"), b: Buffer.alloc(0), q: [], id: 0 }; w.s.setNoDelay(true); wires.set(port, w);
    w.s.on("data", d => { w.b = Buffer.concat([w.b, d]); while (w.b.length >= 4 && w.b.length >= w.b.readInt32LE(0)) { const l = w.b.readInt32LE(0), m = w.b.subarray(0, l); w.b = w.b.subarray(l); w.q.shift()[0](BSON.deserialize(m.subarray(21), { promoteValues: false })); } });
    const end = e => { wires.delete(port); for (const [, no] of w.q) no(new Error(`connection lost ${e ?? ""}`)); }; w.s.on("error", end); w.s.on("close", () => end()); }
  const body = BSON.serialize({ ...cmd, $db: db }), h = Buffer.alloc(21); h.writeInt32LE(21 + body.length, 0); h.writeInt32LE(++w.id, 4); h.writeInt32LE(2013, 12);
  return new Promise((yes, no) => { w.q.push([yes, no]); w.s.write(Buffer.concat([h, body])); });
}

const both = await Promise.all(["kalkidb", "mongodb"].map(async k => { const c = await new Cluster(k).start(["--setParameter", "maxTransactionLockRequestTimeoutMillis=5"]); const client = await MongoClient.connect(c.uri); client.port = c.members[0].port; return { c, client }; }));
const kinds = new Map(); let steps = 0, differ = 0;
for (let round = v.only ? +v.only : 0; round < (v.only ? +v.only + 1 : +v.rounds); round++) {
  const list = plan(v.seed, round, +v.steps), [a, b] = await Promise.all(both.map(x => run(x.client, list))); steps += list.length;
  const all = a.flatMap((x, i) => x !== b[i] ? [i] : []); if (!all.length) { if (v.only) console.log("the same"); continue; }
  differ++; for (const at of all) { const what = list[at], e = x => { try { const o = JSON.parse(x); return o.code ? `${JSON.stringify(o.code)} ${JSON.stringify(o.errorLabels ?? "")}` : "answer"; } catch { return "?"; } };
  const key = what ? `${Object.keys(what.cmd)[0]}${what.s === "-" ? "" : what.cmd.autocommit === false ? " in txn" : " retryable"}: ${e(a[at])} / ${e(b[at])}` : `stored ${at - list.length}`;
  const k = kinds.get(key) ?? kinds.set(key, []).get(key); k.push({ round, at, cmd: what, kalkidb: a[at], mongodb: b[at] }); }
  const at = all.at(-1);
  if (v.only) for (const [i, x] of list.entries()) if (i <= at) console.log(i, x.s, x.n ?? "", BSON.EJSON.stringify(x.cmd), a[i] === b[i] ? `\n     = ${a[i].slice(0, 500)}` : `\n     K ${a[i]}\n     M ${b[i]}`);
}
console.log(`${steps} commands in ${v.only ? 1 : v.rounds} rounds; ${differ} rounds with a difference, ${kinds.size} kinds`);
if (!v.only) for (const [k, l] of [...kinds].sort((a, b) => b[1].length - a[1].length).slice(0, +v.show)) { const x = l[0]; console.log(`\n${l.length}x ${k}   (round ${l.slice(0, 5).map(y => y.round)}, step ${x.at})\n  ${BSON.EJSON.stringify(x.cmd)?.slice(0, 600)}\n  KalkiDB ${x.kalkidb.slice(0, 700)}\n  MongoDB ${x.mongodb.slice(0, 700)}`); }
for (const x of both) { await x.client.close(); await x.c.finish(); } process.exit(differ ? 1 : 0);
