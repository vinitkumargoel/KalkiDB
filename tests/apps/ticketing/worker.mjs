// One process of the application: node worker.mjs <role> <options as JSON>. Tells its parent what the database has confirmed to it.
import { MongoClient, Decimal128 } from "mongodb";
import { BoxOffice, Refused } from "./lib/service.mjs";
import { DB, EVENTS, SECTIONS } from "./lib/schema.mjs";
import { Rng } from "./lib/rng.mjs";
import { sleep } from "./lib/servers.mjs";
import { Replica } from "./lib/replica.mjs";

const [role, json] = process.argv.slice(2), o = JSON.parse(json), rng = new Rng(`${o.seed}:${role}:${o.n}`);
const client = await MongoClient.connect(o.uri, { retryWrites: true, retryReads: true, w: "majority", readConcernLevel: "majority", maxPoolSize: 40, serverSelectionTimeoutMS: 20000, ignoreUndefined: true });
const db = client.db(DB), tell = m => process.send?.(m);
const provider = async (kind, key, amount) => (await fetch(`${o.provider}/${kind}?key=${encodeURIComponent(key)}&amount=${amount}`)).json();
const office = new BoxOffice(client, db, { provider, name: `${role}-${o.n}-${process.pid}`, holdMs: o.holdMs });
let running = true; process.on("message", m => { if (m === "stop") running = false; });
const took = {}, errors = {};
const timed = async (name, f) => { const t = performance.now(); try { return await f(); } finally { const ms = performance.now() - t, x = took[name] ??= []; x.push(ms); } };
const trouble = (where, e) => { if (/BROKEN/.test(e.message)) tell({ broken: `${where}: ${e.message}` }); else { const k = `${where}: ${e.codeName ?? e.name} ${e.code ?? ""} ${String(e.message).replace(/[0-9a-f]{24}|\d+/g, "#").slice(0, 150)}`; errors[k] = (errors[k] ?? 0) + 1; } };
const forever = async (where, wait, f) => { while (running) { try { if (await f() === false) await sleep(wait); } catch (e) { if (!(e instanceof Refused)) trouble(where, e); await sleep(wait); } } };

async function customer(i) {
  let round = 0;
  await forever("customer", 60, async () => {
    const user = `u${o.n}-${i}-${round++}`, event = rng.pick(rng.chance(.6) ? EVENTS.slice(0, 1) : EVENTS);
    try { return await visit(user, event); } finally { await office.leave(event, user); }
  });
  async function visit(user, event) {
    const section = rng.pick(SECTIONS)[0], n = 1 + rng.int(4);
    const q = await timed("join", () => office.join(event, user)); if (!q) throw new Error("BROKEN: own place in the queue not found after joining");
    for (let t = 0; ; t++) { const s = await db.collection("queue").findOne({ eventId: event, userId: user }); if (s.state === "admitted") break; if (t > 60 || !running) return false; await sleep(50); }
    if (o.tabs && rng.chance(.3)) { const wrong = await office.twoTabs(event, user, a => rng.pick(a)); tell({ tabs: 1 }); if (wrong.length) tell({ tabsWrong: 1 }); for (const w of wrong) trouble("two tabs", Object.assign(new Error(w), { code: 11000 })); }
    const hold = await timed("hold", () => office.hold(event, user, section, n, a => rng.pick(a)));
    tell({ held: String(hold._id) });
    if (rng.chance(.15)) return;                                                                   // walks away: the hold must run out
    if (rng.chance(.1)) { await office.release(hold._id, "active", "released"); return; }
    await sleep(rng.int(80));
    const idem = `${user}:1`, order = await timed("checkout", () => office.checkout(hold, user, idem, rng.chance(.3) ? `EARLY-${event}` : null));
    tell({ ordered: String(order._id) });
    if (rng.chance(.2)) { const again = await office.checkout(hold, user, idem); if (String(again._id) !== String(order._id)) throw new Error("BROKEN: the same checkout made two orders"); }
    let s; for (let t = 0; t < 100 && running; t++) { s = await db.collection("orders").findOne({ _id: order._id }); if (!s) throw new Error("BROKEN: a confirmed order is not there"); if (s.status !== "pending") break; await sleep(60); }
    if (s?.status !== "paid") return;
    tell({ paid: String(order._id) });
    if (rng.chance(.3)) { const t = await db.collection("tickets").findOne({ orderId: order._id, valid: true }); if (t) { const got = await office.transfer(t._id, user, `friend-of-${user}`); if (got) tell({ passed: String(t._id), to: `friend-of-${user}` }); } }
    if (rng.chance(.35)) { if (await timed("askRefund", () => office.askRefund(order._id))) tell({ refund: String(order._id) }); }
  }
}
const jobber = () => forever("jobs", 25, async () => { const j = await timed("claim", () => office.claim()); if (!j) return false; try { await timed(`job:${j.type}`, () => office.work(j)); } catch (e) { trouble(`job ${j.type}`, e); await office.again(j, "error", 100); } });

// A consistent look at everything in one snapshot, while the sale goes on.
async function auditor() {
  const still = client.db(DB, { readConcern: { level: "snapshot" } });   // the driver keeps a client's own read concern, even in a snapshot session
  await forever("auditor", 150, async () => {
    const s = client.startSession({ snapshot: true });
    try {
      const all = (c, p) => still.collection(c).aggregate(p, { session: s }).toArray();
      const inv = await all("inventory", [{ $sort: { _id: 1 } }]);
      const seats = await all("seats", [{ $group: { _id: { k: { $concat: ["$eventId", ":", "$section"] }, s: "$status" }, n: { $sum: 1 } } }]);
      const holds = await all("holds", [{ $match: { status: { $in: ["active", "converting"] } } }, { $group: { _id: { $concat: ["$eventId", ":", "$section"] }, n: { $sum: "$n" } } }]);
      const tickets = await all("tickets", [{ $match: { valid: true } }, { $group: { _id: { $concat: ["$eventId", ":", "$section"] }, n: { $sum: 1 } } }]);
      const ledger = await all("ledger", [{ $group: { _id: null, sum: { $sum: "$amount" } } }]);
      const joined = await all("orders", [{ $match: { status: "paid" } }, { $lookup: { from: "seats", localField: "_id", foreignField: "orderId", as: "s" } }, { $project: { want: { $size: { $arrayElemAt: ["$lines.seats", 0] } }, got: { $size: "$s" } } }, { $match: { $expr: { $ne: ["$want", "$got"] } } }]);
      const n = (list, k) => list.find(x => x._id === k)?.n ?? 0, bad = [];
      for (const i of inv) {
        const c = st => seats.find(x => x._id.k === i._id && x._id.s === st)?.n ?? 0;
        if (i.available + i.held + i.sold !== i.capacity) bad.push(`${i._id} does not add up`);
        if (!i.standing) for (const st of ["available", "held", "sold"]) if (c(st) !== i[st]) bad.push(`${i._id} ${st}: inventory ${i[st]}, seats ${c(st)}`);
        if (n(holds, i._id) !== i.held) bad.push(`${i._id}: held ${i.held}, holds ${n(holds, i._id)}`);
        if (n(tickets, i._id) !== i.sold) bad.push(`${i._id}: sold ${i.sold}, tickets ${n(tickets, i._id)}`);
      }
      if (ledger[0] && Number(ledger[0].sum) !== 0) bad.push(`ledger sums to ${ledger[0].sum}`);
      if (joined.length) bad.push(`${joined.length} paid orders without their seats in a $lookup`);
      tell({ audit: 1 }); if (bad.length) tell({ broken: `one snapshot: ${bad.slice(0, 4).join("; ")}` });
    } finally { await s.endSession(); }
    return false;
  });
}

// Follows all changes of the database, through cut connections and restarts, and keeps a copy that must end up the same.
async function follower() {
  const copy = new Replica(); let token, stopping = null;
  process.on("message", m => { if (m?.until) stopping = m.until; });
  tell({ ready: 1 });
  while (true) {
    const stream = db.watch([], { ...(token ? { resumeAfter: token } : { startAtOperationTime: o.from && new (await import("mongodb")).Timestamp(BigInt(o.from)) }), maxAwaitTimeMS: 200, batchSize: 100, fullDocumentBeforeChange: "whenAvailable" });
    try {
      while (true) {
        const e = await stream.tryNext(); if (stream.resumeToken) token = stream.resumeToken;
        if (e) { const w = copy.apply(e); if (w) tell({ broken: `change stream: ${w}` }); if (e.ns?.coll === "counters" && e.documentKey?._id === stopping) break; }
      }
      break;
    } catch (e) { trouble("follower", e); await sleep(100); } finally { await stream.close().catch(() => { }); }
  }
  tell({ copy: await copy.compare(db), events: copy.count });
}

if (role === "customers") await Promise.all(Array.from({ length: o.crowd }, (_, i) => customer(i)));
else if (role === "jobs") await Promise.all(Array.from({ length: o.crowd }, jobber));
else if (role === "keeper") await Promise.all([forever("reaper", 100, async () => { await office.reap(); return false; }), forever("gate", 40, async () => { for (const e of EVENTS) await office.admit(e, 25); return false; }),
  forever("tokens", 200, async () => { await db.collection("audit").insertOne({ at: new Date(), by: "keeper" }); return false; })]);
else if (role === "auditor") await auditor();
else if (role === "follower") await follower();
const sum = {}; for (const [k, x] of Object.entries(took)) { x.sort((a, b) => a - b); sum[k] = { n: x.length, p50: x[x.length >> 1], p99: x[Math.floor(x.length * .99)], max: x.at(-1) }; }
tell({ done: 1, took: sum, errors, tx: office.stats }); await client.close(); setTimeout(() => process.exit(0), 100);
