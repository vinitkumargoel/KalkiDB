// The bank keeps paying while its server is killed, or while the primary of three servers is killed, stopped for a while or told to step
// down. Whoever got no answer asks again with the same key. In the end every answered payment must be there, once, and the books balance.
import { setUp, request, audit, EXPECTED } from "./load.js";
import { random } from "../src/random.js";
import { reports } from "../src/reports.js";
import { sleep } from "../src/servers.js";
import { MongoClient } from "mongodb";
import net from "node:net";

/** Stands between the bank and the server, and when `state.on` ends connections: before the request goes on, or before its answer comes back. */
async function cutter(port, r, state) {
  const server = net.createServer((a) => {
    const b = net.connect(port, "127.0.0.1"); const end = () => { a.destroy(); b.destroy(); };
    a.on("error", end).on("close", end); b.on("error", end).on("close", end);
    a.on("data", (x) => { if (state.on && r.chance(0.01)) { state.cuts++; return end(); } b.write(x); });
    b.on("data", (x) => { if (state.on && r.chance(0.01)) { state.cuts++; return end(); } a.write(x); });
  });
  await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
  return server;
}

export async function crash({ kind, cluster, seedNumber = 1, rounds = 5, workers = 12, ways = ["kill"] }) {
  const cut = { on: false, cuts: 0 }, proxy = ways.includes("cut") && await cutter(cluster.members[0].port, random(seedNumber + 5), cut);
  const client = proxy ? await new MongoClient(`mongodb://127.0.0.1:${proxy.address().port}/?directConnection=true`, { maxPoolSize: 60 }).connect() : await cluster.connect({ maxPoolSize: 60, socketTimeoutMS: 15000 }), { bank, ids } = await setUp(client, `crash${seedNumber}`), done = new Map(), wrong = [], retried = {}, outages = [];
  let stop = false, pays = 0, last = Date.now(), gap = 0;
  const work = Promise.all(Array.from({ length: workers }, async (_, w) => {
    const r = random(seedNumber * 1000 + w), state = { holds: [], journals: [] };
    for (let i = 0; !stop; i++) {
      const [op, args] = request(r, ids, `w${w}-${i}`, state);
      for (let tries = 0; ; tries++) {
        try {
          const a = await bank[op](args); done.set(args.key, a); pays++; gap = Math.max(gap, Date.now() - last); last = Date.now();
          if (a.holdId) state.holds.push(a.holdId); if (a.journalId && op === "transfer") state.journals.push(a.journalId);
          break;
        } catch (e) {
          if (e.name === "BankError" && EXPECTED.has(e.code)) break;
          const what = `${e.name} ${e.code ?? ""} ${String(e.message).slice(0, 90)}`.replace(/127[\d.:]+|\d{4,}/g, "#"); retried[what] = (retried[what] ?? 0) + 1;
          if (tries > 100) { wrong.push(["a payment never got through", { op, args, what }]); break; }
          await sleep(50);
        }
      }
    }
  }));
  const r = random(seedNumber);
  for (let i = 0; i < rounds; i++) {
    await sleep(700 + r.int(900));
    const way = ways[i % ways.length], m = await cluster.writable(); gap = 0; last = Date.now(); const n = pays;
    if (way === "cut") { cut.on = true; await sleep(3000); cut.on = false; }
    else if (way === "stepdown") { const c = await cluster.connect(); await c.db("admin").command({ replSetStepDown: 5, secondaryCatchUpPeriodSecs: 2 }).catch(() => {}); await c.close(); }
    else if (way === "pause") { m.child.kill("SIGSTOP"); await sleep(4000); m.child.kill("SIGCONT"); }
    else { await m.kill(way === "stop" ? "SIGTERM" : "SIGKILL"); if (cluster.members.length > 1) await sleep(2500); m.start(); }
    await cluster.writable(); for (const stopAt = Date.now() + 40000; pays < n + 30 && Date.now() < stopAt;) await sleep(20);
    if (pays < n + 30) wrong.push(["no payments after the outage", { way, i }]);
    outages.push(`${way} ${gap} ms`);
  }
  stop = true; await work;
  // a last restart of everything, then the books; on a set every member must hold the same
  if (cluster.members.length === 1) { await cluster.members[0].kill(); cluster.members[0].start(); }
  await cluster.writable(); await bank.db.collection("mark").insertOne({}, { writeConcern: { w: cluster.members.length } });
  wrong.push(...await audit(bank, done));
  if (cluster.members.length > 1) {
    const hashes = [];
    for (const m of cluster.members) { const { MongoClient } = await import("mongodb"); const c = await new MongoClient(`mongodb://127.0.0.1:${m.port}/?directConnection=true`).connect(); const h = await c.db(bank.db.databaseName).command({ dbHash: 1 }); hashes.push(h.md5); await c.close(); }
    if (new Set(hashes).size > 1) wrong.push(["members differ", hashes]);
  }
  for (const m of cluster.members) if (/panicked/.test(m.log())) wrong.push(["the server panicked", m.log().match(/.*panicked.*\n.*/)[0]]);
  await client.close(); proxy && proxy.close();
  return { name: `${ways.join(", ")} with ${cluster.members.length} member(s), ${kind}`, wrong, numbers: { answered: done.size, outages, ...(proxy && { cuts: cut.cuts }), retried } };
}
