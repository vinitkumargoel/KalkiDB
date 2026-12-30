// The bank. Every payment is one transaction: the idempotency record, the balances, the journal, one entry for each account, and the outbox.
import { createHash } from "node:crypto";
import { toDecimal, toMinor } from "./money.js";

export class BankError extends Error { constructor(code, message = code) { super(message); this.name = "BankError"; this.code = code; } }
const TXN = { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" }, readPreference: "primary" };
const AFTER = { returnDocument: "after" };

export class Bank {
  /** `now` and `id` can be given, so that two databases get the same documents. */
  constructor(client, { name = "bank", now = () => new Date(), id } = {}) {
    this.client = client; this.db = client.db(name); this.now = now;
    let n = 0; const run = Math.random().toString(36).slice(2, 8);
    this.id = id ?? ((kind) => `${kind}_${run}_${++n}`);
    for (const c of ["customers", "accounts", "journals", "entries", "holds", "outbox", "payments", "accruals", "statements"]) this[c] = this.db.collection(c);
    this.attempts = 0; this.payments_ = 0;
  }

  // ---- customers and accounts
  async addCustomer({ id, name, email, country = "IN", kyc = "verified" }) {
    const doc = { _id: id ?? this.id("cus"), name, ...(email && { email }), country, kyc, since: this.now() };
    await this.customers.insertOne(doc); return doc;
  }
  async openAccount({ id, number, customerId, currency, kind = "current", overdraft = "0" }) {
    const zero = toDecimal(0n, currency);
    const doc = { _id: id ?? this.id("acc"), number, customerId, currency, kind, status: "active", balance: zero, held: zero, overdraft: toDecimal(toMinor(overdraft, currency), currency), seq: 0, openedAt: this.now() };
    await this.accounts.insertOne(doc, { writeConcern: { w: "majority" } }); return doc;
  }
  setStatus(id, from, to) { return this.accounts.findOneAndUpdate({ _id: id, status: from }, { $set: { status: to }, $currentDate: {} , $push: { history: { $each: [{ from, to, at: this.now() }], $slice: -5 } } }, AFTER); }
  async closeAccount(id) {
    const r = await this.accounts.updateOne({ _id: id, status: "active", balance: 0, held: 0 }, { $set: { status: "closed", closedAt: this.now() } });
    if (!r.matchedCount) throw new BankError("NOT_EMPTY"); return r;
  }

  // ---- payments
  /** Runs `work` once for each key, however often it is asked for. */
  async once(key, request, work) {
    const hash = createHash("sha256").update(JSON.stringify(request)).digest("hex");
    const earlier = async () => {
      const p = await this.payments.findOne({ _id: key }, { readConcern: { level: "majority" } });
      if (p && p.hash !== hash) throw new BankError("KEY_REUSED");
      return p && { ...p.result, replayed: true };
    };
    const session = this.client.startSession();
    this.payments_++;
    try {
      return await session.withTransaction(async () => {
        this.attempts++;
        await this.payments.insertOne({ _id: key, hash, at: this.now() }, { session });
        const result = await work(session);
        await this.payments.updateOne({ _id: key }, { $set: { result } }, { session });
        return result;
      }, TXN);
    } catch (e) {
      if (e.code === 11000 && e.keyPattern?._id && e.keyValue?._id === key) { const p = await earlier(); if (p) return p; }
      throw e;
    } finally { await session.endSession(); }
  }

  async move(session, accountId, currency, minor, { release = 0n, force = false } = {}) {
    const amount = toDecimal(minor, currency), filter = { _id: accountId, currency, status: "active" };
    if (minor < 0n && !force) filter.$expr = { $gte: [{ $add: ["$balance", "$overdraft", { $multiply: ["$held", -1] }, toDecimal(release, currency)] }, toDecimal(-minor, currency)] };
    const inc = { balance: amount, seq: 1, ...(release && { held: toDecimal(-release, currency) }) };
    const account = await this.accounts.findOneAndUpdate(filter, { $inc: inc }, { session, ...AFTER, projection: { balance: 1, seq: 1, currency: 1 } });
    if (account) return { accountId, amount, currency, seq: account.seq, balance: account.balance };
    const found = await this.accounts.findOne({ _id: accountId }, { session });
    throw new BankError(!found ? "NO_ACCOUNT" : found.currency !== currency ? "WRONG_CURRENCY" : found.status !== "active" ? "NOT_ACTIVE" : "INSUFFICIENT_FUNDS");
  }

  async post(session, type, lines, more = {}) {
    const journalId = this.id("jrn"), at = this.now(), sums = {};
    for (const l of lines) sums[l.currency] = (sums[l.currency] ?? 0n) + toMinor(l.amount, l.currency);
    if (Object.values(sums).some((s) => s !== 0n)) throw new BankError("UNBALANCED");
    const { tags = [], ...rest } = more;
    await this.journals.insertOne({ _id: journalId, type, at, lines: lines.map(({ accountId, amount, currency }) => ({ accountId, amount, currency })), ...rest }, { session });
    await this.entries.insertMany(lines.map((l) => ({ _id: `${l.accountId}/${l.seq}`, journalId, type, at, tags, ...l })), { session, ordered: true });
    await this.outbox.insertOne({ _id: `evt_${journalId}`, journalId, type, at, sent: false, count: lines.length }, { session });
    return { journalId, balances: Object.fromEntries(lines.map((l) => [l.accountId, l.balance.toString()])) };
  }

  transfer({ key, from, to, amount, currency, type = "transfer", memo, tags, force }) {
    const minor = toMinor(amount, currency);
    if (minor <= 0n) throw new BankError("BAD_AMOUNT");
    if (from === to) throw new BankError("SAME_ACCOUNT");
    return this.once(key, { from, to, amount, currency, type, memo }, async (s) => {
      const lines = [await this.move(s, from, currency, -minor, { force }), await this.move(s, to, currency, minor)];
      return this.post(s, type, lines, { ...(memo && { memo }), tags });
    });
  }
  deposit(p) { return this.transfer({ ...p, from: `house_cash_${p.currency}`, type: "deposit", force: true }); }
  withdraw(p) { return this.transfer({ ...p, to: `house_cash_${p.currency}`, type: "withdrawal" }); }

  /** Changes money: four lines through the bank's own accounts. The server rounds, half to even. */
  exchange({ key, from, to, amount, sell, buy, rate }) {
    const minor = toMinor(amount, sell);
    return this.once(key, { from, to, amount, sell, buy, rate }, async (s) => {
      const digits = toDecimal(0n, buy).toString().split(".")[1]?.length ?? 0;
      const [quote] = await this.accounts.aggregate([{ $match: { _id: to } }, { $project: { bought: { $toString: { $round: [{ $multiply: [toDecimal(minor, sell), { $toDecimal: rate }] }, digits] } } } }], { session: s }).toArray();
      if (!quote) throw new BankError("NO_ACCOUNT");
      const got = toMinor(quote.bought, buy);
      if (got <= 0n) throw new BankError("BAD_AMOUNT");
      const lines = [await this.move(s, from, sell, -minor), await this.move(s, `house_fx_${sell}`, sell, minor), await this.move(s, `house_fx_${buy}`, buy, -got, { force: true }), await this.move(s, to, buy, got)];
      return this.post(s, "fx", lines, { rate, tags: ["fx"] });
    });
  }

  /** One debit and many credits, all or none. */
  payroll({ key, from, currency, items }) {
    const total = items.reduce((a, i) => a + toMinor(i.amount, currency), 0n);
    return this.once(key, { from, currency, items }, async (s) => {
      const debit = await this.move(s, from, currency, -total);
      const r = await this.accounts.bulkWrite(items.map((i) => ({ updateOne: { filter: { _id: i.to, currency, status: "active" }, update: { $inc: { balance: toDecimal(toMinor(i.amount, currency), currency), seq: 1 } } } })), { session: s, ordered: false });
      if (r.matchedCount !== items.length) throw new BankError("NO_ACCOUNT", `${r.matchedCount} of ${items.length} accounts`);
      const after = new Map((await this.accounts.find({ _id: { $in: items.map((i) => i.to) } }, { session: s }).toArray()).map((a) => [a._id, a]));
      const credits = items.map((i) => ({ accountId: i.to, amount: toDecimal(toMinor(i.amount, currency), currency), currency, seq: after.get(i.to).seq, balance: after.get(i.to).balance }));
      return this.post(s, "payroll", [debit, ...credits], { tags: ["salary"] });
    });
  }

  reverse({ key, journalId }) {
    return this.once(key, { journalId }, async (s) => {
      const j = await this.journals.findOne({ _id: journalId, type: { $ne: "reversal" } }, { session: s });
      if (!j) throw new BankError("NO_JOURNAL");
      const lines = [];
      for (const l of j.lines) lines.push(await this.move(s, l.accountId, l.currency, -toMinor(l.amount, l.currency), { force: l.accountId.startsWith("house") }));
      try { return await this.post(s, "reversal", lines, { reverses: journalId }); }
      catch (e) { if (e.code === 11000 && e.keyPattern?.reverses) throw new BankError("ALREADY_REVERSED"); throw e; }
    });
  }

  // ---- card payments: a hold first, the money later
  authorize({ key, accountId, amount, currency, merchant, ttlMs = 7 * 86400e3 }) {
    const minor = toMinor(amount, currency), a = toDecimal(minor, currency);
    return this.once(key, { accountId, amount, currency, merchant }, async (s) => {
      const r = await this.accounts.updateOne({ _id: accountId, currency, status: "active", $expr: { $gte: [{ $subtract: [{ $add: ["$balance", "$overdraft"] }, "$held"] }, a] } }, [{ $set: { held: { $add: ["$held", a] } } }], { session: s });
      if (!r.modifiedCount) throw new BankError("DECLINED");
      const holdId = this.id("hold");
      await this.holds.insertOne({ _id: holdId, accountId, amount: a, currency, merchant, status: "open", at: this.now(), expiresAt: new Date(+this.now() + ttlMs) }, { session: s });
      return { holdId };
    });
  }
  capture({ key, holdId, amount }) {
    return this.once(key, { holdId, amount }, async (s) => {
      const h = await this.holds.findOneAndUpdate({ _id: holdId, status: "open" }, { $set: { status: "captured", captured: amount } }, { session: s });
      if (!h) throw new BankError("NO_HOLD");
      const minor = toMinor(amount, h.currency), held = toMinor(h.amount, h.currency);
      if (minor > held) throw new BankError("TOO_MUCH");
      const lines = [await this.move(s, h.accountId, h.currency, -minor, { release: held }), await this.move(s, `house_cards_${h.currency}`, h.currency, minor)];
      return this.post(s, "capture", lines, { holdId, tags: ["card", h.merchant] });
    });
  }
  async expireHolds(at = this.now()) {
    let n = 0;
    for await (const h of this.holds.find({ status: "open", expiresAt: { $lte: at } }).sort({ expiresAt: 1, _id: 1 })) {
      const session = this.client.startSession();
      try {
        n += await session.withTransaction(async () => {
          const r = await this.holds.updateOne({ _id: h._id, status: "open" }, { $set: { status: "expired" } }, { session });
          if (r.modifiedCount) await this.accounts.updateOne({ _id: h.accountId }, { $inc: { held: toDecimal(-toMinor(h.amount, h.currency), h.currency) } }, { session });
          return r.modifiedCount;
        }, TXN);
      } finally { await session.endSession(); }
    }
    return n;
  }

  // ---- end of day
  /** Interest for one day into `accruals`; asking twice changes nothing. */
  async accrue(day, percent) {
    await this.accounts.aggregate([
      { $match: { kind: "savings", status: "active", balance: { $gt: 0 } } },
      { $project: { _id: { $concat: ["$_id", ":", day] }, accountId: "$_id", day: { $literal: day }, currency: 1, base: "$balance", interest: { $round: [{ $divide: [{ $multiply: ["$balance", { $toDecimal: percent }] }, 36500] }, 8] } } },
      { $merge: { into: "accruals", on: "_id", whenMatched: "keepExisting", whenNotMatched: "insert" } },
    ]).toArray();
  }
  monthlyStatements(month) {
    return this.entries.aggregate([
      { $match: { $expr: { $eq: [{ $dateToString: { date: "$at", format: "%Y-%m", timezone: "Asia/Kolkata" } }, month] } } },
      { $sort: { accountId: 1, seq: 1 } },
      { $group: { _id: { account: "$accountId", month }, opening: { $first: { $subtract: ["$balance", "$amount"] } }, closing: { $last: "$balance" }, credits: { $sum: { $max: ["$amount", 0] } }, debits: { $sum: { $min: ["$amount", 0] } }, count: { $sum: 1 }, largest: { $maxN: { n: 3, input: "$amount" } } } },
      { $set: { ok: { $eq: [{ $add: ["$opening", "$credits", "$debits"] }, "$closing"] } } },
      { $merge: { into: "statements", whenMatched: "replace" } },
    ]).toArray();
  }
}
