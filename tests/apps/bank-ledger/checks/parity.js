// A month of a small bank, the same steps on both databases with the same ids and the same clock. Every answer, every error and in the
// end every document must be the same, to the last digit.
import { Bank } from "../src/bank.js";
import { createSchema, COLLECTIONS } from "../src/schema.js";
import { reports } from "../src/reports.js";
import { random } from "../src/random.js";
import { attempt, Differences } from "../src/compare.js";

export async function seed(bank, r, { customers = 30 } = {}) {
  const names = ["Asha Rao", "asha rao", "ÁSHA RAO", "José Núñez", "Jose Nunez", "Zoë", "zoe", "Øystein", "山田太郎", "Müller", "Mueller", "O'Neil"];
  const accounts = [];
  for (const c of ["INR", "USD", "EUR", "JPY", "KWD"]) for (const k of ["cash", "fx", "cards", "interest"])
    await bank.openAccount({ id: `house_${k}_${c}`, number: `0-${k}-${c}`, customerId: "bank", currency: c, kind: "house" });
  for (let i = 0; i < customers; i++) {
    const id = `cus${String(i).padStart(4, "0")}`;
    await bank.addCustomer({ id, name: `${r.pick(names)}${i > 11 ? " " + r.int(9) : ""}`, email: r.chance(0.7) ? `c${i}@example.com` : undefined, country: r.pick(["IN", "US", "DE"]) });
    for (let k = 0, n = 1 + r.int(3); k < n; k++) {
      const currency = r.pick(["INR", "INR", "USD", "EUR", "JPY", "KWD"]), a = { id: `acc${String(accounts.length).padStart(4, "0")}`, number: `1-${accounts.length}`, customerId: id, currency, kind: r.pick(["current", "savings"]), overdraft: r.chance(0.2) ? "500" : "0" };
      await bank.openAccount(a); accounts.push(a);
    }
  }
  return accounts;
}

export async function parity({ ours, theirs, seedNumber = 1, steps = 3000 }) {
  const d = new Differences();
  const sides = [], kinds = {};
  for (const cluster of [ours, theirs]) {
    const client = await cluster.connect(), r = random(seedNumber); let clock = Date.UTC(2026, 10, 1), n = 0;
    const bank = new Bank(client, { name: `parity${seedNumber}`, now: () => new Date(clock), id: (k) => `${k}_${String(++n).padStart(7, "0")}` });
    await createSchema(bank.db);
    sides.push({ client, bank, r, tick: () => { clock += r.int((30 * 86400e3 * 2) / steps); }, now: () => clock, holds: [], journals: [], keys: [] });
  }
  const both = async (what, work) => {
    const [a, b] = await Promise.all(sides.map((s) => attempt(() => work(s))));
    d.check(what, a, b); const k = what.replace(/[0-9]+|acc.*/g, "").trim() + (b?.error ? ` ! ${b.error} ${b.name ?? ""}` : ""); kinds[k] = (kinds[k] ?? 0) + 1; return [a, b];
  };
  const [accounts] = await Promise.all(sides.map((s) => seed(s.bank, s.r)));
  const r = random(seedNumber + 1000), byCurrency = (c) => accounts.filter((a) => a.currency === c), digits = { INR: 2, USD: 2, EUR: 2, JPY: 0, KWD: 3 };
  for (const a of accounts) await both(`first deposit ${a.id}`, ((amount) => (s) => s.bank.deposit({ key: `open-${a.id}`, to: a.id, amount, currency: a.currency }))(r.amount(20000, digits[a.currency])));
  for (let i = 0; i < steps; i++) {
    for (const s of sides) s.tick();
    const a = r.pick(accounts), b = r.pick(r.chance(0.9) ? byCurrency(a.currency) : accounts), amount = r.amount(r.chance(0.1) ? 50000 : 900, digits[a.currency]), key = `k${i}`, p = r.next();
    const keep = (what) => async (s) => { const x = await what(s); if (x.journalId) s.journals.push(x.journalId); if (x.holdId) s.holds.push(x.holdId); return x; };
    if (p < 0.35) { const t = { key, from: a.id, to: b.id, amount, currency: a.currency, memo: `m${i}`, tags: r.chance(0.3) ? ["rent", "home"] : [] }; await both(`${i} transfer`, keep((s) => s.bank.transfer(t))); if (r.chance(0.2)) await both(`${i} transfer again`, (s) => s.bank.transfer(t)); if (r.chance(0.05)) await both(`${i} key reused`, (s) => s.bank.transfer({ ...t, amount: "1" })); }
    else if (p < 0.45) await both(`${i} deposit`, keep((s) => s.bank.deposit({ key, to: a.id, amount, currency: a.currency })));
    else if (p < 0.52) await both(`${i} withdraw`, keep((s) => s.bank.withdraw({ key, from: a.id, amount, currency: a.currency })));
    else if (p < 0.62) { const o = r.pick(accounts), rate = (r.int(1e6) / 10007).toPrecision(9); await both(`${i} exchange`, keep((s) => s.bank.exchange({ key, from: a.id, to: o.id, amount, sell: a.currency, buy: o.currency, rate }))); }
    else if (p < 0.74) await both(`${i} authorize`, keep((s) => s.bank.authorize({ key, accountId: a.id, amount, currency: a.currency, merchant: `shop${i % 7}` })));
    else if (p < 0.82) { const h = r.int(1e6); await both(`${i} capture`, (s) => s.bank.capture({ key, holdId: s.holds[h % s.holds.length] ?? "none", amount: "1" })); }
    else if (p < 0.86) { const j = r.int(1e6); await both(`${i} reverse`, (s) => s.bank.reverse({ key, journalId: s.journals[j % s.journals.length] ?? "none" })); }
    else if (p < 0.88) { const items = [...new Set(Array.from({ length: 12 }, () => r.pick(byCurrency(a.currency)).id))].filter((x) => x !== a.id).map((to) => ({ to, amount: r.amount(50, digits[a.currency]) })); if (r.chance(0.2)) items.push({ to: "nobody", amount: "1" }); if (items.length) await both(`${i} payroll`, (s) => s.bank.payroll({ key, from: a.id, currency: a.currency, items })); }
    else if (p < 0.90) { await both(`${i} freeze`, (s) => s.bank.setStatus(a.id, "active", "frozen")); if (r.chance(0.8)) await both(`${i} thaw`, (s) => s.bank.setStatus(a.id, "frozen", "active")); }
    else if (p < 0.91) await both(`${i} close`, (s) => s.bank.closeAccount(a.id));
    else if (p < 0.92) await both(`${i} expire`, (s) => s.bank.expireHolds());
    else if (p < 0.94) await both(`${i} bad document`, (s) => s.bank.accounts.updateOne({ _id: a.id }, r.pick([{ $set: { balance: 1.5 } }, { $inc: { held: -1e9 } }, { $set: { status: "gone" } }, { $unset: { seq: "" } }].slice(i % 4, i % 4 + 1))));
    else if (p < 0.95) await both(`${i} number taken`, (s) => s.bank.openAccount({ id: `dup${i}`, number: "1-0", customerId: "cus0000", currency: "INR" }));
    else await report(i, a);
  }
  async function report(i, a) {
    const from = new Date(Date.UTC(2026, 10, 1 + r.int(20))), args = { accountId: a.id, from, to: new Date(+from + 10 * 86400e3), name: r.pick(["ASHA RAO", /^jos/i, { $gte: "m" }, "zoe"]), skip: r.int(4) }, name = r.pick(Object.keys(reports));
    await both(`${i} report ${name}`, (s) => reports[name](s.bank, args));
  }
  for (let day = 1; day <= 30; day++) for (let k = 0; k < 2; k++) await both(`accrue ${day}`, (s) => s.bank.accrue(`2026-11-${String(day).padStart(2, "0")}`, "3.75"));
  await both("statements", (s) => s.bank.monthlyStatements("2026-11"));
  for (const a of accounts) for (const name of Object.keys(reports)) if (a === accounts[0] || /statement|counterparties/.test(name)) await both(`end report ${name} ${a.id}`, (s) => reports[name](s.bank, { accountId: a.id, from: new Date(0), to: new Date(Date.UTC(2027, 1)), name: "asha rao" }));
  for (const c of COLLECTIONS) await both(`all of ${c}`, (s) => s.bank[c]?.find().sort({ _id: 1 }).toArray());
  for (const s of sides) {
    const wrong = [...await reports.reconcile(s.bank), ...await reports.unbalancedJournals(s.bank)];
    if (wrong.length) d.list.push({ what: `books do not balance on ${s === sides[0] ? "KalkiDB" : "MongoDB"}`, wrong });
    await s.client.close();
  }
  return { name: `parity, seed ${seedNumber}`, kinds, same: d.same, differences: d.list };
}
