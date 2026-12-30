// node run.js [seed] [steps]: the same years of business on both databases, one step after another, every answer compared.
import { connect, random, attempt, Tally, dec, day, addDays, text } from "./lib.js";
import { Insurance, COVERS, PRODUCTS } from "./app.js";
import { risk } from "./risk.js";
import { reports, rules } from "./reports.js";
const seed = +(process.argv[2] ?? 1), steps = +(process.argv[3] ?? 1500), r = random(seed), t = new Tally();
const NAMES = ["Müller", "MULLER", "Mueller", "Straße AG", "strasse ag", "Émile", "Emile", "Zoë", "Øster", "Ångström", "Weiß", "WEISS"];
const CAUSES = ["hail broke the windscreen", "stolen from the car park", "fire in the kitchen", "water damage after a storm", "collision with a parked car", "lightning struck the roof", "broken window, storm"];
const cs = await Promise.all(["mongodb", "kalkidb"].map((w) => connect(w))), apps = cs.map((c) => new Insurance(c, `insurance_${seed}` + (process.env.KALKIDB === "control" && c.which === "kalkidb" ? "b" : "")));
async function both(label, f, show) { const [a, b] = await Promise.all(apps.map((x) => attempt(() => f(x)))); const d = t.add(label, a, b, show); if (d && process.env.VERBOSE) console.log(label, d); return a; }
await Promise.all(apps.map((a) => a.create())); await both("rates", (a) => a.loadRates()); await both("treaties", (a) => a.loadTreaties());
// a change stream on claims for each, read at the end
const streams = apps.map((a) => a.db.watch([{ $match: { "ns.coll": { $in: ["claims", "policies", "cessions"] } } }, { $project: { clusterTime: 0, wallTime: 0, "lsid": 0, txnNumber: 0 } }], { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable" }));
await Promise.all(streams.map((s) => s.tryNext()));
let now = day("2023-01-02"), pols = [], claims = [], np = 0, nc = 0, earn = 0, business = 0;
const money = () => dec(r.of([`${r.int(100, 9000)}.${r.int(10, 99)}`, r.int(1, 60) + "E+2", `${r.int(10000, 90000)}.5`, "0.01"]));
for (let i = 0; i < steps; i++) {
  now = addDays(now, r.is(0.7) ? r.int(0, 2) : 0); now = new Date(+now + 60000);        // no two bookings at one moment
  const today = day(now.toISOString().slice(0, 10)), k = r(), pol = r.of(pols), id = r.of(claims); let args, res;
  if (k < 0.16 || pols.length < 5) { const p = `P${String(++np).padStart(5, "0")}`; args = { pol: p, holder: r.of(NAMES), broker: "B" + r.int(1, 7), risk: risk(r), from: addDays(today, r.int(-20, 20)), at: now, extra: r.of([{ fleet: r.int(1, 5) }, { tags: r.some(["vip", "old", "web"], 2) }, { fleet: { size: 2.5 } }, null, {}]) }; res = await both("bind", (a) => a.bind(args), args); if (res.ok) pols.push(p); }
  else if (k < 0.3) { const s = risk(r), set = Object.fromEntries(r.some(Object.entries(s), r.int(1, 3))); args = { pol, from: addDays(today, r.int(-300, 60)), ...(r.is(0.25) ? { until: addDays(today, r.int(20, 90)) } : {}), at: now, cause: r.of(["endorsement", "correction"]), set }; res = await both("change", (a) => a.change(args), args); }
  else if (k < 0.34) { args = { pol, from: addDays(today, r.int(-30, 10)), at: now, cause: "cancellation", status: "cancelled" }; res = await both("cancel", (a) => a.change(args), args); }
  else if (k < 0.36) { args = { pol, from: addDays(today, r.int(-10, 0)), at: now, cause: "reinstatement", status: "active" }; res = await both("reinstate", (a) => a.change(args), args); }
  else if (k < 0.5) { const c = `C${String(++nc).padStart(5, "0")}`; args = { id: c, pol, loss: new Date(+addDays(today, -r.int(0, r.is(0.8) ? 25 : 250)) + r.int(0, 86399) * 1000), at: now, cover: r.of(COVERS), cause: r.of(CAUSES), est: money(), parties: r.some(NAMES, r.int(0, 3)).map((name, i) => ({ name, role: i ? "other" : "claimant" })) }; res = await both("claim", (a) => a.claim(args), args); if (res.ok === "open") claims.push(c); }
  else if (!id) continue;
  else if (k < 0.57) { args = [id, money(), now]; res = await both("reserve", (a) => a.reserve(...args), args); }
  else if (k < 0.65) { args = [id, Array.from({ length: r.int(1, 3) }, (_, j) => ({ n: i * 10 + j, due: addDays(today, r.int(-5, 30)), amt: money() }))]; res = await both("propose", (a) => a.propose(...args), args); }
  else if (k < 0.75) { args = [id, r.of(["ann", "bob", "cyd"]), dec(r.of([1000, 5000, 100000]))]; res = await both("approve", (a) => a.approve(...args), args); }
  else if (k < 0.83) { res = await both("pay", (a) => a.pay(id, now), id); }
  else if (k < 0.86) res = await both("close", (a) => a.close(id, now), id);
  else if (k < 0.88) { args = [id, money(), now]; res = await both("reopen", (a) => a.reopen(...args), args); }
  else if (k < 0.90) { args = [id, `${r.int(1, 500)}.25`, now, r.of(["salvage", "liable party"])]; res = await both("recover", (a) => a.recover(...args), args); }
  else if (k < 0.93) { args = [id, addDays(today, -r.int(0, 400)), now]; res = await both("redate", (a) => a.redate(...args), args); }
  else if (k < 0.94) { args = [r.of(PRODUCTS), "base", r.of(COVERS), addDays(today, -r.int(0, 200)), "0.00" + r.int(10, 99), now]; res = await both("correctRate", (a) => a.correctRate(...args), args); }
  else if (k < 0.95) { const from = addDays(today, -40); res = await both("renew", (a) => a.renew(from, addDays(today, 10), now)); for (const [p] of res.ok ?? []) pols.push(p); }
  else if (k < 0.96) res = await both("cede", (a) => a.cede(now));
  else if (k < 0.965) { const n = ++earn; res = await both("earn", (a) => a.earn(n, now)); }
  else if (k < 0.98) { const on = addDays(today, -r.int(0, 300)), at = addDays(now, -r.int(0, 100)); res = await both("asOf", (a) => a.asOf(pol, on, at), [pol, on, at]); }
  else { const n = r.of(Object.keys(reports)); args = { at: addDays(now, -r.of([0, 0, 90])), on: addDays(today, -r.int(0, 100)), word: r.of(["storm", "\"broken window\"", "car -parked", "Müller fire", "wind"]), holder: r.of(NAMES) }; res = await both("report " + n, (a) => reports[n](a, args), args); }
  if (res?.refused) business++;
}
const n = ++earn; await both("cede", (a) => a.cede(now)); await both("earn", (a) => a.earn(n, now));
for (const at of [now, addDays(now, -200)]) for (const [name, f] of Object.entries(reports)) { const args = { at, on: addDays(at, -100), word: "storm", holder: "Müller" }; await both("report " + name, (a) => f(a, args), args); }
let broken = 0;
for (const [name, f] of Object.entries(rules)) for (const a of apps) { const l = await f(a); if (l.length) { broken++; console.log(`!! ${a.client.which} breaks "${name}": ${l.length}, ${text(l[0]).slice(0, 700)}`); } }
for (const c of ["rates", "policies", "versions", "ledger", "claims", "moves", "treaties", "cessions", "earned"]) { const [A, B] = await Promise.all(apps.map((a) => a[c].find({}, { promoteValues: false }).sort({ _id: 1 }).toArray())); t.add(c + ": count", A.length, B.length); A.forEach((x, i) => t.add("stored in " + c, x, B[i])); await both("indexes of " + c, async (a) => (await a[c].indexes()).sort((x, y) => (x.name < y.name ? -1 : 1))); }
const events = await Promise.all(streams.map(async (s) => { const l = []; let idle = 0; while (idle < 5) { const e = await s.tryNext(); if (e) { delete e._id; delete e.collectionUUID; delete e.ns.db; l.push(e); idle = 0; } else idle++; } return l; }));
t.add("events: count", events[0].length, events[1].length);
// one $merge or updateMany may write in another order: compare the events of each document
const by = (l) => { const m = new Map(); for (const e of l) { const k = e.ns.coll + text(e.documentKey ?? {}); m.set(k, [...(m.get(k) ?? []), e]); } return m; }, [E, F] = events.map(by); for (const [k, l] of E) l.forEach((e, i) => t.add(`event ${e.ns.coll} ${e.operationType}`, e, F.get(k)?.[i]));
console.log(`seed ${seed}: ${pols.length} policies, ${claims.length} claims, ${business} steps refused by the application, ${events[0].length} events`);
const bad = t.print(["last digit"]);
await Promise.all(cs.map((c) => c.close())); process.exit(bad || broken ? 1 : 0);
