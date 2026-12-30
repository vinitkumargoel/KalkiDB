// The sale: many processes buy, pay, refund and give up, while connections are cut and servers killed. Then every rule is checked.
//   node sale.mjs kalkidb|mongodb [--members 3] [--seconds 30] [--seed 1] [--cut 0.002] [--restarts kill,stop,...] [--tabs] [--keep] [--json file]
import { fork } from "node:child_process";
import http from "node:http";
import { writeFileSync } from "node:fs";
import { parseArgs } from "node:util";
import { MongoClient } from "mongodb";
import { Cluster, Cutter, sleep } from "./lib/servers.mjs";
import { createSchema, createVenue, DB, EVENTS } from "./lib/schema.mjs";
import { Rng } from "./lib/rng.mjs";
import { check } from "./lib/check.mjs";

const { positionals: [kind], values: v } = parseArgs({ allowPositionals: true, options: { members: { type: "string", default: "1" }, seconds: { type: "string", default: "30" }, seed: { type: "string", default: "1" }, cut: { type: "string", default: "0" }, restarts: { type: "string", default: "" }, tabs: { type: "boolean" }, keep: { type: "boolean" }, json: { type: "string" }, calloff: { type: "boolean", default: true }, customers: { type: "string", default: "3" }, crowd: { type: "string", default: "25" } } });
const seconds = +v.seconds, rng = new Rng(v.seed), cluster = await new Cluster(kind, +v.members).start(["--setParameter", "transactionLifetimeLimitSeconds=5"]);   // a killed process leaves its transactions open
const say = (...a) => console.log(`[${kind}]`, ...a);

// The payment company, outside the database: it charges once per key, declines some cards and sometimes charges without answering properly.
const charges = new Map(), luck = new Rng(`provider${v.seed}`);
const provider = http.createServer((q, r) => { const u = new URL(q.url, "http://x"), k = u.pathname + u.searchParams.get("key"), send = x => r.end(JSON.stringify(x)); let c = charges.get(k);
  if (!c) { if (u.pathname === "/capture" && luck.chance(.15)) c = { state: "declined" }; else c = { state: "ok", ref: `ref${charges.size}`, kind: u.pathname.slice(1), amount: u.searchParams.get("amount"), order: u.searchParams.get("key").split(":")[0] }; charges.set(k, c); if (luck.chance(.1)) return send({ state: "timeout" }); }
  setTimeout(() => send(c), luck.int(15)); });
await new Promise(r => provider.listen(0, "127.0.0.1", r));

const admin = await MongoClient.connect(cluster.uri, { w: "majority", serverSelectionTimeoutMS: 30000 }), db = admin.db(DB);
await createSchema(db); const from = (await admin.db("admin").command({ hello: 1 })).operationTime ?? (await admin.db("admin").command({ ping: 1 })).operationTime;
await createVenue(db);
let uri = cluster.uri, cutter;
if (+v.cut) { if (cluster.size > 1) throw new Error("--cut is for one member"); cutter = await new Cutter(cluster.members[0].port, new Rng(`cut${v.seed}`)).start(); uri = `mongodb://127.0.0.1:${cutter.port}/?directConnection=true`; }

const got = { held: new Set(), ordered: new Set(), paid: new Set(), refund: new Set(), passed: new Map() }, broken = new Map(), errors = {}, took = {}, tx = { transactions: 0, attempts: 0 }; const tabs = { visits: 0, wrong: 0 }; let audits = 0, workerKills = 0;
const breaks = t => broken.set(t.slice(0, 1500), (broken.get(t.slice(0, 1500)) ?? 0) + 1);
const children = new Set();
function worker(role, n, more = {}) {
  const p = fork(new URL("worker.mjs", import.meta.url).pathname, [role, JSON.stringify({ uri: role === "follower" ? cluster.uri : uri, n, seed: v.seed, provider: `http://127.0.0.1:${provider.address().port}`, holdMs: 1500, ...more })]);
  p.role = role; p.ended = new Promise(r => p.once("exit", (code, sig) => { children.delete(p); if (code && !p.shot) breaks(`${role} ended with ${code}`); r(); })); children.add(p);
  p.on("message", m => {
    if (m.tabs) tabs.visits++; if (m.tabsWrong) tabs.wrong++;
    if (m.broken) breaks(m.broken); if (m.audit) audits++;
    for (const k of ["held", "ordered", "paid", "refund"]) if (m[k]) got[k].add(m[k]);
    if (m.passed) got.passed.set(m.passed, m.to);
    if (m.copy) { p.events = m.events; for (const w of m.copy.slice(0, 5)) breaks(`change stream copy (${m.copy.length} in all): ${w}`); }
    if (m.done) { for (const [k, n] of Object.entries(m.errors)) errors[k] = (errors[k] ?? 0) + n; for (const [k, s] of Object.entries(m.took)) (took[k] ??= []).push(s); tx.transactions += m.tx.transactions; tx.attempts += m.tx.attempts; }
  });
  return p;
}
const follower = worker("follower", 0, { from: from.toString() });
await new Promise(r => follower.on("message", m => m.ready && r()));
const began = Date.now();
for (let i = 0; i < +v.customers; i++) worker("customers", i, { crowd: +v.crowd, tabs: v.tabs });
const jobs = [0, 1].map(i => worker("jobs", i, { crowd: 6 })); worker("keeper", 0); worker("auditor", 0);
if (cutter) cutter.rate = +v.cut;

const restarts = v.restarts ? v.restarts.split(",") : [], pause = seconds * 1000 / (restarts.length + 2), events = [];
const interrupts = (async () => {
  for (const how of restarts) {
    await sleep(pause); const m = await cluster.primary(), t = Date.now();
    if (how === "kill") await cluster.kill(m); else if (how === "stop") { const e = await cluster.stop(m); if (e.code !== 0) breaks(`a normal stop ended with ${JSON.stringify(e)}`); }
    else if (how === "stepdown") { const c = await cluster.direct(m); await c.db("admin").command({ replSetStepDown: 5, force: true }).catch(e => { if (!/connection|closed/i.test(e.message)) events.push(`stepdown: ${e.message}`); }); await c.close(); }
    else if (how === "freeze") { m.process.kill("SIGSTOP"); m.frozen = true; setTimeout(() => { m.process.kill("SIGCONT"); m.frozen = false; }, 5000); }      // the old primary comes back and still thinks it is one
    if (cluster.size > 1) { await cluster.primary(); events.push(`${how}: new primary after ${Date.now() - t} ms`); await sleep(500); }
    while (m.frozen) await sleep(100); if (m.ended) await cluster.restart(m); await cluster.primary(); if (cluster.size === 1) events.push(`${how}: back after ${Date.now() - t} ms`);
  }
})();
const shoot = (async () => { for (let n = 2; Date.now() - began < seconds * 700; n++) { await sleep(seconds * 1000 / 5); const p = jobs.shift(); p.shot = true; p.kill("SIGKILL"); workerKills++; jobs.push(worker("jobs", n, { crowd: 6 })); } })();
await sleep(seconds * 600); if (v.calloff) await callOff(); await sleep(Math.max(0, began + seconds * 1000 - Date.now())); await interrupts; await shoot;
async function callOff() { for (let i = 0; ; i++) try { const c = await MongoClient.connect(cluster.uri, { w: "majority" }); await c.db(DB).collection("events").updateOne({ _id: EVENTS[1] }, { $set: { closing: true } }); const { BoxOffice } = await import("./lib/service.mjs"); await new BoxOffice(c, c.db(DB), {}).callOff(EVENTS[1]); await c.close(); return; } catch (e) { if (i > 10) throw e; await sleep(500); } }

if (cutter) cutter.rate = 0;
const wall = (Date.now() - began) / 1000;
for (const p of children) if (p.role === "customers") p.send("stop"); await Promise.all([...children].filter(p => p.role === "customers").map(p => p.ended));
// Let the jobs and the holds run out, then stop everybody.
let left; for (let i = 0; i < 300; i++) { left = await db.collection("jobs").countDocuments({ state: { $ne: "done" } }) + await db.collection("holds").countDocuments({ status: "active" }); if (!left) break; await sleep(100); }
if (left) breaks(`${left} jobs or holds never came to an end: ${JSON.stringify(await db.collection("jobs").findOne({ state: { $ne: "done" } }))}`);
const rest = [...children].filter(p => p.role !== "follower"); for (const p of rest) p.send("stop"); await Promise.all(rest.map(p => p.ended));
follower.send({ until: "the end" }); await sleep(300); await db.collection("counters").insertOne({ _id: "the end" }); 
await Promise.race([follower.ended, sleep(30000).then(() => { if (!follower.killed && children.has(follower)) { breaks("the change stream did not reach the last change in 30 s"); follower.kill("SIGKILL"); } })]);
for (const w of await check(admin, cluster, got, charges)) breaks(w);

const all = Object.fromEntries(Object.entries(took).map(([k, l]) => [k, { n: l.reduce((a, x) => a + x.n, 0), p50: +(l.reduce((a, x) => a + x.p50 * x.n, 0) / l.reduce((a, x) => a + x.n, 0)).toFixed(1), p99: +Math.max(...l.map(x => x.p99)).toFixed(1), max: +Math.max(...l.map(x => x.max)).toFixed(0) }]));
const status = Object.fromEntries((await db.collection("orders").aggregate([{ $sortByCount: "$status" }]).toArray()).map(x => [x._id, x.count]));
say(`${got.held.size} holds, ${got.ordered.size} orders, ${got.paid.size} seen paid in ${wall.toFixed(0)} s; ${tx.transactions} transactions in ${tx.attempts} attempts; ${audits} audits; ${follower.events} change events; ${workerKills} workers killed; cuts ${JSON.stringify(cutter?.cuts ?? {})}`);
say("orders", status, events.join("; ")); console.table(all); say("errors the application saw", errors);
if (v.tabs) { say(`two tabs: ${tabs.wrong} of ${tabs.visits} customers were told "duplicate key" for a hold that nobody had when they looked`); if (tabs.wrong) breaks("a duplicate key error reached a customer who had no hold"); }
say(broken.size ? `BROKEN: ${broken.size} kinds` : "every rule held"); for (const [b, n] of broken) say(` ${n}x ${b}`);
if (v.json) writeFileSync(v.json, JSON.stringify({ kind, args: v, holds: got.held.size, orders: got.ordered.size, paid: got.paid.size, tx, audits, events, took: all, errors, broken: [...broken] }, null, 1));
await admin.close(); cutter?.stop(); provider.close(); if (v.keep || broken.size) say("files in", cluster.home); await cluster.finish(v.keep || broken.size > 0); process.exit(broken.size ? 1 : 0);
