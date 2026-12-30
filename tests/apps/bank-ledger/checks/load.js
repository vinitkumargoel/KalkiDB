// Many tellers at once on few accounts, some payments sent twice at the same time, with a reader that checks the books in snapshots and a
// consumer of the change stream that keeps its own balances. KalkiDB and MongoDB each get it alone; the rules must hold on both.
import { Bank } from "../src/bank.js";
import { createSchema } from "../src/schema.js";
import { reports } from "../src/reports.js";
import { random } from "../src/random.js";
import { toMinor } from "../src/money.js";
import { sleep } from "../src/servers.js";

export const EXPECTED = new Set(["INSUFFICIENT_FUNDS", "DECLINED", "NO_HOLD", "TOO_MUCH", "ALREADY_REVERSED", "NOT_ACTIVE"]);
const key = (o) => o && Object.fromEntries(Object.entries(o).filter(([k]) => k !== "replayed"));

export async function setUp(client, name, { accounts = 12, workers = 1 } = {}) {
  const bank = new Bank(client, { name });
  await createSchema(bank.db);
  for (const k of ["cash", "cards"]) for (let i = 0; i < 1; i++) await bank.openAccount({ id: `house_${k}_INR`, number: `0-${k}`, customerId: "bank", currency: "INR", kind: "house" });
  const ids = [];
  for (let i = 0; i < accounts; i++) { const id = `acc${i}`; await bank.openAccount({ id, number: `1-${i}`, customerId: `c${i}`, currency: "INR", overdraft: i % 4 ? "0" : "100" }); await bank.deposit({ key: `open${i}`, to: id, amount: "1000", currency: "INR" }); ids.push(id); }
  return { bank, ids };
}

/** One random request that can be sent again. */
export function request(r, ids, k, state) {
  const from = r.pick(ids), to = r.pick(ids.filter((x) => x !== from)), amount = r.amount(120), p = r.next(), c = { currency: "INR" };
  if (p < 0.6) return ["transfer", { key: k, from, to, amount, ...c }];
  if (p < 0.7) return ["authorize", { key: k, accountId: from, amount, merchant: "shop", ...c }];
  if (p < 0.8 && state.holds.length) return ["capture", { key: k, holdId: state.holds.shift(), amount: "0.50" }];
  if (p < 0.85 && state.journals.length) return ["reverse", { key: k, journalId: r.pick(state.journals) }];
  if (p < 0.9) return ["payroll", { key: k, from, items: ids.filter((x) => x !== from).slice(0, 6).map((to) => ({ to, amount: "1.25" })), ...c }];
  return ["deposit", { key: k, to: from, amount, ...c }];
}

/** What must hold whatever happened. `done` maps the key of each answered payment to its answer. */
export async function audit(bank, done, options) {
  const wrong = [];
  for (const x of await reports.reconcile(bank, null, options)) wrong.push(["balance is not the sum of the entries", x]);
  for (const x of await reports.unbalancedJournals(bank, null, options)) wrong.push(["journal does not balance", x]);
  for (const t of await reports.trialBalance(bank)) if (toMinor(t.total, t._id) !== 0n) wrong.push(["money appeared or vanished", t]);
  for (const a of await bank.accounts.find({ kind: { $ne: "house" }, $expr: { $lt: [{ $add: ["$balance", "$overdraft"] }, 0] } }).toArray()) wrong.push(["below the overdraft", a]);
  const stored = new Map((await bank.payments.find().toArray()).map((p) => [p._id, p]));
  for (const [k, result] of done) if (JSON.stringify(key(result)) !== JSON.stringify(stored.get(k)?.result)) wrong.push(["an answered payment is lost or changed", { k, result, stored: stored.get(k) ?? null }]);
  const journals = new Set((await bank.journals.find().project({ _id: 1 }).toArray()).map((j) => j._id));
  for (const p of stored.values()) if (p.result?.journalId && !journals.delete(p.result.journalId)) wrong.push(["payment without its journal", p]);
  if (journals.size) wrong.push(["journals without a payment", [...journals].slice(0, 5)]);
  const n = { journals: await bank.journals.countDocuments(), outbox: await bank.outbox.countDocuments() };
  if (n.journals !== n.outbox) wrong.push(["outbox and journals differ", n]);
  for (const c of await bank.db.listCollections({}, { nameOnly: true }).toArray()) { const v = await bank.db.command({ validate: c.name, full: true }); if (!v.valid) wrong.push([`validate ${c.name}`, v]); }
  return wrong;
}

export async function load({ kind, cluster, seedNumber = 1, seconds = 8, workers = 24 }) {
  const client = await cluster.connect({ maxPoolSize: 100 }), { bank, ids } = await setUp(client, `load${seedNumber}`), wrong = [], done = new Map(), refused = {}, times = [];
  const followed = new Map(ids.map((i) => [i, 100000n])), stream = bank.entries.watch([{ $match: { operationType: "insert" } }], { fullDocument: "updateLookup" });
  let events = 0, following = true; const seen = new Map();
  await stream.tryNext();
  const follower = (async () => {
    while (following) {
      const e = await stream.tryNext(); if (!e) { await sleep(5); continue; }
      const x = e.fullDocument; events++;
      if (seen.has(x.accountId) && x.seq !== seen.get(x.accountId) + 1) wrong.push(["change stream out of order", { account: x.accountId, before: seen.get(x.accountId), seq: x.seq }]);
      seen.set(x.accountId, x.seq); if (followed.has(x.accountId)) followed.set(x.accountId, followed.get(x.accountId) + toMinor(x.amount, "INR"));
    }
  })();
  const end = Date.now() + seconds * 1000, before = { a: bank.attempts, p: bank.payments_ };
  let audits = 0;
  const auditor = (async () => {
    while (Date.now() < end) {
      const s = client.startSession({ snapshot: true });
      try { const x = [...await reports.reconcile(bank, null, { session: s }), ...await reports.unbalancedJournals(bank, null, { session: s })]; audits++; if (x.length) wrong.push(["a snapshot shows half a payment", x[0]]); }
      catch (e) { refused[`audit: ${e.message}`] = (refused[`audit: ${e.message}`] ?? 0) + 1; }
      finally { await s.endSession(); }
      await sleep(100);
    }
  })();
  await Promise.all(Array.from({ length: workers }, async (_, w) => {
    const r = random(seedNumber * 1000 + w), state = { holds: [], journals: [] };
    for (let i = 0; Date.now() < end; i++) {
      const [op, args] = request(r, ids, `w${w}-${i}`, state), t = performance.now();
      const send = () => bank[op](args).catch((e) => ({ failed: e.name === "BankError" ? e.code : `${e.name} ${e.code}: ${e.message}` }));
      const answers = await Promise.all(Array.from({ length: r.chance(0.1) ? 3 : 1 }, send));
      times.push(performance.now() - t);
      const good = answers.filter((a) => !a.failed), a = good[0];
      if (good.some((x) => JSON.stringify(key(x)) !== JSON.stringify(key(a)))) wrong.push(["one key, two answers", answers]);
      if (good.filter((x) => !x.replayed).length > 1) wrong.push(["one key, done twice", answers]);
      if (a) { done.set(args.key, a); if (a.holdId) state.holds.push(a.holdId); if (a.journalId && op === "transfer") state.journals.push(a.journalId); }
      for (const x of answers) if (x.failed) { refused[x.failed] = (refused[x.failed] ?? 0) + 1; if (!EXPECTED.has(x.failed)) wrong.push(["unexpected error", x.failed]); }
    }
  }));
  await auditor;
  const total = await bank.entries.countDocuments({ seq: { $gt: 0 } });
  const opened = 2 * ids.length;
  for (const stop = Date.now() + 15000; events < total - opened && Date.now() < stop;) await sleep(20);
  following = false; await follower; await stream.close();
  if (events !== total - opened) wrong.push(["change stream missed or repeated entries", { events, entries: total - opened }]);
  for (const a of await bank.accounts.find({ _id: { $in: ids } }).toArray()) if (toMinor(a.balance, "INR") !== followed.get(a._id)) wrong.push(["change stream leads to another balance", { a, followed: String(followed.get(a._id)) }]);
  wrong.push(...await audit(bank, done));
  times.sort((a, b) => a - b); const at = (q) => +times[Math.floor(times.length * q)].toFixed(1);
  await client.close();
  return { name: `load, ${workers} tellers, ${kind}`, wrong, numbers: { paymentsPerSecond: Math.round(done.size / seconds), attemptsPerPayment: +((bank.attempts - before.a) / (bank.payments_ - before.p)).toFixed(2), ms50: at(0.5), ms99: at(0.99), msMax: at(0.9999), audits, streamEvents: events, refused } };
}
