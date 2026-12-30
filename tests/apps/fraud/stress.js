// Many clients at once, then a kill in the middle of it: what was confirmed must be there, streams must have shown it once, and a rebuild must give the live projections.
// usage: node stress.js mongodb|kalkidb [seed] [payments] [writers] [kills]
import { spawn } from "node:child_process";
import fs from "node:fs";
import { Platform, digest, rebuild } from "./platform.js";
import { MIN, T0, canon, connect, payment, rng } from "./util.js";
import { rule } from "./rules.js";

const [which = "kalkidb", ...a] = process.argv.slice(2), [seed = 1, N = 3000, W = 24, KILLS = 3] = a.map(Number), D = process.env.DATA || "/tmp/fraud-data";
const wait = (ms) => new Promise((d) => setTimeout(d, ms)), r = rng(seed), world = { accounts: 40, t0: T0, step: MIN };
const args = which === "kalkidb" ? ["--port", process.env.PK || "27119", "--dbpath", `${D}/k`, "--replSet", "rs", "--dashboard", "off"] : ["--port", process.env.PM || "27118", "--dbpath", `${D}/m`, "--replSet", "rs", "--bind_ip", "127.0.0.1"];
const prog = which === "kalkidb" ? process.env.KALKID || new URL("../../../target/release/kalkidb", import.meta.url).pathname : process.env.MONGOD || "mongod", pidfile = `${D}/${which[0]}.pid`;
async function kill9() {
  process.kill(Number(fs.readFileSync(pidfile, "utf8")), "SIGKILL"); await wait(300);
  const log = fs.openSync(`${D}/${which[0]}.log`, "a"), p = spawn(prog, args, { detached: true, stdio: ["ignore", log, log] }); p.unref(); fs.writeFileSync(pidfile, String(p.pid));
}
const client = await connect(which), P = new Platform(client, `stress${seed}`), { db } = P, c = (n) => db.collection(n);
await P.setup([{ _id: "r1", on: true, weight: 40, when: { f: "x.h1", op: "gte", v: 2 } }, { _id: "r2", on: true, weight: 35, when: { f: "x.ring.accts", op: "gte", v: 4 } }, ...Array.from({ length: 5 }, (_, i) => ({ _id: `m${i}`, on: true, weight: 8, when: rule(r, 3) }))], world.accounts);
const list = Array.from({ length: N }, (_, i) => payment(r, i, world)), confirmed = [], unsure = [], seen = [], errors = {}; let at = 0, stop = false, resumes = 0;
const err = (w, e) => { const k = `${w} ${e.code ?? e.name} ${String(e.message).slice(0, 110)}`; errors[k] = (errors[k] ?? 0) + 1; };
const settle = async (f) => { for (let i = 0; ; i++) try { return await f(); } catch (e) { if (i > 100) throw e; await wait(200); } };
async function writer() { while (at < N) { const p = list[at++]; for (;;) try { await P.pay(p); confirmed.push(p._id); break; } catch (e) { err("write", e); if (e.code === 11000 && /_id/.test(e.message)) { break; } await wait(200); if (await settle(() => c("payments").findOne({ _id: p._id }))) { unsure.push(p._id); break; } } } }
async function watcher() { let token; while (!stop) { const s = c("events").watch([{ $match: { operationType: "insert" } }, { $project: { "fullDocument.type": 1, documentKey: 1, clusterTime: 1 } }], token ? { resumeAfter: token } : {}); try { while (!stop) { const e = await s.tryNext(); if (e) { seen.push(Number(e.documentKey._id)); token = e._id; if (seen.length % 700 === 0) { resumes++; break; } } else if (s.resumeToken) token = s.resumeToken; } } catch (e) { err("watch", e); await wait(200); } finally { await s.close().catch(() => {}); } } }
async function analyst(i) { const q = rng(seed * 31 + i); while (!stop) { try { await P.work(`ann${i}`, new Date(T0 + q.int(0, N) * MIN), q); } catch (e) { err("work", e); } await wait(q.int(0, 15)); } }
async function indexer() { const q = rng(seed * 7); while (!stop) { try { const k = q.pick([{ cents: 1 }, { "items.sku": 1, ts: 1 }, { flags: 1 }, { action: 1, score: -1 }]); await c("payments").createIndex(k, { name: "extra" }); const f = { cents: { $gt: 5000 } }, [x, y] = (await c("payments").aggregate([{ $facet: { a: [{ $match: f }, { $count: "n" }], b: [{ $group: { _id: null, n: { $sum: { $cond: [{ $gt: ["$cents", 5000] }, 1, 0] } } } }] } }]).toArray()).flatMap((z) => [z.a[0]?.n ?? 0, z.b[0]?.n ?? 0]); if (x !== y) err("facet halves differ", { message: `${x} ${y}` }); await c("payments").dropIndex("extra"); } catch (e) { err("index", e); await wait(100); } } }
async function report() { while (!stop) { const s = client.startSession({ snapshot: true }); try { const [q] = await c("accounts").aggregate([{ $group: { _id: null, s: { $sum: "$spent" }, n: { $sum: "$payments" }, al: { $sum: "$alerts" } } }], { session: s }).toArray(); await wait(20);
    const [u] = await c("payments").aggregate([{ $group: { _id: null, s: { $sum: "$amount" }, n: { $sum: 1 }, al: { $sum: { $cond: [{ $in: ["$action", ["review", "block"]] }, 1, 0] } } } }], { session: s }).toArray(); const h = (await c("hours").aggregate([{ $group: { _id: null, n: { $sum: "$n" } } }], { session: s }).toArray())[0]; const cs = (await c("cases").aggregate([{ $group: { _id: null, n: { $sum: { $size: "$alerts" } } } }], { session: s }).toArray())[0];
    if (u && (Number(q.s) !== Number(u.s) || q.n !== u.n || q.al !== u.al || h.n !== u.n || (cs?.n ?? 0) !== u.al)) err("TORN SNAPSHOT", { message: canon({ q, u, h, cs }) }); } catch (e) { err("report", e); await wait(100); } finally { await s.endSession().catch(() => {}); } } }
const t = performance.now(), side = [watcher(), analyst(0), analyst(1), analyst(2), indexer(), report(), report()]; const main = Promise.all(Array.from({ length: W }, writer));
for (let i = 1; i <= KILLS; i++) { while (at < (N * i) / (KILLS + 1)) await wait(20); console.log(`kill ${i} after ${confirmed.length} confirmed`); await kill9(); }
await main; const took = (performance.now() - t) / 1000; await wait(1500); stop = true; await Promise.all(side);
const ids = new Set((await c("payments").find().project({ _id: 1 }).toArray()).map((x) => x._id)), evs = await c("events").find().sort({ _id: 1 }).project({ _id: 1, stream: 1, v: 1 }).toArray(), nums = evs.map((e) => Number(e._id)), E0 = world.accounts;
const bad = []; const lost = confirmed.filter((x) => !ids.has(x)); if (lost.length) bad.push(["confirmed payments lost", lost.slice(0, 5), lost.length]); if (ids.size !== N) bad.push(["payments", ids.size, N]);
if (nums.some((n, i) => n !== i + 1)) bad.push(["gap in event numbers", nums.findIndex((n, i) => n !== i + 1)]);
const v = {}; for (const e of evs) { v[e.stream] = (v[e.stream] ?? 0) + 1; if (v[e.stream] !== Number(e.v)) { bad.push(["stream version", canon(e), v[e.stream]]); break; } }
const want = nums.filter((n) => n > E0), s2 = new Set(seen); if (seen.length !== s2.size) bad.push(["watcher saw events twice", seen.length - s2.size]); const miss = want.filter((n) => !s2.has(n)); if (miss.length) bad.push(["watcher missed", miss.slice(0, 10), miss.length]); if (seen.some((n, i) => i && n < seen[i - 1])) bad.push(["watcher out of order"]);
await rebuild(db, "re_"); const o = { keys: true }, l = await digest(db, "", o), q = await digest(db, "re_", o); if (canon(l) !== canon(q)) bad.push(["rebuilt differs", l, q]);
const twice = await c("cases").aggregate([{ $match: { open: true } }, { $group: { _id: "$acct", n: { $sum: 1 } } }, { $match: { n: { $gt: 1 } } }]).toArray(); if (twice.length) bad.push(["two open cases", twice]);
for (const n of ["payments", "accounts", "cases", "links", "events"]) { const x = await db.command({ validate: n, full: true }); if (!x.valid) bad.push(["validate", n, x.errors]); }
console.log(`${which} seed ${seed}: ${N} payments by ${W} writers in ${took.toFixed(1)} s, ${P.retries} retries, ${P.clashes ?? 0} clashes, ${unsure.length} confirmed by looking, ${resumes} resumes`); for (const [k, n] of Object.entries(errors)) console.log(`  ${n} x ${k}`);
console.log(bad.length ? "BAD " + bad.map((b) => JSON.stringify(b)).join("\nBAD ") : "all invariants hold"); await client.close(); process.exit(0);
