// node bench.js <mongodb|kalkidb> <file>: the application's operations on insurance_big (fill.js), one kind after another. benchmark.sh runs it for both in turn.
import { writeFileSync } from "node:fs";
import { connect, random, dec, day, addDays } from "./lib.js";
import { Insurance, COVERS, REGIONS } from "./app.js";
import { reports } from "./reports.js";
import { risk } from "./risk.js";
const [which, file] = process.argv.slice(2), SECONDS = +(process.env.SECONDS ?? 2.5), c = await connect(which, { maxPoolSize: 40, writeConcern: { w: "majority", journal: true } }), a = new Insurance(c, "insurance_big");
const copies = (await a.policies.estimatedDocumentCount()), r = random(77), pols = (await a.policies.aggregate([{ $match: { state: "bound" } }, { $sort: { _id: 1 } }, { $project: { start: 1, booked: 1 } }]).toArray()), open = (await a.claims.find({ status: "open" }, { projection: { _id: 1 } }).sort({ _id: 1 }).toArray()).map((x) => x._id);
let seq = 0; const base = day("2026-01-01"), tag = Date.now().toString(36), at = () => new Date(+base + ++seq * 1000), out = {};
const at0 = day("2025-06-01");
const small = {
  "price a risk": () => a.rate(risk(r), day("2024-05-05")),
  "find the version of a day as known then": () => { const p = r.of(pols); return a.asOf(p._id, addDays(p.start, r.int(0, 300)), addDays(p.start, r.int(0, 500))); },
  "read a claim": () => a.claims.findOne({ _id: r.of(open) }),
  "statement of one policy": () => { const p = r.of(pols); return a.ledger.aggregate([{ $match: { pol: p._id } }, { $sort: { at: 1 } }, { $setWindowFields: { sortBy: { at: 1 }, output: { balance: { $sum: "$amt", window: { documents: ["unbounded", "current"] } } } } }]).toArray(); },
  "sell a policy (transaction)": () => { const n = ++seq; return a.bind({ pol: `N${tag}${n}`, holder: "Weiß", broker: "B" + r.int(1, 7), risk: risk(r), from: base, at: at() }); },
  "change a policy mid-term (transaction)": () => { const p = r.of(pols), t = at(); return a.change({ pol: p._id, from: addDays(p.start, r.int(1, 360)), at: t, cause: "endorsement", set: { region: r.of(REGIONS), age: r.int(18, 90) } }); },
  "report a claim (transaction)": () => { const p = r.of(pols); return a.claim({ id: `N${tag}${++seq}`, pol: p._id, loss: addDays(p.start, r.int(0, 300)), at: at(), cover: r.of(COVERS), cause: "storm broke a window", est: dec("1234.56"), parties: [{ name: "Zoë", role: "claimant" }] }); },
  "change a reserve (transaction)": () => a.reserve(r.of(open), dec(r.int(1, 9000) + ".25"), at()),
  "propose, approve and pay (3 writes, transaction)": async () => { const id = r.of(open); await a.claims.updateOne({ _id: id }, { $set: { stages: [] } }); await a.propose(id, [{ n: ++seq, due: at0, amt: dec("12.34") }]); await a.approve(id, "ann", dec(1000)); await a.approve(id, "bob", dec(1000)); return a.pay(id, at()); },
};
function numbers(t, wall) { t.sort((x, y) => x - y); const q = (p) => t[Math.min(t.length - 1, Math.floor(p * t.length))]; return { n: t.length, ops: t.length / (wall / 1000), p50: q(0.5), p99: q(0.99) }; }
const refused = {};
for (const [name, f] of Object.entries(small)) for (const clients of [1, 16]) {
  for (let i = 0; i < 30; i++) await f().catch(() => {});
  const t = [], from = performance.now(), until = from + SECONDS * 1000;
  await Promise.all(Array.from({ length: clients }, async () => { while (performance.now() < until) { const s = performance.now(); try { await f(); t.push(performance.now() - s); } catch (e) { if (!e.business && e.code !== 121) throw e; refused[name] = (refused[name] ?? 0) + 1; } } }));
  out[`${name} | ${clients}`] = numbers(t, performance.now() - from);
}
const args = { at: at0, on: day("2025-02-01"), word: "storm", holder: "Müller" };
const large = Object.fromEntries(Object.entries({ triangle: "loss triangle", chainLadder: "chain ladder factors", earnedByMonth: "earned premium by month", lossRatio: "loss ratio by product and region", restated: "restated policies", inforce: "policies in force (view)", unearned: "unearned premium", severity: "severity bands", layers: "reinsurers' shares", bordereau: "bordereau, top 25", exposure: "exposure by cover" }).map(([k, v]) => ["report: " + v, () => reports[k](a, args)]));
large["batch: split all claims among reinsurers"] = () => a.cede(at()); large["batch: earn premium of all policies"] = () => a.earn(++seq, at());
for (const [name, f] of Object.entries(large)) {
  await f(); const t = [], from = performance.now(); while (t.length < 3 || (t.length < 100 && performance.now() - from < SECONDS * 1000)) { const s = performance.now(); await f(); t.push(performance.now() - s); }
  out[`${name} | 1`] = numbers(t, performance.now() - from);
}
writeFileSync(file, JSON.stringify({ which, copies, refused, out })); await c.close(); process.exit();
