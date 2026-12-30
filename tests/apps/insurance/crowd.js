// node crowd.js mongodb|kalkidb [seconds] [clients] [kills]: many clerks at once on few policies and claims, while an auditor checks the rules in snapshots.
// With kills, servers.sh kills and starts the server that often meanwhile. Afterwards every rule must hold and nothing confirmed may be missing.
import { execFileSync } from "node:child_process";
import { connect, random, attempt, dec, day, addDays, FAR, text } from "./lib.js";
import { Insurance, COVERS, REGIONS } from "./app.js";
import { rules } from "./reports.js";
import { risk } from "./risk.js";
const [which, seconds = 20, clients = 24, kills = 0] = process.argv.slice(2), c = await connect(which, { maxPoolSize: 100 }), a = new Insurance(c, "insurance_crowd");
await a.create(); await a.loadRates(); await a.loadTreaties();
const r0 = random(9), start = day("2024-01-01"); let seq = 0, bad = 0;
for (let i = 0; i < 12; i++) await a.bind({ pol: "P" + i, holder: "x", broker: "B", risk: { ...risk(r0), covers: COVERS.map((code) => ({ code, limit: dec(50000), ded: dec(100) })) }, from: start, at: start });
const until = Date.now() + seconds * 1000, done = {}, failed = {}, sure = { claims: new Set(), stages: new Set(), versions: 0 }, times = [];
async function clerk(n) {
  const r = random(n + 1);
  while (Date.now() < until) {
    const at = new Date(+start + 864e5 * 200 + ++seq * 60000), pol = "P" + r.int(0, 11), known = [...sure.claims], id = r.of(known.slice(-30)); let what, f;
    const k = r();
    if (k < 0.3) { what = "change"; const lo = r.int(0, 300); f = () => a.change({ pol, from: addDays(start, lo), ...(r.is(0.5) ? { until: addDays(start, lo + r.int(1, 60)) } : {}), at, cause: "endorsement", set: { region: r.of(REGIONS), age: r.int(18, 90) } }); }
    else if (k < 0.5 || !id) { what = "claim"; const cid = `C${n}-${seq}`; f = async () => { await a.claim({ id: cid, pol, loss: addDays(start, r.int(0, 364)), at, cover: r.of(COVERS), cause: "storm", est: dec(r.int(100, 9000) + ".37"), parties: [] }); sure.claims.add(cid); }; }
    else if (k < 0.6) { what = "reserve"; f = () => a.reserve(id, dec(r.int(0, 9000) + ".01"), at); }
    else if (k < 0.9) { what = "pay"; const s = seq; f = async () => { const p = await a.propose(id, [{ n: s, due: start, amt: dec(r.int(1, 900) + ".55") }]); if (!p.modifiedCount) return; await a.approve(id, "ann", dec(1000)); await a.approve(id, "bob", dec(1000)); await a.pay(id, at); sure.stages.add(id + ":" + s); }; }
    else if (k < 0.95) { what = "redate"; f = () => a.redate(id, addDays(start, r.int(0, 364)), at); }
    else { what = "recover"; f = () => a.recover(id, r.int(1, 50) + ".10", at, "salvage"); }
    const from = performance.now(), x = await attempt(f); times.push(performance.now() - from);
    if (x.err) { const e = `${what} ${x.err.code ?? x.err.msg}`; failed[e] = (failed[e] ?? 0) + 1; await new Promise((s) => setTimeout(s, 20)); } else done[what + (x.refused ? " refused" : "")] = (done[what + (x.refused ? " refused" : "")] ?? 0) + 1;
  }
}
let audits = 0;
const inside = (session) => { const wrap = (col) => new Proxy(col, { get: (o, k) => (k === "aggregate" || k === "find") ? (p, opt) => o[k](p, { ...opt, session }) : o[k] }); return Object.fromEntries(["policies", "versions", "ledger", "claims", "moves", "cessions"].map((n) => [n, wrap(a[n])])); };
async function auditor() { while (Date.now() < until) { const x = await attempt(() => c.withSession({ snapshot: true }, async (s) => { for (const [n, f] of Object.entries(rules)) { const l = await f(inside(s)); if (l.length) { bad++; console.log(`!! in a snapshot: ${n}: ${text(l[0]).slice(0, 500)}`); } } })); if (x.ok === undefined && !x.err) audits++; else if (x.err) { const e = "audit " + (x.err.code ?? x.err.msg); failed[e] = (failed[e] ?? 0) + 1; } } }
async function killer() { for (let i = 0; i < kills; i++) { await new Promise((s) => setTimeout(s, (seconds * 1000) / (+kills + 1))); for (const w of ["kill", "start"]) execFileSync(new URL("./servers.sh", import.meta.url).pathname, [w, which]); } }
await Promise.all([auditor(), killer(), ...Array.from({ length: +clients }, (_, n) => clerk(n))]);
for (const [n, f] of Object.entries(rules)) { const l = await f(a); if (l.length) { bad++; console.log(`!! ${n}: ${l.length} ${text(l[0]).slice(0, 900)}`); } }
const ids = new Set(await a.claims.distinct("_id")), lost = [...sure.claims].filter((x) => !ids.has(x)); if (lost.length) { bad++; console.log("!! confirmed claims are gone:", lost.length, lost[0]); }
const st = new Set((await a.claims.aggregate([{ $unwind: "$stages" }, { $project: { k: { $concat: ["$_id", ":", { $toString: "$stages.n" }] } } }]).toArray()).map((x) => x.k)), gone = [...sure.stages].filter((x) => !st.has(x)); if (gone.length) { bad++; console.log("!! confirmed payments are gone:", gone.length, gone[0]); }
const twice = await a.moves.aggregate([{ $match: { kind: "pay" } }, { $group: { _id: { c: "$claim", s: "$stage" }, n: { $sum: 1 } } }, { $match: { n: { $gt: 1 } } }]).toArray(); if (twice.length) { bad++; console.log("!! paid twice", twice.length); }
for (const x of ["versions", "claims", "ledger", "moves", "policies"]) { const v = await a.db.command({ validate: x, full: true }); if (!v.valid) { bad++; console.log("!! validate", x, v.errors); } }
times.sort((x, y) => x - y); const n = Object.values(done).reduce((x, y) => x + y, 0);
console.log(`${which}: ${n} steps, ${Math.round(n / seconds)} a second, median ${times[times.length >> 1].toFixed(1)} ms, 99th ${times[Math.floor(times.length * 0.99)].toFixed(1)} ms, ${audits} audits; ${JSON.stringify(done)} failed ${JSON.stringify(failed)}; ${bad ? bad + " RULES BROKEN" : "every rule holds"}`);
await c.close(); process.exit(bad ? 1 : 0);
