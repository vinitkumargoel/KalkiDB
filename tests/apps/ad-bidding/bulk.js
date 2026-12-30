// Random bulk writes that half fail: node bulk.js [seed] [seconds]. Mixed inserts, updates, upserts, replacements and deletes with mistakes in some, as update, insert, delete and
// bulkWrite commands, ordered or not, in transactions, and sent twice. Compares each reply, the events and what is stored.
import { UUID } from "mongodb";
import { Both, random, Long, URIS } from "./lib/both.js";
import { Wire } from "./lib/wire.js";
import { D as dec } from "./platform.js";
const seed = Number(process.argv[2] ?? 1), seconds = Number(process.argv[3] ?? 30), r = random(seed), both = await Both.open(`ads_bulk_${seed}`), { mongodb, kalkidb } = both.dbs, each = (w) => Promise.all([w(mongodb, "mongodb"), w(kalkidb, "kalkidb")]);
const db = mongodb.databaseName, KEYS = 14;
const KNOWN = !process.env.ALL; // leaves out what repro.js shows already
async function setup() {
  await each(async (d) => {
    await d.dropDatabase();
    await d.createCollection("camp", { changeStreamPreAndPostImages: { enabled: true }, validator: { $or: [{ spent: { $exists: false } }, { $expr: { $lte: ["$spent", "$total"] } }] } });
    await d.collection("camp").createIndexes([{ key: { ext: 1 }, name: "ext", unique: true, sparse: true }, { key: { adv: 1, slot: 1 }, name: "slot", unique: true, partialFilterExpression: { slot: { $gte: 0 } } }, { key: { tags: 1 }, name: "tags" }, { key: { "geo.c": 1, bid: -1 }, name: "geo" }, { key: { name: 1 }, name: "name", collation: { locale: "en", strength: 2 } }]);
    await d.createCollection("cap", { validator: { $jsonSchema: { properties: { n: { bsonType: "number", maximum: 6 }, u: { bsonType: "string" } } } }, validationLevel: "moderate" });
    await d.collection("cap").createIndexes([{ key: { "seen.k": 1 }, name: "seen", unique: true }, { key: { n: 1, u: 1 }, name: "nu" }]);
    await d.createCollection("free", { collation: { locale: "de", strength: 1 } }); await d.collection("free").createIndex({ name: 1 }, { unique: true, name: "name" });
    await d.createCollection("tiny", { capped: true, size: 1 << 20, max: KNOWN ? 500 : 5 }); await d.collection("tiny").insertMany([{ _id: 1, n: 1 }, { _id: 2, n: 2 }]);
    await d.createCollection("vw", { viewOn: "camp", pipeline: [] });
  });
}
const NAMES = ["Alpha", "alpha", "ÄLPHA", "beta", "Bêta", "gamma"], num = () => r.pick([0, 1, 2, 3, 5, 10, -1, 1.5, 100, dec("2.50"), Long.fromNumber(7), Long.MAX_VALUE, NaN, null, "x"]), small = () => r.int(0, 9), id = () => r.int(0, KEYS);
const doc = (c, _id) => c === "cap" ? { _id, u: r.pick(["a", "b", "c", 5]), n: r.int(0, 8), seen: Array.from({ length: r.int(1, 3) }, () => ({ k: r.int(0, 60), n: small() })) } : c === "free" ? { _id, name: r.pick(NAMES) + r.pick(["", "", "1", "2"]), n: small() } : c === "tiny" ? { _id, n: small() }
  : { _id, adv: r.int(0, 3), ...(r.chance(.6) && { slot: r.int(-2, 4) }), ...(r.chance(.6) && { ext: r.int(0, 12) }), total: r.int(3, 40), ...(r.chance(.8) && { spent: r.int(0, 30) }), name: r.pick(NAMES), bid: num(), tags: r.some(["t1", "t2", "t3", "t4"], r.int(0, 3)), geo: r.some([{ c: "US", w: 1 }, { c: "DE", w: 2 }, { c: "FR", w: 3 }], r.int(0, 3)), h: { a: { b: small() } } };
const cond = (c) => r.pick([() => ({ _id: id() }), () => ({ _id: id() }), () => ({ _id: { $in: [id(), id(), id()] } }), () => ({ ext: r.int(0, 12) }), () => ({ adv: r.int(0, 3), slot: r.int(-2, 4) }), () => ({ tags: r.pick(["t1", "t2"]) }), () => ({ "geo.c": r.pick(["US", "DE"]), bid: { $gt: 1 } }), () => ({ geo: { $elemMatch: { c: "DE", w: { $gt: r.int(0, 3) } } } }), () => ({ name: r.pick(NAMES) }), () => ({ $expr: { $lt: ["$spent", "$total"] } }),
  () => ({ _id: id(), spent: { $lt: r.int(0, 40) } }), () => ({ $expr: { $eq: ["$_id", "$$k"] } }), () => ({ "seen.k": r.int(0, 60) }), () => ({ n: { $lt: 4 } }), () => ({}), () => ({ $or: [{ _id: id() }, { ext: r.int(0, 12) }] }), () => ({ _id: id(), $bad: 1 })].slice(0, r.chance(KNOWN ? 0 : .02) ? 17 : 16))();
const op = () => r.pick([() => ({ $inc: { spent: num() } }), () => ({ $inc: { spent: r.int(-3, 9), "h.a.b": 1 } }), () => ({ $set: { slot: r.int(-2, 4) } }), () => ({ $set: { ext: r.int(0, 12) }, $unset: { slot: 1 } }), () => ({ $mul: { bid: num() }, $min: { total: r.int(0, 50) } }), () => ({ $max: { n: r.int(3, 9) } }), () => ({ $push: { tags: { $each: r.some(["t1", "t5", "t3"], 2), $slice: r.int(-3, 3), $sort: r.pick([1, -1]) } } }),
  () => ({ $addToSet: { tags: r.pick(["t1", "t9"]) } }), () => ({ $pull: { geo: { w: { $gte: r.int(1, 3) } } } }), () => ({ $set: { "geo.$.w": r.int(0, 5) } }), () => ({ $inc: { "geo.$[].w": 1 } }), () => ({ $set: { "geo.$[g].x": small() } }), () => ({ $push: { seen: { k: r.int(0, 60), n: 0 } } }), () => ({ $inc: { "seen.$[g].n": 1 } }), () => ({ $rename: { "h.a": r.pick(["h.z", "g", "tags"]) } }), () => ({ $set: { _id: id() } }),
  () => ({ $setOnInsert: { ext: r.int(0, 12), total: 5 }, $inc: { n: 1 } }), () => ({ $set: { "h.a.b.c": 1 } }), () => ({ $set: { name: r.pick(NAMES) + r.pick(["", "1"]) } }), () => ({ $bit: { n: { xor: r.int(0, 7) } } }), () => ({ $pop: { tags: r.pick([1, -1]) } }), () => ({ $set: { n: 1 }, $inc: { n: 1 } }), () => ({ $set: {} }),
  () => [{ $set: { spent: { $add: [{ $ifNull: ["$spent", 0] }, "$$k"] } } }, { $unset: "h.a" }], () => [{ $set: { slot: { $mod: [{ $ifNull: ["$slot", 0] }, 3] }, bid: { $divide: [6, "$$k"] } } }], () => [{ $replaceWith: { $mergeObjects: ["$$ROOT", { r: { $size: { $ifNull: ["$tags", []] } }, ext: "$$k" }] } }], () => [{ $set: { "geo.w": { $ifNull: ["$adv", 0] } } }, { $project: { "geo.c": 0 } }]])();
function update(c) {
  let q = cond(c); const rep = r.chance(.12), u = rep ? (({ _id, ...d }) => r.chance(.15) ? { _id: id(), ...d } : d)(doc(c, 0)) : op(), s = JSON.stringify(u), multi = !rep && r.chance(.35) || rep && r.chance(.03);
  const out = { q, u, multi, upsert: r.chance(.3) };
  if (KNOWN && out.upsert && q.$expr) out.q = q = { _id: id() };
  if (out.upsert && !(typeof q._id === "number")) { if (Array.isArray(u) || rep) out.upsert = false; else if (!u.$setOnInsert && !u.$set?._id) u.$setOnInsert = { _id: id() }; else if (!q._id) out.upsert = false; }
  if (s.includes("$[g]") !== r.chance(.03)) out.arrayFilters = [{ [r.pick(["g.w", "g.k", "g.n"])]: { $gte: r.int(0, 30) } }];
  if (Array.isArray(u) && r.chance(.3)) out.c = { k: r.int(0, 4) }; if (r.chance(.08)) out.collation = { locale: "en", strength: r.int(1, 3) }; if (r.chance(.08)) out.hint = r.pick([{ _id: 1 }, "tags", "ext", { $natural: 1 }, { zz: 1 }]); if (!multi && !rep && r.chance(.15)) out.sort = r.pick([{ _id: -1 }, { total: 1, _id: 1 }, { n: -1, _id: 1 }]); else if (!KNOWN && r.chance(.01)) out.sort = { _id: 1 };
  if (!out.sort && !multi && typeof q._id !== "number") out.sort = { _id: 1 };
  if (!out.upsert && r.chance(.004)) delete out.u;
  return out;
}
const remove = (c) => { const q = cond(c), one = typeof q._id === "number"; return { q, limit: one ? 1 : 0, ...(r.chance(.08) && { collation: { locale: "en", strength: 2 } }), ...(r.chance(.06) && { hint: r.pick([{ _id: 1 }, "geo", "zz"]) }) }; };
const coll = () => r.pick(["camp", "camp", "camp", "cap", "cap", "free", "free", ...(r.chance(.15) ? ["tiny", "vw", "nw"] : [])]), many = (n, f) => Array.from({ length: r.int(1, n) }, f);
function command() {
  const c = coll(), ordered = r.chance(.5), LET = r.chance(KNOWN ? 1 : .9) ? { let: { k: r.int(0, 5) } } : {}, by = r.chance(.06) ? { bypassDocumentValidation: true } : {};
  return r.pick([() => ({ insert: c, documents: many(8, () => doc(c, id())), ordered, ...by }), () => ({ update: c, updates: many(8, () => update(c)), ordered, ...LET, ...by }), () => ({ update: c, updates: many(8, () => update(c)), ordered, ...LET, ...by }), () => ({ delete: c, deletes: many(3, () => remove(c)), ordered, ...LET }), () => {
    const u = update(c); return { findAndModify: c, query: u.q, sort: u.sort ?? { _id: 1 }, ...(r.chance(.2) ? { remove: true } : { update: u.u ?? { $set: { n: 1 } }, new: r.chance(.5), upsert: u.upsert, ...(u.arrayFilters && { arrayFilters: u.arrayFilters }) }), ...(r.chance(.4) && { fields: r.pick([{ _id: 1, n: 1 }, { geo: { $slice: 1 } }, { "geo.$": 1 }, { tags: 0 }]) }), ...LET, ...by }; }, all, all, all])();
  function all() {
    const names = [...new Set([coll(), coll(), coll()])], ops = many(14, () => {
      const i = r.chance(.01) ? 9 : r.int(0, names.length - 1), n = names[i] ?? "camp", k = r.next();
      if (k < .3) return { insert: i, document: doc(n, id()) };
      if (k < .8) { const { q, u, c, upsert, ...rest } = update(n); return { update: i, filter: q, updateMods: u ?? {}, ...(upsert && { upsert }), ...rest, ...(c && { constants: c }) }; }
      let { q, limit, ...rest } = remove(n); if (KNOWN && q.$expr) q = { n: 5 }; return { delete: i, filter: q, multi: limit === 0, ...rest };
    });
    return { bulkWrite: 1, ops, nsInfo: names.map((n) => ({ ns: `${db}.${n}` })), ordered, ...(r.chance(.25) && { errorsOnly: true }), ...(r.chance(.2) && { cursor: { batchSize: r.int(0, 3) } }), ...LET, ...by };
  }
}
// Words only: the dump of a query in an error about a hint, and others that the README lists.
const words = (x) => typeof x === "string" ? x.replace(/ns=\S+?( limit=\d+)?Tree: [^]*? planner returned/, "planner returned").replace("Plan executor error during update :: caused by :: ", "").replace("(or request) ", "").replace(/^Invalid \$\w+ :: caused by :: /, "").replace(/\{(no id|_id: \d+)\}$/, "").replace(/BulkWrite ops entry .* has an/, "BulkWrite ops entry has an").replace(/(Given transaction number|Transaction with|Cannot start transaction).*/, "no such transaction").replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, "<uuid>")
  : Array.isArray(x) ? x.map(words) : x && Object.getPrototypeOf(x) === Object.prototype ? Object.fromEntries(Object.entries(x).filter(([k]) => k !== "hexEncoded").map(([k, v]) => [k, k === "message" || k === "errmsg" || typeof v === "object" ? words(v) : v])) : x;
const clean = (x) => { const { $clusterTime, operationTime, opTime, electionId, ...rest } = x; return rest; };
const NUMBERS = {}; for (const n of ["mongodb", "kalkidb"]) NUMBERS[n] = { wire: await Wire.open(Number(URIS[n].match(/:(\d+)\//)[1])), lsid: { id: new UUID() }, n: 0 };
/** Sends a command, and reads the whole cursor of a bulkWrite. */
async function send(name, cmd, extra = {}) {
  const w = NUMBERS[name].wire, a = clean(await w.command("bulkWrite" in cmd ? "admin" : db, { ...cmd, ...extra }));
  if (a.cursor) { let next = a.cursor.id; a.cursor.id = Number(next) !== 0; a.cursor.rest = []; const { startTransaction, ...same } = extra; if (!("autocommit" in same)) delete same.txnNumber;
    while (Number(next)) { const m = await w.command("admin", { getMore: next, collection: a.cursor.ns.slice(6), batchSize: 2, ...same }); if (!m.cursor) { a.cursor.rest.push(clean(m)); break; } next = m.cursor.id; a.cursor.rest.push(...m.cursor.nextBatch); } if (KNOWN) { a.cursor.firstBatch.push(...a.cursor.rest); a.cursor.rest = 0; a.cursor.firstBatch.sort((x, y) => x.idx - y.idx); } }
  return a;
}
await setup(); const streams = {}, events = { mongodb: [], kalkidb: [] };
const follow = async () => { for (const s of Object.values(streams)) await s.close(); for (const n of ["mongodb", "kalkidb"]) { streams[n] = both.dbs[n].watch([], { fullDocumentBeforeChange: "whenAvailable", showExpandedEvents: false, maxAwaitTimeMS: 20 }); await streams[n].tryNext(); } };
const drain = async (label) => { await each((d, n) => d.collection("end").insertOne({ _id: 1 })); await each(async (d, n) => { for (;;) { const e = await streams[n].next(); if (e.ns.coll === "end") break; const { _id, clusterTime, wallTime, collectionUUID, lsid, txnNumber, ...rest } = e; events[n].push(rest); } await d.collection("end").deleteMany({}); await streams[n].next(); });
  both.compare("number of events", events.mongodb.length, events.kalkidb.length, { detail: label }); // Which document an updateMany changes first is the choice of the plan, so events are compared document by document.
  const by = (list) => list.map((e, i) => [`${e.ns?.coll} ${JSON.stringify(e.documentKey?._id ?? "")}`, i, e]).sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : a[1] - b[1]).map((x) => x[2]), k = by(events.kalkidb); let bad = 0;
  by(events.mongodb).forEach((e, i) => bad || both.compare("event", e, k[i], { detail: label }) || bad++); events.mongodb = []; events.kalkidb = []; };
await follow();
const state = () => each(async (d) => { const o = {}; for (const c of ["camp", "cap", "free", "tiny"]) o[c] = await d.collection(c).find().sort({ _id: 1 }).toArray(); return o; });
const end = Date.now() + seconds * 1000; let rounds = 0;
while (Date.now() < end) {
  const mode = r.pick(["plain", "plain", "plain", "txn", "twice"]), cmds = many(mode === "txn" ? 4 : 1, () => { for (;;) { const c = command(), s = JSON.stringify(c); if (!KNOWN || !(mode === "txn" && (/tiny/.test(s) || c.updates?.some((x) => !x.u) || c.ops?.some((o) => (o.insert ?? o.update ?? o.delete) === 9)) || c.fields?.["geo.$"])) return c; } }), log = [], commit = r.chance(.8);
  const run = async (name) => {
    const s = NUMBERS[name], out = []; s.n++;
    if (mode === "plain") out.push(await send(name, cmds[0]));
    else if (mode === "twice") for (let i = 0; i < 2; i++) out.push(await send(name, cmds[0], { lsid: s.lsid, txnNumber: Long.fromNumber(s.n) }));
    else { for (const [i, c] of cmds.entries()) { out.push(await send(name, c, { lsid: s.lsid, txnNumber: Long.fromNumber(s.n), autocommit: false, ...(i === 0 && { startTransaction: true }) })); }
      out.push(await send(name, { [commit ? "commitTransaction" : "abortTransaction"]: 1, bulkWrite: undefined }, { lsid: s.lsid, txnNumber: Long.fromNumber(s.n), autocommit: false })); }
    return out;
  };
  if (process.env.TRACE) (await import('node:fs')).writeFileSync(process.env.TRACE, JSON.stringify({ mode, commit, cmds }));
  const [a, b] = await each((_, name) => run(name)); let same = true;
  a.forEach((x, i) => { const kind = `${mode} ${Object.keys(cmds[Math.min(i, cmds.length - 1)])[0]}`; same = both.compare(kind, words(x), words(b[i]), { detail: cmds }) && same; });
  if (process.env.TRACE && mode === 'txn') console.log(rounds, 'end', JSON.stringify(a.map((x) => x.code ?? 'ok')), JSON.stringify(a.at(-1)).slice(0, 200));
  rounds++;
  if (!same || rounds % 25 === 0) { const [x, y] = await state(), seen = both.list.length; if (!both.compare("stored", x, y, { detail: cmds }) || !same) { await setup(); await follow(); events.mongodb = []; events.kalkidb = []; } else await drain(cmds); if (both.list.length > seen) { await setup(); await follow(); } }
}
const n = both.report(`bulk ${seed}, ${rounds} rounds`); for (const x of Object.values(NUMBERS)) x.wire.close(); await both.close(); process.exit(n ? 1 : 0);
