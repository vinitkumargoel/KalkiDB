// Speed of the platform's main operations. bench.sh calls it: node bench.js run mongodb|kalkidb <round>, then node bench.js table <file>.
// All writes wait for the journal on disk (w: "majority", j: true) on both.
import { readFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { Worker, isMainThread, parentPort, workerData } from "node:worker_threads";
import { MongoClient } from "mongodb";
import { random } from "./lib/both.js";
import { Platform, schema, invent, request, minute, D, DAY, HOUR, COUNTRIES, DEVICES } from "./platform.js";
const URI = "mongodb://127.0.0.1:27150/?replicaSet=ads", now = Date.UTC(2031, 2, 3, 9), RULES = 20_000, CAMPAIGNS = 2000, USERS = 30_000, AUCTIONS = 150_000, open = (n) => MongoClient.connect(URI, { maxPoolSize: n, writeConcern: { w: "majority", j: true } });
const event = (r, i) => ({ camp: r.int(0, CAMPAIGNS - 1), at: new Date(now + r.int(0, HOUR)), what: r.pick(["imps", "imps", "clicks"]), spend: r.int(1, 90), country: r.pick(COUNTRIES) });
/** Operations: how many clients, and what one of them does. Those that only read come first, so that both databases do them on the same documents. */
const OPS = {
  "Read one user": [16, async (p, r) => p.c("users").findOne({ _id: `u${r.int(0, USERS - 1)}` })],
  "Match a request against 20,000 rules": [8, async (p, r) => { const q = request(r, USERS, now); return p.candidates(q, await p.c("users").findOne({ _id: q.user })); }],
  ...Object.fromEntries([["board", "campaign board"], ["pacing", "pacing by hour with gaps filled"], ["whyLost", "why auctions were lost"], ["prices", "prices by device and country"], ["reach", "reach and frequency"], ["funnel", "funnel with five parts"]].map(([k, title]) => [`Report: ${title}`, [2, (p) => p.reports(new Date(now))[k]()]])),
  "Attribute late sales to clicks and views": [2, async (p, r, id) => { const s = Array.from({ length: 20 }, (_, i) => ({ _id: `${id}-${i}`, order: `${id}-${i}`, user: `u${r.skewed(USERS)}`, at: new Date(now), value: D("12.50"), state: "new" })), ids = s.map((x) => x._id); await p.c("conversions").insertMany(s); await p.attribute(new Date(now)); await p.c("conversions").updateMany({ _id: { $in: ids } }, { $set: { state: "done" } }); }],
  "Whole auction: match, hold budget, count cap, record": [8, (p, r, id) => p.bid(id, request(r, USERS, now))],
  "Hold budget, 16 clients on 4 campaigns": [16, (p, r) => p.hold(r.int(0, 3), 1, new Date(now))],
  "Count a view against the frequency cap (upsert)": [16, (p, r) => p.cap(`u${r.skewed(2000)}`, r.int(0, 30), { n: 1000, ms: DAY }, new Date(now))],
  "Win in a transaction, 8 clients on 20 campaigns": [8, async (p, r, id) => { const s = p.db.client.startSession(); try { return await s.withTransaction(async () => { const t = new Platform(p.db, { session: s }), camp = r.int(4, 23); await t.hold(camp, 1, new Date(now)); await t.cap(`u${r.int(0, 5000)}`, camp, { n: 1000, ms: DAY }, new Date(now)); await t.c("auctions").insertOne({ _id: `t${id}`, at: new Date(now), user: "ub", state: "held", won: { camp, price: 1 }, bids: [] }, { session: s }); }); } finally { await s.endSession(); } }],
  "Record 100 impressions (insertMany)": [8, (p, r, id) => p.c("impressions").insertMany(Array.from({ length: 100 }, (_, i) => ({ _id: `${id}-${i}`, at: new Date(now + i), camp: r.int(0, 1999), user: `u${r.int(0, USERS)}`, price: r.int(1, 900), q: { country: r.pick(COUNTRIES), device: r.pick(DEVICES) } })))],
  "Count 50 events (bulk upserts)": [8, (p, r) => p.count(Array.from({ length: 50 }, () => event(r)))],
  "bulkWrite of 40 mixed operations, some refused": [8, async (p, r, id) => { const ns = (c) => `ads.${c}`, ops = Array.from({ length: 10 }, (_, i) => [{ name: "insertOne", namespace: ns("clicks"), document: { _id: `${id}-${i}`, auction: `${id}-${i % 9}`, nonce: 1, user: `u${r.int(0, USERS)}`, camp: r.int(0, 1999), at: new Date(now) } }, { name: "updateOne", namespace: ns("stats"), filter: { _id: { camp: r.int(0, 1999), t: minute(now) } }, update: { $inc: { clicks: 1 } }, upsert: true }, { name: "updateOne", namespace: ns("rules"), filter: { _id: r.int(0, RULES - 1) }, update: { $set: { bid: r.int(20, 900) } } }, { name: "deleteOne", namespace: ns("caps"), filter: { _id: { u: `u${r.int(0, 2000)}`, c: r.int(0, 30) } } }]).flat(); try { await p.db.client.bulkWrite(ops, { ordered: false }); } catch (e) { if (e.writeErrors?.size !== 1) throw e; } }],
};
const WARM = 1, seconds = (name) => name.startsWith("Report") ? 8 : 4;
if (!isMainThread) {
  const { name, clients, seed } = workerData, client = await open(clients), p = new Platform(client.db("ads")), times = [], errors = {}; let n = 0; parentPort.postMessage("ready"); await new Promise((r) => parentPort.once("message", r));
  const begin = performance.now(), from = begin + WARM * 1000, end = from + seconds(name) * 1000;
  await Promise.all(Array.from({ length: clients }, async (_, i) => { const r = random(seed * 100 + i); for (;;) { const t = performance.now(); if (t > end) break; try { await OPS[name][1](p, r, `${seed}-${i}-${n++}`); const e = performance.now(); if (t >= from) times.push(e - t); } catch (e) { errors[e.message.slice(0, 80)] = (errors[e.message.slice(0, 80)] ?? 0) + 1; } } }));
  await client.close(); parentPort.postMessage({ times, errors }); parentPort.close();
} else if (process.argv[2] === "run") {
  const [, , , server, round] = process.argv, client = await open(8), db = client.db("ads"), r = random(7); await schema(db);
  const put = async (c, n, make) => { const jobs = []; for (let i = 0; i < n; i += 2000) { jobs.push(db.collection(c).insertMany(Array.from({ length: Math.min(2000, n - i) }, (_, j) => make(i + j)), { ordered: false })); if (jobs.length === 6) await Promise.all(jobs.splice(0)); } await Promise.all(jobs); };
  const load = performance.now(), w = invent(r, { campaigns: CAMPAIGNS, rules: RULES, users: USERS, now }); for (const c of w.campaigns) { c.budget.total = 2e9; c.budget.daily = c._id % 2 ? 1e9 : null; if (c._id < 24) { c.status = "active"; } }
  for (const [c, d] of Object.entries(w)) await put(c, d.length, (i) => d[i]);
  await put("auctions", AUCTIONS, (i) => { const camp = r.skewed(CAMPAIGNS), won = r.chance(.8); return { _id: i, at: new Date(now - r.int(0, 3 * DAY)), user: `u${r.skewed(USERS)}`, q: { country: r.pick(COUNTRIES), device: r.pick(DEVICES), cat: "news", w: 300, h: 250 }, bids: Array.from({ length: r.int(1, 5) }, (_, j) => ({ camp: j ? r.int(0, CAMPAIGNS - 1) : camp, bid: r.int(20, 900), why: j ? "lost" : won ? "won" : "cap" })), state: won ? "shown" : "none", ...(won && { won: { camp, rule: r.int(0, RULES - 1), price: r.int(10, 600) } }) }; });
  await put("clicks", 40_000, (i) => ({ _id: i, auction: i, nonce: 1, user: `u${r.skewed(USERS)}`, camp: r.skewed(CAMPAIGNS), at: new Date(now - r.int(0, 3 * DAY)) }));
  const seen = new Set(); await put("stats", 60_000, () => { let camp, t; do { camp = r.skewed(CAMPAIGNS); t = now - r.int(1, 4000) * 60_000; } while (seen.has(`${camp}/${t}`)); seen.add(`${camp}/${t}`); return { _id: { camp, t: new Date(t) }, imps: r.int(1, 50), clicks: r.int(0, 5), spend: r.int(1, 5000) }; });
  const out = (x) => console.log(JSON.stringify({ server, round: Number(round), ...x })); out({ op: "Load 300,000 documents with 16 indexes", seconds: (performance.now() - load) / 1000 });
  const inside = (c) => execFileSync("docker", ["exec", "ads-bench", "sh", "-c", c]).toString();
  const size = async (op) => {
    await client.db("admin").command({ fsync: 1 }); await new Promise((r) => setTimeout(r, 3000));
    const rss = Object.fromEntries([...inside("cat /proc/1/status").matchAll(/(VmRSS|RssAnon|RssFile|VmHWM):\s+(\d+)/g)].map((m) => [m[1], m[2] / 1024])); let documents = 0;
    for (const c of await db.listCollections({ type: "collection" }).toArray()) if (!c.name.startsWith("system")) documents += await db.collection(c.name).countDocuments();
    const journal = Number(inside("cd /data/db; du -sk journal 2>/dev/null || echo 0").split("\t")[0]) / 1024;
    out({ op, ...rss, disk: Number(inside("du -sk /data/db").split("\t")[0]) / 1024, journal, documents });
  };
  await size("size after the load");
  for (const [name, [clients]] of Object.entries(OPS)) {
    if (process.env.ONLY && !name.includes(process.env.ONLY)) continue;
    const threads = 2, ws = Array.from({ length: threads }, (_, i) => new Worker(new URL(import.meta.url), { workerData: { name, clients: clients / threads, seed: Number(round) * 10_000 + Object.keys(OPS).indexOf(name) * 10 + i } })), wait = () => Promise.all(ws.map((w) => new Promise((ok, no) => { w.once("message", ok); w.once("error", no); }))); await wait(); const done = wait(); ws.forEach((w) => w.postMessage("go"));
    const got = await done, times = got.flatMap((x) => x.times).sort((a, b) => a - b), errors = Object.assign({}, ...got.map((x) => x.errors));
    out({ op: name, clients, rate: times.length / seconds(name), median: times[times.length >> 1], p99: times[Math.floor(times.length * .99)], n: times.length, ...(Object.keys(errors).length && { errors }) });
  }
  await size("size at the end"); await client.close();
} else {
  const rows = readFileSync(process.argv[3], "utf8").trim().split("\n").map((x) => JSON.parse(x)), mid = (v) => { v = v.filter((x) => x !== undefined).sort((a, b) => a - b); return v.length % 2 ? v[v.length >> 1] : (v[v.length / 2 - 1] + v[v.length / 2]) / 2; }, f = (x) => x >= 100 ? Math.round(x).toLocaleString("en-US") : x >= 10 ? x.toFixed(1) : x.toFixed(2);
  console.log("| Operation | Clients | MongoDB, per second | KalkiDB, per second | KalkiDB is | MongoDB median / 99% (ms) | KalkiDB median / 99% (ms) | Spread of the ratio |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
  const of = (op, s, k) => rows.filter((x) => x.op === op && x.server === s).map((x) => x[k]);
  for (const op of new Set(rows.filter((x) => x.rate !== undefined).map((x) => x.op))) { const m = mid(of(op, "mongodb", "rate")), k = mid(of(op, "kalkidb", "rate")), t = (s) => `${f(mid(of(op, s, "median")))} / ${f(mid(of(op, s, "p99")))}`, ratios = of(op, "kalkidb", "rate").map((x, i) => x / of(op, "mongodb", "rate")[i]).sort((a, b) => a - b), say = (x) => x >= 1 ? `${f(x)}x faster` : `${f(1 / x)}x slower`; console.log(`| ${op} | ${rows.find((x) => x.op === op).clients} | ${f(m)} | ${f(k)} | **${say(k / m)}** | ${t("mongodb")} | ${t("kalkidb")} | ${f(ratios[0])} to ${f(ratios.at(-1))} |`); }
  for (const s of ["mongodb", "kalkidb"]) { console.log(s, "load", f(mid(rows.filter((x) => x.server === s && x.op.startsWith("Load")).map((x) => x.seconds))), "s"); for (const op of ["size after the load", "size at the end"]) console.log(" ", op, "(MB):", ["VmRSS", "RssAnon", "RssFile", "VmHWM", "disk", "journal", "documents"].map((k) => `${k} ${f(mid(of(op, s, k)))}`).join(", ")); }
  const e = rows.filter((x) => x.errors); if (e.length) console.log("errors", JSON.stringify(e.map((x) => [x.server, x.op, x.errors])).slice(0, 1500));
}
