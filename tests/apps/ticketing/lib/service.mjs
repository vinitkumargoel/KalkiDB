// What the box office does. Every rule that must hold is kept by the database: transactions, conditional updates and unique indexes.
import { ObjectId } from "mongodb";
import { D } from "./schema.mjs";

export class Refused extends Error { constructor(why) { super(why); this.why = why; } }
const TX = { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" }, readPreference: "primary" };

export class BoxOffice {
  constructor(client, db, o) { this.client = client; this.db = db; this.holdMs = o.holdMs ?? 3000; this.provider = o.provider; this.name = o.name ?? "app"; this.c = n => db.collection(n); this.stats = { transactions: 0, attempts: 0 }; }
  now() { return new Date(); }
  async tx(work, options = TX) {
    const s = this.client.startSession({ causalConsistency: true }); this.stats.transactions++;
    try { return await s.withTransaction(async () => { this.stats.attempts++; return work(s); }, options); } finally { await s.endSession(); }
  }

  // ---- the waiting queue
  async join(eventId, userId) {
    const { n } = await this.c("counters").findOneAndUpdate({ _id: `queue:${eventId}` }, { $inc: { n: 1 } }, { returnDocument: "after" });
    try { await this.c("queue").insertOne({ eventId, userId, pos: n, state: "waiting", joinedAt: this.now() }); } catch (e) { if (e.code !== 11000) throw e; }
    return this.c("queue").findOne({ eventId, userId });
  }
  leave(eventId, userId) { return this.c("queue").updateOne({ eventId, userId, state: { $in: ["waiting", "admitted"] } }, { $set: { state: "left" }, $unset: { until: "" } }); }
  async admit(eventId, atOnce) {
    const now = this.now(); let let_in = 0;
    await this.c("queue").updateMany({ eventId, state: "admitted", until: { $lt: now } }, { $set: { state: "timed_out" }, $unset: { until: "" } });
    const inside = await this.c("queue").countDocuments({ eventId, state: "admitted" });
    for (let i = inside; i < atOnce; i++) {
      const q = await this.c("queue").findOneAndUpdate({ eventId, state: "waiting" }, { $set: { state: "admitted", until: new Date(+now + 8000) }, $currentDate: { admittedAt: true } }, { sort: { pos: 1 }, returnDocument: "after" });
      if (!q) break; let_in++;
    }
    return let_in;
  }

  // ---- holds
  async hold(eventId, userId, section, n, pick) {
    const _id = new ObjectId(), expiresAt = new Date(+this.now() + this.holdMs);
    return this.tx(async session => {
      const inside = await this.c("queue").findOne({ eventId, userId, state: "admitted" }, { session }); if (!inside) throw new Refused("not admitted");
      if (await this.c("holds").findOne({ eventId, userId, status: "active" }, { session })) throw new Refused("has a hold already");     // so the insert below can only clash with a newer one, and that is a conflict to retry
      const stock = await this.c("inventory").findOneAndUpdate({ _id: `${eventId}:${section}`, available: { $gte: n } }, { $inc: { available: -n, held: n } }, { session, returnDocument: "after" });
      if (!stock) throw new Refused("sold out");
      let seats = [];
      if (!stock.standing) {
        const free = await this.c("seats").find({ eventId, section, status: "available" }, { session, sort: { row: 1, num: 1 }, projection: { row: 1, num: 1 } }).limit(60).toArray();
        const runs = free.flatMap((s, i) => free.slice(i, i + n).length === n && free[i + n - 1].row === s.row && free[i + n - 1].num === s.num + n - 1 ? [free.slice(i, i + n)] : []);
        seats = (runs.length ? pick(runs) : free.slice(0, n)).map(s => s._id);
        if (seats.length < n) throw new Error(`BROKEN: inventory says ${stock.available + n} free, but only ${free.length} seats found in ${eventId}:${section}`);
        const r = await this.c("seats").updateMany({ _id: { $in: seats }, status: "available" }, { $set: { status: "held", holdId: _id }, $inc: { v: 1 } }, { session });
        if (r.modifiedCount !== n) throw new Error(`BROKEN: ${n} seats read as free in this snapshot, ${r.modifiedCount} changed`);
      }
      const hold = { _id, eventId, userId, section, n, seats, status: "active", createdAt: this.now(), expiresAt, price: stock.price };
      await this.c("holds").insertOne(hold, { session });
      return hold;
    });
  }
  // The same customer in two tabs, one for each of two sections, both of which hold seats and give them back. Returns the errors that reached a tab.
  async twoTabs(eventId, userId, pick) {
    const wrong = [], tab = async section => { for (let i = 0; i < 3; i++) try { const h = await this.hold(eventId, userId, section, 1, pick); await this.release(h._id, "active", "released"); } catch (e) { if (e.code === 11000) wrong.push(e.message); else if (!(e instanceof Refused)) throw e; } };
    await Promise.all([tab("FLOOR"), tab("B")]); return wrong;
  }
  async release(holdId, from, to) {       // back to stock: the hold ran out, was given back or could not be paid
    return this.tx(async session => {
      const h = await this.c("holds").findOneAndUpdate({ _id: holdId, status: from }, { $set: { status: to, endedAt: this.now() } }, { session, returnDocument: "after" });
      if (!h) return false;
      await this.back(h, "held", session); return true;
    });
  }
  async back(h, state, session) {
    if (h.seats.length) {
      const r = await this.c("seats").updateMany({ _id: { $in: h.seats }, status: state }, { $set: { status: "available" }, $unset: { holdId: "", orderId: "" }, $inc: { v: 1 } }, { session });
      if (r.modifiedCount !== h.n) throw new Error(`BROKEN: giving back ${h.n} ${state} seats changed ${r.modifiedCount}`);
    }
    await this.c("inventory").updateOne({ _id: `${h.eventId}:${h.section}` }, { $inc: { available: h.n, [state]: -h.n } }, { session });
  }
  async reap() {
    let n = 0;
    for await (const h of this.c("holds").find({ status: "active", expiresAt: { $lt: this.now() } }, { sort: { expiresAt: 1 }, limit: 50, projection: { _id: 1 }, batchSize: 10 })) if (await this.release(h._id, "active", "expired")) n++;
    return n;
  }

  // ---- orders and money
  async checkout(hold, userId, idem, promo) {
    return this.tx(async session => {
      const h = await this.c("holds").findOneAndUpdate({ _id: hold._id, userId, status: "active", expiresAt: { $gt: this.now() } }, { $set: { status: "converting" } }, { session, returnDocument: "after" });
      if (!h) { const o = await this.c("orders").findOne({ idem }, { session }); if (o) return o; throw new Refused("hold expired"); }
      let percent = 0;
      if (promo) { const p = await this.c("promos").findOneAndUpdate({ _id: promo, users: { $ne: userId }, $expr: { $lt: ["$used", "$max"] } }, { $inc: { used: 1 }, $push: { users: { $each: [userId], $slice: -100 } } }, { session }); percent = p?.percent ?? 0; }
      const _id = new ObjectId();
      await this.c("orders").insertOne({ _id, idem, userId, eventId: h.eventId, holdId: h._id, status: "pending", total: D(0), percent, lines: [{ section: h.section, n: h.n, price: h.price, seats: h.seats }], history: [{ s: "pending", at: this.now() }], createdAt: this.now() }, { session });
      const o = await this.c("orders").findOneAndUpdate({ _id }, [{ $set: { total: { $round: [{ $multiply: [{ $sum: { $map: { input: "$lines", in: { $multiply: ["$$this.n", "$$this.price"] } } } }, { $divide: [{ $subtract: [100, "$percent"] }, 100] }] }, 2] } } }], { session, returnDocument: "after" });
      await this.job("capture", `capture:${_id}`, { orderId: _id }, 5, session);
      return o;
    });
  }
  async job(type, dedupe, payload, priority, session, delay = 0) {
    const now = this.now();
    await this.c("jobs").updateOne({ dedupe }, { $setOnInsert: { type, payload, priority, state: "ready", runAt: new Date(+now + delay), attempts: 0, createdAt: now } }, { upsert: true, session });
  }
  async captured(o, ref, attempt) {
    return this.tx(async session => {
      const p = await this.c("orders").findOneAndUpdate({ _id: o._id, status: "pending" }, { $set: { status: "paid", paidAt: this.now(), ref }, $push: { history: { s: "paid", at: this.now() } } }, { session, returnDocument: "after" });
      if (!p) return false;
      const [l] = p.lines;
      await this.c("payments").insertOne({ orderId: o._id, kind: "capture", ref, amount: p.total, attempt, at: this.now() }, { session });
      if (l.seats.length) { const r = await this.c("seats").updateMany({ _id: { $in: l.seats }, status: "held", holdId: p.holdId }, { $set: { status: "sold", orderId: o._id }, $inc: { v: 1 } }, { session }); if (r.modifiedCount !== l.n) throw new Error(`BROKEN: ${l.n} held seats, ${r.modifiedCount} sold`); }
      await this.c("inventory").updateOne({ _id: `${p.eventId}:${l.section}` }, { $inc: { held: -l.n, sold: l.n } }, { session });
      await this.c("holds").updateOne({ _id: p.holdId }, { $set: { status: "completed" } }, { session });
      await this.c("tickets").insertMany(Array.from({ length: l.n }, (_, i) => ({ orderId: o._id, eventId: p.eventId, section: l.section, ...(l.seats[i] && { seatId: l.seats[i] }), valid: true, owner: { id: p.userId, since: this.now() }, passed: [] })), { session });
      const neg = D(-Number(p.total));
      await this.c("ledger").insertMany([["cash", p.total], ["sales", neg]].map(([account, amount]) => ({ orderId: o._id, kind: "capture", account, amount, at: this.now() })), { session });
      await this.job("mail", `mail:tickets:${o._id}`, { orderId: o._id, kind: "tickets" }, 1, session);
      return true;
    });
  }
  async failed(o) {
    return this.tx(async session => {
      const p = await this.c("orders").findOneAndUpdate({ _id: o._id, status: "pending" }, { $set: { status: "failed" }, $push: { history: { s: "failed", at: this.now() } } }, { session });
      if (!p) return false;
      const h = await this.c("holds").findOneAndUpdate({ _id: p.holdId, status: "converting" }, { $set: { status: "released", endedAt: this.now() } }, { session });
      await this.back(h, "held", session); return true;
    });
  }
  async askRefund(orderId) {
    return this.tx(async session => {
      const p = await this.c("orders").findOneAndUpdate({ _id: orderId, status: "paid" }, { $set: { status: "refunding" }, $push: { history: { s: "refunding", at: this.now() } } }, { session });
      if (!p) return false;
      const [l] = p.lines;
      await this.c("tickets").updateMany({ orderId, valid: true }, { $set: { valid: false } }, { session });
      await this.back({ ...l, eventId: p.eventId }, "sold", session);
      await this.job("refund", `refund:${orderId}`, { orderId }, 3, session); return true;
    });
  }
  async refunded(o, ref) {
    return this.tx(async session => {
      const p = await this.c("orders").findOneAndUpdate({ _id: o._id, status: "refunding" }, { $set: { status: "refunded" }, $push: { history: { s: "refunded", at: this.now() } } }, { session });
      if (!p) return false;
      await this.c("payments").insertOne({ orderId: o._id, kind: "refund", ref, amount: p.total, at: this.now() }, { session });
      await this.c("ledger").insertMany([["sales", p.total], ["cash", D(-Number(p.total))]].map(([account, amount]) => ({ orderId: o._id, kind: "refund", account, amount, at: this.now() })), { session });
      await this.job("mail", `mail:refund:${o._id}`, { orderId: o._id, kind: "refund" }, 1, session); return true;
    });
  }
  async transfer(ticketId, from, to) {
    return this.c("tickets").findOneAndUpdate({ _id: ticketId, "owner.id": from, valid: true }, [{ $set: { passed: { $slice: [{ $concatArrays: ["$passed", ["$owner"]] }, -5] }, owner: { id: to, since: "$$NOW" } } }], { returnDocument: "after" });
  }
  // An event is called off: all its paid orders become refunds, by a pipeline that writes the jobs.
  async callOff(eventId) {
    await this.c("events").updateOne({ _id: eventId }, { $set: { status: "cancelled" } });
    await this.c("orders").aggregate([{ $match: { eventId, status: "paid" } }, { $project: { _id: 0, dedupe: { $concat: ["void:", { $toString: "$_id" }] }, type: "void", payload: { orderId: "$_id" }, priority: { $literal: 4 }, state: "ready", runAt: "$$NOW", attempts: { $literal: 0 }, createdAt: "$$NOW" } },
      { $merge: { into: "jobs", on: "dedupe", whenMatched: "keepExisting", whenNotMatched: "insert" } }]).toArray();
  }

  // ---- the job queue
  async claim(leaseMs = 2500) {
    const now = this.now(), mine = { $set: { state: "running", by: this.name, lockUntil: new Date(+now + leaseMs) }, $inc: { attempts: 1 } }, o = { returnDocument: "after" };
    return await this.c("jobs").findOneAndUpdate({ state: "ready", runAt: { $lte: now } }, mine, { ...o, sort: { priority: -1, runAt: 1, _id: 1 } })
      ?? await this.c("jobs").findOneAndUpdate({ state: "running", lockUntil: { $lt: now } }, mine, { ...o, sort: { lockUntil: 1 } });
  }
  finish(j) { return this.c("jobs").updateOne({ _id: j._id, state: "running", by: this.name, attempts: j.attempts }, { $set: { state: "done", doneAt: this.now() }, $unset: { by: "", lockUntil: "" } }); }
  again(j, why, ms) { return this.c("jobs").updateOne({ _id: j._id, state: "running", by: this.name, attempts: j.attempts }, { $set: { state: "ready", runAt: new Date(+this.now() + ms), why }, $unset: { by: "", lockUntil: "" } }); }
  async work(j) {
    const id = j.payload.orderId;
    if (j.type === "mail") { await this.c("mails").updateOne({ orderId: id, kind: j.payload.kind }, { $setOnInsert: { at: this.now() }, $inc: { tries: 1 } }, { upsert: true }); return this.finish(j); }
    if (j.type === "void") { await this.askRefund(id); return this.finish(j); }
    const o = await this.c("orders").findOne({ _id: id }, { readConcern: { level: "majority" } });
    if (!o) throw new Error(`BROKEN: job ${j._id} is there, its order ${id} is not`);
    if (j.type === "capture" && o.status === "pending") {
      const n = (o.tries ?? 0) + 1, r = await this.provider("capture", `${id}:${n}`, String(o.total));
      if (r.state === "ok") await this.captured(o, r.ref, n);
      else if (r.state === "declined") { if (n >= 3) await this.failed(o); else { await this.c("orders").updateOne({ _id: id, status: "pending", $or: [{ tries: n - 1 }, { tries: { $exists: false } }] }, { $set: { tries: n } }); return this.again(j, "declined", 100 * n); } }
      else return this.again(j, r.state, 50);
    }
    if (j.type === "refund" && o.status === "refunding") { const r = await this.provider("refund", String(id), String(o.total)); if (r.state !== "ok") return this.again(j, r.state, 50); await this.refunded(o, r.ref); }
    return this.finish(j);
  }
}
